//! A plugin-served project gets its central receipt issued on a guard call, then the gate decides.
#![forbid(unsafe_code)]

#[path = "support/executable.rs"]
mod executable;
#[path = "support/guard_answer.rs"]
mod guard_answer;

use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Output},
    time::{Duration, SystemTime},
};

use handoff_packet::{project_path::canonical, user_runtime_install::sha256_bytes};
use serde_json::{Value, json};
#[cfg(unix)]
use std::os::unix::fs::symlink;
#[cfg(windows)]
use std::os::windows::fs::symlink_file as symlink;

const NATIVE: &str = env!("CARGO_BIN_EXE_project-hooks");
const GATE: &str = env!("CARGO_BIN_EXE_bootstrap-gate");
const DECLARATION: &str = "harness/project-hooks.json";
const POLICY: &str = "harness/project-policy.json";
// Policies the plan accepts: the envelope requires `schema_version` 1.
const POLICY_V1: &str = "{\"schema_version\": 1}\n";
const POLICY_V2: &str =
    "{\"schema_version\": 1, \"post_edit_memory_sync\": {\"scope\": \"native\"}}\n";
const ALL: &str = r#"{"schema_version":4,"delivery":"plugin","jobs":"all","except":[]}"#;
const CENTRAL: &str =
    include_str!("../../../recipes/project-agent-kit/central/harness/project-hooks.json");
const CENTRAL_SHA: &str = "43c323033ad43fc838580c7d18c9d869e8cc8c301ae4a9799bc41036016e2329";
// A temporary capability home, passed to each child: the real account console is never read.
const CAPABILITIES: &str = "capabilities";
const CONSOLE: &str = "active/plugins/mir-lifecycle-hooks/bin/mir";
const CONSOLE_BYTES: &[u8] = b"#!/bin/sh\nexit 97\n";
const CONSOLE_SHA: &str = "d3b5f42d8a63f02454ce59ec36d72b0cb90e0f02df8b3f1793c6a7d85102542e";
const COMMIT: &str = "abcdef0123456789abcdef0123456789abcdef01";
const NEXT_COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";
const PACKAGE: &str = "bc4a71180870f7945155fbb02f4b0a2e3faa2a62d6d31b7039013055ed19869a";
const RECEIPT: &str = ".mir/bootstrap-receipt.json";
const MANIFEST: &str = "config/bootstrap-adoption.json";
const READ: &[u8] = br#"{"tool_name":"Read","tool_input":{"file_path":"a.md"}}"#;
const WRITE: &[u8] = br#"{"tool_name":"Write","tool_input":{"file_path":"notes.md"}}"#;
const BASH: &[u8] = br#"{"tool_name":"Bash","tool_input":{"command":"cargo test"}}"#;
const SECRET: &[u8] = br#"{"tool_name":"Write","tool_input":{"file_path":"sample.key"}}"#;
const POLICY_BLOCK: &str = "[PreToolUse BLOCK] Write to secret/credential file: sample.key\n";
const MARKER: &str = "provider-started";
const INVALID: &[u8] =
    b"[BootstrapGate BLOCK] bootstrap is invalid; repair the receipt-bound runtime with setup.sh\n";
const CENTRAL_INVALID: &[u8] = b"[BootstrapGate BLOCK] bootstrap is invalid\n[BootstrapGate BLOCK] central_form: conversion incomplete; run mir-init plan <root>, then mir-init apply <root>, outside this session\n";

/// Windows has no such right, and finds no program there under a name without an ending.
fn allow_start(program: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(program, fs::Permissions::from_mode(0o755)).unwrap();
    }
    assert!(program.is_file());
}

fn write(path: &Path, bytes: impl AsRef<[u8]>) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

fn gate(state: &str) -> Vec<u8> {
    format!(
        "[BootstrapGate BLOCK] bootstrap is {state}; normal work must wait for Phase 2 ready receipt\n[BootstrapGate BLOCK] only setup/adoption, memory/spec verification, and declared evidence edits are allowed\n"
    )
    .into_bytes()
}

struct Project {
    _temp: tempfile::TempDir,
    scratch: PathBuf,
    root: PathBuf,
}

impl Project {
    fn new(declaration: &str) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let scratch = canonical(temp.path()).unwrap();
        let root = scratch.join("project");
        fs::create_dir_all(root.join(".git")).unwrap();
        for directory in ["home", "tools"] {
            fs::create_dir(scratch.join(directory)).unwrap();
        }
        // Recording stand-ins: no provider binary may start from this guard.
        for name in ["codex", "claude"] {
            let path = scratch.join("tools").join(name);
            let script = format!(
                "#!/bin/sh\n: > '{}'\nexit 97\n",
                scratch.join(MARKER).display()
            );
            executable::write(&path, script).unwrap();
            allow_start(&path);
        }
        write(&root.join(DECLARATION), declaration);
        let console = scratch.join(CAPABILITIES).join(CONSOLE);
        fs::create_dir_all(console.parent().unwrap()).unwrap();
        executable::write(&console, CONSOLE_BYTES).unwrap();
        allow_start(&console);
        let project = Self {
            _temp: temp,
            scratch,
            root,
        };
        project.release(COMMIT);
        project
    }

    /// A converted project: a Git root, the shipped central declaration and an ignored `.mir`.
    fn converted() -> Self {
        Self::converted_with(CENTRAL)
    }

    /// A converted project holding `declaration`: any declaration that parses is kept as is.
    fn converted_with(declaration: &str) -> Self {
        let project = Self::new(declaration);
        write(&project.root.join(".gitignore"), ".mir/\n");
        project
    }

    fn release(&self, commit: &str) {
        let active =
            json!({"commit": commit, "materialized_plugins": {"mir-lifecycle-hooks": PACKAGE}});
        write(
            &self.scratch.join(CAPABILITIES).join("active.json"),
            active.to_string(),
        );
    }

    fn receipt(&self) -> Value {
        serde_json::from_slice(&fs::read(self.root.join(RECEIPT)).unwrap()).unwrap()
    }

    fn issued(&self) -> Value {
        let console = self.scratch.join(CAPABILITIES).join(CONSOLE);
        let mut plugin = json!({"commit": COMMIT, "package_sha256": PACKAGE});
        let mut console = json!({"executable": console, "sha256": CONSOLE_SHA});
        // No native console is installed on Windows, so the receipt names none.
        if cfg!(windows) {
            (plugin, console) = (Value::Null, Value::Null);
        }
        json!({
            "schema_version": 1,
            "mode": "central_form",
            "status": "ready",
            "project_root": self.root.to_str().unwrap(),
            "declaration": {"path": DECLARATION, "sha256": CENTRAL_SHA},
            "policy": null,
            "plugin": plugin,
            "console": console,
            "observed": {}
        })
    }

    fn run(&self, plugin: bool, event: &[u8]) -> Output {
        let mut command = Command::new(NATIVE);
        command
            .current_dir(&self.root)
            .env_clear()
            .env("LC_ALL", "C")
            .env("TZ", "UTC")
            .env("PWD", &self.root)
            .env("HOME", self.scratch.join("home"))
            .env("USERPROFILE", self.scratch.join("home"))
            .env(
                "SystemRoot",
                std::env::var_os("SystemRoot").unwrap_or_default(),
            )
            .env("PATH", self.scratch.join("tools"))
            .env("MIR_CAPABILITY_HOME", self.scratch.join(CAPABILITIES))
            .env("CLAUDE_PROJECT_DIR", &self.root);
        if plugin {
            command.arg("plugin");
        }
        command.arg("pre-tool-use");
        let mut input = tempfile::NamedTempFile::new_in(&self.scratch).unwrap();
        input.write_all(event).unwrap();
        let output = command.stdin(input.reopen().unwrap()).output().unwrap();
        assert!(
            !self.scratch.join(MARKER).exists(),
            "a provider binary started"
        );
        output
    }

    fn assert_gated(&self, plugin: bool, state: &str, label: &str) {
        for event in [READ, WRITE] {
            let output = self.run(plugin, event);
            assert_eq!(output.status.code(), Some(2), "{label}: {output:?}");
            assert!(output.stdout.is_empty(), "{label}: {output:?}");
            assert_eq!(output.stderr, gate(state), "{label}: {output:?}");
        }
    }

    fn assert_blocked(&self, plugin: bool, stderr: &[u8], label: &str) {
        for event in [READ, WRITE] {
            let output = self.run(plugin, event);
            assert_eq!(output.status.code(), Some(2), "{label}: {output:?}");
            assert!(output.stdout.is_empty(), "{label}: {output:?}");
            assert_eq!(output.stderr, stderr, "{label}: {output:?}");
        }
    }

    fn assert_passes(&self, plugin: bool, label: &str) {
        let output = self.run(plugin, READ);
        assert_eq!(output.status.code(), Some(0), "{label}: {output:?}");
        assert!(
            output.stdout.is_empty() && output.stderr.is_empty(),
            "{label}: {output:?}"
        );
    }

    /// The gate's state of a central receipt, read without a guard call, so nothing reissues.
    fn central_state(&self) -> String {
        let output = Command::new(GATE)
            .current_dir(&self.root)
            .env_clear()
            .env("LC_ALL", "C")
            .env("HOME", self.scratch.join("home"))
            .env("USERPROFILE", self.scratch.join("home"))
            .env(
                "SystemRoot",
                std::env::var_os("SystemRoot").unwrap_or_default(),
            )
            .env("PATH", self.scratch.join("tools"))
            .env("MIR_CAPABILITY_HOME", self.scratch.join(CAPABILITIES))
            .args(["state", "--protocol", "1"])
            .arg(&self.root)
            .output()
            .unwrap();
        assert!(output.stderr.is_empty(), "{output:?}");
        let value: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(value["mode"], "central_form", "{value}");
        value["state"].as_str().unwrap().to_owned()
    }
}

#[test]
fn converted_project_issues_and_passes() {
    let project = Project::converted();
    for plugin in [false, true] {
        for event in [READ, WRITE, BASH] {
            let output = project.run(plugin, event);
            let label = format!("plugin={plugin} {}", String::from_utf8_lossy(event));
            assert_eq!(output.status.code(), Some(0), "{label}: {output:?}");
            assert!(output.stdout.is_empty(), "{label}: {output:?}");
            assert!(output.stderr.is_empty(), "{label}: {output:?}");
            assert_eq!(project.receipt(), project.issued(), "{label}");
        }
    }
    assert!(fs::symlink_metadata(project.root.join(MANIFEST)).is_err());
}

#[test]
fn unconverted_serving_project_gated_missing() {
    let project = Project::converted();
    // The conversion still has to write the ignore rule, so no receipt is issued.
    fs::remove_file(project.root.join(".gitignore")).unwrap();
    for plugin in [false, true] {
        project.assert_gated(plugin, "missing", &format!("unconverted plugin={plugin}"));
    }
    assert!(fs::symlink_metadata(project.root.join(RECEIPT)).is_err());
}

#[test]
fn guard_keeps_orphaned_adoption_receipt() {
    let project = Project::converted();
    // An adoption receipt whose manifest is gone is replaced only by an explicit apply.
    let adoption =
        json!({"mode": "existing_repository_adoption", "status": "ready", "source": {"mir_yoke_commit": COMMIT}})
            .to_string();
    write(&project.root.join(RECEIPT), &adoption);
    for plugin in [false, true] {
        for event in [READ, WRITE] {
            let output = project.run(plugin, event);
            let label = format!("plugin={plugin} {}", String::from_utf8_lossy(event));
            assert_eq!(output.status.code(), Some(2), "{label}: {output:?}");
            assert!(output.stdout.is_empty(), "{label}: {output:?}");
            assert_eq!(output.stderr, INVALID, "{label}: {output:?}");
        }
    }
    assert_eq!(
        fs::read(project.root.join(RECEIPT)).unwrap(),
        adoption.as_bytes()
    );
}

#[test]
fn ready_receipt_call_does_not_rewrite() {
    // Without and with a policy: a receipt for this root whose facts hold is left alone.
    for policy in [None, Some(POLICY_V1)] {
        let project = Project::converted();
        if let Some(body) = policy {
            write(&project.root.join(POLICY), body);
        }
        project.assert_passes(true, "issue");
        let path = project.root.join(RECEIPT);
        let stamp = SystemTime::UNIX_EPOCH + Duration::from_secs(946_684_800);
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(stamp)
            .unwrap();
        let before = fs::read(&path).unwrap();
        // A writer call would now record the new plugin commit; a ready receipt never reaches it.
        project.release(NEXT_COMMIT);
        for plugin in [false, true] {
            project.assert_passes(plugin, &format!("policy={policy:?} plugin={plugin}"));
        }
        assert_eq!(fs::read(&path).unwrap(), before);
        assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), stamp);
    }
}

#[test]
fn guard_excepted_after_issuing_direct_entry_invalid() {
    let project = Project::converted();
    project.assert_passes(false, "issue");
    let before = fs::read(project.root.join(RECEIPT)).unwrap();
    // The declaration now excepts the guard; the receipt still records the shipped one.
    write(
        &project.root.join(DECLARATION),
        ALL.replace("[]", r#"["pre-tool-use"]"#),
    );
    project.assert_blocked(false, CENTRAL_INVALID, "excepted after issuing");
    assert_eq!(project.central_state(), "invalid");
    // The plugin entry no longer admits the project and leaves the receipt alone.
    let output = project.run(true, READ);
    assert_eq!(output.status.code(), Some(0), "excepted plugin: {output:?}");
    assert!(
        output.stdout.is_empty() && output.stderr.is_empty(),
        "{output:?}"
    );
    assert_eq!(fs::read(project.root.join(RECEIPT)).unwrap(), before);
}

#[test]
fn policy_drift_invalid_until_guard_reissues() {
    let project = Project::converted();
    project.assert_passes(true, "issue");
    assert_eq!(project.central_state(), "ready");
    let policy = project.root.join(POLICY);
    for (label, body) in [
        ("added", Some(POLICY_V1)),
        ("changed", Some(POLICY_V2)),
        ("removed", None),
    ] {
        match body {
            Some(body) => write(&policy, body),
            None => fs::remove_file(&policy).unwrap(),
        }
        assert_eq!(project.central_state(), "invalid", "{label}");
        for plugin in [false, true] {
            project.assert_passes(plugin, &format!("{label} plugin={plugin}"));
        }
        assert_eq!(project.central_state(), "ready", "{label}");
        let recorded = body.map_or(
            Value::Null,
            |body| json!({"path": POLICY, "sha256": sha256_bytes(body.as_bytes())}),
        );
        assert_eq!(project.receipt()["policy"], recorded, "{label}");
    }
}

/// A slip in the policy must not lock its own repair out: the jobs that read the file say so, and
/// the rules that need none of it hold.
#[test]
fn an_invalid_policy_can_be_repaired_from_the_session() {
    let project = Project::converted();
    project.assert_passes(true, "issue");
    let policy = project.root.join(POLICY);
    for text in [
        "",
        "{\"schema_version\": 1, \"stop_audit\": {",
        "{\"schema_version\": 1, \"stop_audit\": {\"of_a_newer_release\": 1}}",
    ] {
        write(&policy, text);
        for plugin in [false, true] {
            let repair = json!({"session_id": format!("{plugin}{}", text.len()), "tool_name": "Write",
                "tool_input": {"file_path": POLICY, "content": POLICY_V1}});
            let output = project.run(plugin, repair.to_string().as_bytes());
            assert_eq!(output.status.code(), Some(0), "{text}: {output:?}");
            let said = String::from_utf8(output.stdout).unwrap();
            assert!(
                said.contains("project-policy.json cannot be used ("),
                "{said}"
            );
            let again = project.run(plugin, repair.to_string().as_bytes());
            assert!(
                again.status.success() && again.stdout.is_empty(),
                "{again:?}"
            );
            let output = project.run(plugin, SECRET);
            assert_eq!(output.status.code(), Some(2), "{text}: {output:?}");
            let refusal = String::from_utf8(output.stderr).unwrap();
            assert!(refusal.starts_with(POLICY_BLOCK), "{refusal}");
        }
    }
    write(&policy, POLICY_V1);
    project.assert_passes(true, "repaired");
    assert_eq!(project.central_state(), "ready");

    // A new clone has no receipt yet.
    fs::remove_file(project.root.join(RECEIPT)).unwrap();
    write(&policy, "{");
    assert_eq!(project.run(true, READ).status.code(), Some(0));
    // The gate of a project that is not converted stays closed.
    write(&project.root.join(MANIFEST), "{}");
    assert_eq!(project.run(true, READ).status.code(), Some(2));
}

/// Monitor runs its command in the shell of Bash, so the same rules hold; its socket form has none.
#[test]
fn the_command_of_a_monitor_is_judged_as_one_of_bash() {
    let project = Project::converted();
    for (input, code) in [
        (json!({"command": "sudo id", "timeout_ms": 1000}), 2),
        (
            json!({"command": "tail -f build.log", "timeout_ms": 1000}),
            0,
        ),
        (
            json!({"ws": {"url": "wss://example.invalid"}, "timeout_ms": 1000}),
            0,
        ),
    ] {
        for plugin in [false, true] {
            let call = json!({"session_id": "m", "tool_name": "Monitor", "tool_input": input});
            let output = project.run(plugin, call.to_string().as_bytes());
            assert_eq!(output.status.code(), Some(code), "{input}: {output:?}");
        }
    }
}

#[test]
fn converted_edit_reissued_and_ready() {
    let project = Project::converted();
    project.assert_passes(true, "issue");
    // Same meaning, different bytes: the project stays converted.
    write(&project.root.join(DECLARATION), ALL);
    assert_eq!(project.central_state(), "invalid");
    project.assert_passes(false, "reissue");
    assert_eq!(project.central_state(), "ready");
    assert_eq!(
        project.receipt()["declaration"],
        json!({"path": DECLARATION, "sha256": sha256_bytes(ALL.as_bytes())})
    );
}

#[test]
fn layerless_project_keeps_policy_block() {
    let project = Project::converted();
    for plugin in [false, true] {
        let output = project.run(plugin, SECRET);
        assert_eq!(output.status.code(), Some(2), "plugin={plugin}: {output:?}");
        assert!(output.stdout.is_empty(), "plugin={plugin}: {output:?}");
        assert_eq!(
            String::from_utf8_lossy(&output.stderr),
            [POLICY_BLOCK, guard_answer::HINT].concat(),
            "plugin={plugin}: {output:?}"
        );
    }
}

// The four refusals below are each built on a converted project, so the writer would issue
// a receipt if the refusal were gone at both the guard's pre-check and the writer.
#[test]
fn manifest_without_receipt_still_gated() {
    let project = Project::converted();
    write(&project.root.join(MANIFEST), "{}");
    for plugin in [false, true] {
        project.assert_gated(plugin, "missing", &format!("manifest plugin={plugin}"));
    }
    assert!(fs::symlink_metadata(project.root.join(RECEIPT)).is_err());
}

// A manifest path that cannot be looked up (`config` is a file, no folder) is not an absent
// manifest to the guard's pre-check: the guard issues nothing and the gate stays closed. The
// writer alone reads such a path as no manifest, so without the pre-check a receipt appears.
#[test]
#[cfg(unix)] // Windows says that such a path is absent, and it is.
fn manifest_path_error_still_gated() {
    let project = Project::converted();
    write(&project.root.join("config"), "");
    for plugin in [false, true] {
        project.assert_gated(plugin, "missing", &format!("path error plugin={plugin}"));
    }
    assert!(fs::symlink_metadata(project.root.join(RECEIPT)).is_err());
}

#[test]
fn pending_receipt_still_gated() {
    let project = Project::converted();
    let pending = r#"{"status":"pending"}"#;
    write(&project.root.join(RECEIPT), pending);
    for plugin in [false, true] {
        project.assert_gated(plugin, "pending", &format!("pending plugin={plugin}"));
    }
    assert_eq!(
        fs::read(project.root.join(RECEIPT)).unwrap(),
        pending.as_bytes()
    );
}

#[test]
fn dangling_receipt_link_still_gated() {
    let project = Project::converted();
    let receipt = project.root.join(RECEIPT);
    let target = project.scratch.join("absent-receipt.json");
    fs::create_dir_all(receipt.parent().unwrap()).unwrap();
    symlink(&target, &receipt).unwrap();
    assert!(fs::symlink_metadata(&receipt).is_ok() && !receipt.exists());
    for plugin in [false, true] {
        project.assert_gated(plugin, "missing", &format!("dangling plugin={plugin}"));
    }
    assert_eq!(fs::read_link(&receipt).unwrap(), target);
    assert!(!target.exists());
}

#[test]
fn linked_valid_central_receipt_invalid() {
    let project = Project::converted();
    project.assert_passes(true, "issue");
    // A valid central receipt for this root, reached only through a link.
    let receipt = project.root.join(RECEIPT);
    let elsewhere = project.scratch.join("elsewhere-receipt.json");
    fs::rename(&receipt, &elsewhere).unwrap();
    symlink(&elsewhere, &receipt).unwrap();
    let before = fs::read(&elsewhere).unwrap();
    for plugin in [false, true] {
        project.assert_blocked(plugin, INVALID, &format!("linked plugin={plugin}"));
    }
    assert_eq!(fs::read_link(&receipt).unwrap(), elsewhere);
    assert_eq!(fs::read(&elsewhere).unwrap(), before);
}

#[test]
fn excepted_guard_direct_entry_still_gated() {
    let project = Project::converted_with(&ALL.replace("[]", r#"["pre-tool-use"]"#));
    project.assert_gated(false, "missing", "excepted direct");
    assert!(fs::symlink_metadata(project.root.join(RECEIPT)).is_err());
    // The plugin entry does not admit a project that excepts its guard.
    let output = project.run(true, READ);
    assert_eq!(output.status.code(), Some(0), "excepted plugin: {output:?}");
    assert!(
        output.stdout.is_empty() && output.stderr.is_empty(),
        "{output:?}"
    );
}

#[test]
fn direct_and_plugin_issue_same_bytes() {
    for event in [READ, WRITE, BASH, SECRET] {
        let project = Project::converted();
        let path = project.root.join(RECEIPT);
        let direct = project.run(false, event);
        let direct_receipt = fs::read(&path).unwrap();
        fs::remove_file(&path).unwrap();
        let plugin = project.run(true, event);
        let label = String::from_utf8_lossy(event);
        assert_eq!(plugin.status.code(), direct.status.code(), "{label}");
        assert_eq!(plugin.stdout, direct.stdout, "{label}");
        assert_eq!(plugin.stderr, direct.stderr, "{label}");
        assert_eq!(fs::read(&path).unwrap(), direct_receipt, "{label}");
        assert_eq!(project.receipt(), project.issued(), "{label}");
    }
}
