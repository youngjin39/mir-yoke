//! The fields of a declared agent route, one row for each, and the refusal of a wrong section.
use super::run::Run;
use handoff_packet::{
    executor_dispatch_provider::CODEX_BASE_INSTRUCTIONS, executor_policy::Policy,
    executor_target_policy::NativePolicy, user_runtime_install::sha256_bytes,
};
use serde_json::{Value, json};
use std::fs;

const DEFINITION: &str = "---\nname: offline-agent\n---\nOffline.\n";
const LOCK: &str = r#"{"agent_criteria": {"offline-agent": {"category": "unit"}}}"#;

/// Everything that a row may change, with the values that most rows have.
struct Row {
    name: &'static str,
    rule: Value,
    agent: &'static str,
    lock: Option<&'static str>,
    sandbox: &'static str,
    opted_in: bool,
}

/// What the route is, or the text of its refusal. `null` leaves the agent to the account.
fn resolve(row: &Row) -> Result<Value, String> {
    let folder = tempfile::tempdir().unwrap();
    let write = |name: &str, text: &str| {
        let file = folder.path().join(name);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    };
    for name in ["offline-agent", "Offline_Agent"] {
        write(&format!(".claude/agents/{name}.md"), DEFINITION);
        write(&format!(".codex/agents/{name}.toml"), row.sandbox);
    }
    if let Some(lock) = row.lock {
        write("config/model-routing.lock.json", lock);
    }
    if row.opted_in {
        write(
            "config/mir-executor.local.json",
            r#"{"codex_sandbox_default": "danger-full-access"}"#,
        );
    }
    let mut rule = json!({"source": "claude", "criteria": "declared", "backend": "policy",
        "sandbox": "unset", "invalid_lock": "empty"});
    for (key, value) in row.rule.as_object().unwrap() {
        rule[key] = value.clone();
    }
    let policy = NativePolicy::parse(&json!({"version": 1, "agent_route": rule})).unwrap();
    let account = Policy::resolve(&json!({"mode": "select", "default_backend": "claude",
        "routing": {"default": {"model": "policy-model", "reasoning_effort": "medium"},
            "by_category": {"unit": {"model": "unit-model", "reasoning_effort": "low"}}}}));
    let route = policy.agent_route.as_ref().unwrap();
    let route = route.resolve(folder.path(), row.agent, &account, None, None, None)?;
    Ok(route.unwrap_or(Value::Null))
}

const PROFILE: &str =
    "developer_instructions = \"  Generated.  \"\r\nsandbox_mode = \"workspace-write\"\r\n";
const READ_ONLY: &str = "developer_instructions = \"G\"\nsandbox_mode = \"read-only\"\n";
const FULL: &str = "developer_instructions = \"G\"\nsandbox_mode = \"danger-full-access\"\n";

#[test]
fn every_field_of_a_declared_route_has_its_effect() {
    let row = |name, rule| Row {
        name,
        rule,
        agent: "offline-agent",
        lock: Some(LOCK),
        sandbox: PROFILE,
        opted_in: false,
    };
    let codex = |sandbox: &str| json!({"source": "codex", "sandbox": sandbox});
    let claude = json!({"execution_backend": "claude", "model": "unit-model",
        "reasoning_effort": "low", "sandbox": null, "target_agent": "offline-agent",
        "definition_path": ".claude/agents/offline-agent.md",
        "definition_sha256": sha256_bytes(DEFINITION.as_bytes()),
        "base_instructions": CODEX_BASE_INSTRUCTIONS});
    let generated = json!({"definition_path": ".codex/agents/offline-agent.toml",
        "definition_sha256": sha256_bytes(PROFILE.as_bytes()),
        "base_instructions": "  Generated.  ", "sandbox": null});
    let opted = json!({"base_instructions": "Generated.", "sandbox": "workspace-write",
        "definition_sha256": sha256_bytes(PROFILE.replace("\r\n", "\n").as_bytes())});
    let model = |model: Value, effort: Value| json!({"model": model, "reasoning_effort": effort});
    let null = Value::Null;
    let rows = [
        (row("the category of the lock", json!({})), Ok(claude)),
        (
            Row {
                lock: None,
                ..row("no category", json!({}))
            },
            Ok(model(null.clone(), null.clone())),
        ),
        (
            row(
                "a lock that names the agent defers",
                json!({"criteria": "defer"}),
            ),
            Ok(null.clone()),
        ),
        (
            Row {
                lock: Some("{}"),
                ..row("a lock without it does not", json!({"criteria": "defer"}))
            },
            Ok(model(null.clone(), null.clone())),
        ),
        (
            Row {
                lock: None,
                ..row("a category for every agent", json!({"criteria": "default"}))
            },
            Ok(model(json!("policy-model"), json!("medium"))),
        ),
        (
            row(
                "but the lock names it first",
                json!({"criteria": "default"}),
            ),
            Ok(model(json!("unit-model"), json!("low"))),
        ),
        (
            row("one backend", json!({"backend": "codex"})),
            Ok(json!({"execution_backend": "codex"})),
        ),
        (
            row("a generated profile", codex("read_only")),
            Ok(generated),
        ),
        (
            Row {
                sandbox: READ_ONLY,
                ..row("its narrow sandbox", codex("read_only"))
            },
            Ok(json!({"sandbox": "read-only"})),
        ),
        (
            Row {
                sandbox: FULL,
                ..row("not its wide one", codex("read_only"))
            },
            Ok(json!({"sandbox": null})),
        ),
        (row("two agreements", codex("double_opt_in")), Ok(opted)),
        (
            Row {
                sandbox: FULL,
                ..row("one of them", codex("double_opt_in"))
            },
            Ok(json!({"sandbox": "workspace-write"})),
        ),
        (
            Row {
                sandbox: FULL,
                opted_in: true,
                ..row("both of them", codex("double_opt_in"))
            },
            Ok(json!({"sandbox": "danger-full-access"})),
        ),
        (
            Row {
                opted_in: true,
                ..row("the other one", codex("double_opt_in"))
            },
            Ok(json!({"sandbox": "workspace-write"})),
        ),
        (
            Row {
                sandbox: "sandbox_mode = \"read-only\"\n",
                ..row("no instructions", codex("double_opt_in"))
            },
            Err("developer_instructions"),
        ),
        (
            Row {
                lock: Some("{"),
                ..row("a broken lock is none", json!({}))
            },
            Ok(model(null.clone(), null.clone())),
        ),
        (
            Row {
                lock: Some("["),
                ..row(
                    "a broken lock is an error",
                    json!({"invalid_lock": "error"}),
                )
            },
            Err("Expecting value: line 1 column 2 (char 1)"),
        ),
        (
            Row {
                lock: Some("[]"),
                ..row("a list is a broken lock", json!({"invalid_lock": "error"}))
            },
            Err("sub-agent policy must be a JSON object"),
        ),
        (
            row("other names", json!({"names": ["other"]})),
            Ok(null.clone()),
        ),
        (
            row("its name", json!({"names": ["other", "offline-agent"]})),
            Ok(json!({"target_agent": "offline-agent"})),
        ),
        (
            Row {
                agent: "Offline_Agent",
                ..row("any name", json!({}))
            },
            Ok(json!({"target_agent": "Offline_Agent"})),
        ),
        (
            Row {
                agent: "Offline_Agent",
                ..row("a name in small letters", json!({"name_filter": true}))
            },
            Ok(null.clone()),
        ),
        (
            Row {
                agent: "absent",
                ..row("no definition", json!({}))
            },
            Ok(null),
        ),
    ];
    for (row, expected) in rows {
        let route = resolve(&row);
        match expected {
            Ok(Value::Object(fields)) => {
                let route = route.unwrap();
                for (key, value) in fields {
                    assert_eq!(route[&key], value, "{}: {key}", row.name);
                }
            }
            Ok(null) => assert_eq!(route, Ok(null), "{}", row.name),
            Err(text) => assert_eq!(route, Err(text.to_owned()), "{}", row.name),
        }
    }
}

#[test]
fn a_wrong_section_stops_a_run_before_anything_starts() {
    let admission = json!({});
    for (name, policy, line) in [
        (
            "a later version",
            json!({"version": 2, "target_admission": admission}),
            "version must be integer 1",
        ),
        (
            "an unknown section",
            json!({"version": 1, "target_admission": admission, "more": true}),
            "unknown field native_policy.more",
        ),
        (
            "no route",
            json!({"version": 1, "agent_route": null}),
            "agent_route must be an object",
        ),
        (
            "an empty route",
            json!({"version": 1, "agent_route": {}}),
            "source must be a string",
        ),
        (
            "no mapping",
            json!({"version": 1, "target_admission": admission, "verifier_aliases": true}),
            "verifier_aliases must be an object",
        ),
        (
            "an unknown root",
            json!({"version": 1, "target_admission": admission,
                "verifier_aliases": {"configuration_root": "other"}}),
            "configuration_root must be initial or target",
        ),
    ] {
        let run = Run::direct();
        run.configure(json!({"native_policy": policy}));
        let wrong = "native local policy configuration error: native_policy";
        run.start().refused(name, &format!("{wrong}: {line}"));
    }
}
