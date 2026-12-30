//! Recheck of open launcher failures after a repair, run by hand as
//! `guard-launcher --mir-reprobe`: which rows a recheck covers, one
//! supervised worker launch, and the launcher evidence recorded for each row.
//! The command prints three fixed lines and no error carries an identifier.

use crate::guard_launcher::{DEFAULT_BUDGET, launch_once, worker_command};
use crate::guard_record_facts::{self, Resolved};
use crate::guard_supply_state::{
    self as state, Digest, Error, Facts, FailureClass, LauncherFailure, MarkerVersion, Outcome,
    Pins, Probe, Reprobe, ScopeKey, Snapshot,
};
use std::{
    ffi::OsString,
    io::{self, Write},
    path::Path,
    process::{Child, Command, ExitCode},
    time::{Duration, SystemTime},
};

/// The only argument that starts the recheck.
pub const ARGUMENT: &str = "--mir-reprobe";
const LOCK_WAIT: Duration = Duration::from_secs(2);
const PASSED: &str = "none; the next session starts without the notice";
const NOTHING: &str = "none";
const CLEAR: &str = "move the record folder pre-tool-guard away; the guard makes a new one";
const REPAIR: &str = "repair the guard launcher and rerun this recheck";
const RETRY: &str = "rerun this recheck";

/// An open launcher-class row of the caller's own scope, as `select` read it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Selected {
    class: FailureClass,
    revision: u64,
}

impl Selected {
    pub fn class(&self) -> FailureClass {
        self.class
    }

    /// The row's failure revision; the recorded probe carries it unchanged.
    pub fn revision(&self) -> u64 {
        self.revision
    }
}

/// Why a recheck has nothing to cover.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Idle {
    /// No open launcher-class row for this account and CLI.
    NoOpenFailure,
    /// This account and CLI have open launcher-class rows only in scopes
    /// with another release or other pins, which this recheck cannot pair.
    OtherReleaseOpen,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Selection {
    Rows(Vec<Selected>),
    Nothing(Idle),
}

/// Why a recheck stopped. Rows recorded before the stop stay recorded.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Refusal {
    /// The record exists but could not be read safely; nothing was written.
    Unreadable,
    Busy,
    /// The row or scope moved after it was selected.
    Changed,
    NotRecorded,
}

/// The result of one recheck launch.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Recheck {
    pub outcome: Outcome,
    /// The worker's handshake marker was seen.
    pub handshake: bool,
}

fn launcher_class(class: FailureClass) -> bool {
    matches!(
        class,
        FailureClass::FailedLaunch | FailureClass::MissingCapability | FailureClass::Timeout
    )
}

/// Read the record without the lock and select the open launcher-class rows
/// of the one scope whose account, key and pins equal the given values. An
/// absent record, record directory or state root selects nothing and creates
/// nothing.
pub fn select(facts: &Facts<'_>, key: &ScopeKey, pins: &Pins) -> Result<Selection, Refusal> {
    let snapshot = match state::read(facts) {
        Ok(snapshot) => snapshot,
        Err(Error::Io(error)) if error.kind() == io::ErrorKind::NotFound => Snapshot::default(),
        Err(_) => return Err(Refusal::Unreadable),
    };
    let mut rows = Vec::new();
    let mut other = false;
    // The record holds only this host's scopes: storage names the file after
    // the host and refuses a scope of another host as corrupt.
    for scope in snapshot
        .scopes
        .iter()
        .filter(|scope| scope.account_id == facts.account_id && scope.key.cli == key.cli)
    {
        let own = &scope.key == key && &scope.pins == pins;
        for row in scope
            .rows
            .iter()
            .filter(|row| row.open && launcher_class(row.class))
        {
            if own {
                rows.push(Selected {
                    class: row.class,
                    revision: row.revision,
                });
            } else {
                other = true;
            }
        }
    }
    Ok(match (rows.is_empty(), other) {
        (false, _) => Selection::Rows(rows),
        (true, true) => Selection::Nothing(Idle::OtherReleaseOpen),
        (true, false) => Selection::Nothing(Idle::NoOpenFailure),
    })
}

/// Record one launcher reprobe per selected row, in order, with one time
/// taken for the whole call. The first refused write stops the call.
pub fn record(
    facts: &Facts<'_>,
    key: &ScopeKey,
    pins: &Pins,
    rows: &[Selected],
    recheck: Recheck,
) -> Result<(), Refusal> {
    let utc_ms = SystemTime::UNIX_EPOCH.elapsed().map_or(0, |elapsed| {
        u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
    });
    let zeros = Digest::new(&"0".repeat(64)).map_err(|_| Refusal::NotRecorded)?;
    for row in rows {
        let mut probe = Probe {
            host_id: facts.host_id.clone(),
            account_id: facts.account_id.clone(),
            key: key.clone(),
            pins: pins.clone(),
            class: row.class,
            observation_revision: row.revision,
            outcome: recheck.outcome,
            utc_ms,
            receipt_digest: zeros.clone(),
            observed_package: None,
            observed_native: None,
            observed_registration: None,
            observed_marker_version: recheck.handshake.then_some(MarkerVersion::V1),
        };
        probe.receipt_digest = receipt_digest(&probe).ok_or(Refusal::NotRecorded)?;
        state::record_reprobe(facts, key, pins, Reprobe::Launcher(probe)).map_err(|error| {
            match error {
                Error::Busy => Refusal::Busy,
                Error::Conflict | Error::StaleReceipt | Error::Replay | Error::PinMismatch => {
                    Refusal::Changed
                }
                _ => Refusal::NotRecorded,
            }
        })?;
    }
    Ok(())
}

/// Whether the arguments after the program name are exactly `ARGUMENT`.
pub fn requested(args: impl IntoIterator<Item = OsString>) -> bool {
    args.into_iter().skip(1).eq([OsString::from(ARGUMENT)])
}

/// Recheck with the launcher's own facts and its sibling `project-hooks`.
/// Prints on stdout only.
pub fn run() -> ExitCode {
    let resolved = guard_record_facts::resolve(guard_record_facts::MAX_UUID_WAIT);
    // The sibling is looked up only at launch; a failed lookup is a failed launch.
    let launch = || {
        let own_exe = std::env::current_exe()?.canonicalize()?;
        probe_command(&own_exe.with_file_name("project-hooks")).spawn()
    };
    let mut stdout = io::stdout().lock();
    ExitCode::from(run_with(
        resolved.as_ref(),
        DEFAULT_BUDGET,
        LOCK_WAIT,
        launch,
        &mut stdout,
    ))
}

/// Recheck once and print `outcome:`, `cause:` and `remedy:` lines from a
/// fixed vocabulary. Exit codes: 0 pass recorded, 1 fail recorded, 2 nothing
/// to recheck, 3 facts unresolved, 4 record unreadable or not recorded.
pub fn run_with(
    resolved: Option<&Resolved>,
    budget: Duration,
    lock_wait: Duration,
    launch: impl FnOnce() -> io::Result<Child>,
    out: &mut dyn Write,
) -> u8 {
    let (code, cause) = recheck(resolved, budget, lock_wait, launch);
    let (outcome, remedy) = match (code, cause) {
        (0, _) => ("passed", PASSED),
        (1, _) => ("failed", REPAIR),
        (2, _) => ("nothing_to_recheck", NOTHING),
        (3, _) => ("unresolved", RETRY),
        (_, "busy" | "changed") => ("unrecorded", RETRY),
        _ => ("unrecorded", CLEAR),
    };
    let _ = write!(
        out,
        "outcome: {outcome}\ncause: {cause}\nremedy: {remedy}\n"
    );
    code
}

// Nothing is read before the facts, and nothing is launched or written
// before a successful selection.
fn recheck(
    resolved: Option<&Resolved>,
    budget: Duration,
    lock_wait: Duration,
    launch: impl FnOnce() -> io::Result<Child>,
) -> (u8, &'static str) {
    let Some(resolved) = resolved else {
        return (3, "facts_unresolved");
    };
    let facts = Facts {
        state_root: &resolved.state_root,
        account_uid: resolved.account_uid,
        host_id: resolved.host_id.clone(),
        account_id: resolved.account_id.clone(),
        lock_wait,
    };
    let (key, pins) = (&resolved.key, &resolved.pins);
    let rows = match select(&facts, key, pins) {
        Ok(Selection::Rows(rows)) => rows,
        Ok(Selection::Nothing(Idle::NoOpenFailure)) => return (2, "no_open_failure"),
        Ok(Selection::Nothing(Idle::OtherReleaseOpen)) => return (2, "other_release_open"),
        Err(_) => return (4, "record_unreadable"),
    };
    let (code, cause, handshake) = match launch_once(b"{}", budget, launch) {
        Ok(verdict) if verdict.status == 0 => (0, "none", true),
        Ok(_) => (1, "unexpected_verdict", true),
        Err(failure) => (1, launcher_cause(failure.class), failure.handshake_seen),
    };
    let outcome = if code == 0 {
        Outcome::Pass
    } else {
        Outcome::Fail
    };
    match record(&facts, key, pins, &rows, Recheck { outcome, handshake }) {
        Ok(()) => (code, cause),
        Err(Refusal::Busy) => (4, "busy"),
        Err(Refusal::Changed) => (4, "changed"),
        Err(Refusal::Unreadable | Refusal::NotRecorded) => (4, "not_recorded"),
    }
}

fn launcher_cause(class: LauncherFailure) -> &'static str {
    match class {
        LauncherFailure::FailedLaunch => "failed_launch",
        LauncherFailure::MissingCapability => "missing_capability",
        LauncherFailure::Timeout => "timeout",
    }
}

/// The recheck's worker launch: from `/` and without `CLAUDE_PROJECT_DIR`,
/// so no project is admitted and the worker only answers the handshake.
pub fn probe_command(worker: &Path) -> Command {
    let mut command = worker_command(worker);
    command.current_dir("/").env_remove("CLAUDE_PROJECT_DIR");
    command
}

/// SHA-256 of the compact probe JSON with sorted keys, taken while the
/// probe's own digest member holds 64 zeros.
fn receipt_digest(probe: &Probe) -> Option<Digest> {
    let mut value = serde_json::to_value(probe).ok()?;
    value.sort_all_objects();
    let bytes = serde_json::to_vec(&value).ok()?;
    Digest::new(&crate::digest::sha256(&bytes)).ok()
}
