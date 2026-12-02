use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Stdio},
};

const PROMPT: &str = "Review the migration ledger before the release window closes";
const TERMS: &str = "review migration ledger before release window";

fn declare(root: &Path, policy: Value) {
    fs::create_dir_all(root.join("harness")).unwrap();
    fs::write(root.join("harness/project-policy.json"), policy.to_string()).unwrap();
}

fn submit(root: &Path) -> String {
    let mut child = Command::new(env!("CARGO_BIN_EXE_project-hooks"))
        .arg("prompt-submit")
        .current_dir(root)
        .env_clear()
        .env("CLAUDE_PROJECT_DIR", root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let input = json!({"prompt": PROMPT}).to_string();
    // A job that declines before it reads stdin may exit first; the write then fails with
    // a broken pipe (seen on the hosted Linux lane).
    if let Err(error) = child.stdin.take().unwrap().write_all(input.as_bytes()) {
        assert_eq!(error.kind(), std::io::ErrorKind::BrokenPipe);
    }
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn advisory(command: &str) -> String {
    format!("[context-pull] Candidate retrieval: {command} context pull \"{TERMS}\"\n")
}

fn declined(reason: &str) -> String {
    let message = Value::String(format!(
        "harness/project-policy.json (prompt_submit): {reason}"
    ));
    format!("{{\"continue\": true, \"systemMessage\": {message}}}\n")
}

#[test]
fn the_default_command_stays_without_a_prompt_family() {
    for policy in [
        None,
        Some(json!({"schema_version": 1})),
        Some(json!({"schema_version": 1, "prompt_submit": {}})),
        Some(json!({"schema_version": 1, "prompt_submit": {"command": "scripts/mir.sh"}})),
        Some(json!({"schema_version": 1, "stop_audit": {"unknown": 1}})),
    ] {
        let scratch = tempfile::tempdir().unwrap();
        if let Some(policy) = policy {
            declare(scratch.path(), policy);
        }
        assert_eq!(submit(scratch.path()), advisory("scripts/mir.sh"));
    }
}

#[test]
fn the_policy_selects_the_uv_command() {
    let scratch = tempfile::tempdir().unwrap();
    declare(
        scratch.path(),
        json!({"schema_version": 1, "prompt_submit": {"command": "uv run mir"}}),
    );
    assert_eq!(submit(scratch.path()), advisory("uv run mir"));
}

#[test]
fn an_invalid_prompt_family_declines_without_an_advisory() {
    for (family, reason) in [
        (json!({"command": "mir"}), "invalid command"),
        (json!({"command": 3}), "invalid command"),
        (json!({"command": "uv run mir", "terms": 3}), "unknown key"),
    ] {
        let scratch = tempfile::tempdir().unwrap();
        declare(
            scratch.path(),
            json!({"schema_version": 1, "prompt_submit": family}),
        );
        assert_eq!(submit(scratch.path()), declined(reason));
    }
    let scratch = tempfile::tempdir().unwrap();
    declare(scratch.path(), json!({"schema_version": 2}));
    let output = submit(scratch.path());
    assert!(
        output.starts_with("{\"continue\": true, \"systemMessage\": \"harness/project-policy.json (prompt_submit): "),
        "{output}"
    );
    assert_eq!(output.lines().count(), 1);
}
