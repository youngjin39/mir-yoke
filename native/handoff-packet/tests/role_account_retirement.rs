#![cfg(unix)]

use handoff_packet::user_runtime_install::{
    RECEIPT_NAME, capture_home_identity, sha256_bytes, validate_targets,
};
use handoff_packet::user_runtime_transaction::{RuntimePlan, apply_transaction};
use serde_json::json;
use std::{fs, path::Path, process::Command};

fn late_edit(root: &Path) {
    let home = root.join("late-home");
    fs::create_dir_all(home.join("agents")).unwrap();
    let target = home.join("agents/retire.md");
    fs::write(&target, b"old").unwrap();
    let receipt = json!({"managed_by":"mir-yoke-user-runtime-agent-command-sync", "runtime":"claude",
        "files":{".claude/agents/retire.md":{"source":".claude/agents/retire.md", "target":"agents/retire.md", "sha256":sha256_bytes(b"old")}}});
    fs::write(home.join(RECEIPT_NAME), receipt.to_string()).unwrap();
    let (_, stale) = validate_targets(&home, "claude", &[]).unwrap();
    assert_eq!(stale.len(), 1);
    let plan = RuntimePlan {
        identity: capture_home_identity(&home).unwrap(),
        files: vec![],
        stale,
        receipt: b"new receipt".to_vec(),
        created_home: false,
    };
    fs::write(&target, b"Late owner edit\n").unwrap();
    let error = apply_transaction(&[plan]).unwrap_err();
    assert!(
        error
            .message
            .contains("diverged stale managed file; refusing removal")
    );
    assert_eq!(fs::read(&target).unwrap(), b"Late owner edit\n");
}

#[test]
fn role_account_retirement_contract() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    // The helper needs only the standard library: a checkout without .venv uses python3.
    let venv = root.join("../../.venv/bin/python");
    let python = std::env::var_os("ROLE_TEST_PYTHON").unwrap_or_else(|| {
        if venv.is_file() {
            venv.into_os_string()
        } else {
            "python3".into()
        }
    });
    let tmp = tempfile::tempdir().unwrap();
    // The installers refuse a home path through a link; TMPDIR may be one.
    let base = tmp.path().canonicalize().unwrap();
    let mut failures = Vec::new();
    for name in [
        "empty-proved",
        "empty-mixed",
        "single-proved",
        "single-edited",
        "no-receipt",
        "unmanaged",
        "late-edit",
        "invalid-receipt",
        "second-run",
    ] {
        let output = Command::new(&python)
            .arg(root.join("tests/role_account_retirement.py"))
            .arg(root.join(format!(
                "tests/fixtures/role-account-retirement/{name}.json"
            )))
            .arg(base.join(name))
            .arg(env!("CARGO_BIN_EXE_user-runtime-install"))
            .output()
            .unwrap();
        println!("{}", String::from_utf8_lossy(&output.stdout));
        if !output.status.success() {
            failures.push(format!(
                "{name}: {}",
                String::from_utf8_lossy(&output.stderr)
            ));
        }
    }
    late_edit(&base);
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
