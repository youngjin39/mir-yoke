//! The spellings of a path on Windows, as text: the rules of the guard compare one spelling, and a
//! Mac tests them. `C:\a`, `C:/a`, `\\?\C:\a` and `/c/a` of Git Bash are one place, and Windows
//! drops a dot or a space behind a name. A short name (`PROGRA~1`) and a link are known only to the
//! file system: `canonical` asks it.
pub use crate::project_path::canonical;
use crate::{
    power_read::Budget,
    shell_read::{SHELLS, Stop, starts},
};
use std::{
    env,
    fmt::Display,
    fs, io,
    path::{Component, Path, PathBuf},
};

/// A path in a message: on Windows with `/` only, which every shell and program there takes.
pub fn shown(path: impl Display) -> String {
    let path = path.to_string();
    if cfg!(windows) { slashes(&path) } else { path }
}

/// The same path with `/`, and without the start with which Windows gives back a path that it resolved.
fn slashes(path: &str) -> String {
    let path = path.replace('\\', "/");
    if let Some(share) = path.strip_prefix("//?/UNC/") {
        return format!("//{share}");
    }
    path.strip_prefix("//?/").unwrap_or(&path).into()
}

/// The folders that a word can name by a variable, with `/` between the parts.
#[derive(Clone, Debug, Default)]
pub struct Places {
    pub home: String,
    pub temp: String,
    /// The project of the session, when the caller knows it.
    pub project: String,
}

impl Places {
    pub fn here() -> Self {
        let value = |keys: &[&str]| {
            let found = keys.iter().find_map(|key| env::var(key).ok());
            let found = found.unwrap_or_default().replace('\\', "/");
            named_drive(&found).unwrap_or(found)
        };
        Self {
            home: value(&["USERPROFILE", "HOME"]),
            temp: value(&["TEMP", "TMP"]),
            project: String::new(),
        }
    }

    /// The part of an absolute path below the project. A folder that holds the home folder is no project.
    fn in_project(&self, path: &str) -> Option<String> {
        let project = absolute(&self.project, self)?;
        let project = project.trim_end_matches('/');
        if below(project, &format!("{}/.", self.home)).is_some() {
            return None;
        }
        below(project, path).filter(|rest| !rest.is_empty())
    }

    /// What a variable stands for, whose name is in small letters.
    fn of(&self, name: &str) -> Option<String> {
        Some(match name {
            "home" | "userprofile" | "homepath" => self.home.clone(),
            "onedrive" | "onedriveconsumer" => format!("{}/OneDrive", self.home),
            "temp" | "tmp" | "tmpdir" => self.temp.clone(),
            "localappdata" => format!("{}/AppData/Local", self.home),
            "appdata" => format!("{}/AppData/Roaming", self.home),
            "systemdrive" | "homedrive" => "C:".into(),
            "systemroot" | "windir" => "C:/Windows".into(),
            "public" => format!("{}/Public", self.home.rsplit_once('/')?.0),
            "programfiles" | "programw6432" => "C:/Program Files".into(),
            "programfiles(x86)" => "C:/Program Files (x86)".into(),
            "programdata" | "allusersprofile" => "C:/ProgramData".into(),
            _ => return None,
        })
    }
}

/// The name and the rest of a word that begins with a variable of Bash, PowerShell or `cmd`.
fn variable(word: &str) -> Option<(String, &str)> {
    let (name, rest) = if let Some(word) = word.strip_prefix('%') {
        word.split_once('%')?
    } else if let Some(word) = word.strip_prefix("${") {
        word.split_once('}')?
    } else {
        let word = word.strip_prefix('$')?;
        let bare = word.get(..4).filter(|v| v.eq_ignore_ascii_case("env:"));
        let from = bare.map_or(0, str::len);
        let end = word[from..].find(|c: char| !c.is_ascii_alphanumeric() && c != '_');
        word.split_at(end.map_or(word.len(), |end| from + end))
    };
    let name = name.to_ascii_lowercase();
    Some((name.strip_prefix("env:").unwrap_or(&name).to_owned(), rest))
}

/// `C:/a` for `C:/a`, `c:/a`, `C:a`, `/c/a` and `/cygdrive/c/a`.
fn named_drive(path: &str) -> Option<String> {
    let letter = |v: &str| match v.as_bytes() {
        [one] if one.is_ascii_alphabetic() => Some(v.to_ascii_uppercase()),
        _ => None,
    };
    let (drive, rest) = match path.split_once(':') {
        Some((drive, rest)) => (letter(drive)?, rest),
        None => {
            let path = path.strip_prefix("/cygdrive").unwrap_or(path);
            let path = path.strip_prefix('/')?;
            let (drive, rest) = path.split_once('/').unwrap_or((path, ""));
            (letter(drive)?, rest)
        }
    };
    Some(format!("{drive}:/{}", rest.trim_start_matches('/')))
}

/// The name without what Windows drops: dots and spaces at its end, and a stream (`.env::$DATA`).
fn name(part: &str) -> &str {
    if [".", ".."].contains(&part) || part.len() == 2 && part.ends_with(':') {
        return part;
    }
    let part = part.split(':').next().unwrap_or(part);
    part.trim_end_matches(['.', ' '])
}

/// A path with `/` between its parts and each name as Windows reads it.
pub fn plain(path: &str) -> String {
    let path = path.replace('\\', "/");
    let path = path
        .strip_prefix("Microsoft.PowerShell.Core/")
        .unwrap_or(&path);
    let share = ["//?/UNC/", "//./UNC/"]
        .iter()
        .find_map(|start| path.strip_prefix(start));
    let device = ["//?/", "//./", "FileSystem::"]
        .iter()
        .find_map(|start| path.strip_prefix(start));
    let path = match share {
        Some(share) => format!("//{share}"),
        None => device.unwrap_or(path).to_owned(),
    };
    // `C:a` has its drive in the first name.
    let (drive, path) = match path.as_bytes() {
        [letter, b':', ..] if letter.is_ascii_alphabetic() => path.split_at(2),
        _ => ("", &*path),
    };
    let names: Vec<_> = path.split('/').map(name).collect();
    format!("{drive}{}", names.join("/"))
}

/// The path from a drive or a share on, `C:/a/b` or `//server/share`, or `None` for a relative one.
/// `/usr` of Git Bash stays as it is: it lies in the folder of Git.
pub fn absolute(word: &str, places: &Places) -> Option<String> {
    let below = |start: String, rest: &str| {
        let rest = plain(rest);
        (rest.is_empty() || rest.starts_with('/')).then(|| format!("{start}{rest}"))
    };
    if let Some(rest) = word.strip_prefix('~') {
        return below(places.home.clone(), rest);
    }
    if let Some((name, rest)) = variable(word) {
        // `%HOMEDRIVE%%HOMEPATH%` is the home folder in two halves. The reader of PowerShell gives the
        // second one as `$HOME`.
        let half = |(second, _): &(String, &str)| ["homepath", "home"].contains(&&**second);
        if let Some((_, rest)) = variable(rest).filter(half) {
            return below(places.home.clone(), rest);
        }
        return below(places.of(&name)?, rest);
    }
    let path = plain(word);
    named_drive(&path).or_else(|| path.starts_with('/').then_some(path))
}

/// The path that a tool names, for the file system. `~` and the variables stand for their folders.
pub fn expand(path: &str) -> PathBuf {
    absolute(path, &Places::here()).map_or_else(|| plain(path).into(), PathBuf::from)
}

/// A path that need not exist, as Windows finds it: `..` goes first, and the part that is there is
/// `canonical`. A link that leads nowhere is an error.
pub fn resolve(path: &Path) -> io::Result<PathBuf> {
    let mut whole = PathBuf::new();
    for part in std::path::absolute(path)?.components() {
        match part {
            Component::ParentDir => drop(whole.pop()),
            Component::CurDir => (),
            part => whole.push(part),
        }
    }
    let mut rest = Vec::new();
    let mut there = whole.as_path();
    while let Err(error) = fs::symlink_metadata(there) {
        let absent = [io::ErrorKind::NotFound, io::ErrorKind::NotADirectory];
        if !absent.contains(&error.kind()) {
            return Err(error);
        }
        let (Some(name), Some(above)) = (there.file_name(), there.parent()) else {
            return Ok(whole);
        };
        rest.push(name);
        there = above;
    }
    let there = canonical(there)?;
    Ok(rest.iter().rev().fold(there, |path, name| path.join(name)))
}

/// The rest of `path` below `project`; Windows does not tell large letters from small ones.
pub fn below(project: &str, path: &str) -> Option<String> {
    let (project, path) = (plain(project), plain(path));
    let start = path.get(..project.len())?;
    let rest = path[project.len()..].strip_prefix('/')?;
    start
        .eq_ignore_ascii_case(&project)
        .then(|| rest.trim_start_matches('/').to_owned())
}

/// A name of a program without its folder and its ending, in small letters.
pub fn program(name: &str) -> String {
    let name = name.rsplit(['/', '\\']).next().unwrap_or("");
    let name = name.to_ascii_lowercase();
    let ending = [".exe", ".cmd", ".bat", ".com"]
        .iter()
        .find_map(|ending| name.strip_suffix(ending));
    ending.map(str::to_owned).unwrap_or(name)
}

/// The text with `git` for `git.exe`, for the rules that look for words in it.
pub fn without_endings(command: &str) -> String {
    let named =
        r"(?i)\b(git|gh|curl|wget|codex|bash|sh|rm|sudo|python|python3|powershell|pwsh|cmd)\.exe\b";
    regex::Regex::new(named).map_or_else(
        |_| command.into(),
        |named| {
            let small = |found: &regex::Captures| found[1].to_ascii_lowercase();
            named.replace_all(command, small).into()
        },
    )
}

/// A word in the text of Bash. `'it'\''s'` is one, too, but `without_carried` does not read that form
/// and would take the words of a message for commands.
pub fn quoted(word: &str) -> String {
    let bare = |c: char| c.is_ascii_alphanumeric() || "_./:@%+=,-".contains(c);
    if !word.is_empty() && word.chars().all(bare) {
        return word.to_owned();
    }
    if !word.contains('\'') {
        return format!("'{word}'");
    }
    let mut out = String::from("\"");
    for c in word.chars() {
        out.extend("\"\\$`".contains(c).then_some('\\'));
        out.push(c);
    }
    out + "\""
}

/// A text that is made from the starts of another one, as `starts` shows them. A start does not tell
/// whether a bracket or a shell around it has ended. So the state of `starts` counts the `cd` that hold
/// for it, and where one holds no longer, brackets go around it and what came behind it.
#[derive(Default)]
pub struct Trace {
    text: String,
    /// The place of each `cd` that holds.
    moves: Vec<usize>,
}

impl Trace {
    /// Adds a line behind `moves` folder changes, and gives how many hold after it.
    pub fn line(&mut self, moves: usize, line: &str, moving: bool) -> usize {
        if let Some(from) = self.moves.get(moves).copied() {
            self.text.insert(from, '(');
            self.text.push_str(")\n");
            self.moves.truncate(moves);
        }
        if moving {
            self.moves.push(self.text.len());
        }
        self.text.push_str(line);
        self.text.push('\n');
        self.moves.len()
    }
    pub fn text(self) -> String {
        self.text
    }
}

/// The starts of a Bash text once more, each with the plain name of its program and with each path
/// in one spelling, for the rules that look at the words of a program. The first text has a drive as
/// `C:/a`, which the file system knows; the second one as `/c/a`, so that a rule for an absolute
/// path holds, and the folder `Temp` as `tmp`, which such a rule lets go. There `rm` has a path of
/// the project as the project names it: `rm -rf C:/work/p/build` is `rm -rf build`. The names
/// behind `rm` are in small letters, as the rules have them. What a path is longer than its word is paid.
pub fn spelled(command: &str, places: &Places, budget: &mut Budget) -> Result<[String; 2], Stop> {
    let mut texts = [Trace::default(), Trace::default()];
    starts(command, 0, |start, moves| {
        let code = SHELLS.contains(&start.name) || start.name == "eval";
        let name = program(start.name);
        let before = *moves;
        // What `!`, `then` or `env` starts has a line of its own. In the line of each such word, too, the
        // text would grow with the square of their number. The words behind a shell start nothing.
        let own = if code {
            None
        } else {
            start.args.get(..start.own)
        };
        let mut grown = 0;
        for (rooted, text) in texts.iter_mut().enumerate() {
            let mut line = quoted(&name);
            for word in own.unwrap_or(start.args) {
                let written = quoted(word).len();
                // A redirection into `nul` writes nothing, but `rm nul` means a file of this name.
                let file = name == "rm" && word.eq_ignore_ascii_case("nul");
                let word = if code || file {
                    word.clone()
                } else {
                    spelled_word(word, places, rooted == 1)
                };
                let inside = (rooted == 1 && name == "rm")
                    .then(|| places.in_project(&absolute(&word, places)?))
                    .flatten();
                let word = inside.unwrap_or(word);
                // Windows finds `.ENV` as `.env`, and `.env.` too.
                let word = match name == "rm" {
                    true if word.contains("${") => word.to_lowercase(),
                    true => plain(&word).to_lowercase(),
                    false => word,
                };
                let word = quoted(&word);
                grown += word.len().saturating_sub(written);
                line.push(' ');
                line.push_str(&word);
            }
            *moves = text.line(before, &line, name == "cd");
        }
        !budget.pay(grown)
    })?;
    if budget.is_spent() {
        return Err(Stop::Long);
    }
    Ok(texts.map(Trace::text))
}

fn spelled_word(word: &str, places: &Places, rooted: bool) -> String {
    if word.eq_ignore_ascii_case("nul") {
        return "/dev/null".into();
    }
    if let Some((key, value)) = word.split_once('=')
        && key.eq_ignore_ascii_case("core.hooksPath")
    {
        return format!("{key}={}", spelled_word(value, places, rooted));
    }
    // A text with a line break is no path.
    if word.contains('\n') {
        return word.to_owned();
    }
    let Some(path) = absolute(word, places) else {
        return word.replace('\\', "/");
    };
    if !rooted {
        return path;
    }
    // A name that only the run knows, or a pattern with a name, below the temporary folder: the rules of
    // Bash let it go by the variable in front.
    if let Some((name, rest)) = variable(word)
        && ["temp", "tmp", "tmpdir"].contains(&&*name)
        && rest.contains(['$', '*', '?'])
    {
        let rest = plain(rest);
        let first = rest.trim_start_matches('/').split('/').next();
        if first.is_some_and(|v| v.contains(|c: char| c.is_alphanumeric() || c == '$')) {
            return format!("$TMPDIR{rest}");
        }
    }
    let mut parts: Vec<_> = path.split('/').collect();
    let drive = parts[0].strip_suffix(':').map(str::to_ascii_lowercase);
    for part in &mut parts {
        if part.eq_ignore_ascii_case("temp") {
            *part = "tmp";
        }
    }
    match drive {
        Some(drive) => format!("/{drive}/{}", parts[1..].join("/")),
        None => parts.join("/"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn places() -> Places {
        Places {
            home: "C:/People/me".into(),
            temp: "C:/People/me/AppData/Local/Temp".into(),
            project: r"C:\Work\p".into(),
        }
    }

    #[test]
    fn a_message_has_the_path_that_a_person_knows() {
        for (path, told) in [
            (r"\\?\C:\a b\c.md", "C:/a b/c.md"),
            (r"\\?\UNC\server\share\c.md", "//server/share/c.md"),
            (r"\\server\share\c.md", "//server/share/c.md"),
            (r"C:\a\c.md.", "C:/a/c.md."),
            (r"notes\c.md", "notes/c.md"),
        ] {
            assert_eq!(slashes(path), told);
        }
    }

    #[test]
    fn every_spelling_of_a_place_is_one_path() {
        for (word, path) in [
            (r"C:\People\me\a.md", Some("C:/People/me/a.md")),
            ("c:/People/me/a.md", Some("C:/People/me/a.md")),
            ("/c/People/me/a.md", Some("C:/People/me/a.md")),
            ("/cygdrive/c/People/me/a.md", Some("C:/People/me/a.md")),
            (r"\\?\C:\People\me\a.md", Some("C:/People/me/a.md")),
            (r"FileSystem::C:\a", Some("C:/a")),
            (r"Microsoft.PowerShell.Core\FileSystem::C:\a", Some("C:/a")),
            ("C:", Some("C:/")),
            ("C:a", Some("C:/a")),
            ("/c", Some("C:/")),
            (r"\\server\share\a", Some("//server/share/a")),
            (r"\\?\UNC\server\share\a", Some("//server/share/a")),
            ("~", Some("C:/People/me")),
            (r"~\a", Some("C:/People/me/a")),
            ("$HOME/a", Some("C:/People/me/a")),
            ("${HOME}/a", Some("C:/People/me/a")),
            (r"%USERPROFILE%\a", Some("C:/People/me/a")),
            (r"%UserProfile%\a", Some("C:/People/me/a")),
            (r"%HOMEDRIVE%%HOMEPATH%\a", Some("C:/People/me/a")),
            (r"$env:USERPROFILE\a", Some("C:/People/me/a")),
            (r"${env:USERPROFILE}\a", Some("C:/People/me/a")),
            (r"$HOMEDRIVE$HOME\a", Some("C:/People/me/a")),
            (r"$env:OneDrive\a", Some("C:/People/me/OneDrive/a")),
            (r"$env:PUBLIC\a", Some("C:/People/Public/a")),
            ("$USERPROFILE/a", Some("C:/People/me/a")),
            (r"$env:LOCALAPPDATA\a", Some("C:/People/me/AppData/Local/a")),
            (r"$env:SystemDrive\a", Some("C:/a")),
            (r"$env:TEMP\a", Some("C:/People/me/AppData/Local/Temp/a")),
            ("/usr/bin", Some("/usr/bin")),
            (r"docs\a.md", None),
            ("docs/a.md", None),
            ("..", None),
            ("$HOMEPAGE/a", None),
            ("$other/a", None),
            ("~other/a", None),
            ("https://example.invalid/a", None),
            ("main:main", None),
            ("", None),
        ] {
            assert_eq!(absolute(word, &places()).as_deref(), path, "{word}");
        }
    }

    #[test]
    fn what_windows_drops_from_a_name_hides_nothing() {
        for (path, one) in [
            (r".git\config", ".git/config"),
            (".env.", ".env"),
            (".env ", ".env"),
            (".env::$DATA", ".env"),
            (r".git.\hooks\x", ".git/hooks/x"),
            (r"..\a", "../a"),
            (r".\a", "./a"),
            (r"C:\a.\b", "C:/a/b"),
            ("a..b/c.d", "a..b/c.d"),
        ] {
            assert_eq!(plain(path), one, "{path}");
        }
    }

    #[test]
    fn a_path_below_the_project_loses_its_prefix_in_any_case() {
        for (path, rest) in [
            (r"c:\WORK\p\src\a.rs", Some("src/a.rs")),
            ("C:/work/p//src/a.rs", Some("src/a.rs")),
            (r"C:\work\pq\a", None),
            (r"C:\work\p", None),
            ("a", None),
        ] {
            assert_eq!(below(r"C:\work\p", path).as_deref(), rest, "{path}");
        }
    }

    /// A session in the home folder, or above it, may not remove what lies there by its full name.
    #[test]
    fn a_folder_that_holds_the_home_folder_is_no_project() {
        for (project, inside) in [
            ("C:/People", None),
            (r"C:\People\ME", None),
            ("C:/", None),
            ("", None),
            ("C:/People/me/work", None),
            ("C:/People/me/Documents", Some("x")),
        ] {
            let project = project.into();
            let places = Places {
                project,
                ..places()
            };
            let found = places.in_project("C:/People/me/Documents/x");
            assert_eq!(found.as_deref(), inside, "{}", places.project);
        }
    }

    /// The rules of Bash see one spelling of a program and its places.
    #[test]
    fn a_command_is_spelled_for_the_rules() {
        for (command, placed, rooted) in [
            (
                r"rm -rf 'C:\People\me\x'",
                "rm -rf c:/people/me/x\n",
                "rm -rf /c/people/me/x\n",
            ),
            (
                "rm -rf /d/x ~/y build",
                "rm -rf d:/x c:/people/me/y build\n",
                "rm -rf /d/x /c/people/me/y build\n",
            ),
            (
                r#"rm -rf "$TEMP/x""#,
                "rm -rf c:/people/me/appdata/local/temp/x\n",
                "rm -rf /c/people/me/appdata/local/tmp/x\n",
            ),
            (
                r#"cd a && "C:\Program Files\Git\cmd\git.exe" -c core.hooksPath=NUL commit"#,
                "cd a\ngit -c core.hooksPath=/dev/null commit\n",
                "cd a\ngit -c core.hooksPath=/dev/null commit\n",
            ),
            (
                r"RM.EXE -Rf .ENV && git -C Sub status",
                "rm -rf .env\ngit -C Sub status\n",
                "rm -rf .env\ngit -C Sub status\n",
            ),
            (
                r"rm -rf 'c:\work\P\Build' /c/work/p/.git C:/work/p C:/work/p/../q C:/work/pq",
                "rm -rf c:/work/p/build c:/work/p/.git c:/work/p c:/work/p/../q c:/work/pq\n",
                "rm -rf build .git /c/work/p ../q /c/work/pq\n",
            ),
            (
                r#"rm -rf "$TMPDIR/$_value" "$TEMP/$x/../../y""#,
                "rm -rf 'c:/people/me/appdata/local/temp/$_value' 'c:/people/me/appdata/local/temp/$x/../../y'\n",
                "rm -rf '$tmpdir/$_value' '$tmpdir/$x/../../y'\n",
            ),
            (
                r#"rm -f nul .env. '.mir/memory.db::$DATA' "$TEMP/x/"* "$TEMP/"*"#,
                "rm -f nul .env .mir/memory.db 'c:/people/me/appdata/local/temp/x/*' 'c:/people/me/appdata/local/temp/*'\n",
                "rm -f nul .env .mir/memory.db '$tmpdir/x/*' '/c/people/me/appdata/local/tmp/*'\n",
            ),
            (
                "(cd a && ls; (cd b)); cd c; x $(cd d; y) \"it's $5\"",
                "(cd a\nls\ncd b\n)\ncd c\n(cd d\ny\n)\nx _ \"it's \\$5\"\n",
                "(cd a\nls\ncd b\n)\ncd c\n(cd d\ny\n)\nx _ \"it's \\$5\"\n",
            ),
            (
                r"bash -c 'rm -rf C:/x'",
                "bash -c 'rm -rf C:/x'\nrm -rf c:/x\n",
                "bash -c 'rm -rf C:/x'\nrm -rf /c/x\n",
            ),
        ] {
            assert_eq!(
                spelled(command, &places(), &mut Budget::of(command)).unwrap(),
                [placed.to_owned(), rooted.to_owned()],
                "{command}"
            );
        }
    }
}
