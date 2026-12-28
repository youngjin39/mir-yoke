//! What the hook program answers to one event; the caller says where the pins come from.
use crate::{pretool, python_json, stop, supply};
use std::io;
const WARNING: &str = "Mir handoff WARNING: hook unavailable; allowing turn to continue. Check native payload, explicit transcript tail and repository runner; pins/check unavailable.";
// Python text streams translate LF on Windows; compare raw pipe bytes unchanged.
const EOL: &str = if cfg!(windows) { "\r\n" } else { "\n" };
#[derive(Default)]
pub struct Answer {
    pub status: i32,
    pub stdout: String,
    pub stderr: String,
}
fn warning() -> Answer {
    Answer {
        status: 0,
        stdout: format!("{{\"systemMessage\": \"{WARNING}\"}}{EOL}"),
        stderr: format!("{WARNING}{EOL}"),
    }
}
pub fn answer(raw: &[u8], pins: supply::PinSource<'_>) -> io::Result<Answer> {
    // Match sys.stdin.read(LIMIT + 1): oversize prevents event determination.
    let parsed = python_json::parse_stdin(raw)
        .map(|event| {
            let converted = event.to_serde();
            python_json::discard(event);
            converted
        })
        .ok();
    let output = handle(parsed.as_ref(), pins);
    if let Some(event) = parsed {
        python_json::discard_serde(event);
    }
    output
}
fn handle(parsed: Option<&serde_json::Value>, pins: supply::PinSource<'_>) -> io::Result<Answer> {
    let mut answer = Answer::default();
    let Some(event) = parsed else {
        return Ok(warning());
    };
    let name = event.get("hook_event_name").and_then(|v| v.as_str());
    if name == Some("UserPromptSubmit") {
        let output = supply::supply(event, pins).or_else(|_| supply::exception(event));
        if let Ok(output) = output {
            let mut fields = Vec::new();
            if let Some(message) = output.warning {
                let message = format!("Mir handoff WARNING: {message}");
                answer.stderr = format!("{message}{EOL}");
                fields.push(format!("\"systemMessage\": {}", ascii_json(&message)?));
            }
            if let Some(context) = output.context {
                fields.push(format!("\"hookSpecificOutput\": {{\"hookEventName\": \"UserPromptSubmit\", \"additionalContext\": {}}}", ascii_json(&context)?));
            }
            if !fields.is_empty() {
                answer.stdout = format!("{{{}}}{EOL}", fields.join(", "));
            }
        }
        return Ok(answer);
    }
    if name == Some("PreToolUse") {
        if let Ok(Some(reason)) = pretool(event) {
            answer.status = 2;
            answer.stdout = format!(
                "{{\"hookSpecificOutput\": {{\"hookEventName\": \"PreToolUse\", \"permissionDecision\": \"deny\", \"permissionDecisionReason\": \"{reason}\"}}}}{EOL}"
            );
            answer.stderr = format!("{reason}{EOL}");
        }
        return Ok(answer);
    }
    if !event.is_object() {
        return Ok(warning());
    }
    if name == Some("Stop") {
        let Ok(output) = stop::stop(event, pins) else {
            return Ok(warning());
        };
        if let Some(message) = output.warning {
            let message = message.replace('\n', EOL);
            answer.stderr = format!("Mir handoff WARNING: {message}{EOL}");
        }
        if let Some(output) = output.output {
            answer.stdout = format!("{output}{EOL}");
        }
    }
    Ok(answer)
}
fn ascii_json(text: &str) -> io::Result<String> {
    let quoted = serde_json::to_string(text).map_err(io::Error::other)?;
    let mut out = String::new();
    for ch in quoted.chars() {
        if ch.is_ascii() && ch != '\u{7f}' {
            out.push(ch);
        } else {
            for unit in ch.encode_utf16(&mut [0; 2]) {
                out.push_str(&format!("\\u{unit:04x}"));
            }
        }
    }
    Ok(out)
}
