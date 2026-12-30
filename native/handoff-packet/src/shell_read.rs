//! Reads the text of a shell command as Bash does, for the gates that look at the programs in it.
//! The text is data: nothing here starts a program.
//!
//! The gates catch slips, they are no sandbox: `echo ... | bash`, `bash <(...)`, `find -exec`,
//! `parallel` and `ssh` are not read, and of the programs that take a command as a text only the
//! ones of `shell_texts` are: not `tar --to-command` or `tmux new-session`.
//!
//! Mir Yoke owns this file. Mir Harness holds a copy with the same bytes, which is never edited there.
use std::{
    fs,
    ops::Range,
    path::{Component, Path, PathBuf},
};

/// The longest spelling first.
const OPERATORS: &[&str] = &[
    "<<<", "&>>", "<<", ">>", "<&", ">&", ">|", "<>", "&>", "&&", "||", ";", "&", "|", "(", ")",
    "<", ">", "\n",
];
const BOUNDARIES: &[&str] = &[";", "&", "&&", "|", "||", "(", ")", "\n"];
pub const SHELLS: &[&str] = &["sh", "bash", "zsh", "dash", "ksh"];
/// How deep quoted substitutions can stand in each other. At a deeper one the reader stops.
const DEPTH: usize = 12;

/// Why `starts` did not read a text to its end. What it left out can start anything.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Stop {
    /// The texts in the text are too long together.
    Long,
    /// Quoted substitutions stand deeper in each other than `DEPTH`.
    Deep,
}

/// For a gate that refuses what `starts` finds: a text that was not read to its end counts as found.
pub fn may_start(found: Result<Option<bool>, Stop>) -> bool {
    matches!(found, Ok(Some(true)) | Err(_))
}

/// One start of a program.
pub struct Start<'a> {
    /// The program without its folder. Empty when a command only has redirections: `A=1 <x`.
    pub name: &'a str,
    /// The words behind it.
    pub args: &'a [String],
    /// How many of them are its own. The other ones are the command that it starts, or for a shell
    /// the script file with its words or the words behind the text of `-c`.
    pub own: usize,
    /// The name is a file that a shell reads.
    pub script: bool,
    /// The redirections, each with its target, at the first start of the command. `<<<` stands for
    /// a heredoc, too.
    pub redirections: &'a [(&'a str, &'a str)],
    /// The text of its heredoc, or of the one that a command before the pipe reads.
    pub stdin: Option<&'a str>,
    /// `stdin` comes through a pipe.
    pub piped: bool,
}

/// What a gate looks for.
#[derive(Clone, Copy)]
pub enum Search {
    /// `codex exec` and `codex e`
    CodexExec,
    /// `gh pr merge`
    Merge,
    /// `git commit`
    Commit,
    /// `git` that writes the history of a shared branch anew
    Rewrite,
    /// `git rebase` with `main` in its words. `rebases_topic` knows whether it is a harmless one
    Rebase,
    /// `rm` with force or recursion on a target that is not plainly inside the project
    Removal,
    /// `git commit -n`, the short form of `--no-verify`, and Git with its hooks switched off
    NoVerify,
    /// One of these programs
    Program(&'static [&'static str]),
}

impl Search {
    fn finds(self, name: &str, args: &[String]) -> bool {
        match self {
            Self::CodexExec => name == "codex" && args.iter().any(|v| v == "exec" || v == "e"),
            Self::Merge => {
                // -R may stand before and behind `pr`.
                let mut value = false;
                let mut words = args.iter().filter(|v| {
                    let skip = value || v.starts_with('-');
                    value = !value && matches!(v.as_str(), "-R" | "--repo");
                    !skip
                });
                name == "gh"
                    && ["pr", "merge"]
                        .iter()
                        .all(|v| words.next().is_some_and(|w| w == v))
            }
            Self::Commit => git(name, args).first().is_some_and(|v| v == "commit"),
            Self::Rewrite => match git(name, args) {
                [reset, hard, to, ..] if reset == "reset" && hard == "--hard" => {
                    to.starts_with("origin")
                }
                [first, ..] => ["filter-branch", "filter-repo"].contains(&first.as_str()),
                [] => false,
            },
            Self::Rebase => match git(name, args) {
                [rebase, to @ ..] if rebase == "rebase" => to
                    .iter()
                    .any(|v| v.split(['/', '~', '^', '@', '.']).any(|v| v == "main")),
                _ => false,
            },
            Self::Removal => name == "rm" && removes_outside(args),
            Self::NoVerify => match git(name, args) {
                [commit, words @ ..] if commit == "commit" && skips_hooks(words) => true,
                [config, words @ ..] if config == "config" => words
                    .windows(2)
                    .any(|pair| without_hooks(&pair[0], &pair[1])),
                words @ [verb, ..] => {
                    HOOKED.contains(&verb.as_str())
                        && options(args, words).any(|(option, value)| {
                            option == "-c"
                                && value
                                    .split_once('=')
                                    .is_some_and(|(key, value)| without_hooks(key, value))
                        })
                }
                [] => false,
            },
            Self::Program(names) => names.contains(&name),
        }
    }
}

/// Whether the words of `rm` hold force or recursion, and a target that is absolute, below a home
/// folder, a pattern, on the way up, or the whole state of Git or Mir. An exact path below a folder `tmp`
/// is a temporary file and may go.
fn removes_outside(args: &[String]) -> bool {
    let end = args.iter().position(|v| v == "--").unwrap_or(args.len());
    let flag = |v: &&String| v.len() > 1 && v.starts_with('-');
    let forced = args[..end].iter().filter(flag).any(|v| {
        ["--recursive", "--force"].contains(&v.as_str())
            || !v.starts_with("--") && v.contains(['r', 'R', 'f'])
    });
    let targets = args[..end].iter().filter(|v| !flag(v));
    let mut targets = targets.chain(args.iter().skip(end + 1));
    forced
        && targets.any(|target| {
            let target = from_here(target);
            let parts: Vec<_> = target.trim_end_matches('/').split('/').collect();
            let temporary = target.starts_with('/')
                && !target.contains(['*', '?', '[', '{', '$', '`'])
                && !parts.contains(&".")
                && parts.iter().rev().skip(1).any(|v| *v == "tmp");
            parts.contains(&"..")
                || !temporary
                    && (["/", "~", "$HOME", "${HOME", "${PWD", "*", ".*", "./"]
                        .iter()
                        .any(|start| target.starts_with(start))
                        || target == "."
                        || matches!(&parts[..], [one] if [".git", ".mir"].iter().any(|v| can_be(one, v)))
                        // `.git/*`: the commits that nobody pushed are nowhere else.
                        || matches!(&parts[..], [git, one] if can_be(git, ".git")
                            && ["HEAD", "objects", "refs"].iter().any(|v| can_be(one, v)))
                        || target.starts_with(".mir/memory.db"))
        })
}

/// The ways to write the folder of the shell in front of a word.
const HERE: [&str; 7] = [
    "$PWD",
    "${PWD}",
    "${PWD:?}",
    "$(pwd)",
    "$(pwd -P)",
    "`pwd`",
    "`pwd -P`",
];

/// The word without a `$PWD/` in front: `$PWD/build` is `build`, and `$PWD` alone is everything here.
pub fn from_here(word: &str) -> &str {
    let below = HERE
        .iter()
        .find_map(|name| word.strip_prefix(name))
        .filter(|below| below.is_empty() || below.starts_with('/'));
    match below.map(|v| v.trim_start_matches('/')) {
        Some("") => ".",
        Some(below) => below,
        None => word,
    }
}

/// Whether the shell can make `name` out of this word, which holds no `/`. A pattern takes a hidden
/// name only when it starts with the dot itself.
pub fn can_be(word: &str, name: &str) -> bool {
    if !word.contains(PATTERN) {
        return word.eq_ignore_ascii_case(name);
    }
    if name.starts_with('.') && word.starts_with(['*', '?', '[']) {
        return false;
    }
    let (word, name): (Vec<_>, Vec<_>) = (word.chars().collect(), name.chars().collect());
    let mut at = vec![false; name.len() + 1];
    at[0] = true;
    read_pattern(&word, &name, at)[name.len()]
}

const PATTERN: [char; 4] = ['*', '?', '[', '{'];

/// Every place in `name` at which the word can end when it starts at one of the places `at`.
fn read_pattern(mut word: &[char], name: &[char], mut at: Vec<bool>) -> Vec<bool> {
    let step = |at: &[bool], fits: &dyn Fn(char) -> bool| {
        let mut next = vec![false; at.len()];
        for (i, found) in name.iter().enumerate() {
            next[i + 1] = at[i] && fits(*found);
        }
        next
    };
    while let [first, rest @ ..] = word {
        word = rest;
        let end = |close: char| rest.iter().skip(1).position(|v| *v == close).map(|i| i + 1);
        match first {
            '*' => {
                let start = at.iter().position(|v| *v).unwrap_or(at.len());
                at[start..].fill(true);
            }
            '?' => at = step(&at, &|_| true),
            // What stands in the brackets does not count: any character fits.
            '[' if end(']').is_some() => {
                at = step(&at, &|_| true);
                word = &rest[end(']').unwrap_or(0) + 1..];
            }
            '{' if end('}').is_some_and(|i| rest[..i].contains(&',')) => {
                let close = end('}').unwrap_or(0);
                let mut next = vec![false; at.len()];
                for one in rest[..close].split(|v| *v == ',') {
                    let ends = read_pattern(one, name, at.clone());
                    next.iter_mut().zip(ends).for_each(|(v, end)| *v |= end);
                }
                (at, word) = (next, &rest[close + 1..]);
            }
            _ => at = step(&at, &|v| v == *first),
        }
    }
    at
}

/// Whether this word of a command in `folder` stands for `file`, whose path is resolved, or with
/// `whole` for a folder that holds it. The word can be a pattern.
pub fn reaches(folder: &Path, word: &str, file: &Path, whole: bool) -> bool {
    let start = if word.starts_with('/') {
        Path::new("/")
    } else {
        folder
    };
    let parts: Vec<_> = word.split('/').filter(|v| !["", "."].contains(v)).collect();
    // A link goes away itself, not what it points to.
    let path = start.join(parts.join("/"));
    let known = if path.is_dir() && !path.is_symlink() {
        parts.len()
    } else {
        parts.len().saturating_sub(1)
    };
    let known = parts
        .iter()
        .position(|v| v.contains(PATTERN))
        .unwrap_or(known);
    let Ok(place) = start.join(parts[..known].join("/")).canonicalize() else {
        return false;
    };
    let Ok(rest) = file.strip_prefix(place) else {
        return false;
    };
    let rest: Vec<_> = rest.iter().map(|v| v.to_str().unwrap_or("")).collect();
    let tail = &parts[known..];
    (tail.len() == rest.len() || whole && tail.len() < rest.len())
        && tail.iter().zip(rest).all(|(word, name)| can_be(word, name))
}

/// Whether the words of `git commit` hold `-n`, also in a group. The value of another option does
/// not count.
fn skips_hooks(words: &[String]) -> bool {
    let mut value = false;
    for word in words {
        if std::mem::take(&mut value) {
            continue;
        }
        if word == "--" {
            break;
        }
        let Some(group) = word.strip_prefix('-').filter(|v| !v.starts_with('-')) else {
            value = ["--message", "--file", "--author", "--date", "--template"]
                .contains(&word.as_str());
            continue;
        };
        for (i, flag) in group.char_indices() {
            match flag {
                'n' => return true,
                // The rest of the word is the value, or the next word.
                'm' | 'F' | 'C' | 'c' | 't' => {
                    value = i + 1 == group.len();
                    break;
                }
                // A value stands only in the same word.
                'u' | 'S' => break,
                _ => (),
            }
        }
    }
    false
}

/// The subcommands of `git` that ask a hook before they write or send.
const HOOKED: &[&str] = &[
    "commit",
    "push",
    "merge",
    "pull",
    "rebase",
    "am",
    "cherry-pick",
    "revert",
];

/// Whether this setting leaves Git without any hook.
fn without_hooks(key: &str, value: &str) -> bool {
    key.eq_ignore_ascii_case("core.hooksPath") && matches!(value, "" | "/dev/null")
}

/// The options of `git` before its subcommand, each with the word behind it. `words` is what `git`
/// gives for the same words.
fn options<'a>(args: &'a [String], words: &[String]) -> impl Iterator<Item = (&'a str, &'a str)> {
    args[..args.len() - words.len()]
        .windows(2)
        .map(|pair| (pair[0].as_str(), pair[1].as_str()))
}

/// The folder that a word names. The reader leaves `~` and `$HOME` as they are written.
fn named(folder: &Path, to: &str, home: Option<&Path>) -> PathBuf {
    let below = ["~", "$HOME", "${HOME}"]
        .iter()
        .find_map(|start| to.strip_prefix(start))
        .filter(|rest| rest.is_empty() || rest.starts_with('/'));
    match (below, home) {
        (Some(rest), Some(home)) => home.join(rest.trim_start_matches('/')),
        _ => folder.join(to),
    }
}
fn home() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

/// The folder of the next command after this start, if it is a `cd`. One that is not there, such as
/// another variable, changes nothing.
pub fn follows_cd(start: &Start, folder: &mut PathBuf) -> bool {
    if start.name != "cd" {
        return false;
    }
    let to = start.args.iter().find(|v| !v.starts_with('-'));
    let to = to.map(|v| named(folder, v, home().as_deref()));
    if let Some(to) = to.filter(|v| v.is_dir()) {
        *folder = to;
    }
    true
}

/// The folder in which `git` works: this one, or the one of its `-C`. `words` is what `git` gives.
pub fn git_folder(start: &Start, words: &[String], folder: &Path) -> PathBuf {
    options(start.args, words)
        .filter(|(option, _)| *option == "-C")
        .fold(folder.to_path_buf(), |folder, (_, to)| {
            named(&folder, to, home().as_deref())
        })
}

/// The folder in which Git keeps the state of the work tree that this folder lies in.
fn git_dir(folder: &Path) -> Option<PathBuf> {
    let folder = folder.canonicalize().ok()?;
    let folder = folder.ancestors().find(|v| v.join(".git").exists())?;
    let git = folder.join(".git");
    if !git.is_file() {
        return Some(git);
    }
    // A linked work tree names its folder in a file.
    let line = fs::read_to_string(&git).ok()?;
    let line = line.trim_end_matches(['\r', '\n']);
    Some(folder.join(line.strip_prefix("gitdir: ")?))
}

/// The branch that is checked out in the work tree of this folder, read without starting Git.
fn checked_out(folder: &Path) -> Option<String> {
    let head = fs::read_to_string(git_dir(folder)?.join("HEAD")).ok()?;
    Some(
        head.trim_end_matches(['\r', '\n'])
            .strip_prefix("ref: refs/heads/")?
            .to_owned(),
    )
}

/// Whether a push forces or deletes a branch that is `protected`. A push that names no branch, or
/// `HEAD`, counts as the branch that is checked out: in `root`, or in the folder of a `cd` before it
/// or of `git -C`.
pub fn forces_protected(root: &Path, command: &str, protected: impl Fn(&str) -> bool) -> bool {
    let found = starts(command, root.to_path_buf(), |start, folder| {
        if follows_cd(start, folder) {
            return false;
        }
        let words = git(start.name, start.args);
        if words.first().is_none_or(|v| v != "push") {
            return false;
        }
        let (mut force, mut delete, mut all) = (false, false, false);
        let mut names = Vec::new();
        let mut rest = words[1..].iter().map(String::as_str);
        while let Some(word) = rest.next() {
            match word {
                // It forces and deletes every branch without a further word.
                "--mirror" => return true,
                "--delete" => delete = true,
                "--all" | "--branches" => all = true,
                "--push-option" | "--repo" | "--receive-pack" | "--exec" => {
                    rest.next();
                }
                _ if word.starts_with("--force") => force = true,
                _ if word.starts_with("--") => (),
                _ => match word.strip_prefix('-') {
                    Some(flags) => {
                        // `-o` is the only short flag with a value: the rest of its word, or the
                        // next word.
                        let (flags, value) = flags.split_once('o').unwrap_or((flags, "-"));
                        force |= flags.contains('f');
                        delete |= flags.contains('d');
                        if value.is_empty() {
                            rest.next();
                        }
                    }
                    None => names.push(word),
                },
            }
        }
        force |= names.iter().any(|v| v.starts_with('+'));
        if force && all {
            return true;
        }
        let known = |v: &&str| {
            let name = v.trim_start_matches('+').rsplit(':').next();
            (force || delete || v.starts_with(':')) && name.is_some_and(&protected)
        };
        if names.iter().any(known) {
            return true;
        }
        // The first name is the remote, the ones after it are the branches.
        let mut named = names.iter().skip(1);
        let current = |v: &&str| matches!(v.trim_start_matches('+'), "HEAD" | "@");
        if !force || names.len() > 1 && !named.any(current) {
            return false;
        }
        checked_out(&git_folder(start, words, folder)).is_some_and(|v| protected(&v))
    });
    may_start(found)
}

/// The programs that only print or read, whatever their words are.
pub const READERS: [&str; 9] = [
    "echo", "printf", "true", "head", "tail", "cat", "grep", "wc", "date",
];

/// Whether a branch is one that others share: `main`, `master` or a name that begins with `release`, also
/// as a part of the name: `origin/main`, `release/1.2`.
pub fn is_shared(branch: &str) -> bool {
    let shared = |v: &str| ["main", "master"].contains(&v) || v.starts_with("release");
    branch.split('/').any(shared)
}

/// Whether a command that rebases on `main` plainly writes nothing but other branches anew, as far as the
/// words and the Git folder show it (`moves_alone`). It follows no `git switch` and guesses nothing: a word
/// or a program outside this small grammar gives `false`, and the gate refuses. A switch can fail, a
/// subshell can move HEAD, and each such case once rewrote `main`.
pub fn rebases_topic(root: &Path, command: &str) -> bool {
    let Some(calls) = Plain::read(command) else {
        return false;
    };
    if command.contains(['$', '`', '{', '(', '*', '?', '[']) {
        return false;
    }
    let mut folders = vec![root.to_path_buf()];
    calls.iter().enumerate().all(|(i, call)| {
        let words: Vec<&str> = call.words.iter().map(|v| v.text.as_str()).collect();
        if call.writes
            || call.body.is_some()
            || call.end == "&"
            || call.words.iter().any(|v| v.made)
        {
            return false;
        }
        match words[..] {
            ["cd", to] if i == 0 && call.end == "&&" && !to.starts_with(['-', '+']) => {
                // Behind a link the shell and Git can mean two folders with `..`.
                let to = root.join(to);
                folders = vec![unlinked(&to), to];
                // It asks for the right to enter, too: after a `cd` that fails the next line runs here.
                folders.iter().all(|v| v.join(".").is_dir())
            }
            ["printf", first, ..] if first.starts_with('-') => false,
            ["git", ref args @ ..] => leaves_shared(args, folders.clone()),
            [name, ..] => READERS.contains(&name),
            [] => false,
        }
    })
}

/// The path without `.` and `..`, as `cd` reads it.
fn unlinked(path: &Path) -> PathBuf {
    path.components().fold(PathBuf::new(), |mut out, part| {
        match part {
            Component::ParentDir => drop(out.pop()),
            part => out.push(part),
        }
        out
    })
}

/// A name of a branch, a commit or a remote that Git can read in one way only.
fn is_plain(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_./-".contains(c))
}

fn is_one(words: &str, word: &str) -> bool {
    words.split(' ').any(|v| v == word)
}

/// Whether this `git` moves no shared branch, and not the one that is checked out unless it is a topic.
fn leaves_shared(mut args: &[&str], mut folders: Vec<PathBuf>) -> bool {
    loop {
        match args {
            ["--no-pager", rest @ ..] => args = rest,
            ["-C", to, rest @ ..] => {
                folders.iter_mut().for_each(|v| *v = v.join(to));
                args = rest;
            }
            _ => break,
        }
    }
    let on_disk = |folder: &PathBuf| moves_alone(folder, &checked_out(folder)?);
    if !folders.iter().all(|v| on_disk(v) == Some(true)) {
        return false;
    }
    let fetches = "--all --prune -p --tags --no-tags --quiet -q --verbose -v";
    match args {
        ["branch"] | ["branch", "--show-current"] => true,
        ["status" | "rev-parse", ..] => true,
        // `--output=x` writes a file, and Git takes the beginning of the word, too.
        ["log" | "diff" | "show", rest @ ..] => !rest.iter().any(|v| v.starts_with("--ou")),
        ["fetch", rest @ ..] => rest.iter().all(|v| is_one(fetches, v) || is_plain(v)),
        ["rebase", rest @ ..] => rebased(rest).is_some_and(|branch| {
            branch.is_none_or(|name| folders.iter().all(|v| moves_alone(v, name) == Some(true)))
        }),
        _ => false,
    }
}

/// The branch that `git rebase` names behind its base, if it names one. `None` when a word is not known.
fn rebased<'a>(args: &[&'a str]) -> Option<Option<&'a str>> {
    let options = "--continue --abort --skip --quit --edit-todo --interactive -i --autostash \
        --no-autostash --autosquash --no-autosquash --rebase-merges -r --no-rebase-merges --keep-base \
        --fork-point --no-fork-point --force-rebase -f --no-ff --stat --no-stat -n --quiet -q --verbose \
        -v --no-update-refs";
    let mut names = Vec::new();
    let mut words = args.iter();
    while let Some(word) = words.next() {
        let onto = match *word {
            "--onto" => Some(*words.next()?),
            word => word.strip_prefix("--onto="),
        };
        if onto.is_none() && is_plain(word) {
            names.push(*word);
        } else if !onto.map_or(is_one(options, word), is_plain) {
            return None;
        }
    }
    (names.len() < 3).then(|| names.get(1).copied())
}

/// Whether a rebase of this branch moves no shared one with it. No, when
/// - a rebase waits here: its `--abort`, `--continue` or `--skip` goes back to the branch of that one;
/// - any branch is only another name of one, because then `main` can be the branch that is written;
/// - the settings of this account and this folder (not those of the whole machine) hold
///   `rebase.updateRefs`, which moves each branch between the base and the last commit, a file to
///   include, or a fetch into branches;
/// - Git would not take this folder for its own and go on to the one above it.
fn moves_alone(folder: &Path, branch: &str) -> Option<bool> {
    let git = git_dir(folder)?;
    let common = fs::read_to_string(git.join("commondir"));
    let common = common.map_or(git.clone(), |v| git.join(v.trim_end_matches(['\r', '\n'])));
    let whole = ["objects", "refs"].iter().all(|v| common.join(v).is_dir());
    let waits = |v: &&str| fs::symlink_metadata(git.join(v)).is_ok();
    if !whole || !is_plain(branch) || ["rebase-merge", "rebase-apply"].iter().any(waits) {
        return Some(false);
    }
    // The old places of a remote. Their lines say, too, where a fetch writes.
    let filled = |v: &&str| fs::read_dir(common.join(v)).is_ok_and(|mut v| v.next().is_some());
    let old = ["remotes", "branches"].iter().any(filled);
    let mut settings = vec![common.join("config"), git.join("config.worktree")];
    settings.extend(home().map(|v| v.join(".gitconfig")));
    settings.extend(home().map(|v| v.join(".config/git/config")));
    let sets = |file: &PathBuf| {
        let text = fs::read(file).unwrap_or_default().to_ascii_lowercase();
        let text = String::from_utf8_lossy(&text);
        ["updaterefs", "[include", ":refs/heads/"]
            .iter()
            .any(|v| text.contains(v))
            || text.lines().any(fetches_into_branches)
    };
    let shared = is_shared(&branch.to_ascii_lowercase());
    let alone = !shared && !old && !settings.iter().any(sets);
    Some(alone && !holds_another_name(&common.join("refs/heads")))
}

/// Whether this line of the settings of Git lets a fetch write elsewhere than below `refs/remotes/` and
/// `refs/tags/`: a mirror, `+refs/*:refs/*`, or `+main:main`. The line is in small letters.
fn fetches_into_branches(line: &str) -> bool {
    let line = line.trim();
    // The key can stand behind the name of its section, `[remote "x"] fetch = ...`.
    let sets = |key: &str, says: fn(&str) -> bool| {
        line.match_indices(key).any(|(at, _)| {
            let value = line[at + key.len()..].trim_start().strip_prefix('=');
            value.is_some_and(says)
        })
    };
    let outside = |value: &str| {
        let to = value.split_once(':').map(|(_, to)| to);
        let known = |v: &str| v.starts_with("refs/remotes/") || v.starts_with("refs/tags/");
        value.contains('\\') || to.is_some_and(|v| !known(v))
    };
    line == "mirror" || sets("mirror", |_| true) || sets("fetch", outside)
}

/// Whether a branch in this folder is only another name of a branch, as `git symbolic-ref` makes one.
fn holds_another_name(folder: &Path) -> bool {
    let entries = fs::read_dir(folder).into_iter().flatten().flatten();
    entries.into_iter().any(|entry| match entry.file_type() {
        Ok(kind) if kind.is_dir() => holds_another_name(&entry.path()),
        Ok(kind) if kind.is_file() => {
            !fs::read(entry.path()).is_ok_and(|v| !v.starts_with(b"ref:"))
        }
        _ => true,
    })
}

/// Whether a forced `git clean` with `-x` or `-X`, which also deletes what Git ignores, takes something
/// that the gate protects. `takes` sees the places that it cleans and the exclusions that keep a file;
/// with `-X` there are none, because an exclusion then names one more file to delete.
pub fn cleans(folder: &Path, command: &str, takes: impl Fn(&[PathBuf], &[&str]) -> bool) -> bool {
    let found = starts(command, folder.to_path_buf(), |start, folder| {
        if follows_cd(start, folder) {
            return false;
        }
        let words = git(start.name, start.args);
        if words.first().is_none_or(|v| v != "clean") {
            return false;
        }
        let (mut force, mut dry, mut ignored, mut only) = (false, false, false, false);
        let mut kept = Vec::new();
        let mut targets = Vec::new();
        let mut rest = words[1..].iter().map(String::as_str);
        while let Some(word) = rest.next() {
            match word {
                "--" => targets.extend(rest.by_ref()),
                "--force" => force = true,
                "--dry-run" => dry = true,
                "--exclude" => kept.extend(rest.next()),
                _ if word.starts_with("--") => kept.extend(word.strip_prefix("--exclude=")),
                _ => match word.strip_prefix('-') {
                    Some(flags) => {
                        // The value of `-e` is the rest of its word, or the next word.
                        let (flags, value) = match flags.split_once('e') {
                            Some((flags, "")) => (flags, rest.next()),
                            Some((flags, value)) => (flags, Some(value)),
                            None => (flags, None),
                        };
                        force |= flags.contains('f');
                        dry |= flags.contains('n');
                        ignored |= flags.contains(['x', 'X']);
                        only |= flags.contains('X');
                        kept.extend(value);
                    }
                    None => targets.push(word),
                },
            }
        }
        if !force || dry || !ignored {
            return false;
        }
        if only {
            kept.clear();
        }
        if targets.is_empty() {
            targets.push(".");
        }
        let folder = git_folder(start, words, folder);
        let targets: Vec<_> = targets.iter().map(|v| folder.join(v)).collect();
        takes(&targets, &kept)
    });
    may_start(found)
}

/// Whether a `git clean` takes an `.env` away: the values in it are nowhere else.
pub fn cleans_env(folder: &Path, command: &str) -> bool {
    cleans(folder, command, |targets, kept| {
        let mut left = 20_000;
        targets
            .iter()
            .any(|v| holds_env(v, &mut Vec::new(), kept, &mut left))
    })
}

/// Folders that a program makes anew. An `.env` in them is its copy.
const MADE: &[&str] = &[
    ".dart_tool",
    ".next",
    ".venv",
    "build",
    "dist",
    "node_modules",
    "target",
    "venv",
];

/// Whether an `.env`, or an `.env.local` that by custom no commit holds, lies here and no exclusion
/// keeps it. `below` is the way from the place that is cleaned. The search ends after `left` entries.
fn holds_env(path: &Path, below: &mut Vec<String>, kept: &[&str], left: &mut usize) -> bool {
    let name = path.file_name().and_then(|v| v.to_str()).unwrap_or("");
    let Ok(entry) = fs::symlink_metadata(path) else {
        return false;
    };
    if !entry.is_dir() {
        let env = name == ".env" || name.starts_with(".env.") && name.ends_with(".local");
        return env && !kept.iter().any(|v| excludes(v, below, name));
    }
    // Git leaves a repository in this one alone.
    let nested = !below.is_empty() && path.join(".git").exists();
    if nested || below.len() > 6 || [".git"].iter().chain(MADE).any(|v| *v == name) {
        return false;
    }
    let Ok(entries) = fs::read_dir(path) else {
        return false;
    };
    for entry in entries.flatten() {
        if *left == 0 {
            return false;
        }
        *left -= 1;
        below.push(entry.file_name().to_string_lossy().into_owned());
        let found = holds_env(&entry.path(), below, kept, left);
        below.pop();
        if found {
            return true;
        }
    }
    false
}

/// Whether this exclusion of `git clean` keeps the file `name`, which lies at `below`.
fn excludes(pattern: &str, below: &[String], name: &str) -> bool {
    let anywhere = pattern.strip_prefix("**/").unwrap_or(pattern);
    let anywhere = anywhere.trim_end_matches('/');
    if anywhere.contains('/') {
        let parts: Vec<_> = anywhere.trim_start_matches('/').split('/').collect();
        return parts.len() <= below.len() && parts.iter().zip(below).all(|(v, w)| can_be(v, w));
    }
    can_be(anywhere, name) || below.iter().any(|v| can_be(anywhere, v))
}

/// The words of `git` from its subcommand on, without the options that stand before it.
pub fn git<'a>(name: &str, args: &'a [String]) -> &'a [String] {
    if name != "git" {
        return &[];
    }
    let mut i = 0;
    while let Some(option) = args.get(i).filter(|v| v.starts_with('-')) {
        // These take the next word as their value.
        let value = [
            "-C",
            "-c",
            "--git-dir",
            "--work-tree",
            "--namespace",
            "--super-prefix",
            "--config-env",
            "--attr-source",
        ];
        i += 1 + usize::from(value.contains(&option.as_str()));
    }
    args.get(i..).unwrap_or(&[])
}

/// Whether the command starts the program: `starts` for one search.
pub fn runs(command: &str, search: Search) -> Result<Option<bool>, Stop> {
    starts(command, (), |start, ()| {
        search.finds(start.name, start.args)
    })
}

/// The text without a pipe into `python -m json.tool`, which only formats what it reads.
pub fn without_json_tool(text: &str) -> String {
    text.replace("python3 -m json.tool", "_")
        .replace("python -m json.tool", "_")
}

/// Shows `see` every start of a program, until it answers `true`: also in a substitution, in a text
/// that a shell, `eval` or `trap` runs, and behind a program that starts another one. `None` when a
/// quote is not closed, and an error when it stopped before the end and `see` answered no `true` so far.
///
/// The starts come in the order in which Bash runs them. `state` is what the gate knows of the
/// shell; a shell in the command works on a copy of it.
pub fn starts<S: Clone>(
    command: &str,
    state: S,
    see: impl FnMut(&Start, &mut S) -> bool,
) -> Result<Option<bool>, Stop> {
    let left = command.len().saturating_mul(4).saturating_add(1 << 16);
    let mut reader = Reader {
        see,
        state,
        left,
        stop: None,
    };
    let found = reader.text(command).ok();
    match reader.stop {
        Some(stop) if found != Some(true) => Err(stop),
        _ => Ok(found),
    }
}

/// The command without the words that it only carries: a text for `echo`, a pattern for `grep`, a
/// message for `git commit`, a heredoc for `cat`. Each becomes `_`. For the gates that look for words
/// in the raw text: such a word starts nothing.
///
/// `None` when the raw text has to be read. That is the answer for every command outside a small
/// grammar that Bash and zsh read alike (`Plain`), for every program beside the few of `Call::carried`,
/// and when a command writes a file in the same text that starts `git` or `mir`: both can run a file.
/// To widen the grammar, first run the new form in both shells.
pub fn without_carried(command: &str) -> Option<String> {
    let calls = Plain::read(command)?;
    let mut places = Vec::new();
    let mut writes = false;
    let mut runs_files = false;
    for call in &calls {
        let carried = call.carried()?;
        writes |= call.writes || carried.writes;
        runs_files |= carried.runs_files;
        places.extend(carried.words.iter().map(|i| call.words[*i].at.clone()));
        places.extend(call.body.clone().filter(|_| carried.reads));
    }
    // A hook or a setting of Git starts with the next command. A pattern can stand for its path. The
    // file can also be a program that the text starts: `cat > bin/rg`.
    let programs: Vec<String> = calls
        .iter()
        .filter_map(|v| v.words.first().map(Word::file))
        .collect();
    let of_git = |word: &Word| {
        let text = word.text.to_lowercase();
        word.made || text.contains(".git") || text.contains("/git/")
    };
    let mut words = calls
        .iter()
        .flat_map(|v| v.words.iter().skip(1).chain(&v.targets));
    if writes && (runs_files || words.any(|v| of_git(v) || programs.contains(&v.file()))) {
        return None;
    }
    places.sort_by_key(|at| at.start);
    let chars: Vec<char> = command.chars().collect();
    let mut out = String::new();
    let mut from = 0;
    for at in places {
        out.extend(chars.get(from..at.start)?);
        out.push('_');
        from = at.end;
    }
    out.extend(chars.get(from..)?);
    Some(out)
}

struct Word {
    text: String,
    /// Its place in the characters of the command, with its quotes.
    at: Range<usize>,
    /// The shell makes one or more paths of it: `docs/*.md`, `~/notes`.
    made: bool,
}

impl Word {
    /// The last part of its path.
    fn file(&self) -> String {
        self.text.rsplit('/').next().unwrap_or("").to_lowercase()
    }
}

/// One program with its words, redirections and input.
#[derive(Default)]
struct Call {
    words: Vec<Word>,
    targets: Vec<Word>,
    /// The heredoc with the line that ends it.
    body: Option<Range<usize>>,
    /// Behind a pipe, or with a redirected input.
    input: bool,
    writes: bool,
    /// The operator behind it.
    end: &'static str,
}

/// What a program does with its words.
#[derive(Default)]
struct Carried {
    words: Vec<usize>,
    /// Its input is only a text.
    reads: bool,
    writes: bool,
    /// It can start a file of the project: a hook, a setting of Git, the code of `mir`.
    runs_files: bool,
}

struct Heredoc {
    /// The number of its call.
    call: usize,
    label: String,
    /// The shell expands the text, because no quote stands around the label.
    expands: bool,
    /// `<<-` drops the tabs before a line.
    tabs: bool,
}

/// Reads the grammar: words of `A-Za-z0-9_./:@%+=,-` with `*`, `?` and a leading `~/`, text in single
/// quotes, text in double quotes with nothing but `$HOME`, `$PWD` or `$TMPDIR` in it, `; & && | ||`, a redirection, one
/// heredoc for each line, a line of plain words behind `#`, and `"$(cat <<'EOF' ... )"` as one text.
struct Plain {
    chars: Vec<char>,
    i: usize,
    calls: Vec<Call>,
    word: Option<Word>,
    /// The operator that waits for its file.
    target: Option<&'static str>,
}

impl Plain {
    fn read(command: &str) -> Option<Vec<Call>> {
        let mut plain = Plain {
            chars: command.chars().collect(),
            i: 0,
            calls: vec![Call::default()],
            word: None,
            target: None,
        };
        let other = |c: &char| c.is_control() && !['\n', '\t'].contains(c);
        if plain.chars.iter().any(other) {
            return None;
        }
        let mut heredoc: Option<Heredoc> = None;
        while let Some(&c) = plain.chars.get(plain.i) {
            match c {
                ' ' | '\t' => {
                    plain.end_word()?;
                    plain.i += 1;
                }
                '\n' => {
                    plain.boundary("\n")?;
                    plain.i += 1;
                    if let Some(heredoc) = heredoc.take() {
                        let body = plain.body(&heredoc)?;
                        plain.calls.get_mut(heredoc.call)?.body = Some(body);
                    }
                }
                ';' | '&' | '|' | '<' | '>' => {
                    let rest: String = plain.chars[plain.i..].iter().take(3).collect();
                    let operators = [
                        "&>>", "<<-", "&>", "&&", "||", "<<", ">>", ">&", "&", ";", "|", "<", ">",
                    ];
                    let operator = operators.into_iter().find(|v| rest.starts_with(v))?;
                    let next = plain.chars.get(plain.i + operator.len());
                    if next.is_some_and(|c| "|&;<>!".contains(*c)) {
                        return None;
                    }
                    if ["&&", "||", "&", ";", "|"].contains(&operator) {
                        plain.boundary(operator)?;
                        plain.i += operator.len();
                        continue;
                    }
                    plain.descriptor()?;
                    plain.end_word()?;
                    plain.i += operator.len();
                    if plain.target.is_some() {
                        return None;
                    }
                    if operator.starts_with("<<") {
                        let call = plain.calls.len() - 1;
                        let last = plain.calls.last_mut()?;
                        if heredoc.is_some() || last.words.is_empty() {
                            return None;
                        }
                        last.input = true;
                        let (label, expands) = plain.label()?;
                        let tabs = operator == "<<-";
                        heredoc = Some(Heredoc {
                            call,
                            label,
                            expands,
                            tabs,
                        });
                    } else {
                        plain.target = Some(operator);
                    }
                }
                '\'' | '"' => {
                    let start = plain.i;
                    match c {
                        '"' => plain.double()?,
                        _ => plain.single()?,
                    }
                    if heredoc.is_some() && plain.chars[start..plain.i].contains(&'\n') {
                        return None;
                    }
                }
                '#' => plain.comment()?,
                '~' if plain.word.is_none() && plain.chars.get(plain.i + 1) == Some(&'/') => {
                    plain.path(c)?;
                }
                '*' | '?' => plain.path(c)?,
                // zsh reads `=x` as the path of a program.
                '=' if plain.word.is_none() => return None,
                _ if c.is_ascii_alphanumeric() || "_./:@%+=,-".contains(c) => {
                    plain.push(c);
                    plain.i += 1;
                }
                _ => return None,
            }
        }
        plain.boundary("\n")?;
        if heredoc.is_some() {
            return None;
        }
        plain.calls.pop();
        Some(plain.calls)
    }

    /// Adds to the word at this place. The caller moves on.
    fn push(&mut self, c: char) {
        let i = self.i;
        let word = self.word.get_or_insert_with(|| Word {
            text: String::new(),
            at: i..i,
            made: false,
        });
        word.text.push(c);
    }

    /// A character that makes paths of its word.
    fn path(&mut self, c: char) -> Option<()> {
        if self.target.is_some() {
            return None;
        }
        self.push(c);
        self.word.as_mut()?.made = true;
        self.i += 1;
        Some(())
    }

    /// Only a line that would run nothing as a command either, because an interactive zsh reads it.
    fn comment(&mut self) -> Option<()> {
        let call = self.calls.last()?;
        let begins = self.word.is_none() && self.target.is_none();
        if !begins || call.input || !call.words.is_empty() || !call.targets.is_empty() {
            return None;
        }
        self.i += 1;
        while let Some(c) = self.chars.get(self.i).filter(|c| **c != '\n') {
            if !c.is_alphanumeric() && !" #,.:_/-".contains(*c) {
                return None;
            }
            self.i += 1;
        }
        Some(())
    }

    /// The rest of `"$(cat <<'EOF'` with its text, up to the last quote: the form in which Claude Code
    /// gives a message to `git commit -m`. Bash 3.2 looks for the `)` in the text, too, and counts
    /// quotes and brackets there. So the text has no quote, and its brackets are paired in each line.
    fn message(&mut self) -> Option<()> {
        let begin: Vec<char> = "$(cat <<'".chars().collect();
        if !self.chars.get(self.i..)?.starts_with(&begin) {
            return None;
        }
        self.i += begin.len() - 1;
        let (label, expands) = self.label()?;
        if self.chars.get(self.i) != Some(&'\n') {
            return None;
        }
        self.i += 1;
        let at = self.body(&Heredoc {
            call: 0,
            label,
            expands,
            tabs: false,
        })?;
        let text: String = self.chars.get(at)?.iter().collect();
        for line in text.lines() {
            let mut depth = 0_i32;
            for c in line.chars() {
                depth += i32::from(c == '(') - i32::from(c == ')');
                if depth < 0 {
                    return None;
                }
            }
            let hidden = line.contains('#') && line.contains('(');
            if depth != 0 || hidden || line.contains(['\'', '"', '\\', '`', '$']) {
                return None;
            }
        }
        if !self.chars.get(self.i..)?.starts_with(&['\n', ')', '"']) {
            return None;
        }
        self.i += 3;
        self.word.as_mut()?.text.push_str(&text);
        Some(())
    }

    fn end_word(&mut self) -> Option<()> {
        let Some(mut word) = self.word.take() else {
            return Some(());
        };
        word.at.end = self.i;
        let call = self.calls.last_mut()?;
        match self.target.take() {
            None => call.words.push(word),
            Some(operator) => {
                let copy = operator == ">&" && word.text.bytes().all(|b| b.is_ascii_digit());
                call.input |= operator == "<";
                call.writes |= operator != "<" && !copy && word.text != "/dev/null";
                call.targets.push(word);
            }
        }
        Some(())
    }

    /// The end of a call. A line may end behind `|` and `&&`.
    fn boundary(&mut self, operator: &'static str) -> Option<()> {
        self.end_word()?;
        let call = self.calls.last_mut()?;
        let empty = call.words.is_empty() && call.targets.is_empty();
        if self.target.is_some() || (empty && operator != "\n") {
            return None;
        }
        if !empty {
            call.end = operator;
            self.calls.push(Call {
                input: operator == "|",
                ..Call::default()
            });
        }
        Some(())
    }

    /// `2` of `2>&1`. zsh takes one digit only.
    fn descriptor(&mut self) -> Option<()> {
        let digits = |word: &Word| {
            let text = &self.chars[word.at.start..self.i];
            text.iter().all(char::is_ascii_digit).then_some(text.len())
        };
        match self.word.as_ref().and_then(digits) {
            Some(1) => self.word = None,
            Some(_) => return None,
            None => {}
        }
        Some(())
    }

    fn single(&mut self) -> Option<()> {
        self.open();
        self.i += 1;
        loop {
            match *self.chars.get(self.i)? {
                '\'' => break,
                c => self.push(c),
            }
            self.i += 1;
        }
        self.i += 1;
        Some(())
    }

    fn double(&mut self) -> Option<()> {
        self.open();
        self.i += 1;
        if self.chars.get(self.i..)?.starts_with(&['$', '(']) {
            return self.message();
        }
        loop {
            let next = self.chars.get(self.i + 1).copied();
            match *self.chars.get(self.i)? {
                '"' => break,
                '`' => return None,
                '\\' if next == Some('\n') => return None,
                '\\' if next.is_some_and(|c| "\"\\$`".contains(c)) => {
                    self.i += 1;
                    self.push(next?);
                }
                '$' => {
                    // Not `$_`, which is the last word of the call before, and not a name that can be
                    // empty: `"$x--option"`.
                    let rest = &self.chars[self.i + 1..];
                    let name = |c: &&char| !"/\" ".contains(**c);
                    let name: String = rest.iter().take_while(name).collect();
                    if !["", "HOME", "PWD", "TMPDIR"].contains(&name.as_str()) {
                        return None;
                    }
                    self.push('$');
                }
                c => self.push(c),
            }
            self.i += 1;
        }
        self.i += 1;
        Some(())
    }

    /// An empty quote is a word, too.
    fn open(&mut self) {
        let i = self.i;
        self.word.get_or_insert_with(|| Word {
            text: String::new(),
            at: i..i,
            made: false,
        });
    }

    /// The label of a heredoc, and whether the shell expands its text.
    fn label(&mut self) -> Option<(String, bool)> {
        while matches!(self.chars.get(self.i)?, ' ' | '\t') {
            self.i += 1;
        }
        let quote = self
            .chars
            .get(self.i)
            .filter(|c| "'\"".contains(**c))
            .copied();
        self.i += usize::from(quote.is_some());
        let name = |c: &&char| c.is_ascii_alphanumeric() || **c == '_';
        let label: String = self.chars.get(self.i..)?.iter().take_while(name).collect();
        self.i += label.len();
        if quote.is_some() {
            quote.filter(|c| self.chars.get(self.i) == Some(c))?;
            self.i += 1;
        }
        let ends = " \t\n;&|<>".contains(*self.chars.get(self.i)?);
        (ends && !label.is_empty()).then_some((label, quote.is_none()))
    }

    /// The text of a heredoc up to its last line, without the line break behind it.
    fn body(&mut self, heredoc: &Heredoc) -> Option<Range<usize>> {
        let start = self.i;
        loop {
            let rest = self.chars.get(self.i..).filter(|v| !v.is_empty())?;
            let line: String = rest.iter().take_while(|c| **c != '\n').collect();
            self.i += line.chars().count();
            let text = line.trim_start_matches(|c| heredoc.tabs && c == '\t');
            if text == heredoc.label {
                return Some(start..self.i);
            }
            if heredoc.expands && line.contains(['$', '`', '\\']) {
                return None;
            }
            self.i += 1;
        }
    }
}

impl Call {
    /// `None` for a program that is not known to start nothing.
    fn carried(&self) -> Option<Carried> {
        let words: Vec<&str> = self.words.iter().map(|v| v.text.as_str()).collect();
        let start = match words[..] {
            ["uv", "run", "--no-sync", ..] => 3,
            ["uv", "run", ..] => 2,
            _ => 0,
        };
        let (name, args) = words.get(start..)?.split_first()?;
        let name = ["/usr/bin/", "/bin/"]
            .iter()
            .find_map(|folder| name.strip_prefix(folder))
            .unwrap_or(name);
        let mir = name == "mir" || name == ".mir/bin/mir" || name.ends_with("/.mir/bin/mir");
        if start > 0 && !mir {
            return None;
        }
        // Behind a pattern without a beginning a file can be an option: `-x`.
        for word in self.words.iter().filter(|v| v.made) {
            let begins = !word.text.starts_with(['*', '?']);
            match name {
                "grep" | "egrep" | "fgrep" | "ls" | "cat" | "head" | "tail" | "wc" => {}
                "rg" | "sed" | "cd" | "git" if begins => {}
                _ => return None,
            }
        }
        let names = |v: &&&str| (!v.starts_with('-') || **v == "-") && **v != "/dev/null";
        let mut out = Carried::default();
        match name {
            _ if mir => {
                let from = match args {
                    ["problem", ..] => 1,
                    ["context", "pull", ..] | ["memory", "query", ..] => 2,
                    _ => return None,
                };
                if self.input {
                    return None;
                }
                out.runs_files = true;
                out.words = (from..args.len())
                    .filter(|i| !args[*i].starts_with('-'))
                    .collect();
            }
            "echo" => out.words = (0..args.len()).collect(),
            "printf" => {
                // zsh reads a number as arithmetic and runs the index in `x[$(y)]`; `-v x` has one, too.
                let code = |v: &&str| ["$(", "${", "`"].iter().any(|code| v.contains(code));
                if args.first()?.starts_with(['-', '$']) || args.iter().any(code) {
                    return None;
                }
                out.words = (0..args.len()).collect();
            }
            "cat" => out.reads = true,
            "tee" => {
                out.reads = true;
                out.writes = args.iter().any(|v| names(&v));
            }
            "cd" | "ls" | "pwd" | "date" | "head" | "tail" | "wc" | "cut" | "tr" | "nl" => {}
            "uniq" => out.writes = args.iter().filter(names).count() > 1,
            // `--compress-program=x`
            "sort" if args.iter().any(|v| v.starts_with("--c")) => return None,
            "sort" => out.writes = args.iter().any(|v| v.starts_with('-') && v.contains('o')),
            "grep" | "egrep" | "fgrep" | "rg" => out.words = patterns(args)?,
            // A script can start a program or write a file; these two forms only print lines.
            "sed" => match args {
                ["-n", script, files @ ..] if !files.iter().any(|v| v.starts_with('-')) => {
                    let lines = script.strip_suffix('p')?;
                    let text = lines.strip_prefix('/').and_then(|v| v.strip_suffix('/'));
                    let prints = match text {
                        Some(text) => !text.contains(['/', '\\', '$', '\n']),
                        None => lines
                            .bytes()
                            .all(|b| b.is_ascii_digit() || b",$".contains(&b)),
                    };
                    if !prints {
                        return None;
                    }
                    out.words = vec![1];
                }
                _ => return None,
            },
            "git" => {
                let (words, reads) = git_texts(args)?;
                // An editor that Git starts takes its commands from the input.
                if self.input && !reads {
                    return None;
                }
                out = Carried {
                    words,
                    reads,
                    runs_files: true,
                    ..out
                };
            }
            _ => return None,
        }
        out.words.iter_mut().for_each(|i| *i += start + 1);
        Some(out)
    }
}

/// The patterns of `grep`. `None` when an option starts a program.
fn patterns(args: &[&str]) -> Option<Vec<usize>> {
    // `rg --pre x`, `rg --hostname-bin x`
    let starts = |v: &&str| {
        *v != "--pretty"
            && ["--pre", "--host"]
                .iter()
                .any(|option| v.starts_with(option))
    };
    if args.iter().any(starts) {
        return None;
    }
    let mut found = Vec::new();
    let mut first = None;
    let mut named = false;
    let mut i = 0;
    while let Some(arg) = args.get(i) {
        let flags = arg.strip_prefix('-').filter(|v| !v.starts_with('-'));
        if *arg == "--" {
            first = first.or(Some(i + 1));
            break;
        }
        if arg.starts_with("--regexp=") {
            named = true;
            found.push(i);
        } else if *arg == "--regexp" || flags.is_some_and(|v| v.ends_with('e')) {
            named = true;
            i += 1;
            found.push(i);
        } else if ["-A", "-B", "-C", "-m", "-g", "-t", "-f"].contains(arg) {
            named |= *arg == "-f";
            i += 1;
        } else if !arg.starts_with('-') {
            first = first.or(Some(i));
        }
        i += 1;
    }
    found.extend(first.filter(|_| !named));
    found.retain(|i| *i < args.len());
    Some(found)
}

/// The messages and patterns of `git`, and whether it reads its message from the input. `None` for a
/// subcommand or an option that can start a program or write a file.
fn git_texts(args: &[&str]) -> Option<(Vec<usize>, bool)> {
    let mut at = 0;
    while let Some(option) = args.get(at).filter(|v| v.starts_with('-')) {
        at += match *option {
            "-C" => 2,
            "--no-pager" => 1,
            _ => return None,
        };
    }
    let (sub, args) = args.get(at..)?.split_first()?;
    // `--output=x`; Git takes a shorter name, too.
    if args.iter().any(|v| v.starts_with("--ou")) {
        return None;
    }
    let mut found = Vec::new();
    // With each other option Git can read the input as something else: `-p`, `-e -F msg`.
    let plain = |v: &&&str| {
        let options = [
            "--",
            "-q",
            "-a",
            "-s",
            "--amend",
            "--allow-empty",
            "--no-edit",
        ];
        !v.starts_with('-') || options.contains(*v)
    };
    let reads = ["commit", "tag"].contains(sub)
        && args.windows(2).filter(|v| *v == ["-F", "-"]).count() == 1
        && args.iter().filter(|v| !plain(v)).count() == 2;
    match *sub {
        "add" | "status" | "diff" | "rev-parse" | "ls-files" => {}
        "grep" => {
            // `-Ox`, `-nOx`, `--open-files-in-pager=x`
            let opens = |v: &&str| {
                v.starts_with("--op")
                    || v.strip_prefix('-')
                        .is_some_and(|v| !v.starts_with('-') && v.contains('O'))
            };
            if args.iter().any(opens) {
                return None;
            }
            found = patterns(args)?;
        }
        "log" | "show" | "commit" | "tag" => {
            let writes = ["commit", "tag"].contains(sub);
            let mut i = 0;
            while let Some(arg) = args.get(i) {
                let flags = arg.strip_prefix('-').filter(|v| !v.starts_with('-'));
                let next = if writes {
                    *arg == "--message" || flags.is_some_and(|v| v.ends_with('m'))
                } else {
                    ["--grep", "-S", "-G"].contains(arg)
                };
                // A word that looks like an option stays: it can be one after all.
                if next {
                    i += 1;
                    found.extend(args.get(i).filter(|v| !v.starts_with('-')).map(|_| i));
                } else if arg.starts_with(if writes { "--message=" } else { "--grep=" })
                    || !writes && (arg.starts_with("-S") || arg.starts_with("-G"))
                {
                    found.push(i);
                }
                i += 1;
            }
        }
        _ => return None,
    }
    found.iter_mut().for_each(|i| *i += at + 1);
    Some((found, reads))
}

struct Reader<S, F> {
    see: F,
    state: S,
    /// How many bytes of texts in texts may still be read. An ordinary command needs a small part;
    /// the limit keeps a built one from taking minutes or the whole stack.
    left: usize,
    stop: Option<Stop>,
}

impl<S: Clone, F: FnMut(&Start, &mut S) -> bool> Reader<S, F> {
    fn text(&mut self, command: &str) -> Result<bool, ()> {
        let mut read = read(command);
        self.stop = self.stop.or(read.closed.stop());
        // The text of a heredoc comes last in its line, but it belongs to its command.
        read.inner.sort_by_key(|(at, _)| *at);
        let mut inner = read.inner.into_iter().peekable();
        let mut complete = read.complete;
        let mut piped = None;
        let mut words = Vec::new();
        // What `( ... )` changes ends with it.
        let mut outside = Vec::new();
        for (i, token) in read.tokens.into_iter().enumerate() {
            if !token.operator || !BOUNDARIES.contains(&token.text.as_str()) {
                words.push(token);
                continue;
            }
            while let Some((_, text)) = inner.next_if(|(at, _)| *at < i) {
                match self.inner(text) {
                    Ok(true) => return Ok(true),
                    Ok(false) => {}
                    Err(()) => complete = false,
                }
            }
            let stdin = input(&words, piped.take());
            if self.command(&words, stdin.as_deref()) {
                return Ok(true);
            }
            piped = stdin.filter(|v| words.is_empty() || token.text == "|" && self.has_room(v));
            words.clear();
            if token.text == "(" {
                outside.push(self.state.clone());
            } else if token.text == ")"
                && let Some(state) = outside.pop()
            {
                self.state = state;
            }
        }
        // Bash does not run the last command of a text that does not end.
        for (_, text) in inner {
            if self.inner(text) == Ok(true) {
                return Ok(true);
            }
        }
        if complete { Ok(false) } else { Err(()) }
    }

    fn inner(&mut self, text: Inner) -> Result<bool, ()> {
        let state = self.state.clone();
        let found = match text {
            Inner::Commands(text) if self.has_room(&text) => self.text(&text),
            Inner::Data(text) if self.has_room(&text) => {
                let mut read = Ok(false);
                let (texts, closed) = substitutions(&text);
                self.stop = self.stop.or(closed.stop());
                for text in texts {
                    match self.inner(text) {
                        Ok(false) => {}
                        Ok(true) => return Ok(true),
                        Err(()) => read = Err(()),
                    }
                }
                read
            }
            _ => Ok(false),
        };
        self.state = state;
        found
    }

    fn has_room(&mut self, text: &str) -> bool {
        let left = self.left.checked_sub(text.len());
        self.left = left.unwrap_or(0);
        if left.is_none() {
            self.stop = Some(Stop::Long);
        }
        left.is_some()
    }

    /// A text that a command runs. One that Bash cannot read runs nothing.
    fn runs(&mut self, code: &str) -> bool {
        self.has_room(code) && self.text(code) == Ok(true)
    }

    fn runs_apart(&mut self, code: &str) -> bool {
        let state = self.state.clone();
        let found = self.runs(code);
        self.state = state;
        found
    }

    fn command(&mut self, words: &[Token], stdin: Option<&str>) -> bool {
        let mut clean = Vec::new();
        let mut redirections = Vec::new();
        let mut i = 0;
        while let Some(token) = words.get(i) {
            i += 1;
            if token.operator {
                // Every operator that is no boundary is a redirection, and one word belongs to it.
                redirections.extend(words.get(i).map(|v| (token.text.as_str(), v.text.as_str())));
                i += 1;
            } else {
                clean.push(token.text.clone());
            }
        }
        let piped = redirections.iter().all(|(operator, _)| *operator != "<<<");
        let mut redirections = redirections.as_slice();
        let mut start = |name, args, own, script| Start {
            name,
            args,
            own,
            script,
            redirections: std::mem::take(&mut redirections),
            stdin,
            piped,
        };
        let mut clean = clean.as_slice();
        let (name, args) = loop {
            let Some((first, args)) = clean.split_first() else {
                let start = start("", &[], 0, false);
                return !start.redirections.is_empty() && (self.see)(&start, &mut self.state);
            };
            // `A=1`, `A+=1` and `A[0]=1`. zsh takes any letter in a name.
            if first.split_once('=').is_some_and(|(name, _)| {
                let name = name.strip_suffix('+').unwrap_or(name);
                let index = name.strip_suffix(']').and_then(|v| v.split_once('['));
                let name = index.map_or(name, |(name, _)| name);
                name.starts_with(|c: char| c.is_alphabetic() || c == '_')
                    && name.chars().all(|c| c.is_alphanumeric() || c == '_')
            }) {
                clean = args;
                continue;
            }
            let name = basename(first);
            let next = place_of_next(name, args);
            let own = next.unwrap_or_else(|| {
                if SHELLS.contains(&name) {
                    shell_code(args).1
                } else {
                    args.len()
                }
            });
            if (self.see)(&start(name, args, own, false), &mut self.state) {
                return true;
            }
            let texts = shell_texts(name, args);
            if texts.iter().any(|text| self.runs_apart(text)) {
                return true;
            }
            // Behind the text of `env -S` its words go on.
            if !texts.is_empty() && name != "env" {
                return false;
            }
            if next.is_none() {
                break (name, args);
            }
            clean = &args[own..];
        };
        let mut words = args
            .iter()
            .map(String::as_str)
            .skip_while(|v| v.starts_with('-'));
        if name == "trap" {
            // Its further words are signals.
            return words.next().is_some_and(|code| self.runs_apart(code));
        }
        if name == "eval" {
            return self.runs(&words.collect::<Vec<_>>().join(" "));
        }
        if !SHELLS.contains(&name) {
            return false;
        }
        match shell_code(args) {
            (Code::Text(code), _) => self.runs_apart(code),
            // With a script file the input is data.
            (Code::File(file), at) => {
                let args = &args[at + 1..];
                (self.see)(
                    &start(basename(file), args, args.len(), true),
                    &mut self.state,
                )
            }
            (Code::Input, _) => stdin.is_some_and(|code| self.runs_apart(code)),
        }
    }
}

fn basename(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or("")
}

/// The text a command reads: its heredoc, or the one that the command before the pipe reads.
fn input(words: &[Token], piped: Option<String>) -> Option<String> {
    let own = words.iter().rposition(|v| v.operator && v.text == "<<<");
    own.and_then(|i| words.get(i + 1))
        .map(|v| v.text.clone())
        .or(piped)
}

/// Where the command begins that a program starts, in the words behind it.
fn place_of_next(name: &str, args: &[String]) -> Option<usize> {
    let (name, mut i) = match args.first() {
        Some(run) if run == "run" && ["uv", "poetry"].contains(&name) => ("uv run", 1),
        _ => (name, 0),
    };
    let (options, operands) = if name == "perl" {
        // `perl -e 'alarm shift; exec @ARGV' 5 x`, the `timeout` of a Mac.
        let code = args.get(1)?;
        if !code.contains("alarm") || !code.contains("exec") {
            return None;
        }
        (&["-e"] as &[&str], usize::from(code.contains("shift")))
    } else if name == "runuser" {
        // Without `-u` it starts a shell, as `su` does.
        let values: &[&str] = &["-G", "-g", "--group", "-s", "--shell", "-w"];
        if option_values(args, &["-u", "--user"], values, 0).is_empty() {
            return None;
        }
        (
            &["-u", "--user", "-G", "-g", "--group", "-s", "--shell", "-w"] as &[&str],
            0,
        )
    } else {
        wrapper(name)?
    };
    while let Some(option) = args.get(i).filter(|v| v.starts_with('-')) {
        if name == "command" && matches!(option.as_str(), "-v" | "-V") {
            return Some(args.len());
        }
        i += 1 + usize::from(wants_next(option, options));
    }
    i = (i + operands).min(args.len());
    // `flock x -c 'a; b'`: the name of a program has no dash in front.
    let option = args.get(i).is_some_and(|v| v.starts_with('-'));
    Some(if option { args.len() } else { i })
}

/// Whether the value of this option is the next word: `-n 1`, and `-0n 1` but not `-0n1`.
fn wants_next(option: &str, options: &[&str]) -> bool {
    if options.contains(&option) || option.starts_with("--") {
        return options.contains(&option);
    }
    let mut flags = option.chars().skip(1);
    let takes = |flag: char| options.contains(&format!("-{flag}").as_str());
    flags.any(takes) && flags.next().is_none()
}

/// The words that stand before a program: the options of each that take a value, and how many
/// words of its own follow the options.
fn wrapper(name: &str) -> Option<(&'static [&'static str], usize)> {
    Some(match name {
        "then" | "do" | "else" | "elif" | "if" | "while" | "until" | "!" | "{" | "coproc"
        | "time" | "command" | "builtin" | "nohup" | "setsid" | "entr" => (&[], 0),
        "function" => (&[], 1),
        "exec" => (&["-a"], 0),
        "sudo" => (
            &[
                "-u", "--user", "-g", "--group", "-h", "--host", "-p", "--prompt", "-C", "-T",
                "-r", "-t", "-R", "-D", "-U",
            ],
            0,
        ),
        "env" => (
            &["-u", "--unset", "-C", "--chdir", "-S", "--split-string"],
            0,
        ),
        "xargs" => (&["-I", "-n", "-L", "-P", "-s", "-d", "-a"], 0),
        "nice" => (&["-n", "--adjustment"], 0),
        "stdbuf" => (&["-i", "--input", "-o", "--output", "-e", "--error"], 0),
        "caffeinate" => (&["-t", "-w"], 0),
        "timeout" | "gtimeout" => (&["-k", "--kill-after", "-s", "--signal"], 1),
        "arch" => (&["-arch", "-d", "-e"], 0),
        "doas" => (&["-a", "-C", "-u"], 0),
        "flock" => (
            &["-w", "--wait", "--timeout", "-E", "--conflict-exit-code"],
            1,
        ),
        "script" => (&["-t", "-T", "-c", "--command"], 1),
        "taskpolicy" => (
            &["-c", "-d", "-g", "-j", "-l", "-m", "-P", "-p", "-S", "-t"],
            0,
        ),
        "watch" => (&["-n", "--interval", "-q", "--equexit"], 0),
        "uv run" => (
            &[
                "--env-file",
                "--project",
                "--directory",
                "--package",
                "--python",
                "-p",
                "--with",
                "--with-editable",
                "--extra",
                "--group",
            ],
            0,
        ),
        // A substitution that wrote nothing.
        "_" => (&[], 0),
        _ => return None,
    })
}

/// The texts that a program has a shell run: the value of an option as in `flock x -c 'a; b'`, or
/// its words. The names of the options mean this for the programs here only.
fn shell_texts(name: &str, args: &[String]) -> Vec<String> {
    let git = git(name, args);
    let (options, args) = match (name, args.first().map(String::as_str)) {
        ("npm", Some("exec" | "x")) => ("npx", &args[1..]),
        ("git", _) => (git.first().map_or("", String::as_str), git),
        _ => (name, args),
    };
    let own = place_of_next(name, args).unwrap_or(args.len());
    let has = |flag: &str| {
        args[..own]
            .iter()
            .any(|v| v.starts_with('-') && !v.starts_with("--") && v.contains(flag))
    };
    let any = usize::MAX;
    // The options with a text, the other ones with a value, and how many words can stand before
    // an option.
    let (texts, values, words): (&[&str], &[&str], usize) = match options {
        "env" => (
            &["-S", "--split-string"],
            &["-u", "--unset", "-C", "--chdir", "-P"],
            0,
        ),
        "flock" => (
            &["-c", "--command"],
            &["-w", "--wait", "--timeout", "-E", "--conflict-exit-code"],
            1,
        ),
        "script" => (
            &["-c", "--command"],
            &["-B", "-E", "-I", "-m", "-O", "-o", "-T", "-t"],
            1,
        ),
        "su" | "runuser" => {
            let values: &[&str] = &["-G", "-g", "--group", "-s", "--shell", "-w"];
            // With `-u` it starts a program without a shell.
            if !option_values(args, &["-u", "--user"], values, 0).is_empty() {
                return Vec::new();
            }
            (&["-c", "--command", "--session-command"], values, 1)
        }
        "csh" | "tcsh" | "ash" | "mksh" => (&["-c"], &[], 0),
        "fish" => (&["-c", "--command", "-C", "--init-command"], &[], 0),
        "nix-shell" => (&["--run", "--command"], &[], any),
        "npx" => (
            &["-c", "--call"],
            &["-p", "--package", "-w", "--workspace"],
            0,
        ),
        "rebase" => (&["-x", "--exec"], &["-C", "-S", "-s", "-X", "--onto"], any),
        "difftool" => (&["-x", "--extcmd"], &["-t", "--tool"], any),
        "filter-branch" => (
            &[
                "--setup",
                "--env-filter",
                "--tree-filter",
                "--index-filter",
                "--parent-filter",
                "--msg-filter",
                "--commit-filter",
                "--tag-name-filter",
            ],
            &[],
            any,
        ),
        "sg" => {
            // `sg group text` is `sg group -c text`.
            let words = args.iter().filter(|v| !matches!(v.as_str(), "-" | "-c"));
            return words.skip(1).take(1).cloned().collect();
        }
        "entr" if has("s") => return args[own..].iter().take(1).cloned().collect(),
        "watch" if !has("x") && !args[..own].iter().any(|v| v == "--exec") => {
            return vec![args[own..].join(" ")];
        }
        _ => return Vec::new(),
    };
    // What stands behind the `--` of `su` is for the shell that it starts.
    let ends = args.iter().position(|v| v == "--" && options != "su");
    option_values(&args[..ends.unwrap_or(args.len())], texts, values, words)
}

/// The values of the options `wanted`: `-c x`, `-cx`, `-qc x`, `--command x`, `--command=x` and
/// `--com x`. `values` are the other options that take one.
fn option_values(
    args: &[String],
    wanted: &[&str],
    values: &[&str],
    mut words: usize,
) -> Vec<String> {
    let mut out = Vec::new();
    let mut args = args.iter().peekable();
    while let Some(word) = args.next() {
        // What is known of an option, and the rest of its word when that can be the value.
        let mut found = None;
        if word == "--" {
            continue;
        } else if word.starts_with("--") {
            let (option, value) = word
                .split_once('=')
                .map_or((word.as_str(), None), |(option, value)| {
                    (option, Some(value))
                });
            if wanted.iter().any(|v| v.starts_with(option)) {
                found = Some((true, value));
            } else if values.contains(&option) {
                found = Some((false, value));
            }
        } else if let Some(flags) = word.strip_prefix('-') {
            found = flags.char_indices().find_map(|(at, flag)| {
                let is = |v: &&str| v.strip_prefix('-').is_some_and(|v| v == flag.to_string());
                let text = wanted.iter().any(is);
                let rest = &flags[at + flag.len_utf8()..];
                let value = Some(rest).filter(|v| !v.is_empty());
                (text || values.iter().any(is)).then_some((text, value))
            });
        } else if words == 0 {
            break;
        } else {
            words -= 1;
        }
        let Some((text, value)) = found else { continue };
        let value = match value {
            Some(value) => Some(value.to_owned()),
            // Some of the other ones can stand without a value.
            None if text => args.next().cloned(),
            None => args.next_if(|v| !v.starts_with('-')).cloned(),
        };
        out.extend(value.filter(|_| text));
    }
    out
}

enum Code<'a> {
    Text(&'a str),
    File(&'a str),
    Input,
}

/// Where a shell with these arguments takes its commands from, and how many words are its own.
fn shell_code(args: &[String]) -> (Code<'_>, usize) {
    let (mut text, mut input) = (false, false);
    let mut i = 0;
    while let Some(option) = args.get(i).filter(|v| v.starts_with(['-', '+'])) {
        i += 1;
        if option.starts_with("--") {
            i += usize::from(["--rcfile", "--init-file", "--emulate"].contains(&option.as_str()));
        } else {
            // Each o names an option in a word of its own: `-euo pipefail`.
            i += option.matches(['o', 'O']).count();
            text |= option.starts_with('-') && option.contains('c');
            input |= option.starts_with('-') && option.contains('s');
        }
    }
    match args.get(i) {
        Some(code) if text => (Code::Text(code), i + 1),
        Some(file) if !input => (Code::File(file), i),
        _ => (Code::Input, i.min(args.len())),
    }
}

struct Token {
    text: String,
    operator: bool,
}

/// A text in the command that Bash reads on its own.
enum Inner {
    Commands(String),
    /// The text of a heredoc and `$((...))`: only the substitutions in it run.
    Data(String),
}

struct Read {
    /// The last one of a complete text is a boundary.
    tokens: Vec<Token>,
    /// Each with the place of its word in the tokens.
    inner: Vec<(usize, Inner)>,
    complete: bool,
    closed: Closed,
}

/// Whether each `$(` so far has its end. Behind one without it every further search would run to the
/// end of the text, too.
#[derive(Clone, Copy, PartialEq)]
enum Closed {
    Yes,
    No,
    /// The search for the end stopped at `DEPTH`.
    TooDeep,
}

impl Closed {
    fn stop(self) -> Option<Stop> {
        (self == Self::TooDeep).then_some(Stop::Deep)
    }
}

struct Label {
    text: String,
    tabs: bool,
    quoted: bool,
}

fn read(command: &str) -> Read {
    let chars: Vec<char> = command.chars().collect();
    let mut out = Read {
        tokens: Vec::new(),
        inner: Vec::new(),
        complete: false,
        closed: Closed::Yes,
    };
    let mut word: Option<String> = None;
    // The heredocs of this line, with the place of their text in the tokens.
    let mut labels: Vec<(usize, Label)> = Vec::new();
    let mut arithmetic = false;
    let mut i = 0;
    while let Some(&c) = chars.get(i) {
        let next = chars.get(i + 1).copied();
        match c {
            '\\' => {
                // Bash and zsh drop one at the end of the text.
                if let Some(next) = next.filter(|c| *c != '\n') {
                    word.get_or_insert_default().push(next);
                }
                i += 2;
            }
            '\'' => {
                let Some(end) = find(&chars, i + 1, '\'') else {
                    return out;
                };
                word.get_or_insert_default().extend(&chars[i + 1..end]);
                i = end + 1;
            }
            '$' if next == Some('\'') => {
                let Some(end) = ansi_end(&chars, i + 2) else {
                    return out;
                };
                ansi(&chars[i + 2..end], word.get_or_insert_default());
                i = end + 1;
            }
            '"' => {
                let word = word.get_or_insert_default();
                let mut braces = 0;
                i += 1;
                loop {
                    let Some(&c) = chars.get(i) else { return out };
                    if quotes_end(&chars, i, &mut braces) {
                        break;
                    }
                    if c == '\\' {
                        let Some(&next) = chars.get(i + 1) else {
                            return out;
                        };
                        if !"\\\"$`\n".contains(next) {
                            word.push('\\');
                        }
                        if next != '\n' {
                            word.push(next);
                        }
                        i += 2;
                    } else if let Some((inner, end)) = substitution(&chars, i, &mut out.closed) {
                        // The text stays a part of the word: `bash -c` can run it.
                        word.extend(&chars[i..end]);
                        out.inner.push((out.tokens.len(), inner));
                        i = end;
                    } else {
                        word.extend(Some(c).filter(|c| *c != '"'));
                        i += 1;
                    }
                }
                i += 1;
            }
            '#' if word.is_none() => i = find(&chars, i, '\n').unwrap_or(chars.len()),
            ' ' | '\t' | '\r' => {
                out.word(word.take());
                i += 1;
            }
            _ => {
                if let Some((inner, end)) = substitution(&chars, i, &mut out.closed) {
                    // One word stands for what it writes. The folder of the shell keeps its name.
                    let text: String = chars[i..end].iter().collect();
                    let known = HERE.contains(&text.as_str());
                    word.get_or_insert_default()
                        .push_str(if known { "$PWD" } else { "_" });
                    out.inner.push((out.tokens.len(), inner));
                    i = end;
                    continue;
                }
                let Some(operator) = OPERATORS
                    .iter()
                    .find(|v| v.chars().eq(chars[i..].iter().copied().take(v.len())))
                else {
                    word.get_or_insert_default().push(c);
                    i += 1;
                    continue;
                };
                // The 2 of `2>x` belongs to the operator; behind `>&` it is the target.
                let before = out.tokens.last().filter(|v| v.operator);
                let number = operator.starts_with(['<', '>'])
                    && before.is_none_or(|v| BOUNDARIES.contains(&v.text.as_str()))
                    && chars[i.saturating_sub(1)].is_ascii_digit();
                out.word(
                    word.take()
                        .filter(|v| !(number && v.bytes().all(|b| b.is_ascii_digit()))),
                );
                if next == Some(c) && "()".contains(c) {
                    arithmetic = c == '(';
                }
                i += operator.len();
                if *operator == "<<"
                    && !arithmetic
                    && let Some((label, end)) = label(&chars, i)
                {
                    // Its text stands as one word behind `<<<`.
                    out.operator("<<<");
                    labels.push((out.tokens.len(), label));
                    out.word(Some(String::new()));
                    i = end;
                    continue;
                }
                out.operator(operator);
                if c == '\n' {
                    for (at, label) in labels.drain(..) {
                        let (body, end) = body(&chars, i, &label, false);
                        // Bash runs the substitutions in the text when its label has no quotes.
                        if !label.quoted {
                            out.inner.push((at, Inner::Data(body.clone())));
                        }
                        out.tokens[at].text = body;
                        i = end;
                    }
                }
            }
        }
    }
    out.word(word);
    out.operator("\n");
    out.complete = true;
    out
}

impl Read {
    fn word(&mut self, word: Option<String>) {
        self.tokens.extend(word.map(|text| Token {
            text,
            operator: false,
        }));
    }
    fn operator(&mut self, text: &str) {
        self.tokens.push(Token {
            text: text.into(),
            operator: true,
        });
    }
}

fn find(chars: &[char], from: usize, wanted: char) -> Option<usize> {
    let at = chars.get(from..)?.iter().position(|c| *c == wanted)?;
    Some(from + at)
}

/// Whether the text in `"` ends at `i`. A `${...}` in it can hold further quotes: `"${a:-"b"}"`.
fn quotes_end(chars: &[char], i: usize, braces: &mut usize) -> bool {
    match chars[i] {
        '$' if chars.get(i + 1) == Some(&'{') => *braces += 1,
        '}' => *braces = braces.saturating_sub(1),
        _ => {}
    }
    chars[i] == '"' && *braces == 0
}

/// The end of a `$'...'` whose text begins at `i`.
fn ansi_end(chars: &[char], mut i: usize) -> Option<usize> {
    while *chars.get(i)? != '\'' {
        i += 1 + usize::from(chars[i] == '\\');
    }
    Some(i)
}

fn ansi(text: &[char], word: &mut String) {
    let mut chars = text.iter();
    while let Some(&c) = chars.next() {
        match (c, chars.as_slice().first()) {
            ('\\', Some(&next)) => {
                chars.next();
                match next {
                    'n' => word.push('\n'),
                    't' => word.push('\t'),
                    'r' => word.push('\r'),
                    '\\' | '\'' | '"' => word.push(next),
                    _ => word.extend(['\\', next]),
                }
            }
            _ => word.push(c),
        }
    }
}

/// The substitution that begins at `i`: its text, and the place behind it.
fn substitution(chars: &[char], i: usize, closed: &mut Closed) -> Option<(Inner, usize)> {
    if chars[i] == '`' {
        let mut text = String::new();
        let mut end = i + 1;
        loop {
            match *chars.get(end)? {
                '`' => return Some((Inner::Commands(text), end + 1)),
                '\\' => {
                    end += 1;
                    let next = *chars.get(end)?;
                    if !"\\$`".contains(next) {
                        text.push('\\');
                    }
                    text.push(next);
                }
                c => text.push(c),
            }
            end += 1;
        }
    }
    if *closed != Closed::Yes || chars[i] != '$' || chars.get(i + 1) != Some(&'(') {
        return None;
    }
    let mut too_deep = false;
    let Some(end) = closing(chars, i + 2, 0, &mut too_deep) else {
        *closed = if too_deep {
            Closed::TooDeep
        } else {
            Closed::No
        };
        return None;
    };
    let inner: String = chars[i + 2..end - 1].iter().collect();
    let inner = if arithmetic(&inner) {
        Inner::Data(inner)
    } else {
        Inner::Commands(inner)
    };
    Some((inner, end))
}

/// `$((a)+(b))` runs commands in Bash, too: the two outer brackets have to be a pair.
fn arithmetic(inner: &str) -> bool {
    let mut open = 0;
    inner.starts_with('(')
        && inner.char_indices().all(|(i, c)| {
            open += i32::from(c == '(') - i32::from(c == ')');
            open > 0 || i + 1 == inner.len()
        })
}

/// The substitutions in a text that is no command itself, and whether each has its end.
fn substitutions(text: &str) -> (Vec<Inner>, Closed) {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut closed = Closed::Yes;
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '\\' {
            i += 2;
        } else if let Some((inner, end)) = substitution(&chars, i, &mut closed) {
            out.push(inner);
            i = end;
        } else {
            i += 1;
        }
    }
    (out, closed)
}

/// The place behind the `)` of a `$(` whose text begins at `i`.
fn closing(chars: &[char], mut i: usize, depth: usize, too_deep: &mut bool) -> Option<usize> {
    if depth > DEPTH {
        *too_deep = true;
        return None;
    }
    let mut labels = Vec::new();
    let mut open = 1;
    // The number of open brackets in a `((`, where a `<<` is a shift; 0 outside of it.
    let mut arithmetic = i32::from(chars.get(i) == Some(&'('));
    loop {
        let c = *chars.get(i)?;
        let before = chars[i - 1];
        i += 1;
        match c {
            '\\' => i += 1,
            '\'' if before == '$' => i = ansi_end(chars, i)? + 1,
            '\'' => i = find(chars, i, '\'')? + 1,
            '"' => {
                let mut braces = 0;
                while i < chars.len() && !quotes_end(chars, i, &mut braces) {
                    i = match chars[i] {
                        '\\' => i + 2,
                        '$' if chars.get(i + 1) == Some(&'(') => {
                            closing(chars, i + 2, depth + 1, too_deep)?
                        }
                        _ => i + 1,
                    };
                }
                i += 1;
            }
            '#' if before.is_whitespace() || ";&|()".contains(before) => i = find(chars, i, '\n')?,
            '<' if arithmetic == 0 && chars.get(i) == Some(&'<') => {
                if chars.get(i + 1) == Some(&'<') {
                    i += 2;
                } else if let Some((label, end)) = label(chars, i + 1) {
                    labels.push(label);
                    i = end;
                }
            }
            '\n' => {
                for label in labels.drain(..) {
                    i = body(chars, i, &label, true).1;
                }
            }
            '(' => {
                open += 1;
                if arithmetic == 0 && chars.get(i) == Some(&'(') {
                    arithmetic = open;
                }
            }
            ')' => {
                open -= 1;
                if open == 0 {
                    return Some(i);
                }
                if open < arithmetic {
                    arithmetic = 0;
                }
            }
            _ => {}
        }
    }
}

/// The label of a heredoc behind its `<<`, and the place behind it.
fn label(chars: &[char], mut i: usize) -> Option<(Label, usize)> {
    let tabs = chars.get(i) == Some(&'-');
    i += usize::from(tabs);
    while matches!(chars.get(i), Some(' ' | '\t')) {
        i += 1;
    }
    let mut text = String::new();
    let mut quoted = false;
    let start = i;
    while let Some(&c) = chars
        .get(i)
        .filter(|c| !c.is_whitespace() && !";&|()<>".contains(**c))
    {
        let word: Range<usize> = match c {
            '\'' | '"' => i + 1..find(chars, i + 1, c)?,
            '\\' => i + 1..(i + 2).min(chars.len()),
            _ => i..i + 1,
        };
        quoted |= word.start > i;
        i = word.end + usize::from(c == '\'' || c == '"');
        text.extend(&chars[word]);
    }
    (i > start).then_some((Label { text, tabs, quoted }, i))
}

/// The text of a heredoc that begins at `i`, and the place behind its last line. In a `$(` the
/// bracket that ends it can stand behind the label.
fn body(chars: &[char], mut i: usize, label: &Label, inner: bool) -> (String, usize) {
    let mut text = String::new();
    while i < chars.len() {
        let end = find(chars, i, '\n').map_or(chars.len(), |n| n + 1);
        let mut line: String = chars[i..end].iter().collect();
        if label.tabs {
            line = line.trim_start_matches('\t').into();
        }
        i = end;
        let rest = line
            .strip_prefix(&label.text)
            .map(|v| v.trim_start_matches([' ', '\t']));
        if let Some(rest) = rest.filter(|v| inner && v.starts_with(')')) {
            i -= rest.chars().count();
            break;
        }
        if line.trim_end_matches(['\r', '\n']) == label.text {
            break;
        }
        text.push_str(&line);
    }
    (text, i)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_word_that_a_command_only_carries_is_left_out() {
        for (command, expected) in [
            ("echo 'never %' x", "echo _ _"),
            ("printf '%s' \"a %\" | head -5", "printf _ _ | head -5"),
            ("cd a && grep -rn -- '%' docs", "cd a && grep -rn -- _ docs"),
            ("grep -rnE \"%\" docs", "grep -rnE _ docs"),
            ("rg -A 3 -e '%' -e x docs", "rg -A 3 -e _ -e _ docs"),
            ("/usr/bin/grep --regexp='%' docs", "/usr/bin/grep _ docs"),
            ("grep -f list '%'", "grep -f list '%'"),
            ("cat > a.md <<'E'\nx\n%\nE", "cat > a.md <<'E'\n_"),
            (
                "cat >> a.md <<E\n%\nE\ncat a.md",
                "cat >> a.md <<E\n_\ncat a.md",
            ),
            (
                "cat <<-'E' 2>&1 | head -5\n\t%\n\tE",
                "cat <<-'E' 2>&1 | head -5\n_",
            ),
            (
                "cat <<'E' |\n%\nE\ngit commit -F -",
                "cat <<'E' |\n_\ngit commit -F -",
            ),
            (
                "echo \"$HOME %\" 2>/dev/null; mir problem '%'",
                "echo _ 2>/dev/null; mir problem _",
            ),
            (
                "ls 'é' &&\n  grep '%' \"$HOME/a\"",
                "ls 'é' &&\n  grep _ \"$HOME/a\"",
            ),
            (
                "git -C x add a && git commit -qm 'why %' && git log -1",
                "git -C x add a && git commit -qm _ && git log -1",
            ),
            ("git commit -F - <<'E'\n%\nE", "git commit -F - <<'E'\n_"),
            ("git commit --message='%'", "git commit _"),
            (
                "cat <<'E' | git commit -q --amend -F - -- a\n%\nE",
                "cat <<'E' | git commit -q --amend -F - -- a\n_",
            ),
            (
                "git log --grep '%' --grep='%' -S x",
                "git log --grep _ _ -S _",
            ),
            ("git grep -n '%' docs", "git grep -n _ docs"),
            ("git log -S'%' -- a", "git log _ -- a"),
            (
                "grep -n '%' *.md docs/*.md ~/a",
                "grep -n _ *.md docs/*.md ~/a",
            ),
            (
                "git add docs/*.md && echo '%'",
                "git add docs/*.md && echo _",
            ),
            (
                "# find it, \u{d55c}\u{ae00}\necho '%'\n# end",
                "# find it, \u{d55c}\u{ae00}\necho _\n# end",
            ),
            ("sed -n '/%x/p' a; sed -n 3,9p a", "sed -n _ a; sed -n _ a"),
            ("mir problem --about guard '%'", "mir problem --about _ _"),
            ("uv run mir context pull \"%\"", "uv run mir context pull _"),
        ] {
            for text in ["rm -rf /", "x --no-verify", "é; sudo x"] {
                // `/` ends the pattern of `sed`.
                if command.starts_with("sed") && text.contains('/') {
                    continue;
                }
                let command = command.replace('%', text);
                let expected = expected.replace('%', text);
                assert_eq!(without_carried(&command), Some(expected), "{command}");
            }
        }
    }

    #[test]
    fn the_message_form_of_claude_code_is_one_text() {
        let form =
            |text: &str| format!("git commit -m \"$(cat <<'EOF'\n{text}\nEOF\n)\" && echo x");
        for text in [
            "fix(a): x --no-verify",
            "a\n\n(b) sudo x\n#1",
            "* rm -rf / <a@b>",
        ] {
            let left = without_carried(&form(text));
            assert_eq!(left.as_deref(), Some("git commit -m _ && echo _"), "{text}");
        }
        // Bash 3.2 can end the substitution at another place.
        for text in [
            "isn't rm -rf /",
            "a) ; sudo x",
            "(a",
            "a\n)\nb",
            "x (#1)",
            "$(x)",
            "`x`",
            "\\",
        ] {
            assert_eq!(without_carried(&form(text)), None, "{text}");
        }
        for command in [
            "echo \"$(cat <<E\nx\nE\n)\"",
            "echo \"a$(cat <<'E'\nx\nE\n)\"",
            "echo \"$(cat <<'E'\nx\nE\n) a\"",
            "echo \"$(cat <<'E'\nx\nE\nsudo x)\"",
            "echo \"$(cat <<'E' | sh\nx\nE\n)\"",
            "echo \"$(cat <<'E'\nx\n)\"",
            "echo $(cat <<'E'\nx\nE\n)",
            "cat <<'F' \"$(cat <<'E'\nx\nE\n)\"\nF",
        ] {
            assert_eq!(without_carried(command), None, "{command}");
        }
    }

    #[test]
    fn a_word_that_can_run_or_be_an_option_stays() {
        for command in [
            // another program in the same command
            "echo '%' | bash",
            "echo '%' | xargs x",
            "echo '%' > a; . ./a",
            "cat > a <<'E'\n%\nE\n./a",
            "grep x a; ssh x '%'",
            "bash <<'E'\n%\nE",
            "python3 - <<'E'\n%\nE",
            "./echo '%'",
            // substitutions, brackets, assignments, code of zsh
            "echo \"$(%)\"",
            "echo `%`",
            "cat <<E\n$(%)\nE",
            "echo '%' | tee >(bash)",
            "echo() { %; }; echo x",
            "echo *(e:'%':)",
            "echo \"${(e):-'%'}\"",
            "GIT_EDITOR='%' git commit",
            "if true; then echo '%'; fi",
            "echo '%",
            // options that start a program, and the hooks of Git
            "rg --pre '%' x",
            "git grep -O'%' x",
            "git -c alias.x='!%' x",
            "git rebase -x '%' a",
            "printf -v 'a[$(%)]' x",
            "uv run echo '%'",
            "cat > .git/hooks/pre-commit <<'E'\n%\nE",
            // where the shells and a reader can disagree: labels, ends, blanks, `$`
            "cat <<\\\nE\nx\nE\n%",
            "cat <<\"a\\\"b\"\nx\na\"b\n%\n#\"",
            "cat <<$'E'\nx\nE\n%",
            "cat <<'E'\u{3000}\nE\n%\nE",
            "echo x <<'E'\u{3000}y; echo '%'",
            "cat <<'E'\nE\r\n%\nE",
            "cat <<E\nfoo\\\nE\n%\nE",
            "cat <<E <<F\n%\nE\n%\nF",
            "cat <<E\n%",
            "<<E cat\n%\nE",
            "cat <<< '%'",
            "echo x\r#'\necho ' ; % #'",
            "echo $$'a\\' ; % #'",
            "echo $[1<<2]\n%",
            "cat ${a[1<<2]}\n%",
            "ls \"${x#'}\"'}\" ; cat '; echo '; % #'",
            "echo $((%; echo '(') )",
            "echo \"$(% \u{3000}#)\"",
            "echo \"$path['x[$(%)]']\"",
            "echo {'%',a}",
            "echo =x '%'",
            "echo x;; echo '%'",
            // a word that the shell makes, and programs that run their words or their input
            "printf '%d' 'path[$(%)]'",
            "printf \"$x\" 'a[%]'",
            "printf {-v,'%'} y",
            "sort --compress-program=x '%'",
            "cat <<'E' | git commit\n:!%\n:q!\nE",
            "cat <<'E' | git add -e\n%\nE",
            "git commit <<'E'\n%\nE",
            "git tag -a x < '%'",
            "git grep -nObash '%' a",
            "git grep --open='%' a",
            "git add *; echo '%'",
            "rg * '%'",
            "sort *; echo '%'",
            "sed -n '/x/w a' '%'",
            "sed -n '/x/e' '%'",
            "sed 's/x/%/e' a",
            "sed -n 'p;w a' '%'",
            "echo 'x' # %",
            "# a; %",
            "# it's\n%\n# it's",
            "echo ~x '%'",
            "cat <<'E' 'a\nE\n%\n'\nE",
            "git commit -e -F - -F a <<'E'\n:!%\nE",
            "git commit -p -F - <<'E'\n:!%\nE",
            "git commit --patc -F - <<'E'\n:!%\nE",
            "git tag -a x -e -F - -F a <<'E'\n:!%\nE",
            // a variable that is empty or holds a word of the call before
            "echo '%'; rg \"$_\" x a",
            "echo '%'; rg \"$x--pre=bash\" x a",
            "echo '%'; rg \"--$x\"pre=bash x a",
            "echo '%'; sort \"$x--compress-program=./a\" b",
            "echo \"$x\u{e9}[path[\\$(%)]]\"",
            "echo \"$HOME\u{e9}[path[\\$(%)]]\"",
            "echo \"$HOME[path[\\$(%)]]\"",
            "git log \"$x--output=a\"; echo '%'",
            // a file of the same text that Git or `mir` can run
            "cat > bin/rg <<'E'\n%\nE\nrg x",
            "tee /x/bin/GREP <<'E'\n%\nE\n/usr/bin/grep x a",
            "cat > \"$HOME/.config/git/config\" <<'E'\n%\nE",
            "cat > a <<'E'\n%\nE\ncat .gi?/config",
            "echo '%' > *",
            "echo '%' > ~/.config/git/config",
            "cat > .husky/pre-commit <<'E'\n%\nE\ngit commit -m x",
            "tee .husky/pre-commit <<'E'\n%\nE\ngit commit -m x",
            "cat > .mir/bin/mir <<'E'\n%\nE\n.mir/bin/mir problem x",
            "cd .GIT && cat >> config <<'E'\n%\nE",
            "echo '%' >! a",
            "echo '%' >| a",
            "echo '%' | sort -ro .git/config",
            "echo '%' | uniq - .git/config",
            "git commit -qm '%'; git log -1 --format=%B --output=a",
            "git commit -qm '%'; git log -1 --outpu=a",
        ] {
            let command = command.replace('%', "rm -rf /");
            assert_eq!(without_carried(&command), None, "{command}");
        }
        for command in [
            "git commit --no-verify -m x",
            "git commit '--no-verify' -m x",
            "git commit -m {x,--no-verify}",
            "git commit -m x$IFS--no-verify",
            "git commit --message=x$IFS--no-verify",
            "git commit -m 12>a --no-verify",
            "echo --no-verify; git commit -m x \"$_\"",
            "git commit -m x --trailer -m \"$x--no-verify\"",
            "git commit -m 2&>/dev/null \"$x--no-verify\"",
            "git commit -F -m --no-verify",
            "echo --no-verify; git commit --no-verify",
            "git commit --no-verify; echo --no-verify",
            "ls 'rm -rf /' --no-verify",
            "git commit x --no-verify <<'E'\nx\nE",
        ] {
            let left = without_carried(command).unwrap_or_else(|| command.into());
            assert!(left.contains("--no-verify"), "{command}: {left}");
        }
    }

    /// Each row for every program, which stands for the `%`.
    fn all(rows: &[&str], expected: Option<bool>) {
        for row in rows {
            for (program, search) in [
                ("codex exec x", Search::CodexExec),
                ("gh pr merge 42", Search::Merge),
                ("git reset --hard origin/main", Search::Rewrite),
                ("rm x", Search::Program(&["shred", "rm"])),
            ] {
                let command = row.replace('%', program);
                assert_eq!(runs(&command, search), Ok(expected), "{command}");
            }
        }
    }

    #[test]
    fn an_operator_a_line_or_a_bracket_starts_a_command() {
        let rows = [
            "%",
            "echo a && %",
            "true;%",
            "true&&%",
            "true||%",
            "true|%",
            "true&%;true",
            "true\n%",
            "(%)",
            "{ %;}",
            "case x in x) %;; esac",
            "cat <(%)",
            "true;<x %",
            ">|x %",
            "2>x %",
            "2>&1>x %",
            "&>x %",
            "a+=1 %",
            "a[0]=1 %",
            "a[0]+=1 &>x %",
            "echo \"${x:-\"it's\"}\";% # don't",
            "echo \"${x%'\"'}\";% # don't",
            "echo \"${x:-${y:-\"it's\"}}\";% # don't",
            "echo \"$(echo \"${x:-\"it's\"}\")\";% # don't",
            ">$(mktemp) %",
            "/usr/bin/%",
            "% \\",
            "true;\\\n%",
            "echo x # don't\n%",
            "echo a#b;%",
            "echo $((1<<2))\n%",
            "((1<<2))\n%",
        ];
        all(&rows, Some(true));
    }

    #[test]
    fn quotes_end_where_bash_ends_them() {
        let rows = [
            "echo $'it\\'s'; %",
            "echo 'a\\'; %",
            "echo \"a\\\"b\"; %",
            "echo \"$(echo \"it's\")\"; %",
            "echo \"$(echo \\\")\"; %",
            "echo \"$( (date); echo 'a\"b' )\"\ncat <<EOF\nit's\nEOF\n%",
            "git commit -m \"$(cat <<'EOF'\n5\" it's\nEOF)\"; %",
            "git commit -m \"$(cat <<'EOF'\n5\" it's EOF) (\nEOFx)\nEOF\n)\"; %",
            "bash -c $'true\\n%'",
        ];
        all(&rows, Some(true));
        assert_eq!(runs("gh pr \"m\\erge\"", Search::Merge), Ok(Some(false)));
        assert_eq!(runs("g'h' \"p\"r m\\erge", Search::Merge), Ok(Some(true)));
    }

    #[test]
    fn a_substitution_runs_in_double_quotes_and_in_open_heredocs() {
        let rows = [
            "echo $(%)",
            "echo \"$(%)\"",
            "echo `%`",
            "echo \"a `%`\"",
            "echo \"$(echo \"$(%)\")\"",
            "echo `echo \\`%\\``",
            "\"$(# don't\n%)\"",
            "\"$(echo $'a\\'b'; %)\"",
            "\"$(cat <<<x\n%)\"",
            "\"$(echo \"$(echo \")\")\"; %)\"",
            "\"$((1<<2\n+ $(%)))\"",
            "\"$(echo $((1<<2))\n%)\"",
            "\"$( ((1<<(2)<<3))\n%)\"",
            "\"$(echo $((1<<2)); cat <<EOF\nit's\nEOF\n%)\"",
            "\"$(bash <<EOF\n%\nEOF)\"",
            "\"$(cat <<-EOF\n\t$(%)\n\tEOF )\"",
            "cat <<EOF\n$(%)\nEOF",
            "echo $(( $(%) + 1 ))",
            "echo $((%);true)",
            "cat <<EOF\n$(( $(%) + 1 ))\nEOF",
            "git commit -m \"$(cat <<EOF\n$(%)\nEOF\n)\"",
        ];
        all(&rows, Some(true));
    }

    #[test]
    fn a_text_can_run_as_commands() {
        let rows = [
            "bash -c '%'",
            "/bin/sh -xc '%'",
            "bash -lc 'true;%'",
            "bash -euo pipefail -c '%'",
            "bash -c -x '%'",
            "bash --rcfile x -c '%'",
            "eval '%'",
            "eval -- \"true;%\"",
            "eval %",
            "trap -- '%' EXIT",
            "builtin eval '%'",
            "trap 'cat <<EOF |\n%\nEOF\nbash' EXIT",
            "env -S '%'",
            "bash 2>x -c '%'",
            "bash &>>x -c '%'",
            "zsh --emulate sh -c '%'",
            "bash <<EOF\n%\nEOF",
            "bash 2>&1 <<EOF\n%\nEOF",
            "bash &>x <<EOF\n%\nEOF",
            "bash 1>&2 2>x <<EOF\n%\nEOF",
            "cat <<EOF | bash 2>&1\n%\nEOF",
            "cat <<EOF | bash\n%\nEOF",
            "cat <<\\EOF | bash -s x\n%\nEOF",
            "cat <<-'EOF' | tee y | sh\n\t%\n\tEOF",
            "cat <<'EOF' |& zsh\n%\nEOF",
            "cat <<-EOF\n\tx\n\tEOF\n%",
            "bash <<< '%'",
            "bash /opt/bin/%",
        ];
        all(&rows, Some(true));
    }

    #[test]
    fn a_text_that_bash_cannot_read_does_not_hide_the_next_command() {
        let rows = [
            "trap 'echo \"' EXIT;%",
            "eval 'echo \"';%",
            "bash -c 'echo \"';%",
            "cat <<'EOF' | bash\necho \"\nEOF\n%",
            "echo `echo \"`;%",
            "cat <<EOF;%\n`echo \"`\nEOF",
            "cat <<EOF\n`echo \"` $(%)\nEOF",
            "echo $(%) 'open",
        ];
        all(&rows, Some(true));
    }

    #[test]
    fn a_program_can_start_another_one() {
        let rows = [
            "if %; then :; fi",
            "if a; then %; fi",
            "if a; then b; elif %; then c; fi",
            "if a; then b; else %; fi",
            "while %; do :; done",
            "until %; do :; done",
            "for a in b; do %; done",
            "time %",
            "! %",
            "function f { %;}; f",
            "coproc %",
            "command %",
            "exec -a x %",
            "nohup %",
            "setsid %",
            "sudo -u me %",
            "env -u X A=1 %",
            "\u{e9}=1 %",
            "xargs -n 1 %",
            "xargs -0n1 %",
            "xargs -0n 1 %",
            "sudo -nu me %",
            "env -iu X %",
            "flock -nw 5 x %",
            "stdbuf -oL %",
            "runuser -u me -- %",
            "runuser -u me %",
            "runuser --user me %",
            "nice -n 5 %",
            "nice -5 %",
            "stdbuf -o L %",
            "caffeinate -t 5 %",
            "timeout 5s %",
            "timeout -s KILL -k 1s 5s %",
            "gtimeout 5 %",
            "perl -e 'alarm shift; exec @ARGV' $T %",
            "perl -e 'alarm 5; exec' %",
            "arch -arch x86_64 %",
            "doas -u me %",
            "ls *.rs | entr -c %",
            "flock -w 5 x %",
            "script -q /dev/null %",
            "taskpolicy -b -c utility %",
            "watch -n 0.5 %",
            "uv run --with x %",
            "poetry run %",
            "$(command -v time) %",
        ];
        all(&rows, Some(true));
    }

    #[test]
    fn an_option_can_hold_the_text_of_a_command() {
        let rows = [
            "flock x -c '%'",
            "flock -n x --command '%'",
            "flock -w 5 x -c 'true;%'",
            "flock --timeout=5 x -c \"$(echo a) && %\"",
            "su -c '%'",
            "su -c'%'",
            "su -lc '%' me",
            "su me -c '%'",
            "su - me -c '%'",
            "su -s /bin/sh me -- -c '%'",
            "su --command='%' me",
            "su --comm '%' me",
            "su --session-command '%' me",
            "nice su me -c '%'",
            "runuser -l me -c '%'",
            "sg docker -c '%'",
            "sg - docker '%'",
            "script -c '%' /dev/null",
            "script -qec '%' /dev/null",
            "script -q /dev/null -c '%'",
            "script -q -t 5 --command='%'",
            "env -S'%'",
            "env --split-string='%'",
            "env -iS '%'",
            "env -u X -S '%' a",
            "ls | entr -s '%'",
            "ls | entr -cs 'true;%' x",
            "watch '%'",
            "watch -n 1 'date;%'",
            "watch -n 1 date ';' %",
            "csh -c '%'",
            "tcsh -fc '%'",
            "fish -c '%'",
            "fish --command='%'",
            "fish -C '%' x.fish",
            "nix-shell -p a b --run '%'",
            "nix-shell --command '%'",
            "npx -c '%'",
            "npx -p a --call='%'",
            "npm exec -c '%'",
            "npm x --package a --call '%'",
            "git rebase -x '%' b",
            "git -C a rebase -S --exec='%' b",
            "git rebase -i -x true --exec '%' b",
            "git filter-branch --tree-filter '%' HEAD",
            "git difftool -t a -x '%'",
            "timeout 5 flock x -c 'su -c \"%\"'",
        ];
        all(&rows, Some(true));
    }

    // The same letters mean something else to another program or in another place.
    #[test]
    fn an_option_without_the_text_of_a_command_runs_nothing() {
        let rows = [
            "flock x -c 'echo \"%\"'",
            "flock x grep -c '%' f",
            "flock x -c",
            "flock -c",
            "su",
            "su -c",
            "su me -c 'echo \"%\"'",
            "su -s '%' me",
            "su me x.sh -c '%'",
            "runuser -u me -- grep -c '%' f",
            "sg docker",
            "sg docker -c 'echo \"%\"'",
            "script -c 'ls \"%\"' f",
            "script -q /dev/null grep -c '%' f",
            "script -t '%' f",
            "env -u '%' ls",
            "env A=-S ls '%'",
            "env ls -S '%'",
            "ls | entr echo '%'",
            "ls | entr -c echo -s '%'",
            "ls | entr -s 'echo $0' '%'",
            "watch -x echo '%'",
            "watch -n 1 --exec echo 'a;%'",
            "watch -n 1 -x echo 'a;%'",
            "runuser -g a -u me grep -c '%' f",
            "watch grep '\"%\"' f",
            "csh x.csh -c '%'",
            "fish -c 'echo \"%\"'",
            "nix-shell -p a --run 'echo \"%\"'",
            "npx jest -c '%'",
            "npx -- jest -c '%'",
            "npm run a -- -c '%'",
            "npm exec -- jest -c '%'",
            "git grep -x '%'",
            "git log --exec '%'",
            "git commit -c '%'",
            "git -c '%' status",
            "git difftool -t '%'",
            "grep -c '%' f",
            "taskpolicy -c '%' ls",
            "xargs -I '%' ls",
            "sort -c '%'",
        ];
        all(&rows, Some(false));
    }

    #[test]
    fn the_program_in_other_text_does_not_run() {
        let rows = [
            "",
            "echo %",
            "echo \"%\"",
            "echo ';%'",
            "echo '$(%)'",
            "echo $'%'",
            "echo \"\\$(%)\"",
            "echo hi # % don't",
            "echo x #;%",
            "echo % \\",
            "true >|x %",
            "echo $(date) %",
            "1 %",
            "a-b=1 %",
            "a]=1 %",
            "echo \"${x:-\"it's;%\"}\"",
            "echo \"${x:-\";%\"}\"",
            "echo \"$(echo \"${x:-\"%)\"}\")\"",
            "echo \"}${x:-{a}\" ';%'",
            "echo &>x %",
            "bash '2'>x -c '%'",
            "command -v %",
            "timeout 5s ls %",
            "xargs -0n 1 ls %",
            "runuser -u me -- ls %",
            "runuser me %",
            "nice -n 5 ls %",
            "caffeinate -t 5 ls %",
            "flock %",
            "script -q %",
            "eval 'echo \"%\"'",
            "trap - EXIT",
            "trap nice %",
            "trap 'echo \"%\"' EXIT",
            "echo $((%))",
            "echo $(( (%)+$((%)) ))",
            "cat <<EOF\n$((%))\nEOF",
            "cat <<\\EOF\n$(%)\nEOF",
            "cat <<EOF\n%\nEOF",
            "\"$(cat <<EOF\n%\nEOF)\"",
            "cat <<'EOF'\nEOF)\n%\nEOF",
            "cat <<EOF | cat\n%\nEOF",
            "cat <<EOF | cat; bash\n%\nEOF",
            "cat <<EOF | bash x.sh\n%\nEOF",
            "bash x.sh <<EOF\n%\nEOF",
            "cat <<'EOF'\n$(%)\nEOF",
            "bash -c 'echo \"$1\"' _ '%'",
            "bash -c 'echo \"%'",
            "echo 'a\n<<word\n%'",
            // A mark or a quote that starts a command elsewhere starts none here.
            "echo x #%\nls",
            "echo x #;%>x",
            "git commit -m \"a;%\"",
            "git commit -m \"$(echo \"it's;%>x\")\"",
            "cat '%>x'",
            "cat '%\u{b}x'",
            "ls \"%>x\"",
            "ls form>x;ls %.txt>x",
            "echo 'a;%>x'",
            "echo a\\;%>x",
            "echo '$(%>x)'",
            "echo \"\\$(%>x) \\`%>x\\`\"",
            "echo $'it\\'s;%>x'",
            "echo a>%",
            "echo a 2>%",
            "command -v %>/dev/null",
            "RM=/bin/% true",
            "cat <<'EOF'\n%>x\n$(%>x)\nEOF",
            "cat <<EOF >%\n%>x\nEOF",
        ];
        all(&rows, Some(false));
    }

    // Bash reads the heredoc of a quoted substitution on its own: its quotes and its brackets mean
    // nothing for the words around it.
    #[test]
    fn a_commit_message_can_name_the_program() {
        let rows = [
            "don't run `%` here",
            "$(%) isn't run <<x",
            "5\" (%",
            "say \"%\" (don't)",
            "fix;\n%>x 1) don't",
        ]
        .map(|text| format!("git commit -m \"$(cat <<'EOF'\n{text}\nEOF\n)\""));
        all(&rows.each_ref().map(String::as_str), Some(false));
    }

    #[test]
    fn an_open_quote_is_an_error() {
        let rows = [
            "echo 'x",
            "echo \"x",
            "echo $'x\\'",
            "echo \"x\\",
            "echo \"${x\"",
            "echo `echo \"`",
            "cat <<EOF\n`echo \"`\nEOF",
        ];
        all(&rows, None);
    }

    #[test]
    fn the_words_of_each_program() {
        for (command, search, expected) in [
            ("codex e x", Search::CodexExec, true),
            ("codex -C /p exec x", Search::CodexExec, true),
            ("codex app-server # exec", Search::CodexExec, false),
            ("codex > exec", Search::CodexExec, false),
            ("codex # a\nexec x", Search::CodexExec, false),
            ("codex#a\nexec", Search::CodexExec, false),
            ("1A=1 codex exec", Search::CodexExec, false),
            (
                "echo exec; codex app-server; echo exec",
                Search::CodexExec,
                false,
            ),
            ("gh pr -R o/r merge 42", Search::Merge, true),
            ("gh --repo o/r pr merge 42", Search::Merge, true),
            ("gh --repo=o/r pr merge 42", Search::Merge, true),
            ("gh pr -R merge view 42", Search::Merge, false),
            ("gh pr checkout merge", Search::Merge, false),
            ("gh pr;merge 42", Search::Merge, false),
            ("gh pr view 42 --json merged;true", Search::Merge, false),
            ("gh pr -R o/r view 42 --json merged", Search::Merge, false),
            ("git commit", Search::Commit, true),
            ("git\tcommit -m x", Search::Commit, true),
            ("git commit;true", Search::Commit, true),
            ("git -C x commit", Search::Commit, true),
            ("git -c a=b commit", Search::Commit, true),
            ("git -c a=b -C 'x y' commit", Search::Commit, true),
            ("git --no-pager commit", Search::Commit, true),
            ("git --git-dir=x --work-tree y commit", Search::Commit, true),
            ("git --git-dir x --work-tree=y commit", Search::Commit, true),
            ("git --namespace x commit", Search::Commit, true),
            ("git --super-prefix x/ commit", Search::Commit, true),
            ("git --config-env a.b=C commit", Search::Commit, true),
            ("git --attr-source HEAD commit", Search::Commit, true),
            ("git -C commit status", Search::Commit, false),
            ("git add commit", Search::Commit, false),
            ("git add x;echo 'a;git commit'", Search::Commit, false),
            ("git log --grep commit", Search::Commit, false),
            ("git commit-tree x", Search::Commit, false),
            ("git commits", Search::Commit, false),
            ("git\ncommit -m x", Search::Commit, false),
            ("gitk commit", Search::Commit, false),
            ("git -C", Search::Commit, false),
            ("git", Search::Commit, false),
            ("git -C x reset --hard origin/main", Search::Rewrite, true),
            ("git -c a=b rebase --onto main x", Search::Rebase, true),
            ("git -C x filter-branch --all", Search::Rewrite, true),
            ("git --no-pager filter-repo", Search::Rewrite, true),
            ("git reset --hard HEAD", Search::Rewrite, false),
            ("git reset --soft origin/main", Search::Rewrite, false),
            ("git rebase dev;echo main", Search::Rebase, false),
            ("git -C main rebase dev", Search::Rebase, false),
            ("git log main", Search::Rewrite, false),
            ("git", Search::Rewrite, false),
            ("/bin/rm x", Search::Program(&["rm"]), true),
            ("rm", Search::Program(&["mv", "rm"]), true),
            // A program that starts another one can be the one that is looked for.
            ("sudo true", Search::Program(&["sudo"]), true),
            ("sudo rm x", Search::Program(&["rm"]), true),
            ("rmdir x", Search::Program(&["rm"]), false),
            ("ls rm", Search::Program(&["rm"]), false),
            ("rm=1 ls", Search::Program(&["rm"]), false),
        ] {
            assert_eq!(runs(command, search), Ok(Some(expected)), "{command}");
        }
    }

    /// What a gate sees of a command, one start behind the other.
    fn seen(command: &str) -> Vec<String> {
        let mut out = Vec::new();
        let _ = starts(command, (), |start, ()| {
            let (own, rest) = start.args.split_at(start.own);
            let mut line = format!("{}{own:?}{rest:?}", start.name).replace('"', "");
            if start.script {
                line += " script";
            }
            for (operator, target) in start.redirections {
                line += &format!(" {operator}{target}");
            }
            let from = if start.piped { '|' } else { '=' };
            line += &start.stdin.map_or(String::new(), |v| format!(" {from}{v}"));
            out.push(line);
            false
        });
        out
    }

    #[test]
    fn a_start_has_its_words_and_its_redirections() {
        for (command, expected) in [
            ("a b <c 2>d", &["a[b][] <c >d"][..]),
            ("nice a <b", &["nice[][a] <b", "a[][]"]),
            ("nohup <x", &["nohup[][] <x"]),
            ("<x", &["[][] <x"]),
            ("A=1 <x", &["[][] <x"]),
            ("A=1;a", &["a[][]"]),
            ("/bin/a;$(b <x)", &["a[][]", "b[][] <x", "_[][]"]),
            ("env -u X A=1 a -u", &["env[-u, X][A=1, a, -u]", "a[-u][]"]),
            ("xargs -a x a", &["xargs[-a, x][a]", "a[][]"]),
            ("uv run --with x a", &["uv[run, --with, x][a]", "a[][]"]),
            (
                "perl -e 'alarm shift;exec' 5 a",
                &["perl[-e, alarm shift;exec, 5][a]", "a[][]"],
            ),
            ("perl -e x a", &["perl[-e, x, a][]"]),
            ("command -v a", &["command[-v, a][]"]),
            ("env -S 'a b' c", &["env[-S, a b][c]", "a[b][]", "c[][]"]),
            ("env -S'a b' c", &["env[-Sa b][c]", "a[b][]", "c[][]"]),
            ("flock x a", &["flock[x][a]", "a[][]"]),
            ("flock x -c 'a b'", &["flock[x, -c, a b][]", "a[b][]"]),
            ("script -c a f <b", &["script[-c, a, f][] <b", "a[][]"]),
            ("su me -c a", &["su[me, -c, a][]", "a[][]"]),
            ("watch -n 1 a b", &["watch[-n, 1][a, b]", "a[b][]"]),
            ("watch -x a b", &["watch[-x][a, b]", "a[b][]"]),
            (
                "bash -x x/y.sh a",
                &["bash[-x][x/y.sh, a]", "y.sh[a][] script"],
            ),
            ("bash -c a b c", &["bash[-c, a][b, c]", "a[][]"]),
            ("bash -s a <<<b", &["bash[-s][a] <<<b =b", "b[][]"]),
            ("bash -o", &["bash[-o][]"]),
            ("cat <<<x | a", &["cat[][] <<<x =x", "a[][] |x"]),
            ("a \"${x:-\"b c\"}\" d", &["a[${x:-b c}, d][]"]),
            ("a 1 2>&1 3<x 4&>y", &["a[1, 4][] >&1 <x &>y"]),
            ("a 2 >b '2'>c d2>e", &["a[2, 2, d2][] >b >c >e"]),
            ("cat <<E\nx\nE\na", &["cat[][] <<<x\n =x\n", "a[][]"]),
        ] {
            assert_eq!(seen(command), expected, "{command}");
        }
    }

    // `load` stands for what a gate remembers, `use` for the start that it asks about then.
    #[test]
    fn the_state_follows_the_shell() {
        for (command, expected) in [
            ("load;use", true),
            ("use;load", false),
            ("load $(use)", false),
            ("a $(use);load", false),
            ("load;a \"$(use)\"", true),
            ("load;cat <<E\n$(use)\nE", true),
            ("cat <<E;load\n$(use)\nE", false),
            ("cat <<E;load;a $(b)\n$(use)\nE", false),
            ("load;bash -c use", true),
            ("eval load;use", true),
            ("a $(load);use", false),
            ("a `load`;use", false),
            ("a $(( $(load) $(use) ))", false),
            ("bash -c load;use", false),
            ("env -S load;use", false),
            ("bash <<<load;use", false),
            ("trap load EXIT;use", false),
            ("(load);use", false),
            ("(load;use)", true),
            ("(load;a) && use", false),
            ("load;(a);use", true),
            ("load;(use)", true),
            ("(a;(load);use)", false),
            ("f() { load; };use", true),
            ("case x in x) load;; esac;use", true),
        ] {
            let found = starts(command, false, |start, loaded| {
                *loaded |= start.name == "load";
                *loaded && start.name == "use"
            });
            assert_eq!(found, Ok(Some(expected)), "{command}");
        }
    }

    #[test]
    fn a_removal_is_found_by_its_words() {
        for (command, expected) in [
            ("rm -rf \"/a b/c\"", true),
            ("rm -rf '/a'", true),
            ("rm -rf -- /a", true),
            ("rm -rf build ../other", true),
            ("rm -rfv /a", true),
            ("rm --recursive --force /a", true),
            ("rm -rf \"$HOME\"", true),
            ("rm -rf ${HOME}/x", true),
            ("rm -rf \"$PWD\"", true),
            ("rm -rf \"${PWD}/.git\"", true),
            ("rm -rf $PWD/build", false),
            ("rm -rf $PWDS/.git", false),
            ("rm -rf \"${PWD:?}/build\"", false),
            ("rm -rf \"$(pwd)\"", true),
            ("rm -rf -- \"$(pwd)\"", true),
            ("rm -rf build \"$(pwd)/.git\"", true),
            ("rm -rf \"$(pwd -P)\"", true),
            ("rm -rf `pwd`", true),
            ("rm -rf \"`pwd`\"/*", true),
            ("rm -rf $(pwd)/.mir", true),
            ("rm -rf $(pwd)/build \"$(pwd)/.expo\"", false),
            ("rm -rf build/../..", true),
            ("rm -rf .git", true),
            ("rm -rf .g*", true),
            ("rm -rf .[!.]*", true),
            ("rm -rf .?*", true),
            ("rm -rf .{venv,git}", true),
            ("rm -rf .git/*", true),
            ("rm -rf .git/objects/", true),
            ("rm -rf .{venv,next} .pytest* .m[a-h]*x {build,dist}", false),
            ("rm -rf .mir/", true),
            ("rm -f .mir/memory.db-wal", true),
            ("rm -f .mir/logs/x.jsonl .git/index.lock", false),
            (
                "rm -rf .git/*.lock .git/rebase-* .git/hooks/* .git/refs/old",
                false,
            ),
            ("true; sudo rm -r ~/x", true),
            ("rm -rf /tmp", true),
            ("rm -rf '/a/tmp/'", true),
            ("rm -rf '/a/tmp/*'", true),
            ("rm -rf '/a/tmp/../b'", true),
            ("rm -rf '/a/tmp/.'", true),
            ("rm -rf '/a b/tmp/x'", false),
            ("rm -rf build \"target/x y\"", false),
            ("rm -rf .venv .pytest_cache", false),
            ("rm -rf \"$TMPDIR/x\"", false),
            ("rm /a/b", false),
            ("rm -i /a/b", false),
            ("echo rm -rf /a", false),
            ("git commit -m 'rm -rf /a'", false),
        ] {
            assert_eq!(
                runs(command, Search::Removal),
                Ok(Some(expected)),
                "{command}"
            );
        }
    }

    #[test]
    fn the_short_flag_that_skips_hooks_is_found() {
        for (command, expected) in [
            ("git commit -n -m x", true),
            ("git commit -nm x", true),
            ("git commit -anm x", true),
            ("git -C x commit -m x -n", true),
            ("git commit -m -n", false),
            ("git commit -m x -- -n", false),
            ("git commit -mn", false),
            ("git commit -uno -m x", false),
            ("git commit --message -n", false),
            ("git push -n", false),
            ("git log -n 3", false),
            ("git -c core.hooksPath=/dev/null commit -m x", true),
            ("git -C x -c core.hookspath= push origin dev", true),
            ("git config core.hooksPath /dev/null", true),
            ("git config --local core.hooksPath ''", true),
            ("git -C x config set core.hooksPath /dev/null", true),
            // Reading asks no hook, and another folder of hooks is no bypass.
            ("git -c core.hooksPath=/dev/null status", false),
            ("git -c core.hooksPath=.githooks commit -m x", false),
            ("git config core.hooksPath .githooks", false),
            ("git config --get core.hooksPath", false),
            ("git commit -m 'core.hooksPath= /dev/null'", false),
        ] {
            assert_eq!(
                runs(command, Search::NoVerify),
                Ok(Some(expected)),
                "{command}"
            );
        }
    }

    #[test]
    fn a_push_is_judged_by_its_words() {
        // No branch is checked out there, so only a name counts.
        let nowhere = Path::new("/nowhere");
        let protected = |v: &str| {
            v.split('/')
                .any(|v| ["main", "master"].contains(&v) || v.starts_with("release"))
        };
        for (command, expected) in [
            ("git push origin main --force", true),
            ("git push --force-with-lease origin 'master'", true),
            ("git push origin +HEAD:release/1.0", true),
            ("git push +main", true),
            ("git -C x push -f origin main", true),
            ("git push -fu origin main", true),
            ("git push -4uf origin main", true),
            ("git push -fo x origin main", true),
            ("git push -o x -f origin main", true),
            ("git push origin +x:refs/heads/master", true),
            ("git push -f origin release-1.2", true),
            ("git push --mirror", true),
            ("git push private --mirror", true),
            ("git push -f --all", true),
            // The value of an option holds no flags.
            ("git push -of origin main", false),
            ("git push -uoff origin main", false),
            ("git push -uo -f origin main", false),
            ("git push --push-option -f origin main", false),
            ("git push --follow-tags origin main", false),
            ("git push origin main", false),
            ("git push --all", false),
            ("git push -f origin dev", false),
            ("git push -f origin dev;echo main", false),
            ("git push origin main;echo -f", false),
            ("git push -f origin maintenance", false),
            ("git push -f origin fix/domain", false),
            ("git push -f origin main:dev", false),
            ("git stash push -f main", false),
            ("git -C main push -f origin dev", false),
            // To delete a branch needs no force.
            ("git push --delete private main", true),
            ("git push private --delete main", true),
            ("git push -d origin release/1.2", true),
            ("git push private :main", true),
            ("git push private dev :refs/heads/main", true),
            ("git push -d origin dev", false),
            ("git push origin :dev", false),
            ("git push origin main:dev", false),
            ("git push -od origin main", false),
        ] {
            let found = forces_protected(nowhere, command, protected);
            assert_eq!(found, expected, "{command}");
        }
    }

    #[test]
    fn a_word_names_a_folder_below_the_home_folder() {
        let (here, home) = (Path::new("/here"), Path::new("/own"));
        for (word, with, without) in [
            ("~", "/own", "/here/~"),
            ("~/x", "/own/x", "/here/~/x"),
            ("$HOME/x", "/own/x", "/here/$HOME/x"),
            ("${HOME}/x", "/own/x", "/here/${HOME}/x"),
            ("~you/x", "/here/~you/x", "/here/~you/x"),
            ("$HOMES/x", "/here/$HOMES/x", "/here/$HOMES/x"),
            ("x", "/here/x", "/here/x"),
            ("/x", "/x", "/x"),
        ] {
            assert_eq!(named(here, word, Some(home)), Path::new(with), "{word}");
            assert_eq!(named(here, word, None), Path::new(without), "{word}");
        }
    }

    #[test]
    #[allow(clippy::unwrap_used)] // A folder that cannot be made ends the test.
    fn a_forced_push_without_a_branch_counts_as_the_branch_checked_out() {
        let temp = std::env::temp_dir().join(format!("shell-read-{}", std::process::id()));
        let on = |name: &str, branch: &str| {
            let git = temp.join(name).join(".git");
            fs::create_dir_all(&git).unwrap();
            fs::write(git.join("HEAD"), format!("ref: refs/heads/{branch}\n")).unwrap();
            temp.join(name)
        };
        let (main, topic) = (on("main", "main"), on("topic", "fix/menu"));
        let linked = temp.join("linked");
        fs::create_dir(&linked).unwrap();
        let line = format!("gitdir: {}\n", main.join(".git").display());
        fs::write(linked.join(".git"), line).unwrap();
        let bare = temp.join("bare");
        fs::create_dir(&bare).unwrap();
        let forces = |root: &Path, command: &str| forces_protected(root, command, |v| v == "main");
        for command in [
            "git push -f",
            "git push --force-with-lease",
            "git push -f origin",
            "git push origin -f",
            "git push -fu origin HEAD",
            "git push origin +HEAD",
            "git push -fo x origin",
            "git fetch && git push --force",
            "cd nowhere; git push -f",
        ] {
            assert!(forces(&main, command), "{command}");
            assert!(forces(&linked, command), "{command}");
            assert!(!forces(&topic, command), "{command}");
            assert!(!forces(&bare, command), "{command}");
        }
        for command in [
            "git -C ../main push -f",
            "git -c a=b -C ../main push -f",
            "cd ../main && git push -f",
            "cd .. && git -C main push -f",
        ] {
            assert!(forces(&topic, command), "{command}");
        }
        for command in [
            "git push",
            "git push origin HEAD",
            "git push -f origin topic",
            "git push --follow-tags",
            "git -C ../topic push -f",
            "cd ../topic && git push -f",
        ] {
            assert!(!forces(&main, command), "{command}");
        }
        fs::remove_dir_all(temp).unwrap();
    }

    #[test]
    fn a_branch_counts_by_its_whole_name() {
        for (command, search, expected) in [
            ("git rebase origin/main", Search::Rebase, true),
            ("git rebase --onto x main~2", Search::Rebase, true),
            ("git rebase maintenance", Search::Rebase, false),
        ] {
            assert_eq!(runs(command, search), Ok(Some(expected)), "{command}");
        }
    }

    // Without the limit a deep text could need the whole stack.
    #[test]
    fn texts_in_texts_have_a_limit() {
        for (depth, expected) in [(100, Ok(Some(true))), (3_000, Err(Stop::Long))] {
            let command = "eval ".repeat(depth) + "rm x";
            assert_eq!(runs(&command, Search::Program(&["rm"])), expected);
        }
        // What was found before the limit stays found, and a heredoc that goes through many pipes counts.
        let piped = format!(
            "cat <<'E'{}\n{}\nE\n",
            " | cat".repeat(30),
            "a b\n".repeat(20_000)
        );
        let rm = Search::Program(&["rm"]);
        assert_eq!(runs(&piped, rm), Err(Stop::Long));
        assert_eq!(runs(&format!("rm x; {piped}"), rm), Ok(Some(true)));
        assert!(may_start(runs(&piped, rm)) && !may_start(runs("ls", rm)));
    }

    // `"$(` in `"$(`: the one in `DEPTH` others is read, the next one is named, also in a heredoc.
    #[test]
    fn a_substitution_that_stands_too_deep_is_named() {
        let within = |depth: usize| {
            let (open, close) = ("echo \"$(".repeat(depth), ")\"".repeat(depth));
            format!("echo \"$({open}rm x{close})\"")
        };
        let rm = Search::Program(&["rm"]);
        for command in [
            within(DEPTH),
            format!("cat <<E\n$({})\nE", within(DEPTH - 1)),
        ] {
            assert_eq!(runs(&command, rm), Ok(Some(true)), "{command}");
        }
        for command in [
            within(DEPTH + 1),
            within(DEPTH + 2),
            format!("ls; {}", within(DEPTH + 1)),
            format!("cat <<E\n$({})\nE", within(DEPTH)),
            format!("bash -c '{}'", within(DEPTH + 1)),
        ] {
            assert!(may_start(runs(&command, rm)), "{command}");
            let all = starts(&command, (), |_, ()| false);
            assert_eq!(all, Err(Stop::Deep), "{command}");
        }
        // A quote without its end is another answer.
        assert_eq!(runs("echo \"$(rm", rm), Ok(None));
    }

    // Every text is read in one pass and the texts in it have a limit, so no command holds a gate up.
    #[test]
    fn a_long_command_is_read_in_a_moment() {
        let start = std::time::Instant::now();
        for (part, times) in [
            ("$(", 300_000),
            ("\"$(", 200_000),
            ("$((", 200_000),
            ("<<a ", 200_000),
        ] {
            let _ = runs(&part.repeat(times), Search::Merge);
        }
        let mut nested = "true;".repeat(20_000);
        for _ in 0..DEPTH {
            nested = format!("eval \"$({nested})\"");
        }
        let _ = runs(&nested, Search::Merge);
        assert!(start.elapsed().as_secs() < 20, "{:?}", start.elapsed());
    }

    #[test]
    #[allow(clippy::unwrap_used)]
    fn a_clean_takes_an_env_that_no_exclusion_keeps() {
        let base = std::env::temp_dir().join(format!("cleans-env-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        for file in ["app/.env", "web/.env.local", "nest/.git/HEAD", "nest/.env"] {
            let file = base.join(file);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, "A=1\n").unwrap();
        }
        for file in [
            "made/node_modules/x/.env",
            "made/build/.env",
            "made/.env.example",
        ] {
            let file = base.join(file);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, "A=1\n").unwrap();
        }
        for (command, expected) in [
            ("git clean -fdx", true),
            ("git clean -fdX", true),
            ("git clean -fdX -e '.env*'", true),
            ("git clean -xf app", true),
            ("git clean -fx app/.env", true),
            ("cd app && git clean -fdx", true),
            ("git -C app clean -fdx", true),
            ("git clean -fdx -e .mir", true),
            // It keeps `.env`, not `.env.local`.
            ("git clean -fdx -e .env", true),
            ("git clean -fdx -e /app", true),
            ("git clean -fdx -e .env app", false),
            ("git clean -fdx -e '.env*'", false),
            ("git clean -fdxe '.env*'", false),
            ("git clean -fdx --exclude='**/.env*'", false),
            ("git clean -fdx -e /app/.env -e web/.env.local", false),
            ("git clean -fdx -e app -e web/", false),
            ("git clean -fdx made", false),
            ("git clean -fdx nest/.git made none", false),
            ("git clean -fd", false),
            ("git clean -ndx", false),
            ("git clean -fdxn", false),
            ("cd made && git clean -fdx", false),
            ("git commit -m 'git clean -fdx'", false),
        ] {
            assert_eq!(cleans_env(&base, command), expected, "{command}");
        }
        // Git leaves the repository in this one alone.
        fs::remove_dir_all(base.join("app")).unwrap();
        fs::remove_dir_all(base.join("web")).unwrap();
        assert!(!cleans_env(&base, "git clean -fdx"));
        fs::remove_dir_all(&base).unwrap();
    }
}
