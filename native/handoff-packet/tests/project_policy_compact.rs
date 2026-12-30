use handoff_packet::windows_path::shown;
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Stdio},
    time::SystemTime,
};

const POLICY: &str = "harness/project-policy.json";
const HANDOFF: &str = "tasks/handoffs/session-handoff-LATEST.md";
const RECOVERY: &str = "notes/compact/recovery.md";
const TELEMETRY: &str = ".mir/runtime/hook-invocations.jsonl";
const CURATED: &[u8] = b"# Curated handoff\r\n\r\nKeep this.\r\n";
const BEGIN: &str = "<!-- mir:runtime-snapshot:begin -->";
const END: &str = "<!-- mir:runtime-snapshot:end -->";
fn write(root: &Path, path: &str, bytes: impl AsRef<[u8]>) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

fn declare(root: &Path, policy: Value) {
    write(root, POLICY, policy.to_string());
    write(
        root,
        "harness/project-hooks.json",
        r#"{"schema_version":4,"delivery":"plugin","jobs":"all","except":[]}"#,
    );
}

fn invoke(root: &Path, job: &str, plugin: bool) -> String {
    let event = match job {
        "pre-compact" => json!({"hook_event_name":"PreCompact","trigger":"manual"}),
        "post-compact" => json!({"hook_event_name":"PostCompact","trigger":"manual"}),
        "session-end" => json!({"hook_event_name":"SessionEnd","reason":"other"}),
        "compact-resume" => json!({"hook_event_name":"SessionStart","source":"compact"}),
        _ => panic!("unexpected job: {job}"),
    };
    let mut command = Command::new(env!("CARGO_BIN_EXE_project-hooks"));
    command
        .env_clear()
        .env("CLAUDE_PROJECT_DIR", root)
        .current_dir(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if plugin {
        command.arg("plugin");
    }
    let mut child = command.arg(job).spawn().unwrap();
    // A job that declines before it reads stdin may exit first; the write then fails with
    // a broken pipe (seen on the hosted Linux lane).
    if let Err(error) = child
        .stdin
        .take()
        .unwrap()
        .write_all(event.to_string().as_bytes())
    {
        assert_eq!(error.kind(), std::io::ErrorKind::BrokenPipe);
    }
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn hook_json(message: &str) -> String {
    format!(
        "{{\"continue\": true, \"systemMessage\": {}}}\n",
        Value::String(message.into())
    )
}

fn preserved(root: &Path) -> String {
    format!(
        "[PreCompact] Canonical handoff preserved: {}",
        shown(root.join(HANDOFF).display())
    )
}

fn seed_handoff(root: &Path) -> SystemTime {
    write(root, HANDOFF, CURATED);
    let path = root.join(HANDOFF);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
    }
    // Windows changes the time of a file only through a handle that may write.
    fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(123456))
        .unwrap();
    fs::metadata(path).unwrap().modified().unwrap()
}

fn assert_curated(root: &Path, modified: SystemTime) {
    let path = root.join(HANDOFF);
    assert_eq!(fs::read(&path).unwrap(), CURATED);
    let metadata = fs::metadata(&path).unwrap();
    assert_eq!(metadata.modified().unwrap(), modified);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(metadata.permissions().mode() & 0o777, 0o640);
    }
}

#[test]
fn pre_compact_preserves_existing_handoff_without_collecting() {
    for plugin in [false, true] {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path();
        let modified = seed_handoff(root);
        declare(
            root,
            json!({"schema_version":1,"pre_compact":{"handoff":"preserve"}}),
        );
        // Collection would emit a warning for this invalid dispatch.
        write(root, "tasks/runner/active.md", "- status: active\n");
        write(root, "tasks/dispatch/active.json", "not JSON");

        let output = invoke(root, "pre-compact", plugin);
        assert_curated(root, modified);
        let message = preserved(root);
        assert_eq!(
            output,
            if plugin {
                hook_json(&message)
            } else {
                format!("{message}\n")
            }
        );
        let telemetry = fs::read_to_string(root.join(TELEMETRY)).unwrap();
        assert_eq!(telemetry.lines().count(), 1);
        let row: Value = serde_json::from_str(&telemetry).unwrap();
        assert_eq!(row["name"], "pre-compact");
        assert_eq!(row["exit_code"], 0);
    }
}

#[test]
fn pre_compact_never_creates_a_missing_handoff_in_either_form() {
    for plugin in [false, true] {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path();
        declare(
            root,
            json!({"schema_version":1,"pre_compact":{"handoff":"preserve"}}),
        );
        let absent = format!(
            "[PreCompact] Canonical handoff absent: {}",
            shown(root.join(HANDOFF).display())
        );
        assert_eq!(
            invoke(root, "pre-compact", plugin),
            if plugin {
                hook_json(&absent)
            } else {
                format!("{absent}\n")
            }
        );
        assert!(!root.join("tasks").exists());
    }
}

#[test]
fn recovery_file_gets_only_the_generated_block_and_is_replaced_in_place() {
    for plugin in [false, true] {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path();
        let modified = seed_handoff(root);
        declare(
            root,
            json!({"schema_version":1,"pre_compact":{
                "handoff":"preserve","recovery_file":RECOVERY
            }}),
        );
        let message = format!(
            "{}\n[PreCompact] Recovery state written: {}",
            preserved(root),
            shown(root.join(RECOVERY).display())
        );
        for item in ["first item", "updated item"] {
            write(root, "tasks/plan.md", format!("- [ ] {item}\n"));
            let output = invoke(root, "pre-compact", plugin);
            assert_eq!(
                output,
                if plugin {
                    hook_json(&message)
                } else {
                    format!("{message}\n")
                }
            );
            assert_eq!(
                fs::read_to_string(root.join(RECOVERY)).unwrap(),
                format!(
                    "{BEGIN}\n## Runtime Snapshot (Generated)\n\n### Active Plan Items\n- {item}\n\n### Working Tree\n- Not recorded here, because the next command changes it: `git status --short`, `git log -3 --oneline`.\n{END}"
                )
            );
            assert_curated(root, modified);
        }
        assert_eq!(fs::read_dir(root.join("notes/compact")).unwrap().count(), 1);
    }
}

#[test]
fn a_snapshot_without_plan_items_points_to_the_instructions_of_the_project() {
    for (plan, item) in [
        (None, "No `tasks/plan.md` here"),
        (
            Some("# Plan\n"),
            "No open item was read from `tasks/plan.md`",
        ),
    ] {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path();
        seed_handoff(root);
        declare(
            root,
            json!({"schema_version":1,"pre_compact":{
                "handoff":"preserve","recovery_file":RECOVERY
            }}),
        );
        if let Some(plan) = plan {
            write(root, "tasks/plan.md", plan);
        }
        invoke(root, "pre-compact", true);
        let text = fs::read_to_string(root.join(RECOVERY)).unwrap();
        let line = format!("\n- {item}; the instructions of the project name the current work.\n");
        assert!(text.contains(&line), "{text}");
    }
}

#[test]
fn session_end_selects_its_own_family_and_keeps_closeout_and_telemetry() {
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    declare(
        root,
        json!({"schema_version":1,
            "pre_compact":{"handoff":"refresh"},
            "session_end":{"handoff":"preserve"}
        }),
    );
    let modified = seed_handoff(root);
    let output = invoke(root, "session-end", false);
    assert_curated(root, modified);
    assert_eq!(
        output,
        format!(
            "{}\n[SessionEnd] Closeout state: {}\n",
            preserved(root),
            shown(root.join(HANDOFF).display())
        )
    );
    let telemetry = fs::read_to_string(root.join(TELEMETRY)).unwrap();
    assert_eq!(telemetry.lines().count(), 1);
    let row: Value = serde_json::from_str(&telemetry).unwrap();
    assert_eq!(row["name"], "pre-compact");

    fs::remove_file(root.join(HANDOFF)).unwrap();
    assert!(
        invoke(root, "session-end", false).starts_with("[PreCompact] Canonical handoff absent: ")
    );
    assert!(!root.join(HANDOFF).exists());
}

fn assert_declined(root: &Path, job: &str, plugin: bool, family: &str, reason: &str) {
    let message = format!("{POLICY} ({family}): {reason}");
    let output = invoke(root, job, plugin);
    assert!(!root.join("tasks").exists(), "invalid policy created tasks");
    assert!(
        !root.join(".mir").exists(),
        "invalid policy wrote telemetry"
    );
    assert!(
        !root.join("notes").exists(),
        "invalid policy created recovery directories"
    );
    assert_eq!(
        output,
        if plugin || job == "post-compact" {
            hook_json(&message)
        } else {
            format!("[PreCompact] ERROR: {message}\n")
        }
    );
}

#[test]
fn recovery_file_requires_explicit_preserve() {
    for settings in [
        json!({"recovery_file":RECOVERY}),
        json!({"handoff":"refresh","recovery_file":RECOVERY}),
    ] {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path();
        declare(root, json!({"schema_version":1,"pre_compact":settings}));
        assert_declined(
            root,
            "pre-compact",
            false,
            "pre_compact",
            "recovery_file requires handoff preserve",
        );
    }
}

#[test]
fn recovery_file_rejects_canonical_and_invalid_paths() {
    for path in [
        HANDOFF,
        "",
        "/notes/a",
        "notes//a",
        "notes/.",
        "notes/../a",
        "notes\\a",
        "notes/\0a",
        &"x".repeat(256),
    ] {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path();
        declare(
            root,
            json!({"schema_version":1,"pre_compact":{
                "handoff":"preserve","recovery_file":path
            }}),
        );
        assert_declined(
            root,
            "pre-compact",
            false,
            "pre_compact",
            "invalid recovery_file",
        );
    }
}

#[cfg(unix)]
#[test]
fn recovery_refuses_links_at_the_file_or_at_any_parent() {
    use std::os::unix::fs::symlink;
    for (link, target) in [
        ("notes", "outside"),
        ("notes/compact", "outside/compact"),
        (RECOVERY, "outside/compact/recovery.md"),
        (RECOVERY, "outside/missing.md"),
    ] {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path();
        let modified = seed_handoff(root);
        write(root, "outside/compact/recovery.md", "keep me");
        declare(
            root,
            json!({"schema_version":1,"pre_compact":{
                "handoff":"preserve","recovery_file":RECOVERY
            }}),
        );
        let link = root.join(link);
        let target = root.join(target);
        fs::create_dir_all(link.parent().unwrap()).unwrap();
        symlink(&target, &link).unwrap();
        assert_eq!(
            invoke(root, "pre-compact", true),
            hook_json(&format!(
                "{}\n[PreCompact] ERROR: Failed to write recovery state.",
                preserved(root)
            ))
        );
        assert_eq!(fs::read_link(link).unwrap(), target);
        assert_eq!(
            fs::read(root.join("outside/compact/recovery.md")).unwrap(),
            b"keep me"
        );
        assert!(!root.join("outside/missing.md").exists());
        assert_curated(root, modified);
    }
}

#[test]
fn post_compact_preserve_accepts_curated_text_but_reports_canonical_read_errors() {
    for plugin in [false, true] {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path();
        declare(
            root,
            json!({"schema_version":1,"pre_compact":{"handoff":"preserve"}}),
        );
        let warning = |reason| {
            hook_json(&format!(
                "[mir] PostCompact degraded: session-handoff-LATEST.md \u{2014} {reason}"
            ))
        };
        assert_eq!(
            invoke(root, "post-compact", plugin),
            warning("canonical handoff is missing")
        );
        write(root, HANDOFF, [0xff]);
        assert_eq!(
            invoke(root, "post-compact", plugin),
            warning("canonical handoff is unreadable: UnicodeDecodeError")
        );
        write(root, HANDOFF, CURATED);
        assert_eq!(invoke(root, "post-compact", plugin), "");
    }
}

#[test]
fn post_compact_checks_recovery_markers_and_compact_resume_uses_curated_text() {
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    write(root, HANDOFF, CURATED);
    declare(
        root,
        json!({"schema_version":1,"pre_compact":{
            "handoff":"preserve","recovery_file":RECOVERY
        }}),
    );
    let warning = |reason| {
        hook_json(&format!(
            "[mir] PostCompact degraded: recovery.md \u{2014} {reason}"
        ))
    };
    assert_eq!(
        invoke(root, "post-compact", true),
        warning("recovery file is missing")
    );
    write(root, RECOVERY, "incomplete");
    assert_eq!(
        invoke(root, "post-compact", true),
        warning("runtime snapshot markers must appear exactly once (begin=0, end=0)")
    );
    // PreCompact does not replace a file that it did not write.
    fs::remove_file(root.join(RECOVERY)).unwrap();
    invoke(root, "pre-compact", true);
    assert_eq!(invoke(root, "post-compact", true), "");
    assert_eq!(
        invoke(root, "compact-resume", true),
        concat!(
            "=== MIR COMPACTION RECOVERY CONTEXT ===\n",
            "canonical_source: tasks/handoffs/session-handoff-LATEST.md\n",
            "This file can be older than the summary above. Where they differ, check the repository.\n\n",
            "# Curated handoff\n\nKeep this.",
            "\n=== END MIR COMPACTION RECOVERY CONTEXT ===\n"
        )
    );
}

#[test]
fn invalid_families_and_envelopes_decline_before_creating_anything() {
    for (job, plugin, family, settings, reason) in [
        (
            "pre-compact",
            false,
            "pre_compact",
            json!({"unknown":true}),
            "unknown key",
        ),
        (
            "pre-compact",
            true,
            "pre_compact",
            json!({"handoff":true}),
            "invalid handoff",
        ),
        (
            "pre-compact",
            false,
            "pre_compact",
            json!({"handoff":"other"}),
            "invalid handoff",
        ),
        (
            "pre-compact",
            false,
            "pre_compact",
            json!({"handoff":"preserve","recovery_file":42}),
            "invalid recovery_file",
        ),
        (
            "post-compact",
            false,
            "pre_compact",
            json!({"handoff":true}),
            "invalid handoff",
        ),
        (
            "post-compact",
            true,
            "pre_compact",
            json!({"unknown":true}),
            "unknown key",
        ),
        (
            "session-end",
            false,
            "session_end",
            json!({"recovery_file":RECOVERY}),
            "unknown key",
        ),
    ] {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path();
        declare(root, json!({"schema_version":1, (family):settings}));
        assert_declined(root, job, plugin, family, reason);
        write(root, POLICY, r#"{"schema_version":2}"#);
        assert_declined(
            root,
            job,
            plugin,
            family,
            "schema_version must be integer 1",
        );
    }
}

#[test]
fn recovery_cannot_replace_a_case_alias_of_the_canonical_handoff() {
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    let modified = seed_handoff(root);
    let alias = "tasks/handoffs/SESSION-HANDOFF-LATEST.MD";
    if !root.join(alias).exists() {
        // This alias is a separate filename on a case-sensitive filesystem.
        return;
    }
    declare(
        root,
        json!({"schema_version":1,"pre_compact":{"handoff":"preserve","recovery_file":alias}}),
    );
    let output = invoke(root, "pre-compact", false);
    assert_curated(root, modified);
    assert_eq!(
        output,
        format!(
            "{}\n[PreCompact] ERROR: Failed to write recovery state.\n",
            preserved(root)
        )
    );
}

#[test]
fn recovery_cannot_replace_the_invocation_log() {
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    let modified = seed_handoff(root);
    declare(
        root,
        json!({"schema_version":1,"pre_compact":{"handoff":"preserve","recovery_file":TELEMETRY}}),
    );
    let output = invoke(root, "pre-compact", false);
    assert_curated(root, modified);
    let telemetry = fs::read_to_string(root.join(TELEMETRY)).unwrap();
    let row: Value = serde_json::from_str(&telemetry).unwrap();
    assert_eq!(row["name"], "pre-compact");
    assert_eq!(
        output,
        format!(
            "{}\n[PreCompact] ERROR: Failed to write recovery state.\n",
            preserved(root)
        )
    );
}

/// The file of a person or of a program, a repository and the memory are no place for the block.
#[test]
fn recovery_replaces_only_a_file_that_it_wrote() {
    for (path, there) in [
        ("src/main.rs", "fn main() {}\n"),
        ("notes/empty.md", ""),
        (
            "notes/handoff.md",
            "# Handoff\n\nMine.\n\nBEGIN\nold\nEND\n",
        ),
        (".git/info/recovery.md", "BEGIN\nold\nEND"),
        (".GIT/config", "BEGIN\nold\nEND"),
        (".mir/memory.db", "BEGIN\nold\nEND"),
        (".mir/Memory.db-wal", "BEGIN\nold\nEND"),
    ] {
        let there = there.replace("BEGIN", BEGIN).replace("END", END);
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path();
        seed_handoff(root);
        write(root, path, &there);
        let recovery = json!({"handoff":"preserve","recovery_file":path});
        declare(root, json!({"schema_version":1,"pre_compact":recovery}));
        let said = format!(
            "{}\n[PreCompact] ERROR: Failed to write recovery state.\n",
            preserved(root)
        );
        assert_eq!(invoke(root, "pre-compact", false), said, "{path}");
        assert_eq!(fs::read_to_string(root.join(path)).unwrap(), there);
        assert_eq!(logged(root), 1, "{path}");
    }
}

/// The exit code in the last line of the log.
fn logged(root: &Path) -> i64 {
    let log = fs::read_to_string(root.join(TELEMETRY)).unwrap();
    let row: Value = serde_json::from_str(log.lines().last().unwrap()).unwrap();
    row["exit_code"].as_i64().unwrap()
}

/// The hook itself ends with 0, so that the compaction goes on. The log says what happened.
#[test]
fn a_refresh_that_failed_is_a_failure_in_the_log() {
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    let run = || {
        let output = Command::new(env!("CARGO_BIN_EXE_project-hooks"))
            .env_clear()
            .env("CLAUDE_PROJECT_DIR", root)
            .current_dir(root)
            .arg("pre-compact")
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        String::from_utf8(output.stderr).unwrap()
    };
    write(root, HANDOFF, b"caf\xe9");
    let said = "[PreCompact] canonical handoff is unreadable\n";
    assert_eq!((run().as_str(), logged(root)), (said, 1));
    assert_eq!(fs::read(root.join(HANDOFF)).unwrap(), b"caf\xe9");
    seed_handoff(root);
    assert_eq!((run().as_str(), logged(root)), ("", 0));
}

#[test]
fn recovery_is_still_written_when_the_canonical_directory_is_blocked() {
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    write(root, "tasks/handoffs", "a file where the directory belongs");
    write(
        root,
        POLICY,
        json!({"schema_version":1,"pre_compact":{
            "handoff":"preserve","recovery_file":RECOVERY
        }})
        .to_string(),
    );
    assert_eq!(
        invoke(root, "pre-compact", false),
        format!(
            "[PreCompact] Canonical handoff absent: {}\n[PreCompact] Recovery state written: {}\n",
            shown(root.join(HANDOFF).display()),
            shown(root.join(RECOVERY).display())
        )
    );
    assert!(
        fs::read_to_string(root.join(RECOVERY))
            .unwrap()
            .starts_with(BEGIN)
    );
}

#[test]
fn preserve_does_not_call_a_directory_a_preserved_handoff() {
    for (job, family) in [
        ("pre-compact", "pre_compact"),
        ("session-end", "session_end"),
    ] {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path();
        fs::create_dir_all(root.join(HANDOFF)).unwrap();
        write(
            root,
            POLICY,
            json!({"schema_version":1, family:{"handoff":"preserve"}}).to_string(),
        );
        let output = invoke(root, job, false);
        assert!(
            output.starts_with(&format!(
                "[PreCompact] ERROR: Canonical handoff is not a file: {}\n",
                shown(root.join(HANDOFF).display())
            )),
            "{output}"
        );
        assert!(!output.contains("preserved"), "{output}");
        assert!(root.join(HANDOFF).is_dir());
    }
}
