//! Ordered settings payloads use the existing Python JSON model, not serde maps.
use super::composition::Hooks;
use super::paths::{Failure, Inputs, failure};
use crate::python_json::{self, Number, Object, Value};
use std::path::Path;

const SETTINGS: &str = ".claude/settings.json";
fn invalid(detail: &str) -> Failure {
    failure(1, Path::new(SETTINGS), detail)
}
pub(super) fn render(inputs: &Inputs<'_>, mode: Hooks) -> Result<String, Failure> {
    if mode == Hooks::SharedEventsRootApproval {
        return render_approval(inputs);
    }
    if mode != Hooks::CodexFromSettings {
        return render_project(inputs, mode);
    }
    let settings = python_json::parse(&inputs.text(Path::new(SETTINGS))?)
        .map_err(|e| failure(1, Path::new(SETTINGS), e))?;
    let source = settings
        .as_object()
        .ok_or_else(|| invalid("settings must be an object"))?;
    let events = match source.get("hooks") {
        None => Object::default(),
        Some(Value::Object(events)) => events.clone(),
        _ => return Err(invalid("hooks must be an object")),
    };
    // Validate numbers even in members that will be replaced or dropped.
    pretty(&Value::Object(events.clone()), 0)?;
    let mut filtered = Object::default();
    for (event, mut groups) in events.into_entries() {
        let Value::Array(groups_array) = &mut groups else {
            return Err(invalid("event must be an array"));
        };
        for group in groups_array {
            let Value::Object(group) = group else {
                return Err(invalid("group must be an object"));
            };
            let Some(Value::Array(hooks)) = group.get_mut("hooks") else {
                return Err(invalid("group hooks must be an array"));
            };
            for hook in hooks {
                let Value::Object(hook) = hook else {
                    return Err(invalid("hook must be an object"));
                };
                if hook.get("type").and_then(Value::as_str) == Some("command")
                    && let Some(command) = hook.get("command").and_then(Value::as_str)
                    && command.starts_with(".claude/hooks/")
                {
                    let command = format!(
                        "cd \"$(git rev-parse --show-toplevel)\" && CLAUDE_PROJECT_DIR=\"$PWD\" {command}"
                    );
                    hook.insert("command".into(), Value::String(command.as_str().into()));
                }
                if event.as_str() == Some("SessionEnd") {
                    hook.insert(
                        "timeout".into(),
                        Value::Number(Number { token: "3".into() }),
                    );
                }
            }
        }
        if event.as_str() != Some("StopFailure") {
            filtered.insert(event, groups);
        }
    }
    let mut root = Object::default();
    root.insert("hooks".into(), Value::Object(filtered));
    Ok(pretty(&Value::Object(root), 0)? + "\n")
}

// json_sorted already quotes scalar strings with Python ensure_ascii semantics.
// Walk containers ourselves to retain source order and reject non-integer numbers.
fn pretty(value: &Value, depth: usize) -> Result<String, Failure> {
    pretty_mode(value, depth, true)
}
fn pretty_mode(value: &Value, depth: usize, ascii: bool) -> Result<String, Failure> {
    let (open, close, items) = match value {
        Value::Array(items) => (
            '[',
            ']',
            items
                .iter()
                .map(|v| pretty_mode(v, depth + 1, ascii))
                .collect::<Result<Vec<_>, _>>()?,
        ),
        Value::Object(object) => (
            '{',
            '}',
            object
                .iter()
                .map(|(key, v)| {
                    Ok(format!(
                        "{}: {}",
                        quote(key, ascii)?,
                        pretty_mode(v, depth + 1, ascii)?
                    ))
                })
                .collect::<Result<Vec<_>, Failure>>()?,
        ),
        Value::Number(number) if !number.is_integer() => {
            return Err(invalid("non-integer numbers are unsupported"));
        }
        Value::String(text) => return quote(text, ascii),
        scalar => return Ok(scalar.json_sorted(false)),
    };
    if items.is_empty() {
        return Ok(format!("{open}{close}"));
    }
    let indent = "  ".repeat(depth + 1);
    Ok(format!(
        "{open}\n{indent}{}\n{}{close}",
        items.join(&format!(",\n{indent}")),
        "  ".repeat(depth)
    ))
}

impl Hooks {
    pub(super) fn notes(self) -> &'static str {
        match self {
            Self::CodexFromSettings => "Root-resolved shared hooks with Codex event limits",
            Self::FiveEventProject => "Project hooks for five Codex events",
            Self::SupportedRootPath => "Root-resolved project hooks for supported Codex events",
            Self::SharedEvents => "Shared project hooks without StopFailure",
            Self::SharedEventsRootExec => {
                "Shared project hooks run from the repository root without StopFailure"
            }
            Self::SharedEventsRootApproval => "Root-resolved shared hooks with approval mirroring",
        }
    }
}

fn render_approval(inputs: &Inputs<'_>) -> Result<String, Failure> {
    let settings = python_json::parse(&inputs.text(Path::new(SETTINGS))?)
        .map_err(|e| failure(1, Path::new(SETTINGS), e))?;
    let source = settings
        .as_object()
        .ok_or_else(|| invalid("settings must be an object"))?;
    let mut events = match source.get("hooks") {
        Some(Value::Object(events)) => events.clone(),
        _ => return Err(invalid("hooks must be an object")),
    };
    if events.get("PermissionRequest").is_some() {
        return Err(invalid("approval hooks already contain PermissionRequest"));
    }
    match events.get("PreToolUse") {
        Some(Value::Array(groups)) if !groups.is_empty() => {}
        _ => return Err(invalid("approval hooks require nonempty PreToolUse")),
    }
    let mut transformed = Object::default();
    for (event, mut value) in events.into_entries() {
        let groups = &mut value;
        let Value::Array(groups) = groups else {
            return Err(invalid("event must be an array"));
        };
        for group in groups {
            let Value::Object(group) = group else {
                return Err(invalid("group must be an object"));
            };
            if group
                .get("matcher")
                .is_some_and(|m| !matches!(m, Value::String(_)))
            {
                return Err(invalid("hook matcher must be a string"));
            }
            let Some(Value::Array(handlers)) = group.get_mut("hooks") else {
                return Err(invalid("group hooks must be an array"));
            };
            if handlers.is_empty() {
                return Err(invalid("approval hook handlers must not be empty"));
            }
            for handler in handlers {
                let Value::Object(handler) = handler else {
                    return Err(invalid("hook must be an object"));
                };
                if handler.get("type").and_then(Value::as_str) != Some("command") {
                    return Err(invalid("approval hook type must be command"));
                }
                let command = handler
                    .get("command")
                    .and_then(Value::as_str)
                    .ok_or_else(|| invalid("hook command must be a string"))?;
                let path = from_project(command);
                if !super::routing::relative_path(path) {
                    return Err(invalid("unsafe approval hook script path"));
                }
                let command = format!(
                    "project_root=\"$(git rev-parse --show-toplevel)\" && CLAUDE_PROJECT_DIR=\"$project_root\" \"$project_root/{path}\""
                );
                handler.insert("command".into(), Value::String(command.as_str().into()));
            }
        }
        transformed.insert(event, value);
    }
    events = transformed;
    let mirror = events
        .get("PreToolUse")
        .cloned()
        .ok_or_else(|| invalid("approval hooks require nonempty PreToolUse"))?;
    events.insert("PermissionRequest".into(), mirror);
    let mut root = Object::default();
    root.insert("hooks".into(), Value::Object(events));
    Ok(pretty_mode(&Value::Object(root), 0, false)? + "\n")
}
fn quote(text: &python_json::Text, ascii: bool) -> Result<String, Failure> {
    if ascii {
        return Ok(Value::String(text.clone()).json_sorted(false));
    }
    let mut result = String::from("\"");
    for point in &text.codepoints {
        let ch = char::from_u32(*point).ok_or_else(|| invalid("non-UTF-8 output string"))?;
        match ch {
            '"' => result.push_str("\\\""),
            '\\' => result.push_str("\\\\"),
            '\n' => result.push_str("\\n"),
            '\r' => result.push_str("\\r"),
            '\t' => result.push_str("\\t"),
            '\u{8}' => result.push_str("\\b"),
            '\u{c}' => result.push_str("\\f"),
            ch if ch < ' ' => result.push_str(&format!("\\u{point:04x}")),
            ch => result.push(ch),
        }
    }
    result.push('"');
    Ok(result)
}
const FIVE: &[&str] = &[
    "PreToolUse",
    "PostToolUse",
    "PermissionRequest",
    "SessionStart",
    "PreCompact",
];
const SUPPORTED: &[&str] = &[
    "PreToolUse",
    "PermissionRequest",
    "PostToolUse",
    "PreCompact",
    "PostCompact",
    "SessionStart",
    "SubagentStart",
    "SubagentStop",
    "UserPromptSubmit",
    "Stop",
];
fn render_project(inputs: &Inputs<'_>, mode: Hooks) -> Result<String, Failure> {
    let path = Path::new(SETTINGS);
    let present =
        inputs.is_file(path)? || super::paths::metadata(&inputs.root.join(path), 1)?.is_some();
    if !present && mode == Hooks::SharedEventsRootExec {
        return Err(invalid("settings file is missing"));
    }
    let settings = if present {
        python_json::parse(&inputs.text(path)?).map_err(|e| failure(1, path, e))?
    } else {
        Value::Object(Object::default())
    };
    let source = settings
        .as_object()
        .ok_or_else(|| invalid("settings must be an object"))?;
    // Validate numbers throughout settings, including dropped fields.
    pretty(&settings, 0)?;
    let events = match source.get("hooks") {
        None | Some(Value::Null) if mode != Hooks::SharedEventsRootExec => Object::default(),
        Some(Value::Object(events)) => events.clone(),
        _ => return Err(invalid("hooks must be an object")),
    };
    let mut selected = Object::default();
    if mode == Hooks::FiveEventProject {
        for event in FIVE {
            if let Some(groups) = events.get(event)
                && !matches!(groups, Value::Null)
            {
                selected.insert((*event).into(), groups.clone());
            }
        }
    } else {
        for (event, groups) in events.into_entries() {
            if (matches!(mode, Hooks::SharedEvents | Hooks::SharedEventsRootExec)
                && event.as_str() != Some("StopFailure"))
                || (mode == Hooks::SupportedRootPath
                    && event.as_str().is_some_and(|e| SUPPORTED.contains(&e)))
            {
                selected.insert(event, groups);
            }
        }
    }
    if mode != Hooks::SharedEvents {
        let mut transformed = Object::default();
        for (event, mut groups) in selected.into_entries() {
            let Value::Array(array) = &mut groups else {
                return Err(invalid("event must be an array"));
            };
            for group in array {
                let Value::Object(group) = group else {
                    return Err(invalid("group must be an object"));
                };
                let runtime = event.as_str() == Some("SessionStart")
                    && match group.get("matcher") {
                        None | Some(Value::Null) => true,
                        Some(Value::String(text)) => text.is_empty(),
                        _ => false,
                    };
                if mode == Hooks::SupportedRootPath && group.get("hooks").is_none() {
                    group.insert("hooks".into(), Value::Array(Vec::new()));
                }
                let Some(Value::Array(handlers)) = group.get_mut("hooks") else {
                    return Err(invalid("group hooks must be an array"));
                };
                for handler in handlers {
                    let Value::Object(handler) = handler else {
                        return Err(invalid("hook must be an object"));
                    };
                    let command = handler.get("command").and_then(Value::as_str);
                    let rewritten = if mode == Hooks::FiveEventProject {
                        let command =
                            command.ok_or_else(|| invalid("hook command must be a string"))?;
                        let runtime = if runtime && command == ".claude/hooks/session-start.sh" {
                            "MIR_RUNTIME=codex "
                        } else {
                            ""
                        };
                        Some(format!(
                            "project_root=\"$(git rev-parse --show-toplevel)\" && CLAUDE_PROJECT_DIR=\"$project_root\" MIR_PROJECT_DIR=\"$project_root\" {runtime}\"$project_root/{command}\""
                        ))
                    } else if mode == Hooks::SharedEventsRootExec {
                        command.and_then(root_exec_command)
                    } else {
                        command.and_then(root_command)
                    };
                    if let Some(command) = rewritten {
                        handler.insert("command".into(), Value::String(command.into()));
                    }
                }
            }
            transformed.insert(event, groups);
        }
        selected = transformed;
    }
    let mut root = Object::default();
    if matches!(mode, Hooks::FiveEventProject | Hooks::SharedEventsRootExec) {
        root.insert("description".into(), Value::String("GENERATED FILE: edit .claude/settings.json and rerun scripts/generate_codex_derivatives.sh".into()));
    }
    root.insert("hooks".into(), Value::Object(selected));
    Ok(pretty_mode(&Value::Object(root), 0, false)? + "\n")
}
/// A command that names its script from the project folder, without that folder.
fn from_project(command: &str) -> &str {
    command
        .strip_prefix("\"$CLAUDE_PROJECT_DIR\"/")
        .or_else(|| command.strip_prefix("$CLAUDE_PROJECT_DIR/"))
        .unwrap_or(command)
}

fn root_command(command: &str) -> Option<String> {
    let command = from_project(command);
    let rest = command.strip_prefix(".claude/hooks/")?;
    // Python re.fullmatch: [^\s]+ is greedy; .* rejects newlines in the tail.
    if command.contains('\n') {
        return None;
    }
    let end = rest
        .find(python_json::is_python_space)
        .unwrap_or(rest.len());
    if end == 0 {
        return None;
    }
    let split = ".claude/hooks/".len() + end;
    Some(format!(
        "\"$(git rev-parse --show-toplevel)/{}\"{}",
        &command[..split],
        &command[split..]
    ))
}

fn root_exec_command(command: &str) -> Option<String> {
    let command = from_project(command);
    let rest = command
        .strip_prefix(".claude/")
        .or_else(|| command.strip_prefix("scripts/"))?;
    if rest.is_empty()
        || !rest
            .bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || b"._/-".contains(&ch))
    {
        return None;
    }
    Some(format!(
        "bash -c 'repo_root=\"$(git rev-parse --show-toplevel)\" && export CLAUDE_PROJECT_DIR=\"$repo_root\" && exec \"$repo_root/{command}\"'"
    ))
}
