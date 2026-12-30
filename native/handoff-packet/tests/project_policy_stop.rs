use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Output, Stdio},
};

#[cfg(unix)]
#[path = "support/executable.rs"]
mod executable;

const POLICY: &str = "harness/project-policy.json";
const STOP: &str = "stop-audit";
const FAILURE: &str = "stop-failure-audit";

fn declare(root: &Path, declaration: &str) {
    fs::create_dir_all(root.join("harness")).unwrap();
    fs::write(root.join(POLICY), declaration).unwrap();
}

fn policy(root: &Path, family: Value) {
    declare(
        root,
        &json!({"schema_version": 1, "stop_audit": family}).to_string(),
    );
}

fn invoke(root: &Path, event: &str, input: &str, adapter: Option<&Path>) -> Output {
    let output = invoke_raw(root, event, input, adapter);
    assert!(output.stderr.is_empty(), "{output:?}");
    output
}

fn invoke_raw(root: &Path, event: &str, input: &str, adapter: Option<&Path>) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_project-hooks"));
    command
        .arg(event)
        .current_dir(root)
        .env_clear()
        .env("CLAUDE_PROJECT_DIR", root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(adapter) = adapter {
        command
            .env("MIR_REVIEW_GATE", "1")
            .env("MIR_STOP_REVIEW_ADAPTER", adapter);
    }
    let mut child = command.spawn().unwrap();
    // A job that declines before it reads stdin may exit first; the write then fails with
    // a broken pipe (seen on the hosted Linux lane).
    if let Err(error) = child.stdin.take().unwrap().write_all(input.as_bytes()) {
        assert_eq!(error.kind(), std::io::ErrorKind::BrokenPipe);
    }
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    output
}

fn silent(root: &Path, event: &str, input: &str) {
    let output = invoke(root, event, input, None);
    assert!(output.stdout.is_empty(), "{output:?}");
}

fn declined(root: &Path, event: &str, adapter: Option<&Path>, reason: &str) {
    let output = invoke(root, event, "{}", adapter);
    assert!(
        !root.join("tasks").exists(),
        "invalid policy wrote a record"
    );
    let message = Value::String(format!("{POLICY} (stop_audit): {reason}"));
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        format!("{{\"continue\": true, \"systemMessage\": {message}}}\n")
    );
}

fn record(dir: &Path) -> String {
    let entries: Vec<_> = fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("cannot read {dir:?}: {e}"))
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(entries.len(), 1, "{dir:?}");
    fs::read_to_string(entries[0].path()).unwrap()
}

#[test]
fn stop_uses_the_configured_directory_and_stop_failure_keeps_its_own() {
    for event in [STOP, FAILURE] {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path();
        let declaration = r#"{"schema_version":1,"later":{"future_key":5},"stop_audit":{"stop_directory":"audit/nested"}}"#;
        let padding = " ".repeat(65_536 - declaration.len());
        declare(root, &format!("{declaration}{padding}"));
        silent(root, event, "{}");
        if event == STOP {
            assert!(record(&root.join("audit/nested")).contains("timestamp:"));
            assert!(!root.join("tasks").exists());
        } else {
            assert!(record(&root.join("tasks/sessions")).contains("StopFailure"));
            assert!(!root.join("audit").exists());
        }
    }
}

#[test]
fn stop_failure_uses_its_configured_directory() {
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    policy(root, json!({"stop_failure_directory": "audit/failure"}));
    silent(root, FAILURE, "{}");
    assert!(record(&root.join("audit/failure")).contains("StopFailure"));
    assert!(!root.join("tasks").exists());
}

#[test]
fn stop_failure_directory_leaves_stop_alone() {
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    policy(root, json!({"stop_failure_directory": "audit/failure"}));
    silent(root, STOP, "{}");
    assert!(record(&root.join("tasks/sessions")).contains("timestamp:"));
    assert!(!root.join("audit").exists());
}

#[test]
fn invalid_stop_failure_directory_declines_both_events() {
    for event in [STOP, FAILURE] {
        for dir in ["", "/a", "a/../b", "a\\b", &"a".repeat(256)] {
            let scratch = tempfile::tempdir().unwrap();
            let root = scratch.path();
            policy(root, json!({"stop_failure_directory": dir}));
            declined(root, event, None, "invalid stop_failure_directory");
            assert_eq!(fs::read_dir(root).unwrap().count(), 1, "{event} {dir:?}");
        }
    }
}

#[test]
fn stop_omits_the_assistant_field() {
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    policy(root, json!({"assistant_record": "none"}));
    silent(
        root,
        STOP,
        r#"{"last_assistant_message":"private","cwd":"/synthetic"}"#,
    );
    let body = record(&root.join("tasks/sessions"));
    let (timestamp, fields) = body.split_once('\n').unwrap();
    assert!(timestamp.starts_with("timestamp: "));
    assert_eq!(
        fields,
        "stop_hook_active: ''\ncwd: '/synthetic'\nhook_event_name: 'Stop'\n"
    );
}

#[test]
fn stop_counts_and_hashes_the_full_stringified_message() {
    let cases = [
        (
            "chars",
            json!("a\u{e9}\u{1f980}e\u{301}"),
            "last_assistant_message_chars: 5\n",
        ),
        (
            "length_sha256",
            json!("a\u{e9}\u{1f980}e\u{301}"),
            "last_assistant_message_length: 5\nlast_assistant_message_sha256: 0c0fa05c74082fc234e8e1852ea4ac88aef258b31de2c4f69116d48ad2ccd550\n",
        ),
        ("chars", Value::Null, "last_assistant_message_chars: 4\n"),
        (
            "length_sha256",
            json!("a".repeat(501)),
            "last_assistant_message_length: 501\nlast_assistant_message_sha256: 1b2c4bb5b20ed5bd7cf63b1a4ab74f0b3895dcb20a9f83573e3a53bd05f00de2\n",
        ),
    ];
    for (mode, input, message_fields) in cases {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path();
        policy(root, json!({"assistant_record": mode}));
        let input =
            json!({"last_assistant_message": input, "stop_hook_active":true, "cwd":"/synthetic"});
        silent(root, STOP, &input.to_string());
        let body = record(&root.join("tasks/sessions"));
        let (_, fields) = body.split_once('\n').unwrap();
        assert_eq!(
            fields,
            format!(
                "stop_hook_active: True\n{message_fields}cwd: '/synthetic'\nhook_event_name: 'Stop'\n"
            )
        );
    }
}

#[test]
fn both_events_record_non_objects_as_parse_failures() {
    for event in [STOP, FAILURE] {
        for input in ["[]", "null", "42", r#""text""#, "{broken"] {
            let scratch = tempfile::tempdir().unwrap();
            let root = scratch.path();
            policy(root, json!({"non_object": "record"}));
            silent(root, event, input);
            let reason = if input == "{broken" {
                "invalid JSON"
            } else {
                "not a JSON object"
            };
            let body = record(&root.join("tasks/sessions"));
            if event == STOP {
                let (_, fields) = body.split_once('\n').unwrap();
                assert_eq!(
                    fields,
                    format!("parse_error: '{reason}'\nstop_hook_active: parse-failure\n")
                );
            } else {
                let ts = serde_json::from_str::<Value>(&body).unwrap()["ts"].clone();
                assert!(ts.is_string());
                assert_eq!(
                    body,
                    format!(
                        concat!(
                            "{{\n  \"hook\": \"StopFailure\",\n  \"ts\": {},\n",
                            "  \"parse_ok\": false,\n  \"parse_error\": \"{}\",\n",
                            "  \"session_id\": null,\n  \"error_type\": null,\n",
                            "  \"hook_event_name\": null,\n  \"cwd\": null,\n",
                            "  \"transcript_path\": null,\n  \"raw_keys\": []\n}}\n"
                        ),
                        ts, reason
                    )
                );
            }
        }
    }
}

#[test]
fn unknown_stop_key_declines_both_events() {
    for event in [STOP, FAILURE] {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path();
        policy(root, json!({"future_restriction": true}));
        declined(root, event, None, "unknown key");
    }
}

#[test]
fn invalid_schema_or_family_value_declines() {
    let cases = [
        (
            r#"{"schema_version":1.0}"#,
            "schema_version must be integer 1",
        ),
        (
            r#"{"schema_version":1,"later":false}"#,
            "family values must be objects",
        ),
        (
            r#"{"schema_version":1,"stop_audit":{"review":false}}"#,
            "invalid review",
        ),
        (
            r#"{"schema_version":1,"stop_audit":{"assistant_record":"full"}}"#,
            "invalid assistant_record",
        ),
        (
            r#"{"schema_version":1,"stop_audit":{"non_object":"other"}}"#,
            "invalid non_object",
        ),
        (
            r#"{"schema_version":1,"stop_audit":{"stop_directory":3}}"#,
            "invalid stop_directory",
        ),
        ("{broken", "invalid JSON object"),
    ];
    for (declaration, reason) in cases {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path();
        declare(root, declaration);
        declined(root, STOP, None, reason);
    }
}

#[test]
fn invalid_directory_is_declined_before_creating_any_component() {
    for dir in [
        "audit/../out",
        "",
        "/out",
        "audit//out",
        "audit/./out",
        "audit/",
        "audit\\out",
        "audit/\0out",
        &"a".repeat(256),
    ] {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path();
        policy(root, json!({"stop_directory": dir}));
        declined(root, STOP, None, "invalid stop_directory");
        assert_eq!(fs::read_dir(root).unwrap().count(), 1, "{dir:?}");
    }
}

#[test]
fn duplicate_policy_keys_are_declined() {
    for declaration in [
        r#"{"schema_version":1,"stop_audit":{"review":"off","revi\u0065w":"environment"}}"#,
        r#"{"schema_version":1,"schema_version":1}"#,
        r#"{"schema_version":1,"later":{},"later":{}}"#,
    ] {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path();
        declare(root, declaration);
        declined(root, STOP, None, "duplicate key");
    }
}

#[test]
fn invalid_policy_file_layout_is_declined() {
    for case in ["oversize", "array", "file-directory"] {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path();
        let reason = match case {
            "oversize" => {
                let declaration = r#"{"schema_version":1}"#;
                let padding = " ".repeat(65_537 - declaration.len());
                declare(root, &format!("{declaration}{padding}"));
                "file exceeds 65536 bytes"
            }
            "array" => {
                declare(root, " \n[]");
                "first non-space byte must be '{'"
            }
            _ => {
                fs::create_dir_all(root.join(POLICY)).unwrap();
                "file is not a regular file"
            }
        };
        declined(root, FAILURE, None, reason);
    }
}

#[cfg(unix)]
#[test]
fn policy_file_and_harness_links_are_declined() {
    use std::os::unix::fs::symlink;
    for link_harness in [false, true] {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path();
        let other = root.join("other");
        policy(&other, json!({}));
        let reason = if link_harness {
            symlink(other.join("harness"), root.join("harness")).unwrap();
            "harness is not a real directory"
        } else {
            fs::create_dir(root.join("harness")).unwrap();
            symlink(other.join(POLICY), root.join(POLICY)).unwrap();
            "file is not a regular file"
        };
        declined(root, STOP, None, reason);
    }
}

#[cfg(unix)]
#[test]
fn audit_directory_does_not_follow_links_below_the_root() {
    use std::os::unix::fs::symlink;
    for link_at_leaf in [false, true] {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path();
        let outside = root.join("other");
        fs::create_dir(&outside).unwrap();
        if link_at_leaf {
            fs::create_dir(root.join("tasks")).unwrap();
            symlink(&outside, root.join("tasks/sessions")).unwrap();
        } else {
            symlink(&outside, root.join("tasks")).unwrap();
        }
        policy(root, json!({}));
        let output = invoke_raw(root, STOP, "{}", None);
        assert!(output.stdout.is_empty(), "{output:?}");
        let warning = String::from_utf8(output.stderr).unwrap();
        assert!(
            warning.starts_with("mir-stop: warning: could not create audit directory: "),
            "{warning}"
        );
        assert_eq!(warning.lines().count(), 1, "{warning}");
        assert_eq!(fs::read_dir(outside).unwrap().count(), 0);
    }
}

#[cfg(unix)]
#[test]
fn a_blocked_audit_directory_warns_with_its_path_and_writes_no_record() {
    for (event, prefix) in [
        (STOP, "mir-stop: warning: could not create audit directory"),
        (FAILURE, "[mir stop-failure-audit] cannot create dir"),
    ] {
        for with_policy in [false, true] {
            let scratch = tempfile::tempdir().unwrap();
            let root = scratch.path();
            let blocked = root.join("tasks/sessions");
            fs::create_dir(root.join("tasks")).unwrap();
            fs::write(&blocked, "kept").unwrap();
            if with_policy {
                policy(root, json!({}));
            }
            let output = invoke_raw(root, event, "{}", None);
            assert!(output.stdout.is_empty(), "{output:?}");
            assert_eq!(
                String::from_utf8(output.stderr).unwrap(),
                format!(
                    "{prefix}: [Errno 17] File exists: '{}'\n",
                    blocked.display()
                )
            );
            assert_eq!(fs::read(&blocked).unwrap(), b"kept");
            assert_eq!(fs::read_dir(root.join("tasks")).unwrap().count(), 1);
        }
    }
}

#[cfg(unix)]
fn review_adapter(root: &Path) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let adapter = root.join("review-adapter");
    executable::write(
        &adapter,
        "#!/bin/sh\nprintf '%s\\n' started\n: > review-started\n",
    )
    .unwrap();
    fs::set_permissions(&adapter, fs::Permissions::from_mode(0o700)).unwrap();
    adapter
}

#[cfg(unix)]
#[test]
fn review_off_overrides_the_environment() {
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    let adapter = review_adapter(root);
    policy(root, json!({"review": "off"}));
    let output = invoke(root, STOP, "{}", Some(&adapter));
    assert!(!root.join("review-started").exists());
    assert!(output.stdout.is_empty(), "{output:?}");
    record(&root.join("tasks/sessions"));
    policy(root, json!({"review": "environment"}));
    let output = invoke(root, STOP, "{}", Some(&adapter));
    assert!(root.join("review-started").exists());
    assert_eq!(output.stdout, b"started\n");
}

#[cfg(unix)]
#[test]
fn invalid_policy_prevents_review_and_audit() {
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    let adapter = review_adapter(root);
    policy(root, json!({"review": "unexpected"}));
    declined(root, STOP, Some(&adapter), "invalid review");
    assert!(!root.join("review-started").exists());
}

#[cfg(unix)]
#[test]
fn a_project_without_a_policy_keeps_todays_record_whatever_harness_is() {
    for make_harness in [
        (|root: &Path| fs::write(root.join("harness"), "not a directory").unwrap()) as fn(&Path),
        |root: &Path| {
            fs::create_dir(root.join("elsewhere")).unwrap();
            std::os::unix::fs::symlink("elsewhere", root.join("harness")).unwrap();
        },
        |root: &Path| std::os::unix::fs::symlink("missing", root.join("harness")).unwrap(),
    ] {
        let tree = tempfile::tempdir().unwrap();
        make_harness(tree.path());
        silent(tree.path(), STOP, "{}");
        assert!(record(&tree.path().join("tasks/sessions")).contains("stop_hook_active"));
    }
}

#[cfg(unix)]
#[test]
fn a_policy_link_without_a_target_is_declined_not_absent() {
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    fs::create_dir(root.join("harness")).unwrap();
    std::os::unix::fs::symlink("missing.json", root.join(POLICY)).unwrap();
    declined(root, STOP, None, "file is not a regular file");
}
