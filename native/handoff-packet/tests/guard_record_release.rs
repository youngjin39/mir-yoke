//! Release identity and pins from a synthetic active receipt.
//! The module is compiled into this test crate by path; the root `use`
//! lines make its `crate::` paths resolve to the library's public items.
#![cfg(unix)]

use handoff_packet::{account_executor, guard_supply_state, runtime_account_home};

#[allow(dead_code)]
#[path = "../src/guard_record_release.rs"]
mod guard_record_release;

use guard_record_release::{
    Invocation, MAX_RECEIPT_BYTES, ReleaseFacts, capability_home_with, release_facts_at,
};
use guard_supply_state::{Cli, CommitId, Digest, Token};
use serde_json::{Value, json};
use std::{ffi::OsStr, fs, os::unix::fs::symlink, path::Path};

const TARGET: &str = "aarch64-unknown-linux-gnu";
const BEFORE: &str = "aarch64-apple-darwin";
const AFTER: &str = "x86_64-apple-darwin";
const ELSEWHERE: &str = "x86_64-unknown-linux-musl";

fn hex(c: char, len: usize) -> String {
    c.to_string().repeat(len)
}

fn artifact(name: &str, pins: &[(&str, char)]) -> Value {
    let targets: serde_json::Map<String, Value> = pins
        .iter()
        .map(|(target, c)| {
            (
                target.to_string(),
                json!({"sha256": hex(*c, 64), "size": 7}),
            )
        })
        .collect();
    json!({"plugin": "mir-lifecycle-hooks", "install_path": format!("bin/{name}"), "targets": targets})
}

fn receipt() -> Value {
    json!({
        "schema_version": 3,
        "release_kind": "stable",
        "release_tag": "v0.14.5",
        "source_commit": hex('a', 40),
        "export_commit": hex('b', 40),
        "commit": hex('c', 40),
        "native_build_commits": {"project-hooks": hex('d', 40)},
        "native_artifacts": {
            "executor-verifier": artifact("executor-verifier", &[(BEFORE, '1'), (TARGET, '2'), (AFTER, '3')]),
            "project-hooks": artifact("project-hooks", &[(BEFORE, '4'), (TARGET, '5'), (AFTER, '6')]),
            "run-python": artifact("run-python", &[(TARGET, '7'), (ELSEWHERE, '8')]),
        },
        "materialized_plugins": {
            "mir-content": hex('9', 64),
            "mir-lifecycle-hooks": hex('e', 64),
            "zz-later": hex('f', 64),
        },
    })
}

fn invocation() -> Invocation {
    Invocation {
        cli: Cli::Codex,
        cli_version: Token::new("unmeasured").unwrap(),
        registration: Digest::new(&hex('0', 64)).unwrap(),
    }
}

fn write(home: &Path, receipt: &Value) {
    fs::write(
        home.join("active.json"),
        serde_json::to_vec(receipt).unwrap(),
    )
    .unwrap();
}

fn facts(home: &Path, target: &str) -> Option<ReleaseFacts> {
    release_facts_at(home, target, invocation())
}

/// The unmodified receipt gives facts before each one-defect variant.
fn with_defect(defect: impl FnOnce(&mut Value)) -> Option<ReleaseFacts> {
    let home = tempfile::tempdir().unwrap();
    write(home.path(), &receipt());
    assert!(facts(home.path(), TARGET).is_some(), "positive control");
    let mut changed = receipt();
    defect(&mut changed);
    write(home.path(), &changed);
    facts(home.path(), TARGET)
}

fn remove(value: &mut Value, pointer: &str, key: &str) {
    value
        .pointer_mut(pointer)
        .unwrap()
        .as_object_mut()
        .unwrap()
        .remove(key)
        .unwrap();
}

fn set(value: &mut Value, pointer: &str, new: Value) {
    *value.pointer_mut(pointer).unwrap() = new;
}

#[test]
fn release_facts_from_active_receipt() {
    let home = tempfile::tempdir().unwrap();
    write(home.path(), &receipt());
    let expected = ReleaseFacts {
        release_id: Token::new("v0.14.5").unwrap(),
        target: Token::new(TARGET).unwrap(),
        release_commit: CommitId::new(&hex('a', 40)).unwrap(),
        expected_native: Digest::new(&hex('5', 64)).unwrap(),
        expected_package: Some(Digest::new(&hex('e', 64)).unwrap()),
        invocation: invocation(),
    };
    assert_eq!(facts(home.path(), TARGET), Some(expected.clone()));

    let without_package = with_defect(|r| {
        remove(r, "/materialized_plugins", "mir-lifecycle-hooks");
    });
    let expected = ReleaseFacts {
        expected_package: None,
        ..expected
    };
    assert_eq!(without_package, Some(expected));
}

/// `capability_port.rs` holds the same to a receipt that the console wrote.
#[test]
fn release_facts_from_the_commit_without_release_tag() {
    let facts = with_defect(|r| remove(r, "", "release_tag")).unwrap();
    assert_eq!(facts.release_id.as_str(), hex('c', 40));
    assert_eq!(facts.release_commit, CommitId::new(&hex('c', 40)).unwrap());
    let neither = with_defect(|r| {
        remove(r, "", "release_tag");
        remove(r, "", "commit");
    });
    assert_eq!(neither, None);
}

#[test]
fn release_facts_none_with_a_wrong_release_tag() {
    assert_eq!(
        with_defect(|r| set(r, "/release_tag", json!("v 0.14"))),
        None
    );
    assert_eq!(with_defect(|r| set(r, "/release_tag", json!(14))), None);
}

#[test]
fn release_facts_none_without_source_commit() {
    assert_eq!(with_defect(|r| remove(r, "", "source_commit")), None);
    assert_eq!(
        with_defect(|r| set(r, "/source_commit", json!(hex('a', 39)))),
        None
    );
}

#[test]
fn release_facts_reject_symlinked_receipt() {
    let home = tempfile::tempdir().unwrap();
    write(home.path(), &receipt());
    assert!(facts(home.path(), TARGET).is_some(), "positive control");
    fs::rename(
        home.path().join("active.json"),
        home.path().join("real.json"),
    )
    .unwrap();
    symlink("real.json", home.path().join("active.json")).unwrap();
    assert_eq!(facts(home.path(), TARGET), None);
}

#[test]
fn release_facts_reject_oversized_receipt() {
    let home = tempfile::tempdir().unwrap();
    let mut padded = receipt();
    padded["pad"] = json!("");
    let base = serde_json::to_vec(&padded).unwrap().len() as u64;
    padded["pad"] = json!("x".repeat((MAX_RECEIPT_BYTES - base) as usize));
    let at_bound = serde_json::to_vec(&padded).unwrap();
    assert_eq!(at_bound.len() as u64, MAX_RECEIPT_BYTES);
    fs::write(home.path().join("active.json"), &at_bound).unwrap();
    assert!(facts(home.path(), TARGET).is_some(), "receipt at the bound");

    padded["pad"] = json!("x".repeat((MAX_RECEIPT_BYTES - base + 1) as usize));
    write(home.path(), &padded);
    assert_eq!(facts(home.path(), TARGET), None);
}

#[test]
fn release_facts_pick_worker_pin_for_target() {
    let home = tempfile::tempdir().unwrap();
    write(home.path(), &receipt());
    for (target, c) in [(BEFORE, '4'), (TARGET, '5'), (AFTER, '6')] {
        let facts = facts(home.path(), target).unwrap();
        assert_eq!(facts.expected_native.as_str(), hex(c, 64), "{target}");
        assert_eq!(facts.target.as_str(), target);
    }
}

#[test]
fn release_facts_reject_uppercase_hex() {
    let pin = "/native_artifacts/project-hooks/targets/aarch64-unknown-linux-gnu/sha256";
    let package = "/materialized_plugins/mir-lifecycle-hooks";
    assert_eq!(with_defect(|r| set(r, pin, json!(hex('A', 64)))), None);
    assert_eq!(with_defect(|r| set(r, pin, json!(hex('5', 63)))), None);
    assert_eq!(with_defect(|r| set(r, package, json!(hex('E', 64)))), None);
    assert_eq!(with_defect(|r| set(r, package, json!(7))), None);
    assert_eq!(
        with_defect(|r| set(r, "/materialized_plugins", json!("x"))),
        None
    );
    assert_eq!(
        with_defect(|r| set(r, "/source_commit", json!(hex('A', 40)))),
        None
    );
}

#[test]
fn release_facts_none_when_target_absent() {
    let home = tempfile::tempdir().unwrap();
    write(home.path(), &receipt());
    assert!(facts(home.path(), TARGET).is_some(), "positive control");
    assert_eq!(facts(home.path(), ELSEWHERE), None);
    assert_eq!(facts(home.path(), "bad target"), None);
}

#[test]
fn capability_home_from_override_or_account_pointer() {
    let account = tempfile::tempdir().unwrap();
    // The pointer route refuses linked directories, and the default temp root is one on macOS.
    let root = account.path().canonicalize().unwrap();
    let home = root.join("synthetic-capabilities");
    let state = root.join(".local/state/mir");
    fs::create_dir_all(&state).unwrap();
    assert_eq!(capability_home_with(Some(root.as_path()), None), None);
    let mut pointer = home.clone().into_os_string().into_encoded_bytes();
    pointer.push(b'\n');
    fs::write(state.join("capability-home"), &pointer).unwrap();
    assert_eq!(
        capability_home_with(Some(root.as_path()), None),
        Some(home.clone())
    );

    let other = OsStr::new("/synthetic/override");
    assert_eq!(
        capability_home_with(Some(root.as_path()), Some(other)),
        Some(other.into())
    );
    assert_eq!(
        capability_home_with(None, Some(OsStr::new("relative"))),
        None
    );

    fs::remove_file(state.join("capability-home")).unwrap();
    fs::write(root.join("pointer"), &pointer).unwrap();
    symlink(root.join("pointer"), state.join("capability-home")).unwrap();
    assert_eq!(capability_home_with(Some(root.as_path()), None), None);

    // A linked directory on the way to the pointer is refused as well.
    fs::remove_file(state.join("capability-home")).unwrap();
    fs::write(state.join("capability-home"), &pointer).unwrap();
    assert_eq!(
        capability_home_with(Some(root.as_path()), None),
        Some(home.clone())
    );
    let moved = root.join("real-local");
    fs::rename(root.join(".local"), &moved).unwrap();
    symlink(&moved, root.join(".local")).unwrap();
    assert_eq!(capability_home_with(Some(root.as_path()), None), None);
}
