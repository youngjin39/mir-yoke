//! Reads the text of a shell command as Bash does, for the gates that look for one program in it.
//! The text is data: nothing here starts a program.
//!
//! The gates catch slips, they are no sandbox: `echo ... | bash`, `bash <(...)`, `find -exec` and
//! `ssh` are not read.
//!
//! Two repositories hold this file with the same bytes; a change in one belongs in the other, too.
use std::ops::Range;

/// The longest spelling first.
const OPERATORS: &[&str] = &[
    "<<<", "<<", ">>", "<&", ">&", ">|", "<>", "&&", "||", ";", "&", "|", "(", ")", "<", ">", "\n",
];
const BOUNDARIES: &[&str] = &[";", "&", "&&", "|", "||", "(", ")", "\n"];
const SHELLS: &[&str] = &["sh", "bash", "zsh", "dash", "ksh"];
/// How deep quoted substitutions can stand in each other; deeper ones are not read.
const DEPTH: usize = 12;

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
                words.first().is_some_and(|v| v == "push")
                    && words
                        .iter()
                        .any(|v| v == "-f" || v.starts_with("--force") || v.starts_with('+'))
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
fn git<'a>(name: &str, args: &'a [String]) -> &'a [String] {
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

/// Whether the command runs the program, also in a substitution, in a text that a shell, `eval` or
/// `trap` runs, and behind a program that starts another one. `None` when a quote is not closed or
/// the text ends with a lone backslash.
pub fn runs(command: &str, search: Search) -> Option<bool> {
    let left = command.len().saturating_mul(16).saturating_add(4096);
    Reader { search, left }.text(command).ok()
}

struct Reader {
    search: Search,
    /// How many bytes of texts in texts may still be read. An ordinary command needs a small part;
    /// the limit keeps a built one from taking minutes or the whole stack.
    left: usize,
}

impl Reader {
    fn text(&mut self, command: &str) -> Result<bool, ()> {
        let read = read(command);
        if self.inner(&read.inner)? {
            return Ok(true);
        }
        let mut piped = None;
        let mut words = Vec::new();
        for token in read.tokens {
            if token.operator && BOUNDARIES.contains(&token.text.as_str()) {
                let stdin = input(&words, piped.take());
                if self.command(&words, stdin.as_deref()) {
                    return Ok(true);
                }
                piped = stdin.filter(|_| token.text == "|" || words.is_empty());
                words.clear();
            } else {
                words.push(token);
            }
        }
        if !read.complete {
            return Err(());
        }
        let stdin = input(&words, piped);
        Ok(self.command(&words, stdin.as_deref()))
    }

    fn inner(&mut self, texts: &[Inner]) -> Result<bool, ()> {
        for text in texts {
            if match text {
                Inner::Commands(text) => self.has_room(text) && self.text(text)?,
                Inner::Data(text) => self.has_room(text) && self.inner(&substitutions(text))?,
            } {
                return Ok(true);
            }
        }
        Ok(false)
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

    fn command(&mut self, words: &[Token], stdin: Option<&str>) -> bool {
        let mut clean = Vec::new();
        let mut i = 0;
        while let Some(token) = words.get(i) {
            // Every operator that is no boundary is a redirection, and one word belongs to it.
            i += 1 + usize::from(token.operator);
            if !token.operator {
                clean.push(token.text.clone());
            }
        }
        let mut clean = clean.as_slice();
        while let Some(first) = clean.first() {
            let mut name = basename(first);
            // zsh takes any letter in a name.
            let assignment = first.split_once('=').is_some_and(|(name, _)| {
                name.starts_with(|c: char| c.is_alphabetic() || c == '_')
                    && name.chars().all(|c| c.is_alphanumeric() || c == '_')
            });
            if !assignment && self.search.finds(name, &clean[1..]) {
                return true;
            }
            if ["uv", "poetry"].contains(&name) && clean.get(1).is_some_and(|v| v == "run") {
                clean = &clean[1..];
                name = "uv run";
            }
            let before = if assignment {
                Some((&[] as &[&str], 0))
            } else if name == "perl" {
                // `perl -e 'alarm shift; exec @ARGV' 5 x`, the `timeout` of a Mac.
                let code = clean
                    .get(2)
                    .filter(|v| v.contains("alarm") && v.contains("exec"));
                code.map(|v| (&["-e"] as &[&str], usize::from(v.contains("shift"))))
            } else {
                wrapper(name)
            };
            let Some((options, operands)) = before else {
                break;
            };
            clean = &clean[1..];
            while clean.first().is_some_and(|v| v.starts_with('-')) {
                let option = clean[0].as_str();
                clean = &clean[1..];
                if name == "command" && matches!(option, "-v" | "-V") {
                    return false;
                }
                if options.contains(&option) && !clean.is_empty() {
                    let value = &clean[0];
                    clean = &clean[1..];
                    if name == "env"
                        && ["-S", "--split-string"].contains(&option)
                        && self.runs(value)
                    {
                        return true;
                    }
                }
            }
            clean = clean.get(operands..).unwrap_or(&[]);
        }
        let Some(first) = clean.first() else {
            return false;
        };
        let name = basename(first);
        let args = &clean[1..];
        if ["eval", "trap"].contains(&name) {
            // The signals of `trap` are further words of the text; that changes no answer.
            let text: Vec<&str> = args
                .iter()
                .map(String::as_str)
                .skip_while(|v| v.starts_with('-'))
                .collect();
            return self.runs(&text.join(" "));
        }
        if !SHELLS.contains(&name) {
            return false;
        }
        match shell_code(args) {
            Code::Text(code) => self.runs(code),
            // With a script file the input is data.
            Code::File(file, args) => self.search.finds(basename(file), args),
            Code::Input => stdin.is_some_and(|code| self.runs(code)),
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

/// The words that stand before a program: the options of each that take a value, and how many
/// words of its own follow the options.
fn wrapper(name: &str) -> Option<(&'static [&'static str], usize)> {
    Some(match name {
        "then" | "do" | "else" | "elif" | "if" | "while" | "until" | "!" | "{" | "coproc"
        | "time" | "command" | "builtin" | "nohup" | "setsid" => (&[], 0),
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
        // A substitution that wrote nothing, and the 2 of `2>x gh`.
        "_" => (&[], 0),
        _ if !name.is_empty() && name.bytes().all(|b| b.is_ascii_digit()) => (&[], 0),
        _ => return None,
    })
}

enum Code<'a> {
    Text(&'a str),
    File(&'a str, &'a [String]),
    Input,
}

/// Where a shell with these arguments takes its commands from.
fn shell_code(args: &[String]) -> Code<'_> {
    let (mut text, mut input) = (false, false);
    let mut i = 0;
    while let Some(option) = args.get(i).filter(|v| v.starts_with(['-', '+'])) {
        i += 1;
        if option.starts_with("--") {
            i += usize::from(["--rcfile", "--init-file"].contains(&option.as_str()));
        } else {
            // Each o names an option in a word of its own: `-euo pipefail`.
            i += option.matches(['o', 'O']).count();
            text |= option.starts_with('-') && option.contains('c');
            input |= option.starts_with('-') && option.contains('s');
        }
    }
    match args.get(i) {
        Some(code) if text => Code::Text(code),
        Some(file) if !input => Code::File(file, &args[i + 1..]),
        _ => Code::Input,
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
    tokens: Vec<Token>,
    inner: Vec<Inner>,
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
                let Some(next) = next else { return out };
                if next != '\n' {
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
                i += 1;
                loop {
                    let Some(&c) = chars.get(i) else { return out };
                    if c == '"' {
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
                        out.inner.push(inner);
                        i = end;
                    } else {
                        word.push(c);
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
                    out.inner.push(inner);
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
                out.word(word.take());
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
                            out.inner.push(Inner::Data(body.clone()));
                        }
                        out.tokens[at].text = body;
                        i = end;
                    }
                }
            }
        }
    }
    out.word(word);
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
            '"' => loop {
                match *chars.get(i)? {
                    '"' => {
                        i += 1;
                        break;
                    }
                    '\\' => i += 2,
                    '$' if chars.get(i + 1) == Some(&'(') => i = closing(chars, i + 2, depth + 1)?,
                    _ => i += 1,
                }
            },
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
            ">$(mktemp) %",
            "/usr/bin/%",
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
            "env -S '%'",
            "bash <<EOF\n%\nEOF",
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
            "nice -n 5 %",
            "nice -5 %",
            "stdbuf -o L %",
            "caffeinate -t 5 %",
            "timeout 5s %",
            "timeout -s KILL -k 1s 5s %",
            "gtimeout 5 %",
            "perl -e 'alarm shift; exec @ARGV' $T %",
            "perl -e 'alarm 5; exec' %",
            "uv run --with x %",
            "poetry run %",
            "$(command -v time) %",
        ];
        all(&rows, Some(true));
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
            "true >|x %",
            "echo $(date) %",
            "command -v %",
            "timeout 5s ls %",
            "nice -n 5 ls %",
            "caffeinate -t 5 ls %",
            "eval 'echo \"%\"'",
            "trap - EXIT",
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
            "echo x\\",
            "echo \"x\\",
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
