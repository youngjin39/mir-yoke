//! Exercise post-edit project policies through both delivery forms.
use serde_json::{Value, json};
use std::{
    fs,
    io::Seek,
    path::Path,
    process::{Command, Output},
};

#[cfg(unix)]
#[path = "support/executable.rs"]
mod executable;

const CHECK: &str = "post-edit-check";
const SYNC: &str = "post-edit-memory-sync";
const POLICY: &str = "harness/project-policy.json";
const CHECK_INPUT: &str = "sample.py";
const DEBUG: &str = "[WARNING] print() detected in sample.py at line(s) 1,4";
const CREDENTIAL: &str = "[CRITICAL] Possible credential/API key detected in sample.py";
const REDACTION: &str = " \u{2014} value redacted; rotate immediately if real.";

fn project(root: &Path) {
    fs::create_dir(root.join("harness")).unwrap();
    fs::write(
        root.join("harness/project-hooks.json"),
        r#"{"schema_version":4,"delivery":"plugin","jobs":"all","except":[]}"#,
    )
    .unwrap();
    fs::write(
        root.join(CHECK_INPUT),
        "print(1)\naws_secret_access_key = 'FAKE-FIXTURE'\n\
         # sample\nprint(2)\naws_secret_access_key = 'FAKE-FIXTURE'\n\
         aws_secret_access_key = 'FAKE-FIXTURE'\naws_secret_access_key = 'FAKE-FIXTURE'\n",
    )
    .unwrap();
}

fn invoke(root: &Path, plugin: bool, job: &str, tool_input: Value) -> Output {
    invoke_at(root, root, plugin, job, tool_input)
}

fn invoke_at(
    root: &Path,
    selected_root: &Path,
    plugin: bool,
    job: &str,
    tool_input: Value,
) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_project-hooks"));
    if plugin {
        command.arg("plugin");
    }
    let mut input = tempfile::tempfile_in(root).unwrap();
    serde_json::to_writer(
        &mut input,
        &json!({"hook_event_name":"PostToolUse","tool_name":"Edit","tool_input":tool_input}),
    )
    .unwrap();
    input.rewind().unwrap();
    command
        .arg(job)
        .env_clear()
        .env("CLAUDE_PROJECT_DIR", selected_root)
        .env("HOME", root.parent().unwrap())
        .env("TMPDIR", root)
        .current_dir(root)
        .stdin(input)
        .output()
        .unwrap()
}

fn hook_json(message: &str) -> String {
    format!(
        "{{\"continue\": true, \"systemMessage\": {}}}\n",
        json!(message)
    )
}

/// A finding reaches the person and the model; a policy error only the person.
fn finding_json(message: &str) -> String {
    let message = json!(message);
    format!(
        "{{\"continue\": true, \"systemMessage\": {message}, \"hookSpecificOutput\": {{\"hookEventName\": \"PostToolUse\", \"additionalContext\": {message}}}}}\n"
    )
}

fn assert_output(output: Output, expected: &str) {
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    assert_eq!(String::from_utf8(output.stdout).unwrap(), expected);
}

fn assert_check(root: &Path, plugin: bool, path: &str, advisory: &str) {
    let expected = if advisory.is_empty() {
        String::new()
    } else if plugin {
        finding_json(advisory)
    } else {
        format!("{advisory}\n")
    };
    assert_output(
        invoke(root, plugin, CHECK, json!({"file_path":path})),
        &expected,
    );
}

#[test]
fn presence_preserves_debug_lines_and_emits_one_credential_advisory() {
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    project(root);
    fs::write(root.join("clean.py"), "# sample\n").unwrap();
    let default = format!("{DEBUG}\n{CREDENTIAL} at line(s) 2,5,6{REDACTION}");
    let presence = format!("{DEBUG}\n{CREDENTIAL}{REDACTION}");
    for (policy, expected) in [
        (None, &default),
        (Some(r#"{"schema_version":1}"#), &default),
        (
            Some(r#"{"schema_version":1,"post_edit_check":{"credential_detail":"first_three"}}"#),
            &default,
        ),
        (
            Some(r#"{"schema_version":1,"post_edit_check":{"credential_detail":"presence"}}"#),
            &presence,
        ),
    ] {
        if let Some(policy) = policy {
            fs::write(root.join(POLICY), policy).unwrap();
        }
        for plugin in [false, true] {
            assert_check(root, plugin, CHECK_INPUT, expected);
            assert_check(root, plugin, "clean.py", "");
        }
    }
}

#[cfg(unix)]
#[test]
fn check_shows_a_project_file_below_the_project_however_its_path_is_written() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    fs::create_dir(&root).unwrap();
    project(&root);
    let written = root.to_str().unwrap();
    let advisory = format!("{DEBUG}\n{CREDENTIAL} at line(s) 2,5,6{REDACTION}\n");
    for (selected, file) in [
        (format!("{written}/"), format!("{written}/{CHECK_INPUT}")),
        (format!("{written}//"), format!("{written}/{CHECK_INPUT}")),
        (format!("{written}/./"), format!("{written}/{CHECK_INPUT}")),
        (written.into(), format!("{written}//{CHECK_INPUT}")),
    ] {
        for (plugin, expected) in [
            (false, advisory.clone()),
            (true, finding_json(advisory.trim_end())),
        ] {
            let file = json!({"file_path": file});
            let output = invoke_at(&root, Path::new(&selected), plugin, CHECK, file);
            assert_output(output, &expected);
        }
    }
}

#[test]
fn check_ignores_invalid_sync_family() {
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    project(root);
    fs::write(
        root.join(POLICY),
        r#"{"schema_version":1,"post_edit_check":{"credential_detail":"presence"},"post_edit_memory_sync":{"scope":"invalid"}}"#,
    )
    .unwrap();
    for plugin in [false, true] {
        assert_check(
            root,
            plugin,
            CHECK_INPUT,
            &format!("{DEBUG}\n{CREDENTIAL}{REDACTION}"),
        );
    }
}

#[test]
fn invalid_check_policy_reports_one_line_without_scanning() {
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    project(root);
    for (policy, reason) in [
        ("malformed policy", "first non-space byte must be '{'"),
        (
            r#"{"schema_version":2}"#,
            "schema_version must be integer 1",
        ),
        (
            r#"{"schema_version":1,"post_edit_check":{"extra":true}}"#,
            "unknown key",
        ),
        (
            r#"{"schema_version":1,"post_edit_check":{"credential_detail":"presence","credential_detail":"first_three"}}"#,
            "duplicate key",
        ),
        (
            r#"{"schema_version":1,"post_edit_check":{"credential_detail":1}}"#,
            "invalid credential_detail",
        ),
        (
            r#"{"schema_version":1,"post_edit_check":{"credential_detail":"other"}}"#,
            "invalid credential_detail",
        ),
    ] {
        fs::write(root.join(POLICY), policy).unwrap();
        let expected = hook_json(&format!(
            "harness/project-policy.json (post_edit_check): {reason}"
        ));
        for plugin in [false, true] {
            assert_output(
                invoke(root, plugin, CHECK, json!({"file_path":CHECK_INPUT})),
                &expected,
            );
        }
    }
}

#[test]
fn plugin_sync_without_harness_config_ignores_invalid_policy() {
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    project(root);
    fs::write(root.join(POLICY), "malformed policy").unwrap();
    assert_output(
        invoke(
            root,
            true,
            SYNC,
            json!({"file_path":"docs/decisions/adr-1.md"}),
        ),
        "",
    );
}

#[cfg(unix)]
mod sync {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    fn ready(base: &Path) -> std::path::PathBuf {
        let root = base.join("project");
        fs::create_dir(&root).unwrap();
        project(&root);
        fs::create_dir(root.join(".mir")).unwrap();
        fs::write(root.join("harness_a.toml"), "").unwrap();
        fs::write(root.join(".mir/memory.db"), "synthetic readiness marker").unwrap();
        let cli = base.join("mir-stub");
        executable::write(&cli, "#!/bin/sh\nprintf 'sync\\n' >> sync-calls.txt\n").unwrap();
        fs::set_permissions(&cli, fs::Permissions::from_mode(0o755)).unwrap();
        let digest = Command::new("shasum")
            .args(["-a", "256"])
            .arg(&cli)
            .output()
            .unwrap();
        assert!(digest.status.success(), "{digest:?}");
        let hash = std::str::from_utf8(&digest.stdout)
            .unwrap()
            .split_whitespace()
            .next()
            .unwrap();
        fs::write(
            root.join(".mir/bootstrap-receipt.json"),
            json!({"cli":{"executable":cli,"sha256":hash}}).to_string(),
        )
        .unwrap();
        root
    }

    fn assert_sync(root: &Path, plugin: bool, input: Value, expected_call: bool) {
        let case = input.to_string();
        assert_output(invoke(root, plugin, SYNC, input), "");
        let marker = root.join("sync-calls.txt");
        if expected_call {
            assert_eq!(fs::read_to_string(&marker).unwrap(), "sync\n", "{case}");
            fs::remove_file(marker).unwrap();
        } else {
            assert!(!marker.exists(), "{case} (plugin={plugin})");
        }
    }

    #[test]
    fn direct_sync_reads_the_policy_under_its_resolved_root() {
        let scratch = tempfile::tempdir().unwrap();
        let root = ready(scratch.path());
        fs::write(
            root.join(POLICY),
            r#"{"schema_version":1,"post_edit_memory_sync":{"scope":"adr_markdown"}}"#,
        )
        .unwrap();
        for spelling in [
            std::path::PathBuf::from("~/project"),
            scratch.path().join("missing/../project"),
        ] {
            let output = invoke_at(
                &root,
                &spelling,
                false,
                SYNC,
                json!({"file_path":"docs/notes.md"}),
            );
            assert_output(output, "");
            let marker = root.join("sync-calls.txt");
            assert!(!marker.exists(), "{spelling:?}");
            let output = invoke_at(
                &root,
                &spelling,
                false,
                SYNC,
                json!({"file_path":"docs/decisions/adr-1.md"}),
            );
            assert_output(output, "");
            assert_eq!(fs::read_to_string(&marker).unwrap(), "sync\n");
            fs::remove_file(marker).unwrap();
        }
    }

    #[test]
    fn adr_scope_rejects_notes_and_misplaced_prefixes() {
        let scratch = tempfile::tempdir().unwrap();
        let root = ready(scratch.path());
        let native = r#"{"schema_version":1,"post_edit_memory_sync":{"scope":"native"}}"#;
        let adr = r#"{"schema_version":1,"post_edit_memory_sync":{"scope":"adr_markdown"}}"#;
        for policy in [
            None,
            Some(r#"{"schema_version":1}"#),
            Some(native),
            Some(adr),
        ] {
            if let Some(policy) = policy {
                fs::write(root.join(POLICY), policy).unwrap();
            }
            for plugin in [false, true] {
                for path in ["docs/notes.md", "tasks/docs/decisions/adr-1.md"] {
                    assert_sync(
                        &root,
                        plugin,
                        json!({"file_path":path}),
                        policy != Some(adr),
                    );
                }
            }
        }
    }

    #[test]
    fn adr_scope_allows_nested_paths_and_syncs_once_per_patch() {
        let scratch = tempfile::tempdir().unwrap();
        let root = ready(scratch.path());
        fs::write(
            root.join(POLICY),
            r#"{"schema_version":1,"post_edit_memory_sync":{"scope":"adr_markdown"}}"#,
        )
        .unwrap();
        symlink("docs/decisions", root.join("alias")).unwrap();
        fs::create_dir_all(root.join("docs/decisions")).unwrap();
        symlink(scratch.path(), root.join("docs/decisions/adr-escape")).unwrap();
        for plugin in [false, true] {
            assert_sync(
                &root,
                plugin,
                json!({"file_path":"docs/decisions/adr-0001/part.md"}),
                true,
            );
            assert_sync(
                &root,
                plugin,
                json!({"file_path":"alias/adr-2.md","patch":"*** Update File: docs/decisions/adr-3.md\n*** Delete File: docs/notes.md"}),
                true,
            );
            assert_sync(
                &root,
                plugin,
                json!({"patch":"*** Update File: docs/notes.md"}),
                false,
            );
            for path in [
                "docs/decisions/adr-escape/part.md",
                "docs/decisions/adr-2.MD",
                "docs/decisions/adr-2/../../memory-map.md",
                "tasks/lessons.md",
            ] {
                assert_sync(&root, plugin, json!({"file_path":path}), false);
            }
        }
    }

    #[test]
    fn sync_ignores_invalid_check_family() {
        let scratch = tempfile::tempdir().unwrap();
        let root = ready(scratch.path());
        fs::write(
            root.join(POLICY),
            r#"{"schema_version":1,"post_edit_memory_sync":{"scope":"adr_markdown"},"post_edit_check":{"credential_detail":"invalid"}}"#,
        )
        .unwrap();
        for plugin in [false, true] {
            assert_sync(&root, plugin, json!({"file_path":"docs/notes.md"}), false);
            assert_sync(
                &root,
                plugin,
                json!({"file_path":"docs/decisions/adr-1.md"}),
                true,
            );
        }
    }

    #[test]
    fn invalid_sync_policy_reports_one_line_without_starting_child() {
        let scratch = tempfile::tempdir().unwrap();
        let root = ready(scratch.path());
        for (policy, reason) in [
            ("malformed policy", "first non-space byte must be '{'"),
            (
                r#"{"schema_version":2}"#,
                "schema_version must be integer 1",
            ),
            (
                r#"{"schema_version":1,"post_edit_memory_sync":{"extra":true}}"#,
                "unknown key",
            ),
            (
                r#"{"schema_version":1,"post_edit_memory_sync":{"scope":"native","scope":"adr_markdown"}}"#,
                "duplicate key",
            ),
            (
                r#"{"schema_version":1,"post_edit_memory_sync":{"scope":1}}"#,
                "invalid scope",
            ),
            (
                r#"{"schema_version":1,"post_edit_memory_sync":{"scope":"other"}}"#,
                "invalid scope",
            ),
        ] {
            fs::write(root.join(POLICY), policy).unwrap();
            let expected = hook_json(&format!(
                "harness/project-policy.json (post_edit_memory_sync): {reason}"
            ));
            for plugin in [false, true] {
                let output = invoke(
                    &root,
                    plugin,
                    SYNC,
                    json!({"file_path":"docs/decisions/adr-1.md"}),
                );
                assert!(!root.join("sync-calls.txt").exists(), "{policy}");
                assert_output(output, &expected);
            }
        }
    }
}
