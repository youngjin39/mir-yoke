//! Bounded account snapshots of pre-tool guard supply failures.
//! The caller supplies all account facts. File operations return Unsupported
//! on non-Unix platforms.
//! Token and digest validation checks syntax only. An encoded path can pass.
//! Callers must construct these values from verified identity and evidence inputs.

use serde::{Deserialize, Deserializer, Serialize, de};
use std::{
    io,
    path::Path,
    time::{Duration, Instant},
};

#[cfg(unix)]
#[allow(unsafe_code)]
mod storage;

const SCHEMA: &str = "mir.pre-tool-guard@1";
#[cfg(unix)]
const MAX_SCOPES: usize = 32;

#[derive(Debug)]
pub enum Error {
    Unsupported,
    Unsafe,
    UnsafeStage(std::ffi::OsString),
    Corrupt,
    Oversize,
    Busy,
    /// The caller's cutoff passed before the rename; the old snapshot stays.
    Deadline,
    Full,
    Conflict,
    PinMismatch,
    Replay,
    StaleReceipt,
    Invalid,
    Io(io::Error),
    /// The rename succeeded, but directory synchronization failed or, as
    /// `TimedOut`, the cutoff passed first. Not retried and not rolled back.
    Durability(io::Error),
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

pub struct Facts<'a> {
    pub state_root: &'a Path,
    pub account_uid: u32,
    pub host_id: Token,
    pub account_id: Token,
    pub lock_wait: Duration,
}

macro_rules! validated_string {
    ($(#[$doc:meta])* $name:ident, $valid:expr) => {
        $(#[$doc])*
        #[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            pub fn new(value: &str) -> Result<Self, Error> {
                if ($valid)(value) {
                    Ok(Self(value.into()))
                } else {
                    Err(Error::Invalid)
                }
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                let value = String::deserialize(d)?;
                Self::new(&value).map_err(|_| de::Error::custom(concat!("invalid ", stringify!($name))))
            }
        }
    };
}

validated_string!(
    /// An ASCII identifier with no spaces or path separators.
    Token,
    |s: &str| !s.is_empty()
        && s.len() <= 96
        && s.as_bytes()[0].is_ascii_alphanumeric()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
);
validated_string!(
    /// Lowercase hexadecimal SHA-256.
    Digest,
    |s: &str| s.len() == 64 && is_hex(s)
);
validated_string!(
    /// A full lowercase Git object ID, in SHA-1 or SHA-256 form.
    CommitId,
    |s: &str| matches!(s.len(), 40 | 64) && is_hex(s)
);

fn is_hex(s: &str) -> bool {
    s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Cli {
    Claude,
    Codex,
}

impl Cli {
    pub fn name(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum EntryClass {
    CleanSettings,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MarkerVersion {
    V1,
}

#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ScopeKey {
    pub cli: Cli,
    pub entry_class: EntryClass,
    pub release_id: Token,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Pins {
    pub target: Token,
    pub cli_version: Token,
    pub release_commit: CommitId,
    pub expected_package: Digest,
    pub expected_native: Digest,
    pub registration: Digest,
    pub marker_version: MarkerVersion,
}

// Declaration order is the lexical order of the on-disk class names.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureClass {
    FailedLaunch,
    HookIneligible,
    MissingCapability,
    PluginUnavailable,
    Timeout,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureReason {
    FailedLaunch,
    HookSkipped,
    HookUntrusted,
    MissingCapability,
    PluginAbsent,
    PluginWrongDigest,
    Timeout,
}

#[cfg(unix)]
impl FailureReason {
    fn class(self) -> FailureClass {
        match self {
            Self::FailedLaunch => FailureClass::FailedLaunch,
            Self::HookSkipped | Self::HookUntrusted => FailureClass::HookIneligible,
            Self::MissingCapability => FailureClass::MissingCapability,
            Self::PluginAbsent | Self::PluginWrongDigest => FailureClass::PluginUnavailable,
            Self::Timeout => FailureClass::Timeout,
        }
    }

    fn allowed_from_launcher(self) -> bool {
        matches!(
            self,
            Self::FailedLaunch | Self::MissingCapability | Self::Timeout
        )
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LauncherFailure {
    FailedLaunch,
    MissingCapability,
    Timeout,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(
    tag = "source",
    content = "reason",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum FailureSource {
    Launcher(LauncherFailure),
    HostCheck(FailureReason),
    LiveCliWitness(FailureReason),
}

#[cfg(unix)]
impl FailureSource {
    fn split(self) -> (Source, FailureReason) {
        match self {
            Self::Launcher(failure) => (
                Source::Launcher,
                match failure {
                    LauncherFailure::FailedLaunch => FailureReason::FailedLaunch,
                    LauncherFailure::MissingCapability => FailureReason::MissingCapability,
                    LauncherFailure::Timeout => FailureReason::Timeout,
                },
            ),
            Self::HostCheck(reason) => (Source::HostCheck, reason),
            Self::LiveCliWitness(reason) => (Source::LiveCliWitness, reason),
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Launcher,
    HostCheck,
    LiveCliWitness,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProbeStage {
    Package,
    Registration,
    Launch,
    Handshake,
    Capability,
    WorkerExit,
    Deadline,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Observation {
    pub failure: FailureSource,
    /// Milliseconds since the Unix epoch (UTC).
    pub utc_ms: u64,
    pub timing_ms: u64,
    pub stage: Option<ProbeStage>,
    pub os_error: Option<i32>,
    pub observed_package: Option<Digest>,
    pub observed_native: Option<Digest>,
    pub observed_registration: Option<Digest>,
    pub observed_marker_version: Option<MarkerVersion>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Pass,
    Fail,
    Unknown,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Probe {
    pub host_id: Token,
    pub account_id: Token,
    pub key: ScopeKey,
    pub pins: Pins,
    pub class: FailureClass,
    pub observation_revision: u64,
    pub outcome: Outcome,
    pub utc_ms: u64,
    pub receipt_digest: Digest,
    pub observed_package: Option<Digest>,
    pub observed_native: Option<Digest>,
    pub observed_registration: Option<Digest>,
    pub observed_marker_version: Option<MarkerVersion>,
}

/// A receipt issued from verified host-check facts.
#[derive(Clone, Debug)]
pub struct HostCheck {
    receipt: Probe,
}

// The host verifier will issue this value within this module when wired in.
#[allow(dead_code)]
fn host_check_from_verified_facts(receipt: Probe) -> HostCheck {
    HostCheck { receipt }
}

/// Launcher and live CLI reprobes only record evidence.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(
    tag = "source",
    content = "probe",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum Reprobe {
    Launcher(Probe),
    LiveCliWitness(Probe),
}

#[cfg(unix)]
impl Reprobe {
    fn parts(self) -> (Source, Probe) {
        match self {
            Self::Launcher(probe) => (Source::Launcher, probe),
            Self::LiveCliWitness(probe) => (Source::LiveCliWitness, probe),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ReprobeReceipt {
    pub source: Source,
    pub probe: Probe,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Check {
    pub outcome: Outcome,
    pub utc_ms: u64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Row {
    pub class: FailureClass,
    pub reason: FailureReason,
    pub source: Source,
    pub first_utc_ms: u64,
    pub last_utc_ms: u64,
    pub count: u32,
    pub open: bool,
    pub timing_ms: u64,
    pub stage: Option<ProbeStage>,
    pub os_error: Option<i32>,
    pub observed_package: Option<Digest>,
    pub observed_native: Option<Digest>,
    pub observed_registration: Option<Digest>,
    pub observed_marker_version: Option<MarkerVersion>,
    /// Revision of the latest failure observation, independent of later reprobes.
    pub revision: u64,
    pub latest_reprobe: Option<ReprobeReceipt>,
    pub closure: Option<Probe>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Scope {
    pub host_id: Token,
    pub account_id: Token,
    pub key: ScopeKey,
    pub pins: Pins,
    pub latest_check: Option<Check>,
    pub created_utc_ms: u64,
    pub revision: u64,
    pub exported: bool,
    pub rows: Vec<Row>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    schema: String,
    // Keep old receipts stale if an evicted scope is ever recreated.
    evicted_revision: u64,
    /// Latches if capacity ever prevented a write.
    pub overflow: bool,
    pub scopes: Vec<Scope>,
}

impl Default for Snapshot {
    fn default() -> Self {
        Self {
            schema: SCHEMA.into(),
            evicted_revision: 0,
            overflow: false,
            scopes: Vec::new(),
        }
    }
}

#[cfg(unix)]
impl Probe {
    fn matches_scope(&self, scope: &Scope) -> bool {
        self.host_id == scope.host_id
            && self.account_id == scope.account_id
            && self.key == scope.key
            && self.pins == scope.pins
    }

    fn proves_closure(&self, row: &Row, pins: &Pins) -> bool {
        self.class == row.class
            && self.observation_revision == row.revision
            && self.outcome == Outcome::Pass
            && self.observed_package.as_ref() == Some(&pins.expected_package)
            && self.observed_native.as_ref() == Some(&pins.expected_native)
            && self.observed_registration.as_ref() == Some(&pins.registration)
            && self.observed_marker_version == Some(pins.marker_version)
    }

    fn order(&self) -> (u64, &Digest) {
        (self.utc_ms, &self.receipt_digest)
    }
}

#[cfg(unix)]
impl Scope {
    fn order(&self) -> (&Token, &ScopeKey) {
        (&self.account_id, &self.key)
    }

    fn advance(&mut self) -> Result<u64, Error> {
        self.revision = self.revision.checked_add(1).ok_or(Error::Full)?;
        Ok(self.revision)
    }

    fn closed(&self) -> bool {
        self.rows.iter().all(|row| !row.open)
    }

    fn check(&mut self, outcome: Outcome, utc_ms: u64) {
        if self
            .latest_check
            .as_ref()
            .is_none_or(|check| check.utc_ms <= utc_ms)
        {
            self.latest_check = Some(Check { outcome, utc_ms });
        }
    }

    fn observe(&mut self, pins: &Pins, observation: Observation) -> Result<u64, Error> {
        if &self.pins != pins {
            return Err(Error::PinMismatch);
        }
        let revision = self.advance()?;
        let (source, reason) = observation.failure.split();
        if source == Source::HostCheck {
            self.check(Outcome::Fail, observation.utc_ms);
        }
        self.exported = false;
        let class = reason.class();
        let fresh = Row {
            class,
            reason,
            source,
            first_utc_ms: observation.utc_ms,
            last_utc_ms: observation.utc_ms,
            count: 1,
            open: true,
            timing_ms: observation.timing_ms,
            stage: observation.stage,
            os_error: observation.os_error,
            observed_package: observation.observed_package,
            observed_native: observation.observed_native,
            observed_registration: observation.observed_registration,
            observed_marker_version: observation.observed_marker_version,
            revision,
            latest_reprobe: None,
            closure: None,
        };
        match self.rows.binary_search_by_key(&class, |row| row.class) {
            Ok(index) => {
                let row = &mut self.rows[index];
                if row.open {
                    row.count = row.count.saturating_add(1);
                    row.first_utc_ms = row.first_utc_ms.min(fresh.first_utc_ms);
                    row.revision = revision;
                    if row.last_utc_ms <= fresh.last_utc_ms {
                        row.last_utc_ms = fresh.last_utc_ms;
                        row.reason = fresh.reason;
                        row.source = fresh.source;
                        row.timing_ms = fresh.timing_ms;
                        row.stage = fresh.stage;
                        row.os_error = fresh.os_error;
                        row.observed_package = fresh.observed_package;
                        row.observed_native = fresh.observed_native;
                        row.observed_registration = fresh.observed_registration;
                        row.observed_marker_version = fresh.observed_marker_version;
                    }
                } else {
                    *row = fresh;
                }
            }
            Err(index) => self.rows.insert(index, fresh),
        }
        Ok(revision)
    }

    fn reprobe_index(&self, pins: &Pins, source: Source, probe: &Probe) -> Result<usize, Error> {
        if &self.pins != pins || &probe.pins != pins {
            return Err(Error::PinMismatch);
        }
        if !probe.matches_scope(self) {
            return Err(Error::Conflict);
        }
        let index = self
            .rows
            .binary_search_by_key(&probe.class, |row| row.class)
            .map_err(|_| Error::Conflict)?;
        let row = &self.rows[index];
        if probe.observation_revision != row.revision {
            return Err(Error::Conflict);
        }
        if row
            .latest_reprobe
            .as_ref()
            .is_some_and(|r| r.source == source && &r.probe == probe)
        {
            return Err(Error::Replay);
        }
        Ok(index)
    }
}

#[cfg(unix)]
impl Snapshot {
    fn scope_index(&self, facts: &Facts<'_>, key: &ScopeKey) -> Result<usize, usize> {
        self.scopes
            .binary_search_by(|scope| scope.order().cmp(&(&facts.account_id, key)))
    }

    fn scope_mut(&mut self, facts: &Facts<'_>, key: &ScopeKey) -> Result<&mut Scope, Error> {
        let index = self.scope_index(facts, key).map_err(|_| Error::Conflict)?;
        Ok(&mut self.scopes[index])
    }

    fn evict(&mut self, facts: &Facts<'_>, key: &ScopeKey) -> Result<(), Error> {
        let index = self
            .scopes
            .iter()
            .enumerate()
            .filter(|(_, scope)| scope.exported && scope.closed())
            .filter(|(_, scope)| scope.order() != (&facts.account_id, key))
            .min_by_key(|(_, scope)| scope.created_utc_ms)
            .map(|(index, _)| index)
            .ok_or(Error::Full)?;
        let removed = self.scopes.remove(index);
        self.evicted_revision = self.evicted_revision.max(removed.revision);
        Ok(())
    }

    fn validate(&mut self, host_id: &Token) -> Result<(), Error> {
        if self.schema != SCHEMA || self.scopes.len() > MAX_SCOPES {
            return Err(Error::Corrupt);
        }
        self.scopes
            .sort_unstable_by(|a, b| a.order().cmp(&b.order()));
        if self.scopes.windows(2).any(|w| w[0].order() == w[1].order()) {
            return Err(Error::Corrupt);
        }
        for scope in &mut self.scopes {
            if &scope.host_id != host_id
                || scope.rows.is_empty()
                || scope.rows.len() > 5
                || scope.exported && !scope.closed()
            {
                return Err(Error::Corrupt);
            }
            scope.rows.sort_unstable_by_key(|row| row.class);
            if scope.rows.windows(2).any(|w| w[0].class == w[1].class) {
                return Err(Error::Corrupt);
            }
            for row in &scope.rows {
                if row.reason.class() != row.class
                    || row.source == Source::Launcher && !row.reason.allowed_from_launcher()
                    || row.revision == 0
                    || row.revision > scope.revision
                    || row.count == 0
                    || row.first_utc_ms > row.last_utc_ms
                    || row.latest_reprobe.as_ref().is_some_and(|r| {
                        !row.open
                            || !r.probe.matches_scope(scope)
                            || r.probe.class != row.class
                            || r.probe.observation_revision == 0
                            || r.probe.observation_revision > row.revision
                            || r.source == Source::HostCheck
                                && r.probe.proves_closure(row, &scope.pins)
                    })
                    || match &row.closure {
                        None => !row.open,
                        Some(check) => {
                            row.open
                                || !check.matches_scope(scope)
                                || !check.proves_closure(row, &scope.pins)
                        }
                    }
                {
                    return Err(Error::Corrupt);
                }
            }
        }
        Ok(())
    }
}

/// Read the host snapshot. An absent file produces an empty snapshot.
pub fn read(facts: &Facts<'_>) -> Result<Snapshot, Error> {
    #[cfg(unix)]
    return storage::read(facts);
    #[cfg(not(unix))]
    {
        let _ = facts;
        Err(Error::Unsupported)
    }
}

/// Time a cutoff derived from a relative lock wait allows after that wait.
const RECORD_ALLOWANCE: Duration = Duration::from_secs(1);

/// Merge a failure and return the new scope revision. The cutoff is the
/// relative lock wait plus `RECORD_ALLOWANCE` from now, so the lock wait
/// still ends first and answers `Busy`.
pub fn record_failure(
    facts: &Facts<'_>,
    key: &ScopeKey,
    pins: &Pins,
    observation: Observation,
) -> Result<u64, Error> {
    match Instant::now().checked_add(facts.lock_wait.saturating_add(RECORD_ALLOWANCE)) {
        Some(cutoff) => record_failure_until(facts, key, pins, observation, cutoff),
        // An overflowing cutoff keeps the unbounded behaviour.
        None => record_failure_by(facts, key, pins, observation, None),
    }
}

/// Merge a failure unless `cutoff` passes first, which answers `Deadline`:
/// an expired cutoff opens nothing, and each lock waits at most the smaller
/// of `facts.lock_wait` and the time left. After the rename it answers
/// `Durability` (`TimedOut`) and keeps the new snapshot.
pub fn record_failure_until(
    facts: &Facts<'_>,
    key: &ScopeKey,
    pins: &Pins,
    observation: Observation,
    cutoff: Instant,
) -> Result<u64, Error> {
    record_failure_by(facts, key, pins, observation, Some(cutoff))
}

fn record_failure_by(
    facts: &Facts<'_>,
    key: &ScopeKey,
    pins: &Pins,
    observation: Observation,
    cutoff: Option<Instant>,
) -> Result<u64, Error> {
    #[cfg(unix)]
    return storage::update_until(facts, cutoff, |snapshot| {
        let (index, new) = match snapshot.scope_index(facts, key) {
            Ok(index) => (index, false),
            Err(index) => {
                snapshot.scopes.insert(
                    index,
                    Scope {
                        host_id: facts.host_id.clone(),
                        account_id: facts.account_id.clone(),
                        key: key.clone(),
                        pins: pins.clone(),
                        latest_check: None,
                        created_utc_ms: observation.utc_ms,
                        revision: snapshot.evicted_revision,
                        exported: false,
                        rows: Vec::new(),
                    },
                );
                (index, true)
            }
        };
        let revision = snapshot.scopes[index].observe(pins, observation)?;
        if new {
            while snapshot.scopes.len() > MAX_SCOPES
                || storage::check_capacity(snapshot).is_err_and(|e| matches!(e, Error::Full))
            {
                snapshot.evict(facts, key)?;
            }
        }
        Ok(revision)
    });
    #[cfg(not(unix))]
    {
        let _ = (facts, key, pins, observation, cutoff);
        Err(Error::Unsupported)
    }
}

/// Apply a host check to an existing row and return the new scope revision.
pub fn apply_reprobe(
    facts: &Facts<'_>,
    key: &ScopeKey,
    pins: &Pins,
    check: HostCheck,
) -> Result<u64, Error> {
    #[cfg(unix)]
    return storage::update(facts, |snapshot| {
        let scope = snapshot.scope_mut(facts, key)?;
        let probe = check.receipt;
        let index = scope.reprobe_index(pins, Source::HostCheck, &probe)?;
        let row = &mut scope.rows[index];
        if !row.open {
            return Err(if row.closure.as_ref() == Some(&probe) {
                Error::Replay
            } else {
                Error::Conflict
            });
        }
        let clears = probe.proves_closure(row, pins);
        let newer = row
            .latest_reprobe
            .as_ref()
            .is_none_or(|r| r.probe.order() < probe.order());
        if !clears && !newer {
            return Err(Error::StaleReceipt);
        }
        let (outcome, utc_ms) = (probe.outcome, probe.utc_ms);
        if clears {
            row.open = false;
            row.latest_reprobe = None;
            row.closure = Some(probe);
        } else {
            row.latest_reprobe = Some(ReprobeReceipt {
                source: Source::HostCheck,
                probe,
            });
        }
        scope.check(outcome, utc_ms);
        scope.advance()
    });
    #[cfg(not(unix))]
    {
        let _ = (facts, key, pins, check.receipt);
        Err(Error::Unsupported)
    }
}

/// Record launcher or live CLI evidence and return the new scope revision.
pub fn record_reprobe(
    facts: &Facts<'_>,
    key: &ScopeKey,
    pins: &Pins,
    reprobe: Reprobe,
) -> Result<u64, Error> {
    #[cfg(unix)]
    return storage::update(facts, |snapshot| {
        let scope = snapshot.scope_mut(facts, key)?;
        let (source, probe) = reprobe.parts();
        let index = scope.reprobe_index(pins, source, &probe)?;
        let row = &mut scope.rows[index];
        if !row.open {
            return Err(Error::Conflict);
        }
        if row
            .latest_reprobe
            .as_ref()
            .is_some_and(|r| r.probe.order() >= probe.order())
        {
            return Err(Error::StaleReceipt);
        }
        row.latest_reprobe = Some(ReprobeReceipt { source, probe });
        scope.advance()
    });
    #[cfg(not(unix))]
    {
        let _ = (facts, key, pins, reprobe);
        Err(Error::Unsupported)
    }
}

/// Mark a fully cleared scope exported if its revision still matches the receipt.
pub fn mark_exported(facts: &Facts<'_>, key: &ScopeKey, revision: u64) -> Result<u64, Error> {
    #[cfg(unix)]
    return storage::update(facts, |snapshot| {
        let scope = snapshot.scope_mut(facts, key)?;
        if scope.revision != revision || !scope.closed() {
            return Err(Error::Conflict);
        }
        scope.exported = true;
        scope.advance()
    });
    #[cfg(not(unix))]
    {
        let _ = (facts, key, revision);
        Err(Error::Unsupported)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifiers_have_exact_limits_and_no_path_syntax() {
        assert!(Token::new(&"a".repeat(96)).is_ok());
        for invalid in ["", "..", "/a", "a\\b", "a b", "a\n", "\u{e9}"] {
            assert!(Token::new(invalid).is_err(), "{invalid:?}");
        }
        assert!(Token::new(&"a".repeat(97)).is_err());
        assert!(Digest::new(&"1".repeat(64)).is_ok());
        assert!(Digest::new(&"A".repeat(64)).is_err());
        assert!(Digest::new(&"1".repeat(63)).is_err());
        assert!(CommitId::new(&"e".repeat(40)).is_ok());
        assert!(CommitId::new(&"e".repeat(64)).is_ok());
    }
}
