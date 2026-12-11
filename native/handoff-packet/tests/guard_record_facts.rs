//! Guard record facts: injected sources, synthetic UUIDs and temp
//! directories only. No test calls the production `resolve`; a closure that panics
//! proves a source was not read.
#![cfg(unix)]

#[path = "../src/digest.rs"]
mod digest;

use handoff_packet::guard_record_facts::{
    CLI_VERSION, CliHomes, MAX_UUID_WAIT, REGISTRATION, Resolved, cli_from_exe, resolve_with,
};
use handoff_packet::guard_record_identity::{GuardIdentity, identity_with};
use handoff_packet::guard_supply_state::{
    Cli, CommitId, Digest, EntryClass, MarkerVersion, Pins, ScopeKey, Token,
};
use serde_json::{Value, json};
use std::{
    cell::Cell,
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

const VECTOR_UUID: &str = "00000000-0000-4000-8000-000000000000";
const VECTOR_TOKEN: &str = "host-5635b4f9de471ea4c5515dd199f230fc1a58921b635e4077299c56b7855a5563";
const TARGET: &str = "aarch64-apple-darwin";
const UID: u32 = 4242;

/// The identity of the vector UUID for the given real and effective UID.
fn vector_identity(real_uid: u32, effective_uid: u32) -> Option<GuardIdentity> {
    identity_with(|| Some(VECTOR_UUID.to_string()), real_uid, effective_uid)
}

fn hex(c: char) -> String {
    c.to_string().repeat(64)
}

/// The canonical temp root: the default macOS temp root holds a link.
fn root() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let canonical = dir.path().canonicalize().unwrap();
    (dir, canonical)
}

fn launcher_in(home: &Path) -> PathBuf {
    home.join("plugins/cache/mir-yoke/mir-lifecycle-hooks/1.4.0/bin/guard-launcher")
}

fn homes(claude: Option<&Path>, codex: Option<&Path>) -> impl FnOnce() -> CliHomes {
    let homes = CliHomes {
        claude: claude.map(Path::to_path_buf),
        codex: codex.map(Path::to_path_buf),
    };
    move || homes
}

fn no_lookup() -> CliHomes {
    panic!("home lookup for a path of the wrong shape")
}

fn receipt(package: bool) -> Value {
    let mut receipt = json!({
        "release_tag": "v0.14.5",
        "source_commit": "a".repeat(40),
        "native_artifacts": {"project-hooks": {"targets": {TARGET: {"sha256": hex('5')}}}},
    });
    if package {
        receipt["materialized_plugins"] = json!({"mir-lifecycle-hooks": hex('e')});
    }
    receipt
}

fn capability(root: &Path, receipt: &Value) -> PathBuf {
    let home = root.join("capability");
    fs::create_dir_all(&home).unwrap();
    fs::write(
        home.join("active.json"),
        serde_json::to_vec(receipt).unwrap(),
    )
    .unwrap();
    home
}

/// A full resolution from a Claude cache path with the vector UUID.
fn resolve_claude(root: &Path, receipt: &Value) -> Option<Resolved> {
    let claude = root.join("claude");
    let cap = capability(root, receipt);
    resolve_with(
        &launcher_in(&claude),
        homes(Some(&claude), Some(&root.join("codex"))),
        Duration::from_millis(300),
        |_| vector_identity(UID, UID),
        &root.join("account"),
        move || Some(cap),
        TARGET,
    )
}

#[test]
fn guard_facts_tempdir_exe_none_without_lookup() {
    let (_dir, root) = root();
    for exe in [
        root.join("target/debug/guard-launcher"),
        root.join("bin/guard-launcher"),
        root.join("plugins/cache/mir-yoke/mir-lifecycle-hooks/bin/guard-launcher"),
        root.join("plugins/cache/mir-yoke/other-plugin/1.4.0/bin/guard-launcher"),
        root.join("plugins/cache/other/mir-lifecycle-hooks/1.4.0/bin/guard-launcher"),
        root.join("plugins/cache/mir-yoke/mir-lifecycle-hooks/1.4.0/bin/project-hooks"),
        root.join("plugins/cache/mir-yoke/mir-lifecycle-hooks/1.4.0/guard-launcher"),
        root.join("x/../plugins/cache/mir-yoke/mir-lifecycle-hooks/1.4.0/bin/guard-launcher"),
        root.join("plugins/cache/mir-yoke/mir-lifecycle-hooks/../bin/guard-launcher"),
        PathBuf::from("plugins/cache/mir-yoke/mir-lifecycle-hooks/1.4.0/bin/guard-launcher"),
    ] {
        assert_eq!(cli_from_exe(&exe, no_lookup), None, "{}", exe.display());
    }
    // Positive control: a path of the shape does look the homes up, once.
    let calls = Cell::new(0);
    let claude = root.join("claude");
    let counted = || {
        calls.set(calls.get() + 1);
        homes(Some(&claude), None)()
    };
    assert_eq!(
        cli_from_exe(&launcher_in(&claude), counted),
        Some(Cli::Claude)
    );
    assert_eq!(calls.get(), 1);
}

#[test]
fn guard_facts_cli_from_claude_cache() {
    let (_dir, root) = root();
    let (claude, codex) = (root.join("claude"), root.join("codex"));
    let exe = launcher_in(&claude);
    assert_eq!(
        cli_from_exe(&exe, homes(Some(&claude), Some(&codex))),
        Some(Cli::Claude)
    );
    assert_eq!(
        cli_from_exe(&exe, homes(Some(&claude), None)),
        Some(Cli::Claude)
    );
}

#[test]
fn guard_facts_cli_from_codex_cache() {
    let (_dir, root) = root();
    let (claude, codex) = (root.join("claude"), root.join("codex"));
    let exe = launcher_in(&codex);
    assert_eq!(
        cli_from_exe(&exe, homes(Some(&claude), Some(&codex))),
        Some(Cli::Codex)
    );
    assert_eq!(
        cli_from_exe(&exe, homes(None, Some(&codex))),
        Some(Cli::Codex)
    );
}

#[test]
fn guard_facts_cli_none_when_both_or_neither() {
    let (_dir, root) = root();
    let (claude, codex) = (root.join("claude"), root.join("codex"));
    let exe = launcher_in(&claude);
    assert_eq!(
        cli_from_exe(&exe, homes(Some(&claude), None)),
        Some(Cli::Claude)
    );
    // Both: the two homes are the same directory.
    assert_eq!(
        cli_from_exe(&exe, homes(Some(&claude), Some(&claude))),
        None
    );
    // Neither: the path lies under another home, or no home is known.
    let other = launcher_in(&root.join("elsewhere"));
    assert_eq!(
        cli_from_exe(&other, homes(Some(&claude), Some(&codex))),
        None
    );
    assert_eq!(cli_from_exe(&exe, homes(None, Some(&codex))), None);
    assert_eq!(cli_from_exe(&exe, homes(None, None)), None);
}

#[test]
fn guard_facts_registration_matches_hooks_json() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../plugins/mir-lifecycle-hooks/hooks/hooks.json"
    );
    let hooks: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    let commands: Vec<&str> = hooks["hooks"]["PreToolUse"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|group| group["hooks"].as_array().unwrap())
        .filter_map(|hook| hook["command"].as_str())
        .filter(|command| command.contains("bin/guard-launcher"))
        .collect();
    assert_eq!(commands.len(), 1, "{commands:?}");
    assert_eq!(digest::sha256(commands[0].as_bytes()), REGISTRATION);
    assert!(Digest::new(REGISTRATION).is_ok());
}

#[test]
fn guard_facts_cli_version_unmeasured() {
    assert_eq!(CLI_VERSION, "unmeasured");
    assert!(Token::new(CLI_VERSION).is_ok());
}

#[test]
fn guard_facts_map_scope_and_pins() {
    let (_dir, root) = root();
    let token = |s: &str| Token::new(s).unwrap();
    let expected = Resolved {
        state_root: root.join("account/.local/state/mir"),
        account_uid: UID,
        host_id: token(VECTOR_TOKEN),
        account_id: token("uid-4242"),
        key: ScopeKey {
            cli: Cli::Claude,
            entry_class: EntryClass::CleanSettings,
            release_id: token("v0.14.5"),
        },
        pins: Pins {
            target: token(TARGET),
            cli_version: token("unmeasured"),
            release_commit: CommitId::new(&"a".repeat(40)).unwrap(),
            expected_package: Digest::new(&hex('e')).unwrap(),
            expected_native: Digest::new(&hex('5')).unwrap(),
            registration: Digest::new(REGISTRATION).unwrap(),
            marker_version: MarkerVersion::V1,
        },
    };
    assert_eq!(resolve_claude(&root, &receipt(true)), Some(expected));
}

#[test]
fn guard_facts_none_without_expected_package() {
    let (_dir, root) = root();
    assert!(resolve_claude(&root, &receipt(true)).is_some());
    assert_eq!(resolve_claude(&root, &receipt(false)), None);
    let mut other = receipt(false);
    other["materialized_plugins"] = json!({"mir-content": hex('9')});
    assert_eq!(resolve_claude(&root, &other), None);
}

#[test]
fn guard_facts_identity_unread_when_cli_unknown() {
    let (_dir, root) = root();
    let (claude, account) = (root.join("claude"), root.join("account"));
    let no_identity =
        |_: Duration| -> Option<GuardIdentity> { panic!("identity read without a family") };
    let no_release = || -> Option<PathBuf> { panic!("release read without a family") };
    let unshaped = root.join("target/debug/guard-launcher");
    let unclaimed = launcher_in(&root.join("elsewhere"));
    for exe in [unshaped, unclaimed] {
        let resolved = resolve_with(
            &exe,
            homes(Some(&claude), None),
            MAX_UUID_WAIT,
            no_identity,
            &account,
            no_release,
            TARGET,
        );
        assert_eq!(resolved, None, "{}", exe.display());
    }
    // A known family and a refused identity: the release is not read either.
    let refused = resolve_with(
        &launcher_in(&claude),
        homes(Some(&claude), None),
        MAX_UUID_WAIT,
        |_| vector_identity(UID, 0),
        &account,
        no_release,
        TARGET,
    );
    assert_eq!(refused, None);
    // Positive control: the same family with a matching account resolves.
    assert!(resolve_claude(&root, &receipt(true)).is_some());
}

#[test]
fn guard_identity_wait_capped() {
    assert_eq!(MAX_UUID_WAIT, Duration::from_secs(1));
    let (_dir, root) = root();
    let claude = root.join("claude");
    let cap = capability(&root, &receipt(true));
    // A zero wait gives no record and never calls the identity source.
    for (given, seen) in [
        (Duration::from_secs(5), Some(Duration::from_secs(1))),
        (Duration::from_millis(1001), Some(Duration::from_secs(1))),
        (Duration::from_millis(200), Some(Duration::from_millis(200))),
        (Duration::ZERO, None),
    ] {
        let received = Cell::new(None);
        let calls = Cell::new(0);
        let resolved = resolve_with(
            &launcher_in(&claude),
            homes(Some(&claude), None),
            given,
            |wait| {
                calls.set(calls.get() + 1);
                received.set(Some(wait));
                vector_identity(UID, UID)
            },
            &root.join("account"),
            || Some(cap.clone()),
            TARGET,
        );
        assert_eq!(resolved.is_some(), seen.is_some(), "{given:?}");
        assert_eq!(received.get(), seen, "{given:?}");
        assert_eq!(calls.get(), usize::from(seen.is_some()), "{given:?}");
    }
}
