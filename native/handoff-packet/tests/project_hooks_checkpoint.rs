//! Exact immutable full-effect replay, implemented entirely in Rust.
#![cfg(unix)]
use frozen::executable;
use std::time::Duration;
#[path = "support/replay.rs"]
mod frozen;

#[test]
fn checkpoint_frozen_records() {
    for prefix in ["", "templates/common-harness/"] {
        frozen::replay(&format!("{prefix}.claude/hooks/pre-compact.sh"), 9);
        frozen::replay(&format!("{prefix}.claude/hooks/_lib/invocation_log.sh"), 3);
    }
    frozen::replay(".claude/hooks/session-end.sh", 2);
}

#[test]
fn git_status_and_checkpoint_permissions() {
    use std::{fs, os::unix::fs::PermissionsExt};
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut command = frozen::prepare(root);
    executable::write(root.join("tools/git"), "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$HOME/git-calls\"\ncase \"$4\" in rev-parse) exit 0 ;; status) printf ' M a\\n?? b\\n' ;; esac\n").unwrap();
    let target = root.join("project/tasks/handoffs/session-handoff-LATEST.md");
    fs::create_dir_all(target.parent().unwrap()).unwrap();
    fs::write(&target, "curated\n").unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o640)).unwrap();
    let result = command.arg("pre-compact").output().unwrap();
    assert!(result.status.success());
    assert_eq!(
        fs::metadata(&target).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(
        fs::read_to_string(&target)
            .unwrap()
            .contains("Working tree dirty (2 paths;")
    );
    let project = root.join("project");
    assert_eq!(
        fs::read_to_string(root.join("home/git-calls")).unwrap(),
        format!(
            "--no-optional-locks -C {} rev-parse --is-inside-work-tree\n--no-optional-locks -C {} status --short --untracked-files=all\n",
            project.display(),
            project.display()
        )
    );
    fs::set_permissions(target.parent().unwrap(), fs::Permissions::from_mode(0o555)).unwrap();
    let result = command.output().unwrap();
    fs::set_permissions(target.parent().unwrap(), fs::Permissions::from_mode(0o755)).unwrap();
    assert!(result.status.success());
    assert!(String::from_utf8_lossy(&result.stdout).contains("ERROR: Failed to refresh"));
    assert!(fs::read_to_string(target).unwrap().starts_with("curated\n"));
}

#[test]
fn slow_git_is_killed_and_reaped_within_collection_budget() {
    assert_slow_git_budget(
        &["session-end"],
        Duration::from_millis(1500),
        Duration::from_secs(3),
    );
}

#[test]
fn plugin_session_end_kills_and_reaps_slow_git_within_its_shorter_budget() {
    assert_slow_git_budget(
        &["plugin", "session-end"],
        Duration::ZERO,
        Duration::from_millis(1800),
    );
}

#[test]
fn plugin_pre_compact_keeps_the_longer_collection_budget() {
    assert_slow_git_budget(
        &["plugin", "pre-compact"],
        Duration::from_millis(1500),
        Duration::from_secs(3),
    );
}

fn assert_slow_git_budget(args: &[&str], min: Duration, max: Duration) {
    use std::{fs, process::Command, time::Instant};
    // Exercise expiry in either Git command. exec keeps the recorded PID as the
    // sleeping Git child itself; a surviving process would fail kill -0.
    for phase in ["rev-parse", "status"] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut command = frozen::prepare(root);
        executable::write(root.join("tools/git"), format!("#!/bin/sh\nif [ \"$4\" = {phase} ]; then\n echo $$ > \"$HOME/git-pid\"\n exec /bin/sleep 10\nfi\nexit 0\n")).unwrap();
        if args[0] == "plugin" {
            fs::create_dir(root.join("project/harness")).unwrap();
            fs::write(
                root.join("project/harness/project-hooks.json"),
                r#"{"schema_version":4,"delivery":"plugin","jobs":"all","except":[]}"#,
            )
            .unwrap();
        }
        let start = Instant::now();
        let result = command.args(args).output().unwrap();
        let elapsed = start.elapsed();
        println!("{args:?} slow Git {phase}: {elapsed:?}");
        let pid = fs::read_to_string(root.join("home/git-pid")).unwrap();
        let alive = Command::new("/bin/kill")
            .args(["-0", pid.trim()])
            .output()
            .unwrap()
            .status
            .success();
        // Clean up even when a deadline mutation breaks the timing assertion.
        if alive {
            let _ = Command::new("/bin/kill")
                .args(["-KILL", pid.trim()])
                .status();
        }
        assert!(!alive, "Git child survived: {pid}");
        assert!(
            (min..max).contains(&elapsed),
            "{args:?} slow Git {phase}: expected {min:?}..{max:?}, got {elapsed:?}"
        );
        assert!(result.status.success());
        assert!(
            fs::read_to_string(root.join("project/tasks/handoffs/session-handoff-LATEST.md"))
                .unwrap()
                .contains("- Git status unavailable.\n")
        );
        let log =
            fs::read_to_string(root.join("project/.mir/runtime/hook-invocations.jsonl")).unwrap();
        assert_eq!(log.lines().count(), 1);
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&log).unwrap()["name"],
            "pre-compact"
        );
    }
}

#[test]
fn plugin_checkpoints_disable_optional_git_locks() {
    use std::fs;
    for event in ["session-end", "pre-compact"] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut command = frozen::prepare(root);
        fs::create_dir(root.join("project/harness")).unwrap();
        fs::write(
            root.join("project/harness/project-hooks.json"),
            r#"{"schema_version":4,"delivery":"plugin","jobs":"all","except":[]}"#,
        )
        .unwrap();
        executable::write(
            root.join("tools/git"),
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$HOME/git-calls\"\nexit 0\n",
        )
        .unwrap();
        assert!(
            command
                .args(["plugin", event])
                .output()
                .unwrap()
                .status
                .success()
        );
        let calls = fs::read_to_string(root.join("home/git-calls")).unwrap();
        assert!(
            calls
                .lines()
                .any(|line| line.starts_with("--no-optional-locks -C ")
                    && line.ends_with(" status --short --untracked-files=all")),
            "{event}: {calls}"
        );
    }
}

/// The snapshot and `mir loop` read the same plan, so they see the same open steps.
#[test]
fn the_snapshot_names_each_open_step_that_the_loop_reads() {
    use std::fs;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut command = frozen::prepare(root);
    fs::create_dir_all(root.join("project/tasks")).unwrap();
    let plan = "## Active\n\
        Step 1: DONE | first\n\
        Step 2: read the parser | CLOSED\n\
        Step 3: write the parser | TODO | brief=a.md\n\
        Step 4: DOING | test the parser\n\
        Step 5: pending\n\
        Step 6: SUPERSEDED | old\n\
        Step 7: only words\n\
        - [ ] a box\n";
    fs::write(root.join("project/tasks/plan.md"), plan).unwrap();
    assert!(
        command
            .arg("pre-compact")
            .output()
            .unwrap()
            .status
            .success()
    );
    let handoff = root.join("project/tasks/handoffs/session-handoff-LATEST.md");
    let text = fs::read_to_string(handoff).unwrap();
    let items = text.split("### Active Plan Items\n").nth(1).unwrap();
    let items = items.split("\n\n").next().unwrap();
    assert_eq!(
        items,
        "- Step 3: write the parser | TODO | brief=a.md\n\
         - Step 4: DOING | test the parser\n\
         - Step 5: pending\n\
         - a box"
    );
}
