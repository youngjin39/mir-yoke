//! Yoke's own advisory, without shell or interpreter dependencies.
//!
//! Parity is frozen under en_US.UTF-8: count Unicode scalars, remove command-
//! substitution NULs and trailing LF, then lowercase before tokenizing. Python
//! Unicode word characters (except underscore) are categories L and N, not the
//! regex crate's broader Unicode word class (which also admits combining marks).
//! Unicode database versions beyond the frozen inputs are intentionally unpinned.
use handoff_packet::{
    mir_core::context::is_korean,
    project_policy::{Family, read_family},
};
use regex::Regex;
use serde_json::{Map, Value};
use std::{
    fs,
    io::{self, Read},
    path::Path,
};

const INVALID: &str = "[UserPromptSubmit] WARNING: Invalid prompt payload or Python unavailable; context retrieval skipped.\n";
const UNREADABLE: &str =
    "[UserPromptSubmit] WARNING: Prompt payload unavailable; context retrieval skipped.\n";
const STOPWORDS: &str = "a an the is it in on at to for of and or but be are was were been by with as this that these those from into how what why when where which do does did have has had not no all if its i we you he she they them their our my your can will would could should may about up out over then so than more also just some any such each both";

// The first command is the default; a project policy may select another from this list.
const COMMANDS: &[&str] = &["scripts/mir.sh", "uv run mir"];

fn command(fields: Map<String, Value>) -> Result<&'static str, &'static str> {
    match fields.get("command") {
        None => Ok(COMMANDS[0]),
        Some(value) => COMMANDS
            .iter()
            .copied()
            .find(|command| value.as_str() == Some(command))
            .ok_or("invalid command"),
    }
}

/// The standalone ADRs, decision IDs and file names of a plugin prompt, in their order, at most six.
/// They hold only letters, digits and `_ . / -`, so the advised command needs no quoting.
fn references(prompt: &str) -> Vec<&str> {
    let Ok(pattern) = Regex::new(concat!(
        r"(?i)(?:^|[^\p{L}\d_./-])(adr-\d+|d-\d{3,}|",
        r"/?(?:[\p{L}\d_.-]+/)*[\p{L}\d_.-]+\.",
        r"(?:md|rs|py|sh|ps1|json|jsonl|toml|yaml|yml|ts|tsx|js|jsx|mjs|txt|lock|sql|html|css))",
        r"(?:$|[^\p{L}\d_])",
    )) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    let mut start = 0;
    // The separator behind one reference can be the one before the next, so the search goes on there.
    while found.len() < 6
        && let Some(reference) = pattern
            .captures_at(prompt, start)
            .and_then(|captures| captures.get(1))
    {
        // A leading dash would read as an option of the command.
        let name = reference.as_str().trim_start_matches('-');
        if !found.contains(&name) {
            found.push(name);
        }
        start = reference.end();
    }
    found
}

/// The words of a message that came through a channel of Claude Code, which wraps them in
/// `<channel source="...">`. They are words of a person; the attributes are not.
fn channel_words(prompt: &str) -> Option<&str> {
    let mut rest = prompt.trim().strip_prefix("<channel ")?;
    // A value may hold a closing sign.
    while let Some(at) = rest.find(['"', '>']) {
        let (sign, behind) = rest[at..].split_at(1);
        if sign == ">" {
            // Two messages in one prompt: the attributes of the second would read as words.
            return behind
                .strip_suffix("</channel>")
                .filter(|words| !words.contains("<channel "))
                .map(str::trim);
        }
        rest = behind.split_once('"')?.1;
    }
    None
}

pub fn run(
    mut input: impl Read,
    policy: Result<Option<Vec<u8>>, &'static str>,
    plugin_project: Option<&Path>,
) -> (String, &'static str) {
    let family = match policy {
        Ok(bytes) => read_family(bytes.as_deref(), "prompt_submit", &["command"], command),
        Err(reason) => Family::Invalid(reason),
    };
    let command = match family {
        Family::Absent => COMMANDS[0],
        Family::Valid(command) => command,
        Family::Invalid(reason) => {
            let message = Value::String(format!(
                "harness/project-policy.json (prompt_submit): {reason}"
            ));
            return (
                format!("{{\"continue\": true, \"systemMessage\": {message}}}\n"),
                "",
            );
        }
    };
    if command == COMMANDS[0]
        && plugin_project.is_some_and(|project| {
            fs::symlink_metadata(project.join(command))
                .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
        })
    {
        return (String::new(), "");
    }
    let mut bytes = Vec::new();
    if input.read_to_end(&mut bytes).is_err() {
        return (String::new(), UNREADABLE);
    }
    // Bash variables cannot hold NUL, including NUL outside the JSON string.
    bytes.retain(|b| *b != 0);
    let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
        return (String::new(), INVALID);
    };
    let Some(object) = value.as_object() else {
        return (String::new(), INVALID);
    };
    // Additional hook envelope fields are deliberately ignored.
    let prompt = match object.get("prompt") {
        None => "",
        Some(Value::String(prompt)) => prompt.as_str(),
        Some(_) => return (String::new(), INVALID),
    };
    let prompt = prompt.replace('\0', "");
    let prompt = prompt.trim_end_matches('\n');
    let prompt = channel_words(prompt).unwrap_or(prompt);
    if prompt.chars().count() < 40 {
        return (String::new(), "");
    }
    if prompt.trim_start().starts_with(['/', '<']) {
        return (String::new(), "");
    }
    if plugin_project.is_some() {
        let references = references(prompt);
        if references.is_empty() {
            return (String::new(), "");
        }
        let advisory = Value::String(advisory(command, &references));
        return (
            format!(
                "{{\"hookSpecificOutput\": {{\"hookEventName\": \"UserPromptSubmit\", \"additionalContext\": {advisory}}}}}\n"
            ),
            "",
        );
    }
    let Ok(tokens) = Regex::new(r"[\p{L}\p{N}]+") else {
        return (
            String::new(),
            "[UserPromptSubmit] WARNING: Prompt tokenization unavailable; context retrieval skipped.\n",
        );
    };
    let lower = prompt.to_lowercase();
    let terms: Vec<_> = tokens
        .find_iter(&lower)
        .map(|token| token.as_str())
        .filter(|token| {
            // Many Korean words have two syllables.
            let least = if token.chars().all(is_korean) { 2 } else { 3 };
            token.chars().count() >= least && !STOPWORDS.split_whitespace().any(|s| s == *token)
        })
        .take(6)
        .collect();
    if terms.is_empty() {
        return (String::new(), "");
    }
    (format!("{}\n", advisory(command, &terms)), "")
}

fn advisory(command: &str, query: &[&str]) -> String {
    format!(
        "[context-pull] Candidate retrieval: {command} context pull \"{}\"",
        query.join(" ")
    )
}
