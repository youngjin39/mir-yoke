//! Ordered settings payloads use the existing Python JSON model, not serde maps.
use super::paths::{Failure, Inputs, failure};
use crate::python_json::{self, Number, Object, Value};
use std::path::Path;

const SETTINGS: &str = ".claude/settings.json";
fn invalid(detail: &str) -> Failure {
    failure(1, Path::new(SETTINGS), detail)
}
pub(super) fn render(inputs: &Inputs<'_>) -> Result<String, Failure> {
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
    let (open, close, items) = match value {
        Value::Array(items) => (
            '[',
            ']',
            items
                .iter()
                .map(|v| pretty(v, depth + 1))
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
                        Value::String(key.clone()).json_sorted(false),
                        pretty(v, depth + 1)?
                    ))
                })
                .collect::<Result<Vec<_>, Failure>>()?,
        ),
        Value::Number(number) if !number.is_integer() => {
            return Err(invalid("non-integer numbers are unsupported"));
        }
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
