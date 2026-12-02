use super::{resolve_from_process, resolve_with};
use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::TempDir;

const RECORD: &str = ".local/state/mir/capability-home";
const CONSOLE: &str = "active/plugins/mir-lifecycle-hooks/bin/mir";

fn put(path: &Path, bytes: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

fn pointer(record: &Path, home: &Path) {
    put(record, &[home.as_os_str().as_bytes(), b"\n"].concat());
}

fn executable(path: &Path) {
    put(path, b"#!/bin/sh\nexit 42\n");
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

struct Fixture {
    _temp: TempDir,
    account: PathBuf,
    bridge: PathBuf,
    external: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let fixture = Self {
            _temp: temp,
            account: root.join("account"),
            bridge: root.join("bridge"),
            external: root.join("external operator's console"),
        };
        let decoy = fixture.bridge.join("decoy-home");
        executable(&decoy.join(CONSOLE));
        pointer(&fixture.bridge.join(RECORD), &decoy);
        executable(&fixture.console());
        fs::create_dir(&fixture.account).unwrap();
        fixture
    }

    fn record(&self) -> PathBuf {
        self.account.join(RECORD)
    }

    fn console(&self) -> PathBuf {
        self.external.join(CONSOLE)
    }

    fn resolve(&self, override_home: Option<&OsStr>) -> Option<PathBuf> {
        resolve_with(Some(&self.account), override_home)
    }
}

#[test]
fn recorded_home_and_missing_record() {
    let fixture = Fixture::new();
    assert_eq!(fixture.resolve(None), None);
    pointer(&fixture.record(), &fixture.external);
    assert_eq!(fixture.resolve(None), Some(fixture.console()));
    assert_eq!(resolve_with(None, None), None);
}

#[test]
fn rejects_malformed_record_bytes() {
    let fixture = Fixture::new();
    let home = fixture.external.as_os_str().as_bytes();
    // Same malformed byte vectors as tests/kit_account_wrapper.rs.
    for record in [
        b"relative\n".to_vec(),
        [home, b"\n\n"].concat(),
        [home, b"\nsecond\n"].concat(),
        [home, b"\nsecond"].concat(),
        home.to_vec(),
        [home, b"\0\n"].concat(),
        [home, b"\r\n"].concat(),
        [home, b"\x7f\n"].concat(),
        [home, b"/\n"].concat(),
        [home, b"/.\n"].concat(),
        [home, b"/../\n"].concat(),
        [b"/", home, b"\n"].concat(),
        b"/\n".to_vec(),
        [b"/".as_slice(), &vec![b'a'; 2047], b"\n"].concat(),
    ] {
        put(&fixture.record(), &record);
        assert_eq!(fixture.resolve(None), None, "{record:?}");
    }
}

#[test]
fn rejects_existing_homes_with_control_bytes() {
    let fixture = Fixture::new();
    for name in ["control\nlf", "control\x01soh"] {
        let home = fixture.external.join(name);
        executable(&home.join(CONSOLE));
        pointer(&fixture.record(), &home);

        assert_eq!(
            fixture.resolve(Some(home.as_os_str())),
            None,
            "override for {name:?}",
        );
        assert_eq!(fixture.resolve(None), None, "record for {name:?}");
    }
}

#[test]
fn rejects_missing_or_linked_record_parents_and_homes() {
    let fixture = Fixture::new();
    let record = fixture.record();
    pointer(&record, &fixture.external.join("missing"));
    assert_eq!(fixture.resolve(None), None);

    let saved = fixture.bridge.join("saved-record");
    fs::rename(&record, &saved).unwrap();
    pointer(&saved, &fixture.external);
    symlink(&saved, &record).unwrap();
    assert_eq!(fixture.resolve(None), None, "linked record");

    fs::remove_file(&record).unwrap();
    pointer(&record, &fixture.external);
    let state = fixture.account.join(".local/state");
    let moved = fixture.bridge.join("state");
    fs::rename(&state, &moved).unwrap();
    symlink(moved, state).unwrap();
    assert_eq!(fixture.resolve(None), None, "linked record parent");
}

#[test]
fn rejects_non_executable_and_linked_console_paths() {
    let fixture = Fixture::new();
    pointer(&fixture.record(), &fixture.external);
    let console = fixture.console();
    fs::set_permissions(&console, fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(fixture.resolve(None), None, "no execute bit");

    let saved = fixture.bridge.join("saved-console");
    fs::remove_file(&console).unwrap();
    executable(&saved);
    symlink(&saved, &console).unwrap();
    assert_eq!(fixture.resolve(None), None, "linked mir");

    fs::remove_file(&console).unwrap();
    fs::rename(&saved, &console).unwrap();
    let plugins = fixture.external.join("active/plugins");
    let saved = fixture.bridge.join("plugins");
    fs::rename(&plugins, &saved).unwrap();
    symlink(saved, plugins).unwrap();
    assert_eq!(fixture.resolve(None), None, "linked console parent");
}

#[test]
fn explicit_home_takes_precedence_and_invalid_home_never_falls_back() {
    let fixture = Fixture::new();
    put(&fixture.record(), b"invalid record\n");
    let home = fixture.external.as_os_str();
    assert_eq!(fixture.resolve(Some(home)), Some(fixture.console()));
    assert_eq!(resolve_with(None, Some(home)), Some(fixture.console()));

    pointer(&fixture.record(), &fixture.external);
    assert_eq!(
        fixture.resolve(Some(OsStr::new(""))),
        Some(fixture.console())
    );
    for invalid in [
        OsStr::new("relative"),
        fixture.external.join("missing").as_os_str(),
        fixture.external.join(".").as_os_str(),
        fixture.external.join("").as_os_str(),
        OsStr::from_bytes(b"/has\nnewline"),
    ] {
        assert_eq!(fixture.resolve(Some(invalid)), None, "{invalid:?}");
    }
}

#[test]
fn process_uses_the_account_lookup_even_with_a_bridge_home() {
    const FIXTURE_ACCOUNT: &str = "MIR_TEST_FIXTURE_ACCOUNT";
    const FIXTURE_CONSOLE: &str = "MIR_TEST_FIXTURE_CONSOLE";
    if let Some(account) = std::env::var_os(FIXTURE_ACCOUNT) {
        let expected = std::env::var_os(FIXTURE_CONSOLE).map(PathBuf::from);
        assert_eq!(resolve_from_process(|| Some(account.into())), expected);
        return;
    }

    let fixture = Fixture::new();
    pointer(&fixture.record(), &fixture.external);
    let output = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "account_console::tests::process_uses_the_account_lookup_even_with_a_bridge_home",
        ])
        .env(FIXTURE_ACCOUNT, &fixture.account)
        .env(FIXTURE_CONSOLE, fixture.console())
        .env("HOME", &fixture.bridge)
        .env_remove("MIR_CAPABILITY_HOME")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
}
