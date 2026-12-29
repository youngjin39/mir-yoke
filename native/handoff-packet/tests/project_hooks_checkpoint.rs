//! Exact immutable full-effect replay, implemented entirely in Rust.
#![cfg(unix)]
use frozen::executable;
#[path = "support/replay.rs"]
mod frozen;
const TREE: &str = "- Not recorded here, because the next command changes it: `git status --short`, `git log -3 --oneline`.";

#[test]
fn checkpoint_frozen_records() {
    for prefix in ["", "templates/common-harness/"] {
        frozen::replay(&format!("{prefix}.claude/hooks/pre-compact.sh"), 9);
        frozen::replay(&format!("{prefix}.claude/hooks/_lib/invocation_log.sh"), 3);
    }
    frozen::replay(".claude/hooks/session-end.sh", 2);
}

#[test]
fn checkpoint_permissions() {
    use std::{fs, os::unix::fs::PermissionsExt};
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut command = frozen::prepare(root);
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
    assert!(fs::read_to_string(&target).unwrap().contains(TREE));
    fs::set_permissions(target.parent().unwrap(), fs::Permissions::from_mode(0o555)).unwrap();
    let result = command.output().unwrap();
    fs::set_permissions(target.parent().unwrap(), fs::Permissions::from_mode(0o755)).unwrap();
    assert!(result.status.success());
    assert!(String::from_utf8_lossy(&result.stdout).contains("ERROR: Failed to refresh"));
    assert!(fs::read_to_string(target).unwrap().starts_with("curated\n"));
}

/// A slow Git cannot hold up a compaction or the end of a session: none of them starts one.
#[test]
fn a_checkpoint_starts_no_git() {
    use std::fs;
    for args in [
        &["pre-compact"][..],
        &["session-end"],
        &["plugin", "pre-compact"],
        &["plugin", "session-end"],
    ] {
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
        assert!(command.args(args).output().unwrap().status.success());
        let calls = fs::read_to_string(root.join("home/git-calls")).unwrap_or_default();
        assert_eq!(calls, "", "{args:?}");
        let handoff = root.join("project/tasks/handoffs/session-handoff-LATEST.md");
        assert!(fs::read_to_string(handoff).unwrap().contains(TREE));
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
        - [ ] a box ([record](records/a.md), [site](https://example.org/a))\n";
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
         - a box (record, [site](https://example.org/a))"
    );
}

/// Git tracks the handoff in many projects. A snapshot after a commit must leave their tree clean.
#[test]
fn a_snapshot_after_a_commit_leaves_a_clean_tree() {
    use std::{fs, process::Command};
    let dir = tempfile::tempdir().unwrap();
    let mut command = frozen::prepare(dir.path());
    command.env("PATH", std::env::var_os("PATH").unwrap());
    command.arg("pre-compact");
    let project = dir.path().join("project");
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", dir.path().join("home"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .arg("-C")
            .arg(&project)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    let mut snapshot = || assert!(command.output().unwrap().status.success());

    git(&["init", "-q"]);
    fs::write(project.join(".gitignore"), ".mir/\n").unwrap();
    snapshot();
    for (branch, message) in [("one", "first"), ("two", "second")] {
        git(&["checkout", "-q", "-b", branch]);
        fs::write(project.join(branch), "").unwrap();
        git(&["add", "-A"]);
        git(&["commit", "-q", "-m", message]);
        snapshot();
        assert_eq!(git(&["status", "--short"]), "", "{message}");
    }
    let handoff = project.join("tasks/handoffs/session-handoff-LATEST.md");
    let text = fs::read_to_string(handoff).unwrap();
    assert!(
        text.contains(&format!("\n### Working Tree\n{TREE}\n")),
        "{text}"
    );
}
