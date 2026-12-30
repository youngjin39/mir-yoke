//! Release identity and pins for a pre-tool guard supply-failure record.
//! Every value comes from the account's active capability receipt:
//! `release_id` and `release_commit` are `commit`, as the console writes it. A receipt of the
//! installer before it has `release_tag` and `source_commit`, and they come first there;
//! `expected_native` is the worker pin `native_artifacts["project-hooks"]` for
//! the running target. The CLI tuple is caller input, carried unread.
//! Any missing or invalid value gives no facts at all.

use crate::guard_supply_state::{Cli, CommitId, Digest, Token};
use serde_json::Value;
use std::{
    ffi::OsStr,
    fs::{self, File, OpenOptions},
    io::Read,
    os::unix::{ffi::OsStrExt, fs::OpenOptionsExt},
    path::{Path, PathBuf},
};

/// Largest accepted `active.json`, the account executor's supply receipt bound.
pub const MAX_RECEIPT_BYTES: u64 = 1_048_576;
const MAX_HOME_BYTES: usize = 2047;
const WORKER: &str = "project-hooks";
const PLUGIN: &str = "mir-lifecycle-hooks";

/// The CLI tuple the caller supplies. No source exists yet; without one
/// the caller has no `Invocation` and therefore no record.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Invocation {
    pub cli: Cli,
    pub cli_version: Token,
    pub registration: Digest,
}

/// Field names match `ScopeKey` and `Pins` in `guard_supply_state`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReleaseFacts {
    pub release_id: Token,
    pub target: Token,
    pub release_commit: CommitId,
    pub expected_native: Digest,
    /// The plugin's materialised tree digest; `None` when the receipt has none.
    pub expected_package: Option<Digest>,
    pub invocation: Invocation,
}

/// Facts for the running target from this account's capability home, found as
/// the account console finds it: `MIR_CAPABILITY_HOME`, else the account pointer.
pub fn release_facts(invocation: Invocation) -> Option<ReleaseFacts> {
    let override_home = std::env::var_os("MIR_CAPABILITY_HOME").filter(|home| !home.is_empty());
    let account = match override_home {
        Some(_) => None,
        None => crate::runtime_account_home(None),
    };
    let home = capability_home_with(account.as_deref(), override_home.as_deref())?;
    let target = crate::account_executor::target_triple()?;
    release_facts_at(&home, &target, invocation)
}

/// The capability home from an override, else from
/// `<account>/.local/state/mir/capability-home` (one line, no links).
pub(crate) fn capability_home_with(
    account_home: Option<&Path>,
    override_home: Option<&OsStr>,
) -> Option<PathBuf> {
    let mut recorded = Vec::new();
    let home = match override_home.filter(|home| !home.is_empty()) {
        Some(home) => home,
        None => {
            let parent = valid_home(account_home?.as_os_str())?.join(".local/state/mir");
            if !real_directory(&parent) {
                return None;
            }
            open_regular(&parent.join("capability-home"))?
                .take(MAX_HOME_BYTES as u64 + 2)
                .read_to_end(&mut recorded)
                .ok()?;
            OsStr::from_bytes(recorded.strip_suffix(b"\n")?)
        }
    };
    valid_home(home).map(Path::to_path_buf)
}

/// Facts for `target` from `<home>/active.json`, read as a regular file
/// without following a link and within `MAX_RECEIPT_BYTES`.
pub fn release_facts_at(home: &Path, target: &str, invocation: Invocation) -> Option<ReleaseFacts> {
    let mut bytes = Vec::new();
    open_regular(&home.join("active.json"))?
        .take(MAX_RECEIPT_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_RECEIPT_BYTES {
        return None;
    }
    let receipt: Value = serde_json::from_slice(&bytes).ok()?;
    let pin = &receipt["native_artifacts"][WORKER]["targets"][target]["sha256"];
    let package = match receipt.get("materialized_plugins") {
        Some(plugins) => plugins.as_object()?.get(PLUGIN),
        None => None,
    };
    let expected_package = match package {
        Some(digest) => Some(Digest::new(digest.as_str()?).ok()?),
        None => None,
    };
    // The commit names the release, not the tag of its programs: a release can bring other
    // packages with the same programs, and a scope takes one set of pins only.
    let (release, commit) = match receipt.get("release_tag") {
        Some(tag) => (tag, &receipt["source_commit"]),
        None => (&receipt["commit"], &receipt["commit"]),
    };
    Some(ReleaseFacts {
        release_id: Token::new(release.as_str()?).ok()?,
        target: Token::new(target).ok()?,
        release_commit: CommitId::new(commit.as_str()?).ok()?,
        expected_native: Digest::new(pin.as_str()?).ok()?,
        expected_package,
        invocation,
    })
}

fn open_regular(path: &Path) -> Option<File> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    file.metadata().ok()?.is_file().then_some(file)
}

fn valid_home(home: &OsStr) -> Option<&Path> {
    let bytes = home.as_bytes();
    let components = bytes.strip_prefix(b"/")?;
    (bytes.len() <= MAX_HOME_BYTES
        && !bytes.iter().any(u8::is_ascii_control)
        && components
            .split(|&byte| byte == b'/')
            .all(|part| !matches!(part, b"" | b"." | b"..")))
    .then(|| Path::new(home))
}

fn real_directory(path: &Path) -> bool {
    let mut prefix = PathBuf::new();
    path.components().all(|component| {
        prefix.push(component);
        fs::symlink_metadata(&prefix).is_ok_and(|metadata| metadata.is_dir())
    })
}
