#![cfg(unix)]

use handoff_packet::guard_launcher::DEFAULT_BUDGET;
use handoff_packet::guard_record_facts::Resolved;
use handoff_packet::guard_reprobe::*;
use handoff_packet::guard_supply_state::*;
use handoff_packet::user_runtime_install::sha256_bytes;
use serde_json::json;
use std::{
    ffi::OsString,
    fs::{self, File},
    io,
    os::{
        fd::AsRawFd,
        unix::fs::{MetadataExt, PermissionsExt},
    },
    path::{Path, PathBuf},
    process::Child,
    time::{Duration, Instant},
};

#[path = "support/executable.rs"]
mod executable;

const START: u64 = 1_700_000_000_000;
const ZEROS: &str = "0000000000000000000000000000000000000000000000000000000000000000";
const RELEASE: &str = "release-7f3a";
const LOCK_WAIT: Duration = Duration::from_secs(2);
/// A sleeping worker's launch budget: the marker must appear within the
/// budget less its reserve.
const TIMEOUT_BUDGET: Duration = Duration::from_millis(1_000);
/// What a user can do, with nothing but Mir Yoke.
fn remedy_for(outcome: &str, cause: &str) -> &'static str {
    match (outcome, cause) {
        ("passed", _) => "none; the next session starts without the notice",
        ("nothing_to_recheck", _) => "none",
        ("failed", _) => "repair the guard launcher and rerun this recheck",
        ("unresolved", _) | ("unrecorded", "busy" | "changed") => "rerun this recheck",
        ("unrecorded", "record_unreadable" | "not_recorded") => {
            "move the record folder pre-tool-guard away; the guard makes a new one"
        }
        _ => panic!("{outcome} {cause}"),
    }
}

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
        Facts {
            state_root: &self.root,
            account_uid: fs::metadata(&self.root).unwrap().uid(),
            host_id: token("host-a"),
            account_id: token("account-a"),
            lock_wait: Duration::from_secs(2),
        }
    }
    fn dir(&self) -> PathBuf {
        self.root.join("pre-tool-guard")
    }
    fn file(&self) -> PathBuf {
        self.dir().join("host-a.json")
    }
    fn install(&self, bytes: &[u8]) {
        fs::write(self.file(), bytes).unwrap();
        chmod(&self.file(), 0o600);
    }
    fn resolved(&self) -> Resolved {
        let facts = self.facts();
        Resolved {
            state_root: self.root.clone(),
            account_uid: facts.account_uid,
            host_id: facts.host_id,
            account_id: facts.account_id,
            key: key(RELEASE),
            pins: pins(),
        }
    }
    /// A `#!/bin/sh` worker beside the state root; `mark` prints the handshake.
    fn worker(&self, body: &str, mode: u32) -> PathBuf {
        let path = self.root.with_file_name("project-hooks");
        let script = format!(
            "#!/bin/sh\nmark() {{ printf '%s\\n' '{}'; }}\n{body}\n",
            marker()
        );
        executable::write(&path, script).unwrap();
        chmod(&path, mode);
        path
    }
    /// The launch outcome and marker of each row's latest reprobe, in row order.
    fn latest(&self) -> Vec<Option<(Outcome, Option<MarkerVersion>)>> {
        let snapshot = read(&self.facts()).unwrap();
        scope(&snapshot, "account-a", &key(RELEASE))
            .rows
            .iter()
            .map(|row| {
                row.latest_reprobe.as_ref().map(|receipt| {
                    assert_eq!(receipt.source, Source::Launcher);
                    assert_eq!(receipt.probe.observation_revision, row.revision);
                    (receipt.probe.outcome, receipt.probe.observed_marker_version)
                })
            })
            .collect()
    }
}

fn marker() -> String {
    let protocol: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/guard-worker/cases.json")).unwrap();
    protocol["handshake"]
        .as_str()
        .unwrap()
        .trim_end_matches('\n')
        .to_owned()
}

/// Run the command on injected inputs; returns its exit code and output.
fn recheck_once(
    resolved: Option<&Resolved>,
    budget: Duration,
    lock_wait: Duration,
    launch: impl FnOnce() -> io::Result<Child>,
) -> (u8, String) {
    let mut out = Vec::new();
    let code = run_with(resolved, budget, lock_wait, launch, &mut out);
    (code, String::from_utf8(out).unwrap())
}

fn launched(state: &State, worker: &Path, budget: Duration) -> (u8, String) {
    recheck_once(Some(&state.resolved()), budget, LOCK_WAIT, || {
        probe_command(worker).spawn()
    })
}

fn refuse() -> io::Result<Child> {
    panic!("the recheck launched a worker")
}

/// The `outcome:` and `cause:` words of exactly three lines whose remedy is
/// the sentence for them.
fn said(out: &str) -> (&str, &str) {
    let lines: Vec<&str> = out.split_terminator('\n').collect();
    let [outcome, cause, remedy] = lines.as_slice() else {
        panic!("{out:?}")
    };
    assert!(out.ends_with('\n'), "{out:?}");
    let remedy = remedy.strip_prefix("remedy: ").unwrap();
    let outcome = outcome.strip_prefix("outcome: ").unwrap();
    let cause = cause.strip_prefix("cause: ").unwrap();
    assert_eq!(remedy, remedy_for(outcome, cause), "{out:?}");
    (outcome, cause)
}

fn token(value: &str) -> Token {
    Token::new(value).unwrap()
}
fn key_for(cli: Cli, release: &str) -> ScopeKey {
    ScopeKey {
        cli,
        entry_class: EntryClass::CleanSettings,
        release_id: token(release),
    }
}
fn key(release: &str) -> ScopeKey {
    key_for(Cli::Codex, release)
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
fn other_pins() -> Pins {
    Pins {
        cli_version: token("1.2.4"),
        ..pins()
    }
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
fn seed(facts: &Facts<'_>, key: &ScopeKey, failure: FailureSource) -> u64 {
    record_failure(facts, key, &pins(), observation(failure, START)).unwrap()
}
fn launcher(failure: LauncherFailure) -> FailureSource {
    FailureSource::Launcher(failure)
}
fn rows(selection: Selection) -> Vec<Selected> {
    match selection {
        Selection::Rows(rows) => rows,
        Selection::Nothing(idle) => panic!("nothing selected: {idle:?}"),
    }
}
fn scope<'a>(snapshot: &'a Snapshot, account: &str, key: &ScopeKey) -> &'a Scope {
    snapshot
        .scopes
        .iter()
        .find(|scope| scope.account_id.as_str() == account && &scope.key == key)
        .unwrap()
}
fn chmod(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}
/// Waits for the lock: a child that another test starts holds it until its program runs.
fn hold(path: &Path) -> File {
    let lock = File::open(path).unwrap();
    // SAFETY: lock owns a live descriptor; closing it releases the lock.
    assert_eq!(unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) }, 0);
    lock
}
const PASS: Recheck = Recheck {
    outcome: Outcome::Pass,
    handshake: true,
};

#[test]
fn recheck_pass_records_each_open_launcher_row() {
    let state = State::new();
    let (facts, key, pins) = (state.facts(), key("r1"), pins());
    assert_eq!(
        seed(&facts, &key, launcher(LauncherFailure::FailedLaunch)),
        1
    );
    assert_eq!(seed(&facts, &key, launcher(LauncherFailure::Timeout)), 2);
    let selected = rows(select(&facts, &key, &pins).unwrap());
    assert_eq!(
        selected
            .iter()
            .map(|row| (row.class(), row.revision()))
            .collect::<Vec<_>>(),
        [(FailureClass::FailedLaunch, 1), (FailureClass::Timeout, 2)]
    );
    record(&facts, &key, &pins, &selected, PASS).unwrap();

    let snapshot = read(&facts).unwrap();
    let scope = scope(&snapshot, "account-a", &key);
    assert_eq!(scope.revision, 4);
    assert_eq!(scope.rows.len(), 2);
    let mut times = Vec::new();
    for row in &scope.rows {
        assert!(row.open);
        assert!(row.closure.is_none());
        let receipt = row.latest_reprobe.as_ref().unwrap();
        assert_eq!(receipt.source, Source::Launcher);
        let probe = &receipt.probe;
        assert_eq!(probe.class, row.class);
        // Each row keeps its own failure revision, not the scope revision.
        assert_eq!(probe.observation_revision, row.revision);
        assert_eq!(probe.outcome, Outcome::Pass);
        assert_eq!(probe.observed_marker_version, Some(MarkerVersion::V1));
        assert_eq!(probe.observed_package, None);
        assert_eq!(probe.observed_native, None);
        assert_eq!(probe.observed_registration, None);
        assert_eq!(probe.host_id, facts.host_id);
        assert_eq!(probe.account_id, facts.account_id);
        assert_eq!(probe.key, key);
        assert_eq!(probe.pins, pins);
        times.push(probe.utc_ms);
    }
    assert_eq!(
        scope
            .rows
            .iter()
            .map(|row| row
                .latest_reprobe
                .as_ref()
                .unwrap()
                .probe
                .observation_revision)
            .collect::<Vec<_>>(),
        [1, 2]
    );
    assert!(times[0] > START && times[0] == times[1], "{times:?}");
}

#[test]
fn recheck_fail_records_fail() {
    let state = State::new();
    let (facts, key, pins) = (state.facts(), key("r1"), pins());
    seed(&facts, &key, launcher(LauncherFailure::MissingCapability));
    let selected = rows(select(&facts, &key, &pins).unwrap());
    assert_eq!(selected.len(), 1);
    record(
        &facts,
        &key,
        &pins,
        &selected,
        Recheck {
            outcome: Outcome::Fail,
            handshake: false,
        },
    )
    .unwrap();

    let snapshot = read(&facts).unwrap();
    let row = &scope(&snapshot, "account-a", &key).rows[0];
    assert!(row.open);
    let receipt = row.latest_reprobe.as_ref().unwrap();
    assert_eq!(receipt.source, Source::Launcher);
    assert_eq!(receipt.probe.class, FailureClass::MissingCapability);
    assert_eq!(receipt.probe.outcome, Outcome::Fail);
    assert_eq!(receipt.probe.observation_revision, row.revision);
    assert_eq!(receipt.probe.observed_marker_version, None);
}

#[test]
fn recheck_skips_host_check_classes() {
    let state = State::new();
    let (facts, key, pins) = (state.facts(), key("r1"), pins());
    seed(
        &facts,
        &key,
        FailureSource::HostCheck(FailureReason::HookSkipped),
    );
    seed(
        &facts,
        &key,
        FailureSource::HostCheck(FailureReason::PluginAbsent),
    );
    assert_eq!(
        select(&facts, &key, &pins).unwrap(),
        Selection::Nothing(Idle::NoOpenFailure)
    );

    seed(&facts, &key, launcher(LauncherFailure::Timeout));
    let selected = rows(select(&facts, &key, &pins).unwrap());
    assert_eq!(
        selected.iter().map(Selected::class).collect::<Vec<_>>(),
        [FailureClass::Timeout]
    );
    record(&facts, &key, &pins, &selected, PASS).unwrap();

    let snapshot = read(&facts).unwrap();
    for row in &scope(&snapshot, "account-a", &key).rows {
        assert!(row.open);
        assert_eq!(
            row.latest_reprobe.is_some(),
            row.class == FailureClass::Timeout,
            "{:?}",
            row.class
        );
    }
}

#[test]
fn recheck_ignores_other_scopes() {
    let state = State::new();
    let (facts, pins) = (state.facts(), pins());
    let other_account = Facts {
        account_id: token("account-b"),
        ..state.facts()
    };
    let failed = launcher(LauncherFailure::FailedLaunch);
    seed(&facts, &key("r1"), failed);
    seed(&facts, &key("r2"), failed);
    seed(&other_account, &key("r2"), failed);
    seed(&facts, &key_for(Cli::Claude, "r2"), failed);
    let before = read(&facts).unwrap();

    let selected = rows(select(&facts, &key("r2"), &pins).unwrap());
    assert_eq!(selected.len(), 1);
    record(&facts, &key("r2"), &pins, &selected, PASS).unwrap();
    let after = read(&facts).unwrap();
    assert!(
        scope(&after, "account-a", &key("r2")).rows[0]
            .latest_reprobe
            .is_some()
    );
    for (account, other) in [
        ("account-a", key("r1")),
        ("account-b", key("r2")),
        ("account-a", key_for(Cli::Claude, "r2")),
    ] {
        assert_eq!(
            scope(&after, account, &other),
            scope(&before, account, &other),
            "{account} {other:?}"
        );
    }

    // Open rows of the same account and CLI under another release, or under
    // other pins, are named but never selected or written.
    let bytes = fs::read(state.file()).unwrap();
    assert_eq!(
        select(&facts, &key("r3"), &pins).unwrap(),
        Selection::Nothing(Idle::OtherReleaseOpen)
    );
    assert_eq!(
        select(&facts, &key("r1"), &other_pins()).unwrap(),
        Selection::Nothing(Idle::OtherReleaseOpen)
    );
    // Another account's or another CLI's open rows do not count.
    let fresh = State::new();
    seed(&fresh.facts(), &key_for(Cli::Claude, "r1"), failed);
    seed(
        &Facts {
            account_id: token("account-b"),
            ..fresh.facts()
        },
        &key("r1"),
        failed,
    );
    assert_eq!(
        select(&fresh.facts(), &key("r3"), &pins).unwrap(),
        Selection::Nothing(Idle::NoOpenFailure)
    );
    assert_eq!(fs::read(state.file()).unwrap(), bytes);
}

#[test]
fn recheck_absent_record_creates_nothing() {
    let state = State::new();
    let (facts, key, pins) = (state.facts(), key("r1"), pins());
    assert_eq!(
        select(&facts, &key, &pins).unwrap(),
        Selection::Nothing(Idle::NoOpenFailure)
    );
    record(&facts, &key, &pins, &[], PASS).unwrap();
    assert_eq!(fs::read_dir(&state.root).unwrap().count(), 0);

    let missing = state.root.join("absent");
    let absent_root = Facts {
        state_root: &missing,
        ..state.facts()
    };
    assert_eq!(
        select(&absent_root, &key, &pins).unwrap(),
        Selection::Nothing(Idle::NoOpenFailure)
    );
    assert!(!missing.exists());

    fs::create_dir(state.dir()).unwrap();
    chmod(&state.dir(), 0o700);
    assert_eq!(
        select(&facts, &key, &pins).unwrap(),
        Selection::Nothing(Idle::NoOpenFailure)
    );
    assert_eq!(fs::read_dir(state.dir()).unwrap().count(), 0);
}

#[test]
fn recheck_corrupt_record_unchanged() {
    let state = State::new();
    let (facts, key, pins) = (state.facts(), key("r1"), pins());
    seed(&facts, &key, launcher(LauncherFailure::FailedLaunch));
    let selected = rows(select(&facts, &key, &pins).unwrap());
    let good = fs::read(state.file()).unwrap();

    let schema = String::from_utf8(good.clone())
        .unwrap()
        .replace("mir.pre-tool-guard@1", "mir.pre-tool-guard@9");
    for corrupt in [b"{".to_vec(), schema.into_bytes()] {
        state.install(&corrupt);
        assert_eq!(select(&facts, &key, &pins), Err(Refusal::Unreadable));
        assert_eq!(
            record(&facts, &key, &pins, &selected, PASS),
            Err(Refusal::NotRecorded)
        );
        assert_eq!(fs::read(state.file()).unwrap(), corrupt);
    }

    state.install(&good);
    chmod(&state.dir(), 0o750);
    assert_eq!(select(&facts, &key, &pins), Err(Refusal::Unreadable));
    chmod(&state.dir(), 0o700);
    assert_eq!(fs::read(state.file()).unwrap(), good);
}

#[test]
fn recheck_busy_lock() {
    let state = State::new();
    let (key, pins) = (key("r1"), pins());
    let facts = Facts {
        lock_wait: Duration::from_millis(100),
        ..state.facts()
    };
    seed(&facts, &key, launcher(LauncherFailure::Timeout));
    let before = fs::read(state.file()).unwrap();
    let held = hold(&state.dir());
    // Selection reads without the lock.
    let selected = rows(select(&facts, &key, &pins).unwrap());
    let result = record(&facts, &key, &pins, &selected, PASS);
    drop(held);
    assert_eq!(result, Err(Refusal::Busy));
    assert_eq!(fs::read(state.file()).unwrap(), before);

    record(&facts, &key, &pins, &selected, PASS).unwrap();
    assert!(
        read(&facts).unwrap().scopes[0].rows[0]
            .latest_reprobe
            .is_some()
    );
}

#[test]
fn recheck_digest_distinct_per_row() {
    let state = State::new();
    let (facts, key, pins) = (state.facts(), key("r1"), pins());
    for failure in [
        LauncherFailure::FailedLaunch,
        LauncherFailure::MissingCapability,
        LauncherFailure::Timeout,
    ] {
        seed(&facts, &key, launcher(failure));
    }
    let selected = rows(select(&facts, &key, &pins).unwrap());
    assert_eq!(selected.len(), 3);
    record(&facts, &key, &pins, &selected, PASS).unwrap();

    let snapshot = read(&facts).unwrap();
    let mut digests: Vec<String> = scope(&snapshot, "account-a", &key)
        .rows
        .iter()
        .map(|row| {
            let probe = &row.latest_reprobe.as_ref().unwrap().probe;
            probe.receipt_digest.as_str().to_owned()
        })
        .collect();
    assert!(digests.iter().all(|digest| digest != ZEROS), "{digests:?}");
    digests.sort();
    digests.dedup();
    assert_eq!(digests.len(), 3);

    // Canonical form: SHA-256 of the stored probe as compact JSON with sorted
    // keys, recomputed from the record's bytes with the digest member zeroed.
    let stored: serde_json::Value =
        serde_json::from_slice(&fs::read(state.file()).unwrap()).unwrap();
    let stored_rows = stored["scopes"][0]["rows"].as_array().unwrap();
    assert_eq!(stored_rows.len(), 3);
    for row in stored_rows {
        let mut probe = row["latest_reprobe"]["probe"].clone();
        let digest = probe["receipt_digest"].as_str().unwrap().to_owned();
        probe["receipt_digest"] = json!(ZEROS);
        probe.sort_all_objects();
        assert_eq!(
            sha256_bytes(&serde_json::to_vec(&probe).unwrap()),
            digest,
            "{probe}"
        );
    }
}

#[test]
fn reprobe_passes_with_handshaking_worker() {
    let state = State::new();
    let facts = state.facts();
    seed(
        &facts,
        &key(RELEASE),
        launcher(LauncherFailure::FailedLaunch),
    );
    seed(&facts, &key(RELEASE), launcher(LauncherFailure::Timeout));
    let worker = state.worker("mark; exit 0", 0o700);
    let (code, out) = launched(&state, &worker, DEFAULT_BUDGET);
    assert_eq!((code, said(&out)), (0, ("passed", "none")), "{out}");
    let pass = Some((Outcome::Pass, Some(MarkerVersion::V1)));
    assert_eq!(state.latest(), [pass, pass]);

    // A handshaking worker that answers status 2 is not a pass.
    let state = State::new();
    seed(
        &state.facts(),
        &key(RELEASE),
        launcher(LauncherFailure::FailedLaunch),
    );
    let worker = state.worker("mark; exit 2", 0o700);
    let (code, out) = launched(&state, &worker, DEFAULT_BUDGET);
    assert_eq!(
        (code, said(&out)),
        (1, ("failed", "unexpected_verdict")),
        "{out}"
    );
    assert_eq!(
        state.latest(),
        [Some((Outcome::Fail, Some(MarkerVersion::V1)))]
    );
}

#[test]
fn reprobe_missing_marker_is_missing_capability() {
    for body in ["exit 0", "printf 'other\\n'; exit 0"] {
        let state = State::new();
        seed(
            &state.facts(),
            &key(RELEASE),
            launcher(LauncherFailure::MissingCapability),
        );
        let worker = state.worker(body, 0o700);
        let (code, out) = launched(&state, &worker, DEFAULT_BUDGET);
        assert_eq!(
            (code, said(&out)),
            (1, ("failed", "missing_capability")),
            "{body}: {out}"
        );
        assert_eq!(state.latest(), [Some((Outcome::Fail, None))], "{body}");
    }
}

#[test]
fn reprobe_timeout_within_budget() {
    let state = State::new();
    seed(
        &state.facts(),
        &key(RELEASE),
        launcher(LauncherFailure::Timeout),
    );
    let worker = state.worker("mark; exec /bin/sleep 5", 0o700);
    let began = Instant::now();
    // 1 s less its 250 ms reserve leaves 750 ms to see the marker.
    let (code, out) = launched(&state, &worker, TIMEOUT_BUDGET);
    // The budget bounds the launch; the record write after it is not budgeted.
    assert!(began.elapsed() < Duration::from_millis(2_500), "{out}");
    assert_eq!((code, said(&out)), (1, ("failed", "timeout")), "{out}");
    assert_eq!(
        state.latest(),
        [Some((Outcome::Fail, Some(MarkerVersion::V1)))]
    );
}

#[test]
fn reprobe_non_executable_is_failed_launch() {
    let state = State::new();
    seed(
        &state.facts(),
        &key(RELEASE),
        launcher(LauncherFailure::FailedLaunch),
    );
    let worker = state.worker("mark; exit 0", 0o600);
    let (code, out) = launched(&state, &worker, DEFAULT_BUDGET);
    assert_eq!(
        (code, said(&out)),
        (1, ("failed", "failed_launch")),
        "{out}"
    );
    assert_eq!(state.latest(), [Some((Outcome::Fail, None))]);
}

#[test]
fn reprobe_no_open_row_launches_nothing() {
    let state = State::new();
    let resolved = state.resolved();
    let (code, out) = recheck_once(Some(&resolved), DEFAULT_BUDGET, LOCK_WAIT, refuse);
    assert_eq!(
        (code, said(&out)),
        (2, ("nothing_to_recheck", "no_open_failure"))
    );
    assert_eq!(fs::read_dir(&state.root).unwrap().count(), 0);

    // Only host-check classes open: nothing to recheck, nothing written.
    seed(
        &state.facts(),
        &key(RELEASE),
        FailureSource::HostCheck(FailureReason::HookSkipped),
    );
    let bytes = fs::read(state.file()).unwrap();
    let (code, out) = recheck_once(Some(&resolved), DEFAULT_BUDGET, LOCK_WAIT, refuse);
    assert_eq!(
        (code, said(&out)),
        (2, ("nothing_to_recheck", "no_open_failure"))
    );
    assert_eq!(fs::read(state.file()).unwrap(), bytes);

    // A launcher failure open under another release only.
    seed(
        &state.facts(),
        &key("release-other"),
        launcher(LauncherFailure::FailedLaunch),
    );
    let bytes = fs::read(state.file()).unwrap();
    let (code, out) = recheck_once(Some(&resolved), DEFAULT_BUDGET, LOCK_WAIT, refuse);
    assert_eq!(
        (code, said(&out)),
        (2, ("nothing_to_recheck", "other_release_open"))
    );
    assert_eq!(fs::read(state.file()).unwrap(), bytes);

    // A refused read launches nothing and writes nothing.
    seed(
        &state.facts(),
        &key(RELEASE),
        launcher(LauncherFailure::FailedLaunch),
    );
    state.install(b"{");
    let (code, out) = recheck_once(Some(&resolved), DEFAULT_BUDGET, LOCK_WAIT, refuse);
    assert_eq!((code, said(&out)), (4, ("unrecorded", "record_unreadable")));
    assert_eq!(fs::read(state.file()).unwrap(), b"{");
}

#[test]
fn reprobe_unresolved_touches_nothing() {
    let state = State::new();
    let (code, out) = recheck_once(None, DEFAULT_BUDGET, LOCK_WAIT, refuse);
    assert_eq!(
        (code, out.as_str()),
        (
            3,
            "outcome: unresolved\ncause: facts_unresolved\nremedy: rerun this recheck\n"
        )
    );
    assert_eq!(fs::read_dir(&state.root).unwrap().count(), 0);
}

#[test]
fn reprobe_conflict_when_row_moved() {
    let state = State::new();
    let facts = state.facts();
    let failed = launcher(LauncherFailure::FailedLaunch);
    assert_eq!(seed(&facts, &key(RELEASE), failed), 1);
    let worker = state.worker("mark; exit 0", 0o700);
    let (code, out) = recheck_once(Some(&state.resolved()), DEFAULT_BUDGET, LOCK_WAIT, || {
        // The same row fails again between the selection and the record.
        record_failure(
            &facts,
            &key(RELEASE),
            &pins(),
            observation(failed, START + 1),
        )
        .unwrap();
        probe_command(&worker).spawn()
    });
    assert_eq!((code, said(&out)), (4, ("unrecorded", "changed")), "{out}");
    let snapshot = read(&facts).unwrap();
    let [row] = scope(&snapshot, "account-a", &key(RELEASE)).rows.as_slice() else {
        panic!("{snapshot:?}")
    };
    assert!(row.open);
    assert_eq!((row.revision, row.count), (2, 2));
    assert!(row.latest_reprobe.is_none());
}

#[test]
fn reprobe_worker_runs_unadmitted() {
    let command = probe_command(Path::new("/absent/project-hooks"));
    assert_eq!(command.get_current_dir(), Some(Path::new("/")));
    assert!(
        command
            .get_envs()
            .any(|(name, value)| name == "CLAUDE_PROJECT_DIR" && value.is_none())
    );
    assert_eq!(
        command.get_args().collect::<Vec<_>>(),
        ["plugin", "pre-tool-use-worker-v1"]
    );

    let state = State::new();
    seed(
        &state.facts(),
        &key(RELEASE),
        launcher(LauncherFailure::FailedLaunch),
    );
    let pwd = state.root.with_file_name("pwd");
    let worker = state.worker(
        &format!("pwd -P > '{}'; mark; exit 0", pwd.display()),
        0o700,
    );
    let (code, out) = launched(&state, &worker, DEFAULT_BUDGET);
    assert_eq!((code, said(&out)), (0, ("passed", "none")), "{out}");
    assert_eq!(fs::read_to_string(&pwd).unwrap(), "/\n");
}

#[test]
fn reprobe_output_names_no_identifier() {
    let mut outputs = Vec::new();
    let mut forbidden = vec![
        "host-a".to_owned(),
        "account-a".to_owned(),
        RELEASE.to_owned(),
        "release-other".to_owned(),
        "fixture-target".to_owned(),
        "1".repeat(40),
        "2".repeat(64),
        "3".repeat(64),
        "4".repeat(64),
    ];
    let mut check = |state: &State, (code, out): (u8, String), want: (u8, &str, &str)| {
        assert_eq!((code, said(&out)), (want.0, (want.1, want.2)), "{out}");
        forbidden.push(state.root.parent().unwrap().display().to_string());
        if let Ok(snapshot) = read(&state.facts()) {
            for scope in &snapshot.scopes {
                for row in &scope.rows {
                    if let Some(receipt) = &row.latest_reprobe {
                        forbidden.push(receipt.probe.receipt_digest.as_str().to_owned());
                    }
                }
            }
        }
        outputs.push(out);
    };
    let failed = launcher(LauncherFailure::FailedLaunch);
    for (body, mode, want) in [
        ("mark; exit 0", 0o700, (0, "passed", "none")),
        ("mark; exit 2", 0o700, (1, "failed", "unexpected_verdict")),
        ("exit 0", 0o700, (1, "failed", "missing_capability")),
        ("mark; exit 0", 0o600, (1, "failed", "failed_launch")),
    ] {
        let state = State::new();
        seed(&state.facts(), &key(RELEASE), failed);
        let worker = state.worker(body, mode);
        check(&state, launched(&state, &worker, DEFAULT_BUDGET), want);
    }
    let state = State::new();
    seed(&state.facts(), &key(RELEASE), failed);
    let worker = state.worker("mark; exec /bin/sleep 5", 0o700);
    let result = launched(&state, &worker, TIMEOUT_BUDGET);
    check(&state, result, (1, "failed", "timeout"));

    let state = State::new();
    let result = recheck_once(Some(&state.resolved()), DEFAULT_BUDGET, LOCK_WAIT, refuse);
    check(&state, result, (2, "nothing_to_recheck", "no_open_failure"));
    seed(&state.facts(), &key("release-other"), failed);
    let result = recheck_once(Some(&state.resolved()), DEFAULT_BUDGET, LOCK_WAIT, refuse);
    check(
        &state,
        result,
        (2, "nothing_to_recheck", "other_release_open"),
    );
    let result = recheck_once(None, DEFAULT_BUDGET, LOCK_WAIT, refuse);
    check(&state, result, (3, "unresolved", "facts_unresolved"));

    // The lock is held through the whole command: the selection reads
    // without it, the record write answers busy and leaves the file as it was.
    let state = State::new();
    seed(&state.facts(), &key(RELEASE), failed);
    let bytes = fs::read(state.file()).unwrap();
    let worker = state.worker("mark; exit 0", 0o700);
    let held = hold(&state.dir());
    let result = recheck_once(
        Some(&state.resolved()),
        DEFAULT_BUDGET,
        Duration::from_millis(100),
        || probe_command(&worker).spawn(),
    );
    drop(held);
    check(&state, result, (4, "unrecorded", "busy"));
    assert_eq!(fs::read(state.file()).unwrap(), bytes);

    let state = State::new();
    seed(&state.facts(), &key(RELEASE), failed);
    let worker = state.worker("mark; exit 0", 0o700);
    let facts = state.facts();
    let result = recheck_once(Some(&state.resolved()), DEFAULT_BUDGET, LOCK_WAIT, || {
        record_failure(
            &facts,
            &key(RELEASE),
            &pins(),
            observation(failed, START + 1),
        )
        .unwrap();
        probe_command(&worker).spawn()
    });
    check(&state, result, (4, "unrecorded", "changed"));

    let state = State::new();
    seed(&state.facts(), &key(RELEASE), failed);
    state.install(b"{");
    let result = recheck_once(Some(&state.resolved()), DEFAULT_BUDGET, LOCK_WAIT, refuse);
    check(&state, result, (4, "unrecorded", "record_unreadable"));

    // The record turns unreadable between the selection and the write.
    let state = State::new();
    seed(&state.facts(), &key(RELEASE), failed);
    let worker = state.worker("mark; exit 0", 0o700);
    let result = recheck_once(Some(&state.resolved()), DEFAULT_BUDGET, LOCK_WAIT, || {
        state.install(b"{");
        probe_command(&worker).spawn()
    });
    check(&state, result, (4, "unrecorded", "not_recorded"));
    assert_eq!(fs::read(state.file()).unwrap(), b"{");

    assert_eq!(outputs.len(), 12);
    assert!(forbidden.len() > 9 + 12, "{forbidden:?}");
    for out in &outputs {
        assert!(!out.contains('/'), "{out}");
        for token in &forbidden {
            assert!(!out.contains(token.as_str()), "{token} in {out}");
        }
    }
}

#[test]
fn reprobe_argument_is_exact() {
    let args = |list: &[&str]| list.iter().map(OsString::from).collect::<Vec<_>>();
    assert_eq!(ARGUMENT, "--mir-reprobe");
    assert!(requested(args(&["guard-launcher", "--mir-reprobe"])));
    for list in [
        vec![],
        vec!["guard-launcher"],
        vec!["--mir-reprobe"],
        vec!["guard-launcher", "--mir-reprobe", "--mir-reprobe"],
        vec!["guard-launcher", "--mir-reprobe", "extra"],
        vec!["guard-launcher", "extra", "--mir-reprobe"],
        vec!["guard-launcher", "--mir-reprobex"],
        vec!["guard-launcher", "--mir-reprobe="],
        vec!["guard-launcher", "--mir-reprob"],
        vec!["guard-launcher", "--MIR-REPROBE"],
        vec!["guard-launcher", "--mir-record-failure"],
    ] {
        assert!(!requested(args(&list)), "{list:?}");
    }
}
