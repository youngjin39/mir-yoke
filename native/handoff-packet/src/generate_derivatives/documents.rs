use super::{
    GENERATOR,
    paths::{Failure, failure},
};
use crate::python_json::{is_python_space, python_strip};
use regex::Regex;
use std::{collections::BTreeMap, fmt::Write as _, path::Path, sync::LazyLock};

mod scalars {
    //! Bounded YAML scalar decoding for role description fields.

    fn non_string_plain(value: &str) -> bool {
        use super::{LazyLock, Regex};
        static NON_STRING: LazyLock<Option<Regex>> = LazyLock::new(|| {
            Regex::new(r"\A(?x:(?:(?:yes|Yes|YES|no|No|NO
                    |true|True|TRUE|false|False|FALSE
                    |on|On|ON|off|Off|OFF))|(?:(?: ~
                    |null|Null|NULL
                    | ))|(?:(?:[-+]?(?:[0-9][0-9_]*)\.[0-9_]*(?:[eE][-+][0-9]+)?
                    |\.[0-9][0-9_]*(?:[eE][-+][0-9]+)?
                    |[-+]?[0-9][0-9_]*(?::[0-5]?[0-9])+\.[0-9_]*
                    |[-+]?\.(?:inf|Inf|INF)
                    |\.(?:nan|NaN|NAN)))|(?:(?:[-+]?0b[0-1_]+
                    |[-+]?0[0-7_]+
                    |[-+]?(?:0|[1-9][0-9_]*)
                    |[-+]?0x[0-9a-fA-F_]+
                    |[-+]?[1-9][0-9_]*(?::[0-5]?[0-9])+))|(?:(?:[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]
                    |[0-9][0-9][0-9][0-9] -[0-9][0-9]? -[0-9][0-9]?
                     (?:[Tt]|[\x20\t]+)[0-9][0-9]?
                     :[0-9][0-9] :[0-9][0-9] (?:\.[0-9]*)?
                     (?:[\x20\t]*(?:Z|[-+][0-9][0-9]?(?::[0-9][0-9])?))?))|(?:(?:<<))|(?:(?:=))|(?:(?:!|&|\*)))\z").ok()
        });
        NON_STRING.as_ref().is_none_or(|rule| rule.is_match(value))
    }

    fn indentation(line: &str) -> Result<usize, &'static str> {
        let prefix = &line[..line.len() - line.trim_start_matches([' ', '\t']).len()];
        if prefix.contains('\t') {
            return Err("tab indentation");
        }
        Ok(prefix.len())
    }

    fn fold(text: &str) -> String {
        let mut lines = text.split('\n').map(|line| line.trim_matches([' ', '\t']));
        let mut previous = lines.next().unwrap_or("");
        let mut result = previous.to_owned();
        for line in lines {
            if line.is_empty() {
                result.push('\n');
            } else if !previous.is_empty() {
                result.push(' ');
            }
            result.push_str(line);
            previous = line;
        }
        result
    }

    pub(super) fn parse(
        lines: &[&str],
        index: &mut usize,
        value: &str,
    ) -> Result<String, &'static str> {
        if value.starts_with('\t') {
            return Err("tab indentation");
        }
        let validate = |text: &str| {
            if text.chars().any(|ch| {
                !matches!(ch, '\t' | '\n' | '\r' | ' '..='~' | '\u{85}'
                    | '\u{a0}'..='\u{d7ff}' | '\u{e000}'..='\u{fffd}'
                    | '\u{10000}'..='\u{10ffff}')
                    || matches!(ch, '\u{feff}' | '\u{85}' | '\u{2028}' | '\u{2029}')
            }) {
                Err("unsupported source character")
            } else {
                Ok(())
            }
        };
        validate(value)?;
        for line in &lines[*index..] {
            if !line.is_empty() && !line.starts_with([' ', '\t']) {
                break;
            }
            validate(line)?;
        }
        let raw_value = value;
        let value = value.trim_matches([' ', '\t']);
        if value.is_empty() {
            for line in &lines[*index..] {
                if line.starts_with('#') {
                    continue;
                }
                if !line.is_empty() && !line.starts_with([' ', '\t']) {
                    break;
                }
                if !line.trim_matches([' ', '\t']).is_empty() {
                    return Err("next-line value");
                }
            }
            return Ok(String::new());
        }
        if value.starts_with(['>', '|']) {
            if ![">", ">-", "|", "|-"].contains(&value) {
                return Err("unsupported block indicator");
            }
            let mut block = Vec::new();
            let mut indent = None;
            while let Some(line) = lines.get(*index) {
                if !line.is_empty() && !line.starts_with([' ', '\t']) {
                    if line.starts_with('#') {
                        return Err("comment after block");
                    }
                    break;
                }
                let width = indentation(line)?;
                if !line.trim_matches([' ', '\t']).is_empty() {
                    let base = *indent.get_or_insert(width);
                    if width < base {
                        return Err("inconsistent block indentation");
                    }
                }
                block.push(*line);
                *index += 1;
            }
            if indent.is_none() && block.iter().any(|line| !line.is_empty()) {
                return Err("undetected block indentation");
            }
            let indent = indent.unwrap_or(0);
            for line in &block {
                if !line.trim_matches([' ', '\t']).is_empty() {
                    break;
                }
                if line.len() > indent {
                    return Err("leading block indentation");
                }
            }
            let block: Vec<_> = block
                .iter()
                .map(|line| line.get(indent..).unwrap_or(""))
                .collect();
            if value.starts_with('>')
                && (block.first().is_some_and(|line| line.is_empty())
                    || block.iter().any(|line| {
                        !line.is_empty()
                            && (line.starts_with([' ', '\t']) || line.ends_with([' ', '\t']))
                    }))
            {
                return Err("complex folded scalar");
            }
            let joined = block.join("\n");
            let text = joined.trim_end_matches('\n');
            let mut text = if value.starts_with('>') {
                fold(text)
            } else {
                text.to_owned()
            };
            if !value.ends_with('-') && !text.is_empty() {
                text.push('\n');
            }
            return Ok(text);
        }
        if value.starts_with(['\'', '"']) {
            let quote = if value.starts_with('\'') { '\'' } else { '"' };
            let mut text: Vec<char> = value[1..].chars().collect();
            let mut result = String::new();
            let mut position = 0;
            loop {
                if position == text.len() {
                    let line = lines.get(*index).ok_or("unterminated quoted scalar")?;
                    validate(line)?;
                    indentation(line)?;
                    text.push('\n');
                    text.extend(line.trim_matches([' ', '\t']).chars());
                    *index += 1;
                }
                let ch = text[position];
                position += 1;
                if ch == quote {
                    if quote == '\'' && text.get(position) == Some(&'\'') {
                        result.push('\'');
                        position += 1;
                        continue;
                    }
                    if text[position..].iter().any(|ch| !matches!(ch, ' ' | '\t')) {
                        return Err("trailing quoted content");
                    }
                    return Ok(result);
                }
                if ch == '\\' && quote == '"' {
                    if position == text.len() {
                        let line = lines.get(*index).ok_or("unterminated escape")?;
                        validate(line)?;
                        indentation(line)?;
                        text.push('\n');
                        text.extend(line.trim_matches([' ', '\t']).chars());
                        *index += 1;
                    }
                    let escape = text[position];
                    position += 1;
                    result.push(match escape {
                        'n' => '\n',
                        't' => '\t',
                        '"' => '"',
                        '\\' => '\\',
                        '/' => '/',
                        '\n' => {
                            if position == text.len() {
                                return Err("escaped break before empty line");
                            }
                            continue;
                        }
                        _ => return Err("unknown escape"),
                    });
                } else if ch == '\n' {
                    let mut blanks = usize::from(position == text.len());
                    while position == text.len() && *index < lines.len() {
                        let line = lines[*index];
                        validate(line)?;
                        indentation(line)?;
                        *index += 1;
                        if !line.trim_matches([' ', '\t']).is_empty() {
                            text.extend(line.trim_matches([' ', '\t']).chars());
                            break;
                        }
                        blanks += 1;
                    }
                    result.truncate(result.trim_end_matches([' ', '\t']).len());
                    if blanks == 0 {
                        result.push(' ');
                    } else {
                        result.push_str(&"\n".repeat(blanks));
                    }
                } else {
                    result.push(ch);
                }
            }
        }
        if value.starts_with(['&', '!', '*', '[', '{']) {
            return Err("unsupported scalar");
        }
        fn plain(line: &str) -> Result<(&str, bool), &'static str> {
            let mut content = line;
            let mut comment = false;
            for (i, ch) in line.char_indices() {
                if ch == '#' && (i == 0 || line[..i].ends_with([' ', '\t'])) {
                    content = &line[..i];
                    comment = true;
                    break;
                }
            }
            if content.contains('\t') {
                return Err("plain tab");
            }
            content = content.trim_end_matches(' ');
            if content.contains(": ") || content.ends_with(':') {
                return Err("plain colon");
            }
            if comment && content.is_empty() {
                return Err("comment-only scalar");
            }
            Ok((content, comment))
        }
        let (first, mut commented) = plain(raw_value)?;
        if first.starts_with([
            ',', '[', ']', '{', '}', '#', '&', '*', '!', '|', '>', '"', '\'', '%', '@', '`',
        ]) || (first.starts_with(['-', '?', ':'])
            && (first.len() == 1 || first.as_bytes()[1] == b' '))
        {
            return Err("unsupported plain syntax");
        }
        let mut parts = vec![first];
        while let Some(line) = lines.get(*index) {
            if !line.is_empty() && !line.starts_with([' ', '\t']) {
                break;
            }
            indentation(line)?;
            let line = line.trim_start_matches(' ');
            if commented && !line.is_empty() {
                return Err("continuation after comment");
            }
            let (part, comment) = plain(line)?;
            parts.push(part);
            commented |= comment;
            *index += 1;
        }
        let result = fold(parts.join("\n").trim_end_matches('\n'));
        if non_string_plain(&result) {
            return Err("non-string plain scalar");
        }
        Ok(result)
    }
}

static FRONTMATTER: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?s)^---[\s\x1c-\x1f]*\n(.*?)\n---[\s\x1c-\x1f]*(?:\n|\z)").ok());
static FIELD: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^([a-zA-Z_][a-zA-Z0-9_]*):[\s\x1c-\x1f]*(.*)$").ok());
static NAME: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"\A[a-z][a-z0-9-]*\z").ok());
static TOOLS: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"\A[A-Z][A-Za-z]+(?:,[\s\x1c-\x1f]*[A-Z][A-Za-z]+)*\z").ok());

pub(super) fn valid_name(name: &str) -> bool {
    NAME.as_ref().is_some_and(|r| r.is_match(name))
}
fn frontmatter(path: &str, raw: &str) -> Result<BTreeMap<String, String>, Failure> {
    let mut result = BTreeMap::new();
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    let Some(header) = FRONTMATTER.as_ref().and_then(|re| re.captures(&normalized)) else {
        return Ok(result);
    };
    let mut quoted: Option<(&str, String)> = None;
    let lines: Vec<_> = header[1].split('\n').collect();
    let mut index = 0;
    while let Some(line) = lines.get(index) {
        index += 1;
        if let Some((key, value)) = &mut quoted {
            value.push('\n');
            value.push_str(line);
            let end = line.trim_end_matches(is_python_space);
            if end.ends_with('"') && !end.ends_with("\\\"") {
                let value = python_strip(value);
                result.insert((*key).into(), value[1..value.len() - 1].into());
                quoted = None;
            }
            continue;
        }
        if let Some(parts) = FIELD.as_ref().and_then(|re| re.captures(line)) {
            let Some(key) = parts.get(1).map(|m| m.as_str()) else {
                continue;
            };
            let Some(value) = parts.get(2).map(|m| m.as_str()) else {
                continue;
            };
            if key == "description" {
                let Some((_, value)) = line.split_once(':') else {
                    continue;
                };
                let value = value.trim_start_matches(' ');
                let decoded = scalars::parse(&lines, &mut index, value).map_err(|error| {
                    failure(2, Path::new(path), format!("invalid {key}: {error}"))
                })?;
                result.insert(key.into(), decoded);
                continue;
            }
            let trimmed = python_strip(value);
            match trimmed.strip_prefix('"') {
                Some(rest) => match rest.strip_suffix('"') {
                    Some(content) => {
                        result.insert(key.into(), content.into());
                    }
                    None => quoted = Some((key, value.into())),
                },
                None => {
                    result.insert(key.into(), trimmed.into());
                }
            }
        }
    }
    for (key, pattern) in [("name", &*NAME), ("disallowedTools", &*TOOLS)] {
        if let Some(value) = result.get(key).filter(|value| !value.is_empty())
            && !pattern.as_ref().is_some_and(|regex| regex.is_match(value))
        {
            return Err(failure(
                2,
                Path::new(path),
                format!("invalid {key} frontmatter value"),
            ));
        }
    }
    for (key, value) in &mut result {
        if key != "description" {
            value.truncate(value.trim_end_matches('\n').len());
        }
    }
    Ok(result)
}

fn records(text: &str) -> impl Iterator<Item = &str> {
    text.split_terminator('\n')
}

fn body(raw: &str) -> String {
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    if let Some(header) = FRONTMATTER
        .as_ref()
        .and_then(|re| re.captures(&normalized))
        .and_then(|header| header.get(1))
    {
        // Stop at the accepted closing delimiter line, preserving body blank lines.
        let delimiter_end = header.end() + 4;
        let end = normalized[delimiter_end..]
            .find('\n')
            .map_or(normalized.len(), |offset| delimiter_end + offset + 1);
        // CRLF occupies one normalized byte; all other bytes keep their width.
        let mut raw_end = 0;
        for _ in 0..end {
            raw_end += if raw.as_bytes()[raw_end..].starts_with(b"\r\n") {
                2
            } else {
                1
            };
        }
        return records(&raw[raw_end..])
            .map(|line| format!("{line}\n"))
            .collect();
    }
    let mut lines = records(raw).peekable();
    if lines.peek() == Some(&"---") {
        lines.next();
        lines.by_ref().find(|line| *line == "---");
    }
    lines.map(|line| format!("{line}\n")).collect()
}

/// The first line of the instructions that are generated from `source`.
pub(super) fn contract_marker(source: &str) -> String {
    format!("<!-- GENERATED FILE: edit {source} and rerun {GENERATOR} -->")
}

pub(super) fn module_contract(source: &str, raw: &str) -> String {
    format!("{}\n\n{}", contract_marker(source), body(raw))
}

pub(super) fn contract(source: &str, raw: &str, nested: bool) -> String {
    let header = if source == "starter/CLAUDE.md" {
        "<!-- Mir Yoke publication derivative. After adoption, this repository owns this \
         file and HARNESS.md remains canonical. -->"
            .into()
    } else {
        contract_marker(source)
    };
    let mut text = body(raw);
    if nested {
        text = text.replace("CLAUDE.md", "AGENTS.md");
    }
    format!("{header}\n\n{text}")
}

fn section(raw: &str, heading: &str) -> String {
    let (mut fence, mut selected) = (false, false);
    let mut text = String::new();
    for line in records(raw) {
        if line.starts_with("```") {
            fence = !fence;
        }
        selected |= line == heading;
        if selected {
            if !fence
                && ((line.starts_with("## ") && line != heading)
                    || line == "<Failure_Modes_To_Avoid>")
            {
                break;
            }
            let _ = writeln!(text, "{line}");
        }
    }
    text
}

/// The body of a TOML text between three double quotes: never three of them in a row.
fn multiline_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for run in text.replace('\\', "\\\\").split_inclusive(|c| c != '"') {
        let quotes = run.bytes().take_while(|b| *b == b'"').count();
        for at in 0..quotes {
            out.push_str(if quotes > 2 && at % 3 == 0 {
                "\\\""
            } else {
                "\""
            });
        }
        out.push_str(&run[quotes..]);
    }
    out
}

fn instructions(raw: &str, name: &str) -> String {
    let text = body(raw);
    let headings: &[&str] = match name {
        "main-orchestrator" => &[
            "## Startup Protocol",
            "## Ambiguity Gate",
            "## Task Classification",
            "## Task-Weight Model Routing (ADR-49, advisory)",
            "## Orchestration Presets",
            "## Role Policy and Routing",
            "## Simple Tasks (direct execution)",
            "## Complex Tasks (pipeline)",
            "## Codex Backend Dispatch Self-Check (ADR-18 \u{a7}S2 Layer 1)",
            "## Active Agent Resolution (pre-dispatch)",
            "## Specialist Scope-Pattern Routing (catalog routing ADR)",
            "## Sub-agent dispatch policy",
            "## Post-Dispatch Evidence",
            "## Post-completion",
            "## Feedback \u{2192} Learning",
            "## Reporting",
            "## Language",
        ],
        "executor-agent" => &[
            "## Protocol",
            "## Codex CLI invocation (ADR-09 round 4 \u{2014} lessons from Phase 9A phantom \"stdin issue\")",
            "## State Checkpoint (externalize, don't trust memory \u{2014} ADR-60 R5)",
            "## Report Format",
            "## Language",
        ],
        "quality-agent" => &[
            "## Adversarial Lens",
            "## Protocol",
            "## Report Format",
            "## Language",
        ],
        _ => return text,
    };
    let mut result = String::new();
    for line in records(&text).take_while(|line| !line.starts_with("## ")) {
        let _ = writeln!(result, "{line}");
    }
    for heading in headings {
        result.push('\n');
        result.push_str(&section(&text, heading));
    }

    let mut block = String::new();
    let mut in_block = false;
    for line in records(&text) {
        in_block |= line.contains("<Failure_Modes_To_Avoid>");
        if in_block {
            let _ = writeln!(block, "{line}");
        }
        if line.contains("</Failure_Modes_To_Avoid>") {
            break;
        }
    }
    let block = block.trim_end_matches('\n');
    if !block.is_empty() {
        let _ = write!(result, "\n{block}\n");
    }
    result
}

// JSON basic strings share TOML's escapes; DEL must be escaped for TOML.
pub(super) fn basic_string(value: &str) -> Result<String, Failure> {
    serde_json::to_string(value)
        .map(|s| s.replace('\u{7f}', "\\u007f"))
        .map_err(|e| super::paths::failure(1, std::path::Path::new("reviewer"), e))
}

pub(super) fn agent(
    source: &str,
    raw: &str,
    composition: Option<&super::composition::Composition>,
) -> Result<Option<(String, String)>, Failure> {
    let metadata = frontmatter(source, raw)?;
    let Some(name) = metadata.get("name").filter(|name| !name.is_empty()) else {
        return Ok(None);
    };
    if composition.is_some_and(|c| c.keeps(format!(".codex/agents/{name}.toml"))) {
        return Ok(None);
    }
    if let Some(routing) = composition.and_then(|c| c.routing.as_ref()) {
        if metadata.get(&routing.role_field) != Some(name) || !routing.roles.contains(name) {
            return Err(failure(
                1,
                Path::new(source),
                "agent routing declaration disagrees with policy",
            ));
        }
        let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
        let count = FRONTMATTER
            .as_ref()
            .and_then(|re| re.captures(&normalized))
            .map_or(0, |header| {
                header[1]
                    .lines()
                    .filter(|line| {
                        line.split_once(':')
                            .is_some_and(|(k, _)| k == routing.role_field)
                    })
                    .count()
            });
        if count != 1 {
            return Err(failure(
                1,
                Path::new(source),
                "duplicate agent routing declaration",
            ));
        }
    }
    if composition.is_some_and(|c| !c.full_body)
        && raw.contains("<!-- mir:role-extension:begin role=")
    {
        return Err(failure(
            1,
            Path::new(source),
            format!("extension-requires-full-body: {name}"),
        ));
    }
    let tools = metadata.get("disallowedTools").map_or("", String::as_str);
    let tokens = tools
        .chars()
        .filter(|c| !is_python_space(*c))
        .collect::<String>();
    let description = metadata.get("description").map_or("", String::as_str);
    let mut output = format!(
        "# GENERATED FILE: edit {source} and rerun {GENERATOR}\nname = {}\ndescription = {}\n",
        basic_string(name)?,
        basic_string(description)?
    );
    if tokens.split(',').any(|t| t == "Write") && tokens.split(',').any(|t| t == "Edit") {
        output.push_str("sandbox_mode = \"read-only\"\n");
    }
    if let Some(prefix) = composition.and_then(|c| c.instruction_prefix.as_ref()) {
        let selected = if composition.is_some_and(|c| c.full_body) {
            body(&raw.replace("\r\n", "\n").replace('\r', "\n"))
        } else {
            instructions(raw, name)
        };
        let mut parts = vec![prefix.clone()];
        if !tools.is_empty() {
            parts.push(format!(
                "Do not use these tools in this generated Codex mirror: {tools}."
            ));
        }
        parts.push(selected.trim().to_owned());
        let value = parts.join("\n\n").trim_end().to_owned() + "\n";
        if value
            .chars()
            .any(|c| (c < ' ' && !matches!(c, '\n' | '\t')) || c == '\u{7f}')
        {
            return Err(failure(
                1,
                Path::new(source),
                "invalid agent instruction control character",
            ));
        }
        output.push_str(&format!(
            "developer_instructions = {}\n",
            basic_string(&value)?
        ));
        toml::from_str::<toml::Value>(&output).map_err(|e| failure(1, Path::new(source), e))?;
        return Ok(Some((name.clone(), output)));
    }
    output.push_str(
        "developer_instructions = \"\"\"\n\
         Use `AGENTS.md` as the shared repository contract.\n\
         Apply only the agent-specific behavior below; do not restate the root contract.\n",
    );
    if !tools.is_empty() {
        let _ = writeln!(
            output,
            "Do not use these tools in this generated Codex mirror: {tools}."
        );
    }
    let instructions = multiline_text(&if composition.is_some_and(|c| c.full_body) {
        body(&raw.replace("\r\n", "\n").replace('\r', "\n"))
    } else {
        instructions(raw, name)
    });
    let _ = write!(
        output,
        "\n{}\n\"\"\"\n",
        instructions.trim_end_matches('\n')
    );
    if composition.is_some() {
        toml::from_str::<toml::Value>(&output).map_err(|e| failure(1, Path::new(source), e))?;
    }
    Ok(Some((name.clone(), output)))
}

pub(super) fn codex_readme(
    composition: Option<&super::composition::Composition>,
    project_hooks: bool,
) -> String {
    let kept = |path: &str| composition.is_some_and(|c| c.keeps(path));
    let settings = composition.is_some_and(|c| c.settings_hooks.is_some());
    let preserved = kept(".codex/hooks.json");
    let plain = project_hooks && !settings && !preserved;
    let mut text = CODEX_README.to_owned();
    if !plain {
        let source = if preserved {
            "`.codex/hooks.json` is repository-owned and preserved by the composition record."
        } else if settings {
            "`.codex/hooks.json` is generated from `.claude/settings.json` using the composition record's hooks selector."
        } else {
            "No `.codex/hooks.json` is generated by this selection."
        };
        text = text.replacen(
            "edit config/project-hooks.json or scripts/generate_codex_derivatives.sh",
            if preserved {
                "edit config/mir-derivatives.json or .codex/hooks.json"
            } else if settings {
                "edit config/mir-derivatives.json or .claude/settings.json"
            } else if composition.is_some() {
                "edit config/mir-derivatives.json or scripts/generate_codex_derivatives.sh"
            } else {
                "edit scripts/generate_codex_derivatives.sh"
            },
            1,
        );
        text = text.replace(
            "`.codex/hooks.json` is generated from `config/project-hooks.json`. The same definition renders\nClaude and Codex registrations, while runtime-specific events and timeout limits remain explicit.",
            source,
        );
        if let Some((before, rest)) = text.split_once("## Maintained events\n")
            && let Some((_, after)) = rest.split_once("## Wire format")
        {
            text = format!(
                "{before}## Maintained events\n\nInspect `.codex/hooks.json`, when present, for the selected events and handlers.\n\n## Wire format{after}"
            );
        }
    }
    if let Some(c) = composition {
        let keys = c
            .frozen_keys()
            .map(|key| format!("`{key}`"))
            .collect::<Vec<_>>();
        if !keys.is_empty() || kept(".codex/config.toml") {
            if let Some((_, body)) = text.split_once('\n') {
                let hooks_source = if preserved {
                    ".codex/hooks.json"
                } else if settings {
                    ".claude/settings.json"
                } else if project_hooks {
                    "config/project-hooks.json"
                } else {
                    "scripts/generate_codex_derivatives.sh"
                };
                text = format!(
                    "<!-- GENERATED FILE: edit config/mir-derivatives.json, .codex/config.toml or {hooks_source} and regenerate. -->\n{body}"
                );
            }
            let selection = if kept(".codex/config.toml") {
                "The root configuration is repository-owned and preserved by the composition record.".to_owned()
            } else {
                format!(
                    "The generated root configuration preserves these repository-selected frozen keys: {}.",
                    keys.join(", ")
                )
            };
            if let Some((before, rest)) = text.split_once("## Permission boundary\n")
                && let Some((_, after)) = rest.split_once("## Maintained events")
            {
                text = format!(
                    "{before}## Permission boundary\n\n{selection}\nOther approval, permission and collaboration settings follow operator-owned user or managed configuration.\nWrite-capable generated agents inherit that selection; mechanically read-only reviewers retain\n`sandbox_mode = \"read-only\"`.\n\n## Maintained events{after}"
                );
            }
        }
    }
    text
}

pub(super) const CODEX_README: &str = r#"<!-- GENERATED FILE: edit config/project-hooks.json or scripts/generate_codex_derivatives.sh and regenerate. -->

# Codex runtime

`.codex/hooks.json` is generated from `config/project-hooks.json`. The same definition renders
Claude and Codex registrations, while runtime-specific events and timeout limits remain explicit.

## Trust boundary

Project-local Codex configuration loads only after the project is trusted. Non-managed hooks also
require review of their current hash before they run. Use `/hooks` to inspect sources and trust or
disable each hook. Until both trust steps are complete, hook-based safety and continuity behavior is
inactive; repository instructions and explicit verification remain authoritative.

## Permission boundary

The generated root configuration does not select `approval_policy`.
It does not select `sandbox_mode`, `sandbox_workspace_write`, `default_permissions`, or agent routing defaults.
Operator-owned user or managed configuration remains authoritative for approval, permissions,
default sub-agent models and effort, concurrency, and native collaboration enablement.
Write-capable generated agents inherit that selection; mechanically read-only reviewers retain
`sandbox_mode = "read-only"`.

## Maintained events

`PreToolUse`, `PermissionRequest`, `PostToolUse`, `SessionStart`, `PreCompact`,
`PostCompact`, `Stop`, `SessionEnd`, and `UserPromptSubmit` are generated for Codex.
Maintainer `SessionEnd` uses Codex's three-second limit. `UserPromptSubmit` emits the same
advisory search-candidate hint as Claude; it never runs retrieval or blocks a prompt.
`StopFailure` remains Claude-only because Codex has no such event. ADR-84 section 2.5 holds the
rule that `UserPromptSubmit` runs in both CLIs. The compact-only Project Agent Kit
template intentionally ships only its compact lifecycle.

## Wire format

Shared adapters parse `tool_name` and `tool_input`. Current Codex `apply_patch` sends the
unified patch in `tool_input.command`; maintained adapters accept that field first and retain older
`input`, `patch`, and `content` fallbacks for compatible runtimes.

Regenerate with `scripts/generate_codex_derivatives.sh`. Do not edit generated Codex files directly.
"#;

#[cfg(test)]
mod tests {
    #[test]
    fn no_run_of_quotes_ends_a_multiline_text() {
        for count in 0..12 {
            let text = format!("a\\{}b", "\"".repeat(count));
            let toml = format!("x = \"\"\"\n{}\n\"\"\"\n", super::multiline_text(&text));
            let read: toml::Table = toml::from_str(&toml).expect(&toml);
            assert_eq!(read["x"].as_str(), Some(format!("{text}\n").as_str()));
        }
        assert_eq!(super::multiline_text("\"\"\""), "\\\"\"\"");
    }
    #[test]
    fn plain_readme_is_unchanged() {
        assert_eq!(super::codex_readme(None, true), super::CODEX_README);
    }
}
