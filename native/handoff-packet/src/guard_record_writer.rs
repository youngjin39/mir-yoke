//! Private record writer of `guard-launcher`. Started with `ARGUMENT` as its
//! only argument, it reads one JSON request of at most `REQUEST_CAP` bytes
//! from stdin, records one supply failure before its own start plus the
//! request's `budget_ms` passes, prints nothing and answers by exit code only.

use crate::guard_supply_state::{self, Error, Facts, Observation, Pins, ScopeKey, Token};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    ffi::OsString,
    io::{self, Read},
    path::PathBuf,
    process::ExitCode,
    time::{Duration, Instant},
};

pub const ARGUMENT: &str = "--mir-record-failure";
pub const REQUEST_CAP: usize = 64 * 1024;
pub const EXIT_RECORDED: u8 = 0;
/// The request was over `REQUEST_CAP`, unreadable or not JSON.
pub const EXIT_REQUEST: u8 = 80;
/// A member was absent, unknown or invalid.
pub const EXIT_MEMBER: u8 = 81;
/// The cutoff passed before the record was complete (`Error::Deadline`).
pub const EXIT_DEADLINE: u8 = 82;
/// Any other writer error.
pub const EXIT_WRITER: u8 = 83;

/// `Observation` decodes these as `None` when absent; the request must carry
/// each, `null` included, so no absent member becomes a default.
const OBSERVATION_MEMBERS: [&str; 9] = [
    "failure",
    "utc_ms",
    "timing_ms",
    "stage",
    "os_error",
    "observed_package",
    "observed_native",
    "observed_registration",
    "observed_marker_version",
];

/// The request the launcher sends; every member is written, `null` included.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Request {
    pub(crate) state_root: PathBuf,
    pub(crate) account_uid: u32,
    pub(crate) host_id: Token,
    pub(crate) account_id: Token,
    pub(crate) lock_wait_ms: u64,
    pub(crate) key: ScopeKey,
    pub(crate) pins: Pins,
    pub(crate) observation: Observation,
    pub(crate) budget_ms: u64,
}

/// Whether the arguments after the program name are exactly `ARGUMENT`.
pub fn requested(args: impl IntoIterator<Item = OsString>) -> bool {
    args.into_iter().skip(1).eq([OsString::from(ARGUMENT)])
}

/// Run the writer on stdin and return its exit code.
pub fn run() -> ExitCode {
    let start = Instant::now();
    ExitCode::from(record(start, io::stdin().lock()).unwrap_or_else(|code| code))
}

fn record(start: Instant, input: impl Read) -> Result<u8, u8> {
    let mut bytes = Vec::new();
    input
        .take(REQUEST_CAP as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| EXIT_REQUEST)?;
    if bytes.len() > REQUEST_CAP {
        return Err(EXIT_REQUEST);
    }
    let value: Value = serde_json::from_slice(&bytes).map_err(|_| EXIT_REQUEST)?;
    let complete = value
        .get("observation")
        .and_then(Value::as_object)
        .is_some_and(|object| OBSERVATION_MEMBERS.iter().all(|m| object.contains_key(*m)));
    if !complete {
        return Err(EXIT_MEMBER);
    }
    let request: Request = serde_json::from_value(value).map_err(|_| EXIT_MEMBER)?;
    let cutoff = start
        .checked_add(Duration::from_millis(request.budget_ms))
        .ok_or(EXIT_MEMBER)?;
    let facts = Facts {
        state_root: &request.state_root,
        account_uid: request.account_uid,
        host_id: request.host_id,
        account_id: request.account_id,
        lock_wait: Duration::from_millis(request.lock_wait_ms),
    };
    match guard_supply_state::record_failure_until(
        &facts,
        &request.key,
        &request.pins,
        request.observation,
        cutoff,
    ) {
        Ok(_) => Ok(EXIT_RECORDED),
        Err(Error::Deadline) => Err(EXIT_DEADLINE),
        Err(_) => Err(EXIT_WRITER),
    }
}
