//! The gate's central-form receipt: ready only while its recorded declaration and policy facts
//! hold; the plugin commit, package and console are not compared.
use handoff_packet::{project_path::canonical, user_runtime_install::sha256_bytes};
use serde_json::{Value, json};
#[cfg(unix)]
use std::os::unix::fs::symlink;
#[cfg(windows)]
use std::os::windows::fs::symlink_dir as symlink;
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

const DECLARATION: &str =
    "{\"schema_version\": 4, \"delivery\": \"plugin\", \"jobs\": \"all\", \"except\": []}\n";
const HINT: &str = "central_form: conversion incomplete; run mir-init plan <root>, then mir-init apply <root>, outside this session\n";
const WRITE: &[u8] = b"{\"tool_name\":\"Write\",\"tool_input\":{\"file_path\":\"src/lib.rs\"}}";
const HOOKS: &str = "harness/project-hooks.json";
const POLICY: &str = "harness/project-policy.json";
const POLICY_V1: &str = "{\"schema_version\": 1}\n";
const POLICY_V2: &str =
    "{\"schema_version\": 1, \"post_edit_memory_sync\": {\"scope\": \"native\"}}\n";

struct Fixture {
    _dir: tempfile::TempDir,
    base: PathBuf,
    project: PathBuf,
}

// A converted project with a parsing declaration. Codex, Claude and git stand-ins on PATH
// record any launch; the central form reads files only, so none may run.
fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let base = canonical(dir.path()).unwrap();
    let project = base.join("project");
    for path in [
        project.join(".mir"),
        project.join("harness"),
        base.join("tools"),
        base.join("home"),
    ] {
        fs::create_dir_all(path).unwrap();
    }
    for name in ["codex", "claude", "git"] {
        let path = base.join("tools").join(name);
        fs::write(&path, "#!/bin/sh\nprintf ran > \"$0.ran\"\nexit 97\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
    fs::write(project.join("harness/project-hooks.json"), DECLARATION).unwrap();
    Fixture {
        _dir: dir,
        base,
        project,
    }
}

// The receipt the writer would issue for the project's files as they are now, naming `root`.
fn receipt(f: &Fixture, root: &Path) -> Value {
    let fact = |path: &str| {
        fs::read(f.project.join(path))
            .ok()
            .map(|bytes| json!({"path": path, "sha256": sha256_bytes(&bytes)}))
    };
    json!({
        "schema_version": 1,
        "mode": "central_form",
        "status": "ready",
        "project_root": root,
        "declaration": fact(HOOKS),
        "policy": fact(POLICY),
        "plugin": null,
        "console": null,
        "observed": {}
    })
}

fn write_receipt(f: &Fixture, receipt: &Value) {
    fs::write(
        f.project.join(".mir/bootstrap-receipt.json"),
        receipt.to_string(),
    )
    .unwrap();
}

fn gate(f: &Fixture, args: &[&str], stdin: &[u8]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_bootstrap-gate"))
        .env_clear()
        .env("PATH", f.base.join("tools"))
        .env("HOME", f.base.join("home"))
        .env("TMPDIR", &f.base)
        .env("LC_ALL", "C")
        .current_dir(&f.project)
        .args(args)
        .arg(&f.project)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(stdin).unwrap();
    let out = child.wait_with_output().unwrap();
    for name in ["codex", "claude", "git"] {
        assert!(
            !f.base.join(format!("tools/{name}.ran")).exists(),
            "{name} ran"
        );
    }
    out
}

fn state(f: &Fixture) -> (Value, Option<i32>) {
    let out = gate(f, &["state", "--protocol", "1"], b"");
    assert!(out.stderr.is_empty(), "{:?}", out.stderr);
    let value: Value = serde_json::from_slice(&out.stdout).unwrap();
    (
        json!({"state": value["state"], "mode": value["mode"]}),
        out.status.code(),
    )
}

fn enforce(f: &Fixture) -> (String, Option<i32>) {
    let out = gate(f, &["enforce", "--protocol", "1"], WRITE);
    assert!(out.stdout.is_empty());
    (String::from_utf8(out.stderr).unwrap(), out.status.code())
}

fn invalid_with_hint(f: &Fixture) {
    assert_eq!(
        state(f),
        (json!({"state": "invalid", "mode": "central_form"}), Some(1))
    );
    assert_eq!(
        enforce(f),
        (
            format!("[BootstrapGate BLOCK] bootstrap is invalid\n[BootstrapGate BLOCK] {HINT}"),
            Some(2)
        )
    );
    // A central receipt names only the conversion commands, never setup.sh.
    let out = gate(f, &["instructions", "--protocol", "1", "invalid"], b"");
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        format!(
            "bootstrap_gate: required (state=invalid)\nnormal_mutation: blocked until .mir/bootstrap-receipt.json has status=ready\n{HINT}"
        )
    );
}

fn ready(f: &Fixture) {
    assert_eq!(
        state(f),
        (json!({"state": "ready", "mode": "central_form"}), Some(0))
    );
    assert_eq!(enforce(f), (String::new(), Some(0)));
}

/// The form of the writer until 0.15: `\\?\C:\a` on Windows, the plain path elsewhere.
#[test]
fn a_receipt_of_an_earlier_release_names_the_folder_in_another_form() {
    let f = fixture();
    let mut earlier = receipt(&f, &fs::canonicalize(&f.project).unwrap());
    write_receipt(&f, &earlier);
    ready(&f);
    earlier["project_root"] = json!(fs::canonicalize(&f.base).unwrap());
    write_receipt(&f, &earlier);
    invalid_with_hint(&f);
}

#[test]
fn central_ready_receipt_passes() {
    // Without and then with a policy, each recorded as the writer records it.
    for policy in [None, Some(POLICY_V1)] {
        let f = fixture();
        if let Some(body) = policy {
            fs::write(f.project.join(POLICY), body).unwrap();
        }
        let issued = receipt(&f, &f.project);
        assert_eq!(issued["policy"].is_null(), policy.is_none());
        write_receipt(&f, &issued);
        ready(&f);
        assert_eq!(
            fs::read(f.project.join(".mir/bootstrap-receipt.json")).unwrap(),
            issued.to_string().into_bytes()
        );
    }
}

// A receipt issued for the files as they are reads ready; after `change` it reads invalid.
fn drift(policy: Option<&str>, change: impl FnOnce(&Fixture)) {
    let f = fixture();
    if let Some(body) = policy {
        fs::write(f.project.join(POLICY), body).unwrap();
    }
    write_receipt(&f, &receipt(&f, &f.project));
    ready(&f);
    change(&f);
    invalid_with_hint(&f);
}

#[test]
fn central_digest_drift_invalid() {
    // The declaration still parses and serves the guard; only its digest differs.
    drift(None, |f| {
        fs::write(
            f.project.join(HOOKS),
            "{\"schema_version\": 4, \"delivery\": \"plugin\", \"jobs\": \"all\", \"except\": [\"stop-audit\"]}\n",
        )
        .unwrap();
    });
    // Policy added, changed and removed after issuing.
    drift(None, |f| {
        fs::write(f.project.join(POLICY), POLICY_V1).unwrap()
    });
    drift(Some(POLICY_V1), |f| {
        fs::write(f.project.join(POLICY), POLICY_V2).unwrap()
    });
    drift(Some(POLICY_V1), |f| {
        fs::remove_file(f.project.join(POLICY)).unwrap()
    });
}

#[test]
fn central_guard_excepted_declaration_invalid() {
    let f = fixture();
    // The receipt records the digest of exactly this declaration; only its exception differs.
    fs::write(
        f.project.join(HOOKS),
        "{\"schema_version\": 4, \"delivery\": \"plugin\", \"jobs\": \"all\", \"except\": [\"pre-tool-use\"]}\n",
    )
    .unwrap();
    write_receipt(&f, &receipt(&f, &f.project));
    invalid_with_hint(&f);
}

#[test]
fn central_receipt_without_facts_invalid() {
    let f = fixture();
    // A hand-written four-field receipt beside a parsing declaration.
    write_receipt(
        &f,
        &json!({
            "schema_version": 1,
            "mode": "central_form",
            "status": "ready",
            "project_root": f.project,
        }),
    );
    invalid_with_hint(&f);
    // Each fact member missing on its own; no policy file exists.
    for member in ["declaration", "policy"] {
        let mut partial = receipt(&f, &f.project);
        partial.as_object_mut().unwrap().remove(member);
        write_receipt(&f, &partial);
        invalid_with_hint(&f);
    }
    // A policy recorded while none exists.
    let mut recorded = receipt(&f, &f.project);
    recorded["policy"] = json!({"path": POLICY, "sha256": sha256_bytes(POLICY_V1.as_bytes())});
    write_receipt(&f, &recorded);
    invalid_with_hint(&f);
}

#[test]
fn central_with_manifest_is_adoption_invalid() {
    let f = fixture();
    write_receipt(&f, &receipt(&f, &f.project));
    fs::create_dir_all(f.project.join("config")).unwrap();
    fs::write(f.project.join("config/bootstrap-adoption.json"), "{}\n").unwrap();
    assert_eq!(
        state(&f),
        (json!({"state": "invalid", "mode": "adoption"}), Some(1))
    );
    let (message, code) = enforce(&f);
    assert_eq!(code, Some(2));
    assert!(!message.contains("mir-init"), "{message}");
    let out = gate(&f, &["instructions", "--protocol", "1", "invalid"], b"");
    assert!(
        !String::from_utf8(out.stdout).unwrap().contains("mir-init"),
        "adoption instructions must not name the conversion commands"
    );
}

#[test]
fn central_other_root_invalid() {
    let f = fixture();
    write_receipt(&f, &receipt(&f, &f.base.join("elsewhere")));
    invalid_with_hint(&f);
}

#[test]
fn central_without_declaration_invalid() {
    let f = fixture();
    let declaration = f.project.join(HOOKS);
    // A declaration that does not parse counts as no declaration, even when the receipt
    // records its digest.
    for body in [
        "{\"schema_version\": 3, \"delivery\": \"plugin\", \"jobs\": \"all\", \"except\": []}\n",
        "{\"schema_version\": 4, \"delivery\": \"plugin\", \"jobs\": \"all\", \"except\": [], \"extra\": 1}\n",
        "[4, \"plugin\", \"all\", []]\n",
        "not json\n",
    ] {
        fs::write(&declaration, body).unwrap();
        write_receipt(&f, &receipt(&f, &f.project));
        invalid_with_hint(&f);
    }
    fs::write(&declaration, DECLARATION).unwrap();
    write_receipt(&f, &receipt(&f, &f.project));
    fs::remove_file(&declaration).unwrap();
    invalid_with_hint(&f);
}

#[test]
fn central_duplicate_key_declaration_invalid() {
    let f = fixture();
    // The plugin parser refuses a repeated key that a generic JSON reader would collapse; the
    // receipt records the digest of exactly these bytes.
    fs::write(
        f.project.join(HOOKS),
        "{\"schema_version\": 4, \"delivery\": \"plugin\", \"jobs\": \"all\", \"except\": [], \"except\": []}\n",
    )
    .unwrap();
    write_receipt(&f, &receipt(&f, &f.project));
    invalid_with_hint(&f);
}

#[test]
fn central_linked_mir_invalid() {
    let f = fixture();
    let real = f.base.join("state");
    fs::rename(f.project.join(".mir"), &real).unwrap();
    symlink(&real, f.project.join(".mir")).unwrap();
    write_receipt(&f, &receipt(&f, &f.project));
    invalid_with_hint(&f);
}

#[test]
fn central_pending_blocks_with_mir_init_hint() {
    let f = fixture();
    let mut pending = receipt(&f, &f.project);
    pending["status"] = json!("pending");
    write_receipt(&f, &pending);
    assert_eq!(
        state(&f),
        (json!({"state": "pending", "mode": "central_form"}), Some(1))
    );
    assert_eq!(
        enforce(&f),
        (
            format!(
                "[BootstrapGate BLOCK] bootstrap is pending; normal work must wait for Phase 2 ready receipt\n[BootstrapGate BLOCK] only setup/adoption, memory/spec verification, and declared evidence edits are allowed\n[BootstrapGate BLOCK] {HINT}"
            ),
            Some(2)
        )
    );
    let out = gate(&f, &["instructions", "--protocol", "1", "pending"], b"");
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        format!(
            "bootstrap_gate: required (state=pending)\nnormal_mutation: blocked until .mir/bootstrap-receipt.json has status=ready\n{HINT}"
        )
    );
}

/// What the closed gate still allows, for both tools that run a command and for every spelling of a path.
#[test]
fn a_closed_gate_reads_powershell_and_the_paths_of_windows() {
    let f = fixture();
    let ask = |tool: &str, member: &str, text: &str| {
        let event = json!({"tool_name": tool, "tool_input": {member: text}}).to_string();
        gate(&f, &["enforce", "--protocol", "1"], event.as_bytes())
            .status
            .code()
    };
    let windows = if cfg!(windows) { 0 } else { 2 };
    let project = f.project.to_str().unwrap();
    for state in ["ready", "pending"] {
        let mut receipt = receipt(&f, &f.base.join("elsewhere"));
        receipt["status"] = json!(state);
        write_receipt(&f, &receipt);
        for (tool, command, code) in [
            ("Bash", "git status --short", 0),
            ("PowerShell", "git status --short", 0),
            ("PowerShell", "ls docs", 0),
            ("PowerShell", "cargo test", 2),
            ("PowerShell", "git status; rm a", 2),
            ("PowerShell", "ls (rm a)", 2),
            ("PowerShell", "ls -Filter {rm a}", 2),
            ("PowerShell", "ls $(rm a)", 2),
            // Codex on Windows calls PowerShell `Bash`.
            ("Bash", "ls '(a)'", 2 - windows),
        ] {
            assert_eq!(
                ask(tool, "command", command),
                Some(code),
                "{state} {tool}: {command}"
            );
        }
    }
    for (path, code) in [
        ("spec/a.md".to_owned(), 0),
        (r"spec\a.md".into(), 0),
        (format!("{project}/spec/a.md"), 0),
        (format!("{}/spec/a.md", project.to_uppercase()), windows),
        (r"config\bootstrap-adoption.json".into(), 0),
        ("src/a.rs".into(), 2),
        ("spec/../src/a.rs".into(), 2),
        ("spec/.. /src/a.rs".into(), 2 - windows),
        ("spec/a.md::$DATA".into(), 2 - windows),
    ] {
        assert_eq!(ask("Write", "file_path", &path), Some(code), "{path}");
    }
}
