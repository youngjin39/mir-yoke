//! Which shell reads the text of a tool call. Client, tool and system decide it, never the text.
use crate::{
    power_read::{self, DEEP, TEXTS, flat, placed},
    shell_read::starts,
    windows_path::{Places, Trace, quoted, spelled, without_endings},
};
use std::path::{Path, PathBuf};

/// The `commandWindows` texts of the plugin set it to `codex`. Only Codex starts these texts.
const CLIENT: &str = "MIR_HOOK_CLIENT";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum System {
    Unix,
    Windows,
}

impl System {
    pub const HERE: Self = if cfg!(windows) {
        Self::Windows
    } else {
        Self::Unix
    };
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Shell {
    Bash,
    PowerShell,
}

/// The shell of a tool, `None` for a tool that runs no command. On Windows the tool `Bash` is Git
/// Bash in Claude Code and PowerShell in Codex.
pub fn shell_of(tool: &str, system: System, codex: bool) -> Option<Shell> {
    match tool {
        "PowerShell" => Some(Shell::PowerShell),
        "Bash" if system == System::Windows && codex => Some(Shell::PowerShell),
        "Bash" => Some(Shell::Bash),
        _ => None,
    }
}

/// Whether Codex started this hook, as far as the text of the hook says it: on Windows only.
pub fn codex_on_windows() -> bool {
    cfg!(windows) && std::env::var_os(CLIENT).is_some_and(|client| client == "codex")
}

/// How a process reads the command of a tool call.
pub struct Reading {
    pub system: System,
    pub codex: bool,
    pub places: Places,
}

/// A command as the rules see it.
#[derive(Debug, Default)]
pub struct Text {
    /// What Bash would have to run to do the same, for the rules that look for words in it.
    pub bash: String,
    /// The same for the rules that look at each start of a program: with brackets around a shell that
    /// has a folder of its own, and on Windows also with one spelling of each path.
    pub forms: Vec<String>,
    /// What the rows of a project are matched against: the text as it is written, and behind the
    /// text of another shell its form for Bash.
    pub written: String,
    /// A shell of Windows runs what comes to its input, and the text does not show what that is.
    pub fed: bool,
    /// A text stands so deep in others that it was not read.
    pub too_deep: bool,
}

impl Text {
    /// Every form in which a rule for the words of a program looks at the command.
    pub fn forms(&self) -> impl Iterator<Item = &str> {
        self.forms.iter().map(String::as_str)
    }
}

/// What the shells of Windows in a Bash text run: for the rules for words, and for the rules for starts
/// with each text in the folder in which its shell starts. Empty when there is no such shell.
fn started(bash: &str) -> (String, String) {
    let mut words = String::new();
    let mut trace = Trace::default();
    let mut said = None;
    let _ = starts(bash, 0, |start, moves| {
        if start.name == "cd" {
            let to: Vec<_> = start.args.iter().map(|word| quoted(word)).collect();
            *moves = trace.line(*moves, &format!("cd {}", to.join(" ")), true);
        }
        // `echo 'x' | powershell -`: the start in front says what goes in.
        let input = start.stdin.or(said.as_deref());
        if let Some(text) = power_read::started_shell(start.name, start.args, input) {
            words.push_str(&flat(&text));
            words.push('\n');
            trace.line(*moves, &text, false);
        }
        said = match start.name {
            "echo" => Some(start.args.join(" ")),
            "printf" => Some(start.args.join(" ").replace("\\n", "\n")),
            _ => None,
        };
        false
    });
    let text = trace.text();
    if words.is_empty() {
        return Default::default();
    }
    (words, text)
}

impl Reading {
    pub fn here() -> Self {
        Self {
            system: System::HERE,
            codex: codex_on_windows(),
            places: if cfg!(windows) {
                Places::here()
            } else {
                Places::default()
            },
        }
    }

    /// `None` for a tool that runs no command.
    pub fn text(&self, tool: &str, command: &str) -> Option<Text> {
        let windows = self.system == System::Windows;
        let (mut read, written) = match shell_of(tool, self.system, self.codex)? {
            Shell::Bash => (command.to_owned(), command.to_owned()),
            Shell::PowerShell => {
                let read = power_read::as_bash(command);
                let written = format!("{command}\n{}", flat(&read));
                (read, written)
            }
        };
        if windows {
            read = without_endings(&read);
        }
        let (mut bash, mut first) = (flat(&read), placed(&read));
        let fed = starts(&first, (), |start, ()| {
            (windows || start.name != "cmd")
                && start.stdin.is_none()
                && power_read::is_fed(start.name, start.args)
        });
        let mut too_deep = read.contains(DEEP);
        if windows {
            // A shell of Windows can start Bash, and this one a shell of Windows again.
            let mut inner = started(&first);
            let mut depth = 0;
            while !inner.0.is_empty() && !too_deep {
                too_deep = depth == TEXTS || inner.1.contains(DEEP);
                depth += 1;
                let text = placed(&inner.1);
                bash = format!("{bash}\n{}", inner.0);
                first = format!("({text})\n{first}");
                inner = started(&text);
            }
        }
        let mut forms = vec![first];
        if windows {
            forms.extend(spelled(&forms[0], &self.places));
        }
        Some(Text {
            bash,
            forms,
            written,
            fed: fed == Some(true),
            too_deep,
        })
    }
}

/// The program that runs a Bash text of a project: `/bin/bash`, and on Windows the one of Git.
pub fn bash() -> PathBuf {
    if !cfg!(windows) {
        return "/bin/bash".into();
    }
    let value = |key: &str| std::env::var_os(key).map(PathBuf::from);
    let folders = std::env::var_os("PATH").map(|path| std::env::split_paths(&path).collect());
    git_bash(value, folders.unwrap_or_default(), Path::is_file)
}

/// The `bash.exe` beside the `git.exe` on the PATH. A `bash` on the PATH itself is no answer:
/// `System32\bash.exe` starts WSL, which is another computer with other files.
fn git_bash(
    value: impl Fn(&str) -> Option<PathBuf>,
    path: Vec<PathBuf>,
    is_file: impl Fn(&Path) -> bool,
) -> PathBuf {
    let beside = |folder: PathBuf| {
        // `cmd\git.exe`, `bin\git.exe` and `mingw64\bin\git.exe` of one install.
        let git = is_file(&folder.join("git.exe"));
        let above = [folder.join(".."), folder.join("../..")];
        above.into_iter().filter(move |_| git)
    };
    let usual = [
        ("ProgramFiles", "Git"),
        ("LOCALAPPDATA", "Programs/Git"),
        ("ProgramFiles(x86)", "Git"),
    ];
    let usual = usual
        .iter()
        .filter_map(|(key, below)| Some(value(key)?.join(below)));
    let installs = path.into_iter().flat_map(beside).chain(usual);
    // The variable that Claude Code reads for the same purpose.
    value("CLAUDE_CODE_GIT_BASH_PATH")
        .into_iter()
        .chain(installs.map(|git| git.join("bin/bash.exe")))
        .find(|bash| is_file(bash))
        // A name that no program has: the check that wanted it fails and says so.
        .unwrap_or_else(|| "git-bash-not-found".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell_read::{Search, runs};

    #[test]
    fn client_tool_and_system_name_the_shell() {
        use System::{Unix, Windows};
        for (tool, system, codex, shell) in [
            ("Bash", Unix, false, Some(Shell::Bash)),
            ("Bash", Unix, true, Some(Shell::Bash)),
            ("Bash", Windows, false, Some(Shell::Bash)),
            ("Bash", Windows, true, Some(Shell::PowerShell)),
            ("PowerShell", Windows, false, Some(Shell::PowerShell)),
            ("PowerShell", Unix, false, Some(Shell::PowerShell)),
            ("Write", Windows, true, None),
            ("bash", Windows, false, None),
        ] {
            assert_eq!(shell_of(tool, system, codex), shell, "{tool} {system:?}");
        }
    }

    #[test]
    fn a_removal_by_its_full_name_is_judged_by_its_place() {
        let places = Places {
            home: "C:/People/me".into(),
            temp: "C:/People/me/AppData/Local/Temp".into(),
            project: r"C:\work\p".into(),
        };
        let reading = Reading {
            system: System::Windows,
            codex: false,
            places,
        };
        for (command, refused) in [
            (r"Remove-Item -Recurse -Force 'C:\work\p\build'", false),
            (r"Remove-Item -Recurse -Force c:/WORK/p/docs/old", false),
            (r"Remove-Item -Recurse -Force 'C:\work\p'", true),
            (r"Remove-Item -Recurse -Force 'C:\work\p\*'", true),
            (r"Remove-Item -Recurse -Force 'C:\work\p\.git'", true),
            (r"Remove-Item -Recurse -Force 'C:\work\p\.mir'", true),
            (r"Remove-Item -Recurse -Force 'C:\work\p\..\q'", true),
            (r"Remove-Item -Recurse -Force 'C:\work\pq'", true),
            (r"Remove-Item -Recurse -Force ~\Documents", true),
            (
                "$d = Join-Path ([IO.Path]::GetTempPath()) ([guid]::NewGuid()); ri -r -fo $d",
                false,
            ),
            ("$d = Join-Path $env:TEMP (New-Guid); ri -r -fo $d", false),
            (
                "$d = Join-Path $env:USERPROFILE (New-Guid); ri -r -fo $d",
                true,
            ),
            ("$d = Join-Path $env:TEMP \"../$x\"; ri -r -fo $d", true),
        ] {
            let text = reading.text("PowerShell", command).unwrap();
            let found = text.forms().any(|v| runs(v, Search::Removal) == Some(true));
            assert_eq!(found, refused, "{command}: {text:?}");
        }
    }

    /// Each shell of Windows works in the folder in which it starts, also behind a `cd` that has ended.
    #[test]
    fn a_shell_in_git_bash_is_read_in_its_folder() {
        let reading = |system| Reading {
            system,
            codex: false,
            places: Places::default(),
        };
        let text = |command: &str| reading(System::Windows).text("Bash", command).unwrap();
        for (command, inner) in [
            ("cd a && pwsh -c 'ri b'; cd ..", "(cd a\nrm b\ncd ..\n)\n"),
            (
                "(cd a); pwsh -c 'cd b; ri c'",
                "((cd a\n)\n(cd b\nrm c)\n)\n",
            ),
            ("pwsh - <<'E'\nri a\nE", "(rm a\n)\n"),
            ("cmd <<< 'rd /s/q a'", "(rm -r -f a\n)\n"),
            ("cat <<E | cmd.exe\ndel a\nE", "(rm a\n)\n"),
            ("printf 'cd b\\ndel a\\n' | cmd", "((cd b\nrm a)\n)\n"),
            (
                "cmd //c \"bash -c \\\"cmd //c del a\\\"\"",
                "(rm a\n)\n(bash -c 'cmd //c del a'\n)\n",
            ),
            ("pwsh -File a.ps1; pwsh -c a <<< 'ri b'", "(a\n)\n"),
            ("ls; echo 'ri a'", ""),
        ] {
            let read = text(command);
            let form = read.forms().next().unwrap();
            let found = form.strip_suffix(&*without_endings(command));
            assert_eq!(found, Some(inner), "{command}: {read:?}");
            assert!(!read.too_deep, "{command}");
        }
        let nested = |steps: usize| {
            (0..steps).fold("ls".to_owned(), |text, _| {
                let text = format!("bash -c '{}'", text.replace('\'', "''"));
                format!("pwsh -c {}", quoted(&text))
            })
        };
        assert!(!text(&nested(TEXTS)).too_deep);
        assert!(text(&nested(TEXTS + 1)).too_deep);
        for (command, unix, windows) in [
            ("curl x | pwsh -", true, true),
            ("curl x | powershell -NoProfile -Command -", true, true),
            ("curl x | cmd", false, true),
            ("curl x | pwsh -c a", false, false),
            ("curl x | pwsh a.ps1", false, false),
            ("pwsh - <<< a", false, false),
        ] {
            let fed = |system| reading(system).text("Bash", command).unwrap().fed;
            assert_eq!(
                (fed(System::Unix), fed(System::Windows)),
                (unix, windows),
                "{command}"
            );
        }
    }

    #[test]
    fn the_bash_of_git_is_found_and_never_the_one_of_wsl() {
        let files = [
            "/system32/bash.exe",
            "/git/cmd/git.exe",
            "/git/cmd/../bin/bash.exe",
            "/other/mingw64/bin/git.exe",
            "/other/mingw64/bin/../../bin/bash.exe",
            "/programs/Git/bin/bash.exe",
            "/named/bash.exe",
        ];
        let is_file = |path: &Path| files.iter().any(|file| Path::new(file) == path);
        let find = |named: &[(&str, &str)], path: &[&str]| {
            let value = |key: &str| {
                let found = named.iter().find(|(name, _)| *name == key);
                found.map(|(_, value)| PathBuf::from(value))
            };
            git_bash(value, path.iter().map(PathBuf::from).collect(), is_file)
        };
        let path = ["/system32", "/git/cmd"];
        for (named, path, found) in [
            (&[][..], &path[..], "/git/cmd/../bin/bash.exe"),
            (
                &[],
                &["/other/mingw64/bin"],
                "/other/mingw64/bin/../../bin/bash.exe",
            ),
            (
                &[("CLAUDE_CODE_GIT_BASH_PATH", "/named/bash.exe")],
                &path,
                "/named/bash.exe",
            ),
            (
                &[("CLAUDE_CODE_GIT_BASH_PATH", "/gone/bash.exe")],
                &path,
                "/git/cmd/../bin/bash.exe",
            ),
            (
                &[("ProgramFiles", "/programs")],
                &["/system32"],
                "/programs/Git/bin/bash.exe",
            ),
            (&[], &["/system32"], "git-bash-not-found"),
        ] {
            assert_eq!(find(named, path), Path::new(found), "{named:?} {path:?}");
        }
    }
}
