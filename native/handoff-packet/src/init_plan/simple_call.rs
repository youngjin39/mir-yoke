//! A hook command that does nothing but call one script below `.claude/hooks`, in any of the
//! simple spellings that earlier releases and projects wrote. Whatever this grammar does not
//! know makes the command the project's own:
//!
//! ```text
//! command    = [ prelude "&&" ] call [ "||" "true" ]
//! prelude    = "cd" git-root | NAME "=" git-root
//! call       = { VARIABLE "=" value } [ "bash" | "sh" ] script
//! script     = [ "./" | root "/" ] ".claude/hooks/" file-name
//! root       = git-root | "$CLAUDE_PROJECT_DIR" | "$PWD" | "$" NAME of the prelude
//! value      = root | plain text
//! VARIABLE   = "CLAUDE_PROJECT_DIR" | "MIR_" name
//! git-root   = "$(git rev-parse --show-toplevel)", also with " 2>/dev/null" inside
//! ```

const HOOKS: &str = ".claude/hooks/";
const GIT_ROOT: [&str; 2] = [
    "(git rev-parse --show-toplevel)",
    "(git rev-parse --show-toplevel 2>/dev/null)",
];
const PROJECT: &str = "CLAUDE_PROJECT_DIR";

#[derive(Debug, PartialEq)]
enum Part {
    Text(String),
    Variable(String),
    GitRoot,
}

#[derive(Debug, PartialEq)]
enum Token {
    And,
    Or,
    /// The parts of one word, and how many bytes of its start stand outside quotes: only an
    /// unquoted name before `=` is an assignment.
    Word(Vec<Part>, usize),
}

/// The file name of the one script that `command` calls, or `None` for any other command.
pub(super) fn script(command: &str) -> Option<String> {
    let tokens = tokens(command.trim_ascii())?;
    let mut rest = tokens.as_slice();
    if let [before @ .., Token::Or, Token::Word(word, _)] = rest
        && matches!(word.as_slice(), [Part::Text(text)] if text == "true")
    {
        rest = before;
    }
    let mut root = None;
    if let Some(at) = rest.iter().position(|token| *token == Token::And) {
        root = prelude(&rest[..at])?;
        rest = &rest[at + 1..];
    }
    while let [first, after @ ..] = rest
        && let Some((name, value)) = assignment(first)
    {
        let inert = match value {
            Value::Text(text) => text.bytes().all(|b| b.is_ascii_graphic()),
            Value::Variable(name) => known(name, root.as_deref()),
            Value::GitRoot => true,
        };
        if !inert || !(name == PROJECT || name.starts_with("MIR_")) {
            return None;
        }
        rest = after;
    }
    if let [Token::Word(word, _), after @ ..] = rest
        && matches!(word.as_slice(), [Part::Text(text)] if text == "bash" || text == "sh")
    {
        rest = after;
    }
    let [Token::Word(path, _)] = rest else {
        return None;
    };
    let file = match path.as_slice() {
        [Part::Text(text)] => text.strip_prefix("./").unwrap_or(text).strip_prefix(HOOKS),
        [base, Part::Text(text)] => {
            let based = match base {
                Part::GitRoot => true,
                Part::Variable(name) => known(name, root.as_deref()),
                Part::Text(_) => false,
            };
            text.strip_prefix('/')
                .filter(|_| based)
                .and_then(|text| text.strip_prefix(HOOKS))
        }
        _ => None,
    }?;
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.');
    (!file.is_empty() && file.chars().all(plain)).then(|| file.to_owned())
}

/// Whether the variable holds the project's root: `root` is the name that the prelude set.
fn known(name: &str, root: Option<&str>) -> bool {
    name == PROJECT || name == "PWD" || root == Some(name)
}

/// The variable that the prelude sets to the root, `Some(None)` for a `cd` to it.
fn prelude(tokens: &[Token]) -> Option<Option<String>> {
    match tokens {
        [first @ Token::Word(..)] => match assignment(first)? {
            (name, Value::GitRoot) => Some(Some(name.to_owned())),
            _ => None,
        },
        [Token::Word(cd, _), Token::Word(to, _)] => {
            let cd = matches!(cd.as_slice(), [Part::Text(text)] if text == "cd");
            (cd && *to == [Part::GitRoot]).then_some(None)
        }
        _ => None,
    }
}

enum Value<'a> {
    Text(&'a str),
    Variable(&'a str),
    GitRoot,
}

fn assignment(token: &Token) -> Option<(&str, Value<'_>)> {
    let Token::Word(parts, unquoted) = token else {
        return None;
    };
    let [Part::Text(first), more @ ..] = parts.as_slice() else {
        return None;
    };
    let (name, text) = first.split_once('=')?;
    let mut letters = name.chars();
    let named = letters
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && letters.all(|c| c.is_ascii_alphanumeric() || c == '_');
    if !named || name.len() >= *unquoted {
        return None;
    }
    let value = match (text, more) {
        (text, []) => Value::Text(text),
        ("", [Part::Variable(name)]) => Value::Variable(name),
        ("", [Part::GitRoot]) => Value::GitRoot,
        _ => return None,
    };
    Some((name, value))
}

/// Splits the command into words and the two joining operators; `None` for everything that a
/// shell could read in another way.
fn tokens(command: &str) -> Option<Vec<Token>> {
    let mut tokens = Vec::new();
    let mut rest = command;
    loop {
        rest = rest.trim_start_matches([' ', '\t']);
        if rest.is_empty() {
            return Some(tokens);
        }
        if let Some(after) = rest.strip_prefix("&&") {
            tokens.push(Token::And);
            rest = after;
        } else if let Some(after) = rest.strip_prefix("||") {
            tokens.push(Token::Or);
            rest = after;
        } else {
            let (word, after) = word(rest)?;
            // A single `&` or `|` is no operator that this grammar knows.
            if after.len() == rest.len() {
                return None;
            }
            tokens.push(word);
            rest = after;
        }
    }
}

fn word(text: &str) -> Option<(Token, &str)> {
    let mut parts: Vec<Part> = Vec::new();
    let mut unquoted = None;
    let mut length = 0;
    let mut quoted = false;
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        let after = &rest[c.len_utf8()..];
        match c {
            '"' => {
                unquoted.get_or_insert(length);
                quoted = !quoted;
                rest = after;
                continue;
            }
            '$' => {
                unquoted.get_or_insert(length);
                let (part, after) = expansion(after)?;
                parts.push(part);
                rest = after;
                continue;
            }
            ' ' | '\t' | '&' | '|' if !quoted => break,
            _ if c.is_alphanumeric() || "_-./=:,+@%".contains(c) => {}
            ' ' if quoted => {}
            // Quoting by other means, a glob, a redirect, a separator, a comment or a newline.
            _ => return None,
        }
        length += c.len_utf8();
        match parts.last_mut() {
            Some(Part::Text(text)) => text.push(c),
            _ => parts.push(Part::Text(c.into())),
        }
        rest = after;
    }
    let word = Token::Word(parts, unquoted.unwrap_or(length));
    (!quoted).then_some((word, rest))
}

/// What follows a `$`: the Git root, `NAME` or `{NAME}`.
fn expansion(text: &str) -> Option<(Part, &str)> {
    if let Some(after) = GIT_ROOT.iter().find_map(|root| text.strip_prefix(root)) {
        return Some((Part::GitRoot, after));
    }
    let (body, braced) = match text.strip_prefix('{') {
        Some(body) => (body, true),
        None => (text, false),
    };
    let end = body
        .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .unwrap_or(body.len());
    let (name, after) = body.split_at(end);
    let after = if braced {
        after.strip_prefix('}')?
    } else {
        after
    };
    (!name.is_empty()).then(|| (Part::Variable(name.to_owned()), after))
}

#[cfg(test)]
mod tests {
    use super::script;

    const ROOT: &str = r#"project_root="$(git rev-parse --show-toplevel)" && "#;

    #[test]
    fn every_simple_spelling_names_its_script() {
        for command in [
            ".claude/hooks/x.sh",
            "./.claude/hooks/x.sh",
            "  bash .claude/hooks/x.sh ",
            "sh \".claude/hooks/x.sh\"",
            r#""$CLAUDE_PROJECT_DIR"/.claude/hooks/x.sh"#,
            r#""${CLAUDE_PROJECT_DIR}/.claude/hooks/x.sh""#,
            r#"bash "$CLAUDE_PROJECT_DIR/.claude/hooks/x.sh""#,
            r#"bash "$(git rev-parse --show-toplevel)/.claude/hooks/x.sh""#,
            r#""$(git rev-parse --show-toplevel 2>/dev/null)/.claude/hooks/x.sh""#,
            r#"MIR_RUNTIME=codex bash "$(git rev-parse --show-toplevel)/.claude/hooks/x.sh""#,
            r#"CLAUDE_PROJECT_DIR="$(git rev-parse --show-toplevel)" .claude/hooks/x.sh"#,
            r#"cd "$(git rev-parse --show-toplevel)" && CLAUDE_PROJECT_DIR="$PWD" .claude/hooks/x.sh"#,
            ".claude/hooks/x.sh || true",
        ] {
            assert_eq!(script(command).as_deref(), Some("x.sh"), "{command}");
        }
        for call in [
            r#""$project_root/.claude/hooks/x.sh""#,
            r#"CLAUDE_PROJECT_DIR="$project_root" MIR_CODEX_MAIN=1 bash "$project_root/.claude/hooks/x.sh""#,
            r#"MIR_RUNTIME=codex "${project_root}/.claude/hooks/x.sh" || true"#,
        ] {
            assert_eq!(script(&format!("{ROOT}{call}")).as_deref(), Some("x.sh"));
        }
    }

    #[test]
    fn a_command_that_does_anything_else_is_the_projects_own() {
        for command in [
            "",
            "bash",
            "true",
            "echo x && .claude/hooks/x.sh",
            ".claude/hooks/x.sh && echo x",
            ".claude/hooks/x.sh; echo x",
            ".claude/hooks/x.sh\necho x",
            ".claude/hooks/x.sh | tee log",
            ".claude/hooks/x.sh > log",
            ".claude/hooks/x.sh 2>/dev/null",
            ".claude/hooks/x.sh &",
            ".claude/hooks/x.sh || exit 0",
            ".claude/hooks/x.sh || true || true",
            ".claude/hooks/x.sh --flag",
            "bash -e .claude/hooks/x.sh",
            "bash .claude/hooks/x.sh .claude/hooks/y.sh",
            "python3 .claude/hooks/x.sh",
            "source .claude/hooks/x.sh",
            ".claude/hooks/lib/x.sh",
            ".claude/hooks/../x.sh",
            "other/.claude/hooks/x.sh",
            "/.claude/hooks/x.sh",
            r#""$HOME/.claude/hooks/x.sh""#,
            r#""$project_root/.claude/hooks/x.sh""#,
            r#"project_root="$HOME" && "$project_root/.claude/hooks/x.sh""#,
            r#"cd /tmp && .claude/hooks/x.sh"#,
            r#"cd "$(git rev-parse --show-toplevel)" && cd "$(git rev-parse --show-toplevel)" && .claude/hooks/x.sh"#,
            r#""$(cat list)/.claude/hooks/x.sh""#,
            "PATH=/other .claude/hooks/x.sh",
            "BASH_ENV=other.sh bash .claude/hooks/x.sh",
            r#""MIR_RUNTIME=codex" .claude/hooks/x.sh"#,
            "MIR_RUNTIME=$SECRET .claude/hooks/x.sh",
            ".claude/hooks/x*.sh",
            "'.claude/hooks/x.sh'",
            ".claude/hooks/x\\.sh",
            ".claude/hooks/`x`.sh",
            "\".claude/hooks/x.sh",
        ] {
            assert_eq!(script(command), None, "{command}");
        }
    }
}
