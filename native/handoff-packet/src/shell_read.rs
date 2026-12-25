//! Reads the text of a shell command as Bash does, for the gates that look at the programs in it.
//! The text is data: nothing here starts a program.
//!
//! The gates catch slips, they are no sandbox: `echo ... | bash`, `bash <(...)`, `find -exec`,
//! `parallel` and `ssh` are not read, and of the programs that take a command as a text only the
//! ones of `shell_texts` are: not `tar --to-command` or `tmux new-session`.
//!
//! Two repositories hold this file with the same bytes; a change in one belongs in the other, too.
use std::ops::Range;

/// The longest spelling first.
const OPERATORS: &[&str] = &[
    "<<<", "&>>", "<<", ">>", "<&", ">&", ">|", "<>", "&>", "&&", "||", ";", "&", "|", "(", ")",
    "<", ">", "\n",
];
const BOUNDARIES: &[&str] = &[";", "&", "&&", "|", "||", "(", ")", "\n"];
pub const SHELLS: &[&str] = &["sh", "bash", "zsh", "dash", "ksh"];
/// How deep quoted substitutions can stand in each other; deeper ones are not read.
const DEPTH: usize = 12;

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
    /// `git push` with force to `main`, `master` or a release
    ForcePush,
    /// `git` that writes the history of a shared branch anew
    Rewrite,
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
            Self::ForcePush => {
                let words = git(name, args);
                let mut value = false;
                words.first().is_some_and(|v| v == "push")
                    && words.iter().any(|v| {
                        let skip = value;
                        // `-o` is the only short flag with a value: the rest of its word, or the
                        // next word.
                        let flags = v.strip_prefix('-').filter(|v| !v.starts_with('-'));
                        let flags = flags.unwrap_or("");
                        value = !skip && flags.split_once('o').is_some_and(|(_, v)| v.is_empty());
                        let flags = flags.split('o').next().unwrap_or("");
                        !skip
                            && (flags.contains('f')
                                || v.starts_with("--force")
                                || v.starts_with('+'))
                    })
                    && words
                        .iter()
                        .any(|v| ["main", "master", "release"].iter().any(|b| v.contains(b)))
            }
            Self::Rewrite => match git(name, args) {
                [reset, hard, to, ..] if reset == "reset" && hard == "--hard" => {
                    to.starts_with("origin")
                }
                [rebase, to @ ..] if rebase == "rebase" => to.iter().any(|v| v.contains("main")),
                [first, ..] => ["filter-branch", "filter-repo"].contains(&first.as_str()),
                [] => false,
            },
            Self::Program(names) => names.contains(&name),
        }
    }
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
pub fn runs(command: &str, search: Search) -> Option<bool> {
    starts(command, (), |start, ()| {
        search.finds(start.name, start.args)
    })
}

/// Shows `see` every start of a program, until it answers `true`: also in a substitution, in a text
/// that a shell, `eval` or `trap` runs, and behind a program that starts another one. `None` when a
/// quote is not closed.
///
/// The starts come in the order in which Bash runs them. `state` is what the gate knows of the
/// shell; a shell in the command works on a copy of it.
pub fn starts<S: Clone>(
    command: &str,
    state: S,
    see: impl FnMut(&Start, &mut S) -> bool,
) -> Option<bool> {
    let left = command.len().saturating_mul(4).saturating_add(1 << 16);
    Reader { see, state, left }.text(command).ok()
}

struct Reader<S, F> {
    see: F,
    state: S,
    /// How many bytes of texts in texts may still be read. An ordinary command needs a small part;
    /// the limit keeps a built one from taking minutes or the whole stack.
    left: usize,
}

impl<S: Clone, F: FnMut(&Start, &mut S) -> bool> Reader<S, F> {
    fn text(&mut self, command: &str) -> Result<bool, ()> {
        let mut read = read(command);
        // The text of a heredoc comes last in its line, but it belongs to its command.
        read.inner.sort_by_key(|(at, _)| *at);
        let mut inner = read.inner.into_iter().peekable();
        let mut complete = read.complete;
        let mut piped = None;
        let mut words = Vec::new();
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
                for text in substitutions(&text) {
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
    };
    let mut word: Option<String> = None;
    // The heredocs of this line, with the place of their text in the tokens.
    let mut labels: Vec<(usize, Label)> = Vec::new();
    let mut arithmetic = false;
    // Behind a `$(` without its end every further search would run to the end of the text, too.
    let mut closed = true;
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
                    } else if let Some((inner, end)) = substitution(&chars, i, &mut closed) {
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
                if let Some((inner, end)) = substitution(&chars, i, &mut closed) {
                    // One word stands for what it writes.
                    word.get_or_insert_default().push('_');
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
fn substitution(chars: &[char], i: usize, closed: &mut bool) -> Option<(Inner, usize)> {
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
    if !*closed || chars[i] != '$' || chars.get(i + 1) != Some(&'(') {
        return None;
    }
    let Some(end) = closing(chars, i + 2, 0) else {
        *closed = false;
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

/// The substitutions in a text that is no command itself.
fn substitutions(text: &str) -> Vec<Inner> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut closed = true;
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
    out
}

/// The place behind the `)` of a `$(` whose text begins at `i`.
fn closing(chars: &[char], mut i: usize, depth: usize) -> Option<usize> {
    if depth > DEPTH {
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
                        '$' if chars.get(i + 1) == Some(&'(') => closing(chars, i + 2, depth + 1)?,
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

    /// Each row for every program, which stands for the `%`.
    fn all(rows: &[&str], expected: Option<bool>) {
        for row in rows {
            for (program, search) in [
                ("codex exec x", Search::CodexExec),
                ("gh pr merge 42", Search::Merge),
                ("git push -f origin main", Search::ForcePush),
                ("git reset --hard origin/main", Search::Rewrite),
                ("rm x", Search::Program(&["shred", "rm"])),
            ] {
                let command = row.replace('%', program);
                assert_eq!(runs(&command, search), expected, "{command}");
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
        assert_eq!(runs("gh pr \"m\\erge\"", Search::Merge), Some(false));
        assert_eq!(runs("g'h' \"p\"r m\\erge", Search::Merge), Some(true));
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
            ("git push origin main --force", Search::ForcePush, true),
            (
                "git push --force-with-lease origin 'master'",
                Search::ForcePush,
                true,
            ),
            ("git push origin +HEAD:release/1.0", Search::ForcePush, true),
            ("git push +main", Search::ForcePush, true),
            ("git -C x push -f origin main", Search::ForcePush, true),
            ("git push -fu origin main", Search::ForcePush, true),
            ("git push -4uf origin main", Search::ForcePush, true),
            ("git push -fo x origin main", Search::ForcePush, true),
            ("git push -o x -f origin main", Search::ForcePush, true),
            // The value of `-o` holds no flags.
            ("git push -of origin main", Search::ForcePush, false),
            ("git push -uoff origin main", Search::ForcePush, false),
            ("git push -uo -f origin main", Search::ForcePush, false),
            (
                "git push --follow-tags origin main",
                Search::ForcePush,
                false,
            ),
            ("git push origin main", Search::ForcePush, false),
            ("git push -f origin dev", Search::ForcePush, false),
            ("git push -f origin dev;echo main", Search::ForcePush, false),
            ("git push origin main;echo -f", Search::ForcePush, false),
            ("git stash push -f main", Search::ForcePush, false),
            ("git -C main push -f origin dev", Search::ForcePush, false),
            ("git -C x reset --hard origin/main", Search::Rewrite, true),
            ("git -c a=b rebase --onto main x", Search::Rewrite, true),
            ("git -C x filter-branch --all", Search::Rewrite, true),
            ("git --no-pager filter-repo", Search::Rewrite, true),
            ("git reset --hard HEAD", Search::Rewrite, false),
            ("git reset --soft origin/main", Search::Rewrite, false),
            ("git rebase dev;echo main", Search::Rewrite, false),
            ("git -C main rebase dev", Search::Rewrite, false),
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
            assert_eq!(runs(command, search), Some(expected), "{command}");
        }
    }

    /// What a gate sees of a command, one start behind the other.
    fn seen(command: &str) -> Vec<String> {
        let mut out = Vec::new();
        starts(command, (), |start, ()| {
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
        ] {
            let found = starts(command, false, |start, loaded| {
                *loaded |= start.name == "load";
                *loaded && start.name == "use"
            });
            assert_eq!(found, Some(expected), "{command}");
        }
    }

    // Without the limit a deep text could need the whole stack.
    #[test]
    fn texts_in_texts_have_a_limit() {
        for (depth, expected) in [(100, true), (3_000, false)] {
            let command = "eval ".repeat(depth) + "rm x";
            assert_eq!(runs(&command, Search::Program(&["rm"])), Some(expected));
        }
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
}
