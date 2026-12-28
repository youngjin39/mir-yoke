#![cfg(unix)]

use handoff_packet::guard_supply_state::*;
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    os::{
        fd::AsRawFd,
        unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt, symlink},
    },
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

const LIMIT: usize = 262_144;
const START: u64 = 1_700_000_000_000;
const EMPTY: &str = "{\n  \"evicted_revision\": 0,\n  \"overflow\": false,\n  \"schema\": \"mir.pre-tool-guard@1\",\n  \"scopes\": []\n}\n";

struct State {
    _temp: tempfile::TempDir,
    root: PathBuf,
}
impl State {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap().join("state");
        fs::create_dir(&root).unwrap();
        Self { _temp: temp, root }
    }
    fn facts(&self) -> Facts<'_> {
        facts(&self.root)
    }
    fn dir(&self) -> PathBuf {
        self.root.join("pre-tool-guard")
    }
    fn file(&self) -> PathBuf {
        self.dir().join("host-a.json")
    }
    fn install(&self, bytes: &[u8]) {
        if !self.dir().exists() {
            fs::create_dir(self.dir()).unwrap();
            chmod(&self.dir(), 0o700);
        }
        fs::write(self.file(), bytes).unwrap();
        chmod(&self.file(), 0o600);
    }
    fn edit(&self, change: impl FnOnce(&mut Value)) {
        let mut record = serde_json::from_slice(&fs::read(self.file()).unwrap()).unwrap();
        change(&mut record);
        self.install(&serde_json::to_vec(&record).unwrap());
    }
}

fn facts(root: &Path) -> Facts<'_> {
    Facts {
        state_root: root,
        account_uid: fs::metadata(root).unwrap().uid(),
        host_id: token("host-a"),
        account_id: token("account-a"),
        lock_wait: Duration::from_secs(8),
    }
}
fn token(value: &str) -> Token {
    Token::new(value).unwrap()
}
fn key(release: &str) -> ScopeKey {
    ScopeKey {
        cli: Cli::Codex,
        entry_class: EntryClass::CleanSettings,
        release_id: token(release),
    }
}
fn pins() -> Pins {
    serde_json::from_value(json!({
        "target": "fixture-target",
        "cli_version": "1.2.3",
        "release_commit": "1".repeat(40),
        "expected_package": "2".repeat(64),
        "expected_native": "3".repeat(64),
        "registration": "4".repeat(64),
        "marker_version": "v1"
    }))
    .unwrap()
}
fn observation(failure: FailureSource, utc_ms: u64) -> Observation {
    let pins = pins();
    Observation {
        failure,
        utc_ms,
        timing_ms: 8,
        stage: Some(ProbeStage::WorkerExit),
        os_error: Some(2),
        observed_package: Some(pins.expected_package),
        observed_native: Some(pins.expected_native),
        observed_registration: Some(pins.registration),
        observed_marker_version: Some(pins.marker_version),
    }
}
fn launch_failure() -> Observation {
    observation(
        FailureSource::Launcher(LauncherFailure::FailedLaunch),
        START,
    )
}
fn probe(facts: &Facts<'_>, key: &ScopeKey, revision: u64, outcome: Outcome) -> Probe {
    let pins = pins();
    Probe {
        host_id: facts.host_id.clone(),
        account_id: facts.account_id.clone(),
        key: key.clone(),
        pins: pins.clone(),
        class: FailureClass::FailedLaunch,
        observation_revision: revision,
        outcome,
        utc_ms: START + 10,
        receipt_digest: Digest::new(&"5".repeat(64)).unwrap(),
        observed_package: Some(pins.expected_package),
        observed_native: Some(pins.expected_native),
        observed_registration: Some(pins.registration),
        observed_marker_version: Some(pins.marker_version),
    }
}
fn chmod(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

#[test]
fn guard_record_round_trips_canonical_bytes() {
    let a = State::new();
    let b = State::new();
    for (state, releases) in [(&a, ["r1", "r2"]), (&b, ["r2", "r1"])] {
        for release in releases {
            record_failure(&state.facts(), &key(release), &pins(), launch_failure()).unwrap();
        }
    }
    let bytes = fs::read(a.file()).unwrap();
    assert_eq!(bytes, fs::read(b.file()).unwrap());
    let value: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(
        bytes,
        format!("{}\n", serde_json::to_string_pretty(&value).unwrap()).as_bytes()
    );
    assert_eq!(fs::metadata(a.dir()).unwrap().mode() & 0o7777, 0o700);
    assert_eq!(fs::metadata(a.file()).unwrap().mode() & 0o7777, 0o600);
    assert_eq!(read(&a.facts()).unwrap().scopes.len(), 2);

    a.edit(|record| {
        record["scopes"][0]["rows"][0]["count"] = json!(u32::MAX);
    });
    record_failure(&a.facts(), &key("r1"), &pins(), launch_failure()).unwrap();
    assert_eq!(read(&a.facts()).unwrap().scopes[0].rows[0].count, u32::MAX);
}

#[test]
fn guard_record_coalesces_concurrent_failures() {
    const WRITES: usize = 24;
    fn write_batch(root: &Path) {
        // Let all durable publishes contend. The bounded-wait test covers
        // deadline refusal separately.
        let facts = Facts {
            lock_wait: Duration::from_secs(30),
            ..facts(root)
        };
        for i in 0..WRITES {
            let failure = if i % 2 == 0 {
                LauncherFailure::FailedLaunch
            } else {
                LauncherFailure::Timeout
            };
            record_failure(
                &facts,
                &key("r1"),
                &pins(),
                observation(FailureSource::Launcher(failure), START),
            )
            .unwrap();
        }
    }
    fn await_start(root: &Path) {
        let start = Instant::now();
        while !root.join("start").exists() {
            assert!(start.elapsed() < Duration::from_secs(8));
            thread::sleep(Duration::from_millis(1));
        }
    }

    if let Some(root) = std::env::var_os("MIR_GUARD_TEST_CHILD_ROOT") {
        let root = Path::new(&root);
        await_start(root);
        write_batch(root);
        return;
    }
    let state = State::new();
    let mut children: Vec<_> = (0..2)
        .map(|_| {
            Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "guard_record_coalesces_concurrent_failures"])
                .env("MIR_GUARD_TEST_CHILD_ROOT", &state.root)
                .spawn()
                .unwrap()
        })
        .collect();
    let done = AtomicBool::new(false);
    thread::scope(|scope| {
        let reader = scope.spawn(|| {
            let mut reads = 0;
            while !done.load(Ordering::Acquire) {
                let snapshot = read(&state.facts()).unwrap();
                if let Some(scope) = snapshot.scopes.first() {
                    assert_eq!(
                        scope.revision,
                        scope
                            .rows
                            .iter()
                            .map(|row| u64::from(row.count))
                            .sum::<u64>()
                    );
                    reads += 1;
                }
                thread::yield_now();
            }
            assert!(reads > 0);
        });
        let writers: Vec<_> = (0..4)
            .map(|_| {
                scope.spawn(|| {
                    await_start(&state.root);
                    write_batch(&state.root);
                })
            })
            .collect();
        fs::write(state.root.join("start"), b"").unwrap();
        let threads_ok = writers
            .into_iter()
            .map(|writer| writer.join().is_ok())
            .collect::<Vec<_>>();
        let children_ok = children
            .iter_mut()
            .map(|child| child.wait().unwrap().success())
            .collect::<Vec<_>>();
        done.store(true, Ordering::Release);
        reader.join().unwrap();
        assert!(threads_ok.into_iter().chain(children_ok).all(|ok| ok));
    });
    let snapshot = read(&state.facts()).unwrap();
    let scope = &snapshot.scopes[0];
    assert_eq!(scope.revision, (6 * WRITES) as u64);
    assert_eq!(scope.rows.len(), 2);
    for row in &scope.rows {
        assert_eq!(row.count, (3 * WRITES) as u32);
    }
}

#[test]
fn guard_record_refuses_links_and_oversize() {
    fn unsafe_state(facts: &Facts<'_>) {
        assert!(matches!(read(facts), Err(Error::Unsafe)));
        assert!(matches!(
            record_failure(facts, &key("r1"), &pins(), launch_failure()),
            Err(Error::Unsafe)
        ));
    }
    let state = State::new();
    assert!(read(&state.facts()).unwrap().scopes.is_empty());
    let root_link = state.root.with_file_name("root-link");
    symlink(&state.root, &root_link).unwrap();
    unsafe_state(&Facts {
        state_root: &root_link,
        ..state.facts()
    });
    let ancestor_link = state.root.join("ancestor-link");
    symlink(state.root.parent().unwrap(), &ancestor_link).unwrap();
    unsafe_state(&Facts {
        state_root: &ancestor_link.join("state"),
        ..state.facts()
    });

    let real = state.root.join("real");
    fs::create_dir(&real).unwrap();
    chmod(&real, 0o700);
    symlink(&real, state.dir()).unwrap();
    unsafe_state(&state.facts());
    fs::remove_file(state.dir()).unwrap();
    state.install(EMPTY.as_bytes());
    chmod(&state.dir(), 0o750);
    unsafe_state(&state.facts());
    chmod(&state.dir(), 0o700);
    unsafe_state(&Facts {
        account_uid: state.facts().account_uid.wrapping_add(1),
        ..state.facts()
    });

    let outside = real.join("outside");
    fs::rename(state.file(), &outside).unwrap();
    symlink(&outside, state.file()).unwrap();
    unsafe_state(&state.facts());
    fs::remove_file(state.file()).unwrap();
    fs::hard_link(&outside, state.file()).unwrap();
    unsafe_state(&state.facts());
    fs::remove_file(state.file()).unwrap();
    assert_eq!(fs::read(&outside).unwrap(), EMPTY.as_bytes());
    fs::create_dir(state.file()).unwrap();
    unsafe_state(&state.facts());
    fs::remove_dir(state.file()).unwrap();
    let name = std::ffi::CString::new(state.file().as_os_str().as_encoded_bytes()).unwrap();
    // SAFETY: the NUL-terminated name addresses a fresh synthetic test entry.
    assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
    unsafe_state(&state.facts());
    fs::remove_file(state.file()).unwrap();
    state.install(EMPTY.as_bytes());
    chmod(&state.file(), 0o640);
    unsafe_state(&state.facts());

    state.install(EMPTY.as_bytes());
    let stage = state.dir().join("host-a.json.stage");
    symlink(&outside, &stage).unwrap();
    assert!(matches!(
        record_failure(&state.facts(), &key("r1"), &pins(), launch_failure()),
        Err(Error::UnsafeStage(name)) if name == "host-a.json.stage"
    ));
    assert_eq!(fs::read(state.file()).unwrap(), EMPTY.as_bytes());
    assert!(stage.is_symlink());
    fs::remove_file(&stage).unwrap();
    fs::write(&stage, b"interrupted stage").unwrap();
    chmod(&stage, 0o600);
    record_failure(&state.facts(), &key("r1"), &pins(), launch_failure()).unwrap();
    assert!(!stage.exists());

    let mut padded = EMPTY.as_bytes().to_vec();
    padded.resize(LIMIT, b' ');
    state.install(&padded);
    assert!(read(&state.facts()).is_ok());
    padded.push(b' ');
    state.install(&padded);
    assert!(matches!(read(&state.facts()), Err(Error::Oversize)));
    assert!(matches!(
        record_failure(&state.facts(), &key("r1"), &pins(), launch_failure()),
        Err(Error::Oversize)
    ));
    assert_eq!(fs::read(state.file()).unwrap(), padded);

    state.install(b"{");
    assert!(matches!(read(&state.facts()), Err(Error::Corrupt)));
    state.install(EMPTY.replace("@1", "@9").as_bytes());
    assert!(matches!(read(&state.facts()), Err(Error::Corrupt)));
    state.install(EMPTY.as_bytes());
    record_failure(&state.facts(), &key("r1"), &pins(), launch_failure()).unwrap();
    let good = fs::read(state.file()).unwrap();
    state.edit(|v| v["scopes"][0]["rows"][0]["class"] = json!("unknown"));
    assert!(matches!(read(&state.facts()), Err(Error::Corrupt)));
    for invalid in ["a".repeat(97), "non\u{e9}".into(), "folder/leaf".into()] {
        assert!(Token::new(&invalid).is_err());
        state.install(&good);
        state.edit(|v| v["scopes"][0]["key"]["release_id"] = json!(invalid));
        assert!(matches!(read(&state.facts()), Err(Error::Corrupt)));
    }
}

#[test]
fn guard_clearing_input_has_no_public_payload_conversion() {
    // A forbidden implementation makes the inferred marker ambiguous.
    trait DeserializeCheck<Marker> {
        fn assert_absent() {}
    }
    impl<T> DeserializeCheck<()> for T {}
    impl<T: serde::de::DeserializeOwned> DeserializeCheck<u8> for T {}
    <HostCheck as DeserializeCheck<_>>::assert_absent();

    trait ConversionCheck<Input, Marker> {
        fn assert_absent() {}
    }
    impl<T, Input> ConversionCheck<Input, ()> for T {}
    impl<T: TryFrom<Input>, Input> ConversionCheck<Input, u8> for T {}
    <HostCheck as ConversionCheck<Probe, _>>::assert_absent();
    <HostCheck as ConversionCheck<Reprobe, _>>::assert_absent();
    <HostCheck as ConversionCheck<ReprobeReceipt, _>>::assert_absent();
}

#[test]
fn guard_record_rejects_stale_and_replayed_evidence() {
    let state = State::new();
    let (facts, key, pins) = (state.facts(), key("r1"), pins());
    record_failure(&facts, &key, &pins, launch_failure()).unwrap();
    let first = Reprobe::Launcher(probe(&facts, &key, 1, Outcome::Unknown));
    assert_eq!(
        record_reprobe(&facts, &key, &pins, first.clone()).unwrap(),
        2
    );
    let before = fs::read(state.file()).unwrap();
    assert!(matches!(
        record_reprobe(&facts, &key, &pins, first.clone()),
        Err(Error::Replay)
    ));
    let older = Probe {
        utc_ms: START + 9,
        ..probe(&facts, &key, 1, Outcome::Fail)
    };
    assert!(matches!(
        record_reprobe(&facts, &key, &pins, Reprobe::LiveCliWitness(older)),
        Err(Error::StaleReceipt)
    ));
    assert!(matches!(
        record_reprobe(
            &facts,
            &key,
            &pins,
            Reprobe::Launcher(probe(&facts, &key, 2, Outcome::Pass))
        ),
        Err(Error::Conflict)
    ));
    assert_eq!(fs::read(state.file()).unwrap(), before);
    let newer = Probe {
        utc_ms: START + 11,
        ..probe(&facts, &key, 1, Outcome::Unknown)
    };
    assert_eq!(
        record_reprobe(&facts, &key, &pins, Reprobe::LiveCliWitness(newer)).unwrap(),
        3
    );
    let before = fs::read(state.file()).unwrap();
    assert!(matches!(
        record_reprobe(&facts, &key, &pins, first),
        Err(Error::StaleReceipt)
    ));
    assert_eq!(fs::read(state.file()).unwrap(), before);
}

#[test]
fn guard_record_fixed_labels_refuse_encoded_tokens() {
    let state = State::new();
    record_failure(&state.facts(), &key("r1"), &pins(), launch_failure()).unwrap();
    let original = fs::read(state.file()).unwrap();
    assert!(Token::new("L3RtcC9w").is_ok());
    for (section, label) in [("key", "entry_class"), ("pins", "marker_version")] {
        state.install(&original);
        state.edit(|record| record["scopes"][0][section][label] = json!("L3RtcC9w"));
        assert!(
            matches!(read(&state.facts()), Err(Error::Corrupt)),
            "{label}"
        );
    }
}

#[test]
fn guard_record_cleans_up_only_fresh_failed_directories() {
    let state = State::new();
    let (facts, key) = (state.facts(), key("r1"));
    assert!(matches!(
        mark_exported(&facts, &key, 1),
        Err(Error::Conflict)
    ));
    assert!(!state.dir().exists());

    fs::create_dir(state.dir()).unwrap();
    chmod(&state.dir(), 0o700);
    assert!(matches!(
        mark_exported(&facts, &key, 1),
        Err(Error::Conflict)
    ));
    assert!(state.dir().exists());
}

#[test]
fn guard_record_recovers_restrictive_umasks() {
    const CHILD: &str = "MIR_GUARD_TEST_UMASK_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let status = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "guard_record_recovers_restrictive_umasks"])
            .env(CHILD, "1")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let state = State::new();
    let (facts, key, pins) = (state.facts(), key("r1"), pins());
    // SAFETY: this is a dedicated child running only this test.
    let old = unsafe { libc::umask(0o700) };
    let result = record_failure(&facts, &key, &pins, launch_failure());
    // SAFETY: restore the mask before assertions and temporary directory cleanup.
    unsafe { libc::umask(old) };
    assert!(result.is_err());
    assert!(!state.dir().exists());
    fs::create_dir(state.dir()).unwrap();
    chmod(&state.dir(), 0o700);
    let stage = state.dir().join("host-a.json.stage");
    let stale = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o000)
        .open(&stage)
        .unwrap();
    let result = record_failure(&facts, &key, &pins, launch_failure());
    assert_eq!(stale.metadata().unwrap().mode() & 0o7777, 0);
    assert_eq!(result.unwrap(), 1);
    assert!(!stage.exists());
    assert_eq!(fs::metadata(state.file()).unwrap().mode() & 0o7777, 0o600);

    fs::write(&stage, b"unsafe stage").unwrap();
    chmod(&stage, 0o640);
    let refuse = || {
        assert!(matches!(
            record_failure(&facts, &key, &pins, launch_failure()),
            Err(Error::UnsafeStage(name)) if name == "host-a.json.stage"
        ))
    };
    refuse();
    assert_eq!(fs::metadata(&stage).unwrap().mode() & 0o7777, 0o640);
    chmod(&stage, 0o400);
    let link = state.dir().join("stage-link");
    fs::hard_link(&stage, &link).unwrap();
    refuse();
    assert_eq!(fs::read(&link).unwrap(), b"unsafe stage");
    fs::remove_file(link).unwrap();
    assert_eq!(
        record_failure(&facts, &key, &pins, launch_failure()).unwrap(),
        2
    );
    assert!(!stage.exists());
}

#[test]
fn guard_record_lock_wait_is_bounded() {
    let state = State::new();
    state.install(EMPTY.as_bytes());
    let lock = File::open(state.dir()).unwrap();
    // SAFETY: lock owns a live directory descriptor through acquisition.
    assert_eq!(unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) }, 0);
    let (release, hold) = std::sync::mpsc::channel();
    let holder = thread::spawn(move || {
        let _ = hold.recv_timeout(Duration::from_millis(500));
        drop(lock);
    });
    let facts = Facts {
        lock_wait: Duration::from_millis(25),
        ..state.facts()
    };
    let start = Instant::now();
    let result = record_failure(&facts, &key("r1"), &pins(), launch_failure());
    let elapsed = start.elapsed();
    let _ = release.send(());
    holder.join().unwrap();
    assert!(matches!(result, Err(Error::Busy)), "{result:?}");
    assert!(
        elapsed >= facts.lock_wait && elapsed < Duration::from_millis(350),
        "{elapsed:?}"
    );
    assert_eq!(fs::read(state.file()).unwrap(), EMPTY.as_bytes());
    assert_eq!(fs::read_dir(state.dir()).unwrap().count(), 1);
    record_failure(&facts, &key("r1"), &pins(), launch_failure()).unwrap();
}

/// Waits for the lock: a child that another test starts holds it until its program runs.
fn hold(path: &Path) -> File {
    let lock = File::open(path).unwrap();
    // SAFETY: lock owns a live descriptor; closing it releases the lock.
    assert_eq!(unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) }, 0);
    lock
}

#[test]
fn guard_record_cutoff_expired_before_open_creates_nothing() {
    let state = State::new();
    let result = record_failure_until(
        &state.facts(),
        &key("r1"),
        &pins(),
        launch_failure(),
        Instant::now(),
    );
    assert!(matches!(result, Err(Error::Deadline)), "{result:?}");
    assert_eq!(fs::read_dir(&state.root).unwrap().count(), 0);

    // A root that answers Unsafe once opened is not opened after the cutoff.
    let foreign = Facts {
        account_uid: state.facts().account_uid.wrapping_add(1),
        ..state.facts()
    };
    assert!(matches!(
        record_failure(&foreign, &key("r1"), &pins(), launch_failure()),
        Err(Error::Unsafe)
    ));
    let result = record_failure_until(
        &foreign,
        &key("r1"),
        &pins(),
        launch_failure(),
        Instant::now(),
    );
    assert!(matches!(result, Err(Error::Deadline)), "{result:?}");
    assert_eq!(fs::read_dir(&state.root).unwrap().count(), 0);
}

#[test]
fn guard_record_cutoff_caps_both_locks() {
    let cap = Duration::from_millis(100);
    let margin = Duration::from_millis(250);
    for child_lock in [false, true] {
        let state = State::new();
        let held = if child_lock {
            state.install(EMPTY.as_bytes());
            hold(&state.dir())
        } else {
            hold(&state.root)
        };
        let facts = Facts {
            lock_wait: Duration::from_secs(2),
            ..state.facts()
        };
        let start = Instant::now();
        let result =
            record_failure_until(&facts, &key("r1"), &pins(), launch_failure(), start + cap);
        let elapsed = start.elapsed();
        drop(held);
        assert!(
            matches!(result, Err(Error::Deadline)),
            "{child_lock}: {result:?}"
        );
        assert!(
            elapsed >= cap && elapsed < cap + margin,
            "{child_lock}: {elapsed:?}"
        );
        if child_lock {
            assert_eq!(fs::read(state.file()).unwrap(), EMPTY.as_bytes());
            assert_eq!(fs::read_dir(state.dir()).unwrap().count(), 1);
        } else {
            assert!(!state.dir().exists());
        }
    }

    // A shorter relative wait still ends the attempt as Busy.
    let state = State::new();
    state.install(EMPTY.as_bytes());
    let held = hold(&state.dir());
    let facts = Facts {
        lock_wait: Duration::from_millis(25),
        ..state.facts()
    };
    let start = Instant::now();
    let result = record_failure_until(
        &facts,
        &key("r1"),
        &pins(),
        launch_failure(),
        start + Duration::from_secs(2),
    );
    let elapsed = start.elapsed();
    drop(held);
    assert!(matches!(result, Err(Error::Busy)), "{result:?}");
    assert!(
        elapsed >= facts.lock_wait && elapsed < Duration::from_millis(350),
        "{elapsed:?}"
    );
    assert_eq!(fs::read(state.file()).unwrap(), EMPTY.as_bytes());
}
