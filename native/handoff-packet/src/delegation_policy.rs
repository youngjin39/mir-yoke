//! Shared ADR-85 delegation decision and caller-selected policy sources.
#![forbid(unsafe_code)]
use serde_json::Value;
use std::{env, fs, io::Read, path::Path};

const LAUNCHER_DENIAL: &str = "[mir BLOCKED] delegation.claude_sub_agent_codex_launch=forbidden: Codex work is never started through a Claude sub-agent (agent codex:codex-rescue, command /codex:rescue). Start Codex directly from the shell tool: node <Claude home>/plugins/cache/openai-codex/codex/<version>/scripts/codex-companion.mjs task --background ...\n";
const BLOCK: &str = "[mir BLOCKED] sub-agent-policy mode=force_codex: A Claude sub-agent is not a delegation backend. Start Codex directly from the shell tool: node <Claude home>/plugins/cache/openai-codex/codex/<version>/scripts/codex-companion.mjs task --background ... (with policy --model/--effort) or use 'python -m tools.mir_executor execute --dispatch --dispatch-brief <brief.json> --background' (codex app-server) for in-repo code/TDD/review writes. Raw codex exec is banned by ADR-69. To temporarily allow a Claude sub-agent set MIR_R3_FALLBACK=1. The mode comes from the Harness-generated config/model-routing.lock.json policy.delegation.mode (never edit it); change it in Mir Harness config/model-routing and redeploy.\n";
pub const MALFORMED: (u8, &str) = (
    2,
    "[PreToolUse BLOCK] Malformed PreToolUse payload for filter: .tool_name\n",
);
const ADVISORY: &str = "[mir ADVISORY] force_codex Agent/Task escape via MIR_R3_FALLBACK=1\n";

fn truthy(value: &Value) -> bool {
    !matches!(value, Value::Null | Value::Bool(false))
}

// jq's object lookup accepts null, but errors on other non-object values.
fn field<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    match value {
        Value::Object(map) => Some(map.get(key).unwrap_or(&Value::Null)),
        Value::Null => Some(&Value::Null),
        _ => None,
    }
}

// Bash command substitution removes NUL bytes and trailing newlines.
fn shell_output(value: &str) -> String {
    value.replace('\0', "").trim_end_matches('\n').to_owned()
}

pub fn is_delegation_tool(name: &str) -> bool {
    matches!(shell_output(name).as_str(), "Agent" | "Task")
}

#[derive(Default)]
struct Policy {
    mode: Option<String>,
    codex_launch_allowed: bool,
}

const LOCK_PATH: &str = "config/model-routing.lock.json";
const MAX_LOCK_BYTES: u64 = 65_536;

pub enum PermissionSource {
    Direct,
    Plugin,
}

fn document_policy(data: &Value, locked: bool) -> Option<(Option<&str>, bool)> {
    let policy = field(data, "policy")?;
    let nested_policy = truthy(policy);
    let policy = if nested_policy { policy } else { data };
    let delegation = field(policy, "delegation")?;
    let allowed = (!locked || nested_policy)
        && field(delegation, "claude_sub_agent_codex_launch")?.as_str() == Some("allowed");
    let nested = field(delegation, "mode")?;
    let mode = if truthy(nested) {
        nested
    } else {
        field(data, "mode")?
    };
    Some((mode.as_str(), allowed))
}

fn read_policy(path: &Path, locked: bool) -> Option<Policy> {
    let bytes = fs::read(path).ok()?;
    let mut modes = Vec::new();
    let mut codex_launch_allowed = false;
    for (index, data) in serde_json::Deserializer::from_slice(&bytes)
        .into_iter::<Value>()
        .enumerate()
    {
        let data = data.ok()?;
        let (mode, allowed) = document_policy(&data, locked)?;
        // Preserve legacy stream parsing for modes. Permission requires one JSON document.
        codex_launch_allowed = index == 0 && allowed;
        if let Some(mode) = mode {
            modes.push(mode.to_owned());
        }
    }
    Some(Policy {
        mode: (!modes.is_empty()).then(|| shell_output(&modes.join("\n"))),
        codex_launch_allowed,
    })
}

fn direct_policy(project: &Path, lock: &Path) -> Policy {
    if lock.is_file() {
        return read_policy(lock, true).unwrap_or_default();
    }
    let local = project.join("config/sub-agent-policy.json");
    let base = read_policy(&local, false).unwrap_or_default();
    if base.mode.is_some()
        && let Some(overlay) = env::var_os("MIR_SUB_AGENT_POLICY")
    {
        let overlay = Path::new(&overlay);
        if overlay.is_file() {
            return read_policy(overlay, false).unwrap_or_default();
        }
    }
    base
}

fn has_unique_keys(bytes: &[u8]) -> Option<bool> {
    use crate::python_json::{self, Value};

    // Value has already validated strict JSON. Use the existing duplicate-aware
    // parser to detect decoded key collisions before trusting the serde map.
    let data = python_json::parse(std::str::from_utf8(bytes).ok()?).ok()?;
    let mut pending = vec![&data];
    let mut unique = true;
    while let Some(value) = pending.pop() {
        match value {
            Value::Object(fields) => {
                if fields.has_duplicate_keys() {
                    unique = false;
                    break;
                }
                pending.extend(fields.iter().map(|(_, value)| value));
            }
            Value::Array(values) => pending.extend(values),
            _ => {}
        }
    }
    python_json::discard(data);
    Some(unique)
}

fn plugin_policy(project: &Path, lock: &Path) -> Option<Policy> {
    // Pin the path below the admitted root and refuse symlinks at each step.
    // Concurrent root replacement by another process of the same user is outside the guard contract.
    let file = crate::adoption_fs::parent(project, lock)
        .ok()?
        .open_file()
        .ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_LOCK_BYTES + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > MAX_LOCK_BYTES {
        return None;
    }
    let data: Value = serde_json::from_slice(&bytes).ok()?;
    if !has_unique_keys(&bytes)? || !data.pointer("/policy/delegation")?.is_object() {
        return None;
    }
    let (mode, codex_launch_allowed) = document_policy(&data, true)?;
    Some(Policy {
        mode: mode.map(shell_output),
        codex_launch_allowed,
    })
}

fn resolve_mode(policy: &Policy) -> &str {
    match policy.mode.as_deref() {
        Some(
            mode @ ("force_codex"
            | "force_claude"
            | "select"
            | "per_project"
            | "unrestricted"
            | "user_command_priority"
            | "obey_user"),
        ) => mode,
        _ => "force_codex",
    }
}

/// An undecodable tool name leaves the caller's existing malformed-input path in charge.
pub fn decide(
    input: &[u8],
    project: &Path,
    source: PermissionSource,
) -> Option<(u8, &'static str)> {
    let mut names = Vec::new();
    let mut last_truthy = false;
    for data in serde_json::Deserializer::from_slice(input).into_iter::<Value>() {
        let data = data.ok()?;
        let name = field(&data, "tool_name")?;
        last_truthy = truthy(name);
        names.push(
            name.as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| name.to_string()),
        );
    }
    if !last_truthy {
        return None;
    }
    if !is_delegation_tool(&names.join("\n")) {
        return Some((0, ""));
    }
    // The reference's Python json.load requires one document, unlike jq's stream.
    let agent = serde_json::from_slice::<Value>(input)
        .ok()
        .and_then(|data| {
            data.pointer("/tool_input/subagent_type")
                .and_then(Value::as_str)
                .map(|agent| agent.trim().to_ascii_lowercase())
        });
    let launcher = agent
        .as_deref()
        .is_some_and(|agent| agent == "codex-rescue" || agent.ends_with(":codex-rescue"));
    let lock = project.join(LOCK_PATH);
    let policy = match source {
        PermissionSource::Direct => direct_policy(project, &lock),
        PermissionSource::Plugin => plugin_policy(project, &lock).unwrap_or_default(),
    };
    if launcher && !policy.codex_launch_allowed {
        return Some((2, LAUNCHER_DENIAL));
    }
    if resolve_mode(&policy) != "force_codex" {
        return Some((0, ""));
    }
    if env::var("MIR_R3_FALLBACK").as_deref() == Ok("1") {
        return Some((0, ADVISORY));
    }
    Some((2, BLOCK))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delegation_policy_uses_one_strict_document_with_unique_keys() {
        let scratch = tempfile::tempdir().unwrap();
        let project = scratch.path().canonicalize().unwrap();
        let lock = project.join(LOCK_PATH);
        fs::create_dir(project.join("config")).unwrap();
        let valid = br#"{"policy":{"delegation":{"mode":"select","claude_sub_agent_codex_launch":"allowed"}}}"#;
        fs::write(&lock, valid).unwrap();
        let policy = plugin_policy(&project, &lock).unwrap();
        assert!(policy.codex_launch_allowed);
        assert_eq!(resolve_mode(&policy), "select");

        for suffix in [b"{}".as_slice(), b"\xff"] {
            fs::write(&lock, [valid.as_slice(), suffix].concat()).unwrap();
            assert!(plugin_policy(&project, &lock).is_none());
        }
        fs::write(
            &lock,
            br#"{"policy":{"delegation":{"claude_sub_agent_codex_launch":"allowed","claude_sub_agent_codex_la\u0075nch":"allowed"}}}"#,
        )
        .unwrap();
        assert!(plugin_policy(&project, &lock).is_none());
    }
}
