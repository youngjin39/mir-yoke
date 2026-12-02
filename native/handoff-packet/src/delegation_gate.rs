//! Native delegation gate with ADR-85 launcher policy and legacy mode handling.
#![forbid(unsafe_code)]
use serde_json::Value;
use std::{
    env, fs,
    io::{self, Read, Write},
    path::Path,
};

const LAUNCHER_DENIAL: &str = "[mir BLOCKED] delegation.claude_sub_agent_codex_launch=forbidden: Codex work is never started through a Claude sub-agent (agent codex:codex-rescue, command /codex:rescue). Start Codex directly from the shell tool: node <Claude home>/plugins/cache/openai-codex/codex/<version>/scripts/codex-companion.mjs task --background ...\n";
const BLOCK: &str = "[mir BLOCKED] sub-agent-policy mode=force_codex: A Claude sub-agent is not a delegation backend. Start Codex directly from the shell tool: node <Claude home>/plugins/cache/openai-codex/codex/<version>/scripts/codex-companion.mjs task --background ... (with policy --model/--effort) or use 'python -m tools.mir_executor execute --dispatch --dispatch-brief <brief.json> --background' (codex app-server) for in-repo code/TDD/review writes. Raw codex exec is banned by ADR-69. To temporarily allow a Claude sub-agent set MIR_R3_FALLBACK=1. The mode comes from the Harness-generated config/model-routing.lock.json policy.delegation.mode (never edit it); change it in Mir Harness config/model-routing and redeploy.\n";
const MALFORMED: &str = "[PreToolUse BLOCK] Malformed PreToolUse payload for filter: .tool_name\n";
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

#[derive(Default)]
struct Policy {
    mode: Option<String>,
    codex_launch_allowed: bool,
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
        let policy = field(&data, "policy")?;
        let nested_policy = truthy(policy);
        let policy = if nested_policy { policy } else { &data };
        let delegation = field(policy, "delegation")?;
        // Preserve legacy stream parsing for modes. Permission requires one JSON document.
        codex_launch_allowed = index == 0
            && (!locked || nested_policy)
            && field(delegation, "claude_sub_agent_codex_launch")?.as_str() == Some("allowed");
        let nested = field(delegation, "mode")?;
        let mode = if truthy(nested) {
            nested
        } else {
            field(&data, "mode")?
        };
        if let Some(mode) = mode.as_str() {
            modes.push(mode.to_owned());
        }
    }
    Some(Policy {
        mode: (!modes.is_empty()).then(|| shell_output(&modes.join("\n"))),
        codex_launch_allowed,
    })
}

fn selected_policy(project: &Path) -> Policy {
    let lock = project.join("config/model-routing.lock.json");
    if lock.is_file() {
        return read_policy(&lock, true).unwrap_or_default();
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

fn decide(input: &[u8], project: &Path) -> (i32, &'static str) {
    let mut names = Vec::new();
    let mut last_truthy = false;
    for data in serde_json::Deserializer::from_slice(input).into_iter::<Value>() {
        let Ok(data) = data else {
            return (2, MALFORMED);
        };
        let Some(name) = field(&data, "tool_name") else {
            return (2, MALFORMED);
        };
        last_truthy = truthy(name);
        names.push(
            name.as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| name.to_string()),
        );
    }
    if !last_truthy {
        return (2, MALFORMED);
    }
    let name = shell_output(&names.join("\n"));
    if !matches!(name.as_str(), "Agent" | "Task") {
        return (0, "");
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
    let policy = selected_policy(project);
    if launcher && !policy.codex_launch_allowed {
        return (2, LAUNCHER_DENIAL);
    }
    if resolve_mode(&policy) != "force_codex" {
        return (0, "");
    }
    if env::var("MIR_R3_FALLBACK").as_deref() == Ok("1") {
        return (0, ADVISORY);
    }
    (2, BLOCK)
}

fn main() {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--mir-warmup")) {
        return;
    }
    if env::args().nth(1).as_deref() == Some("--version") {
        println!("delegation-gate 0.1.0");
        return;
    }
    let project = env::var_os("CLAUDE_PROJECT_DIR")
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| ".".into());
    let mut input = Vec::new();
    let (code, message) = if io::stdin().read_to_end(&mut input).is_ok() {
        decide(&input, Path::new(&project))
    } else {
        (2, MALFORMED)
    };
    let code = if io::stderr().write_all(message.as_bytes()).is_err() {
        2
    } else {
        code
    };
    std::process::exit(code);
}
