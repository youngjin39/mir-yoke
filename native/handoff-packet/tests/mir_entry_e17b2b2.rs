//! A stream that takes nothing, against what the Python program said of it.
#![cfg(unix)]
use handoff_packet::mir_cli::bootstrap as b;
use serde_json::{Value, json};
use std::{fs, process::Command};

#[test]
fn bootstrap_child() {
    if std::env::var_os("Y_E17B2B2").is_none() {
        return;
    }
    let root = std::env::current_dir().unwrap();
    let prior = json!({"status": "restart_required"});
    let mut host = b::ProductionHost::default();
    let error = b::finalize_capabilities(&root, Some(&prior), &mut host).unwrap_err();
    let value = json!({"klass": error.class, "message": error.message});
    fs::write(root.join("result.json"), value.to_string()).unwrap();
}
/// A finalize tells its refusal at once, here to a stream that is open for reading only.
#[test]
fn finalize_stderr_os_failure() {
    let records: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/y-e17b2b2.json")).unwrap();
    let record = records.iter().find(|r| r["mode"] == "stderr-os").unwrap();
    let folder = tempfile::tempdir().unwrap();
    let out = Command::new("/bin/sh")
        .args(["-c", "exec \"$@\" 2</dev/null", "sh"])
        .arg(std::env::current_exe().unwrap())
        .args(["--exact", "bootstrap_child", "--nocapture", "--quiet"])
        .env_clear()
        .env("HOME", folder.path())
        .env("Y_E17B2B2", "1")
        .current_dir(folder.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let result = fs::read(folder.path().join("result.json")).unwrap();
    let result: Value = serde_json::from_slice(&result).unwrap();
    assert_eq!(result, record["result"]);
}
#[test]
fn stdout_os_failure() {
    let records: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/y-e17b2b2b.json")).unwrap();
    let record = &records[0]["stdout_os"];
    let folder = tempfile::tempdir().unwrap();
    let readonly = folder.path().join("readonly");
    fs::write(&readonly, "unchanged").unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_mir"))
        .args(["capability", "--help"])
        .stdout(fs::File::open(&readonly).unwrap())
        .output()
        .unwrap();
    assert_eq!(out.status.code().map(i64::from), record["code"].as_i64());
    assert_eq!(out.stderr, record["stderr"].as_str().unwrap().as_bytes());
    assert_eq!(fs::read(&readonly).unwrap(), b"unchanged");
}
