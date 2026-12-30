//! Private records of finished runs, outside of the project and the account.
use super::{Reply, child::Ended, contract::id, verdict};
use crate::{
    adoption_fs::rename,
    digest::sha256,
    mir_core::capabilities::mcp::closed_json_bytes,
    private_access::{is_closed, make_closed},
    project_path::canonical,
};
use serde_json::{Value, json};
use std::{
    collections::hash_map::RandomState,
    fs::{self, OpenOptions},
    hash::{BuildHasher, Hasher},
    io::{self, ErrorKind, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

const KEEP: usize = 20;
const FILES: [&str; 4] = ["stdout.log", "stderr.log", "result.json", "result.tmp"];
/// Longer than any deadline: such a run without a result is dead.
const DEAD_MS: u64 = 2 * 3600 * 1000;

fn now_ms() -> u64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    now.map_or(0, |t| t.as_millis() as u64)
}

/// 48 bits of time and 80 random bits, so that names sort by start.
fn run_id(name: &str) -> bool {
    name.len() == 32
        && name
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// `<temp dir>/mir-test-runs/<project id>`. Nobody else may be able to write there; a
/// directory of another user fails the check here or the creation in it.
pub(super) fn directory(project: &str, create: bool) -> Result<PathBuf, &'static str> {
    debug_assert!(id(project));
    let mut path = canonical(&std::env::temp_dir()).map_err(|_| "record-unavailable")?;
    for name in ["mir-test-runs", project] {
        path.push(name);
        if create
            && let Err(e) = make_closed(&path)
            && e.kind() != ErrorKind::AlreadyExists
        {
            return Err("record-unavailable");
        }
        let metadata = match path.symlink_metadata() {
            Err(e) if e.kind() == ErrorKind::NotFound => return Err("unknown-run"),
            result => result.map_err(|_| "record-unavailable")?,
        };
        if !metadata.is_dir() || !is_closed(&path) {
            return Err("record-unsafe");
        }
    }
    Ok(path)
}

/// Runs of a checkout share this lock on its root and a `prove` holds it alone. The system
/// frees it when the console dies. Windows has no `prove` and locks no directory.
#[cfg(unix)]
pub(super) fn lock(root: &Path, alone: bool) -> Result<fs::File, &'static str> {
    use std::fs::TryLockError;
    let root = fs::File::open(root).map_err(|_| "unreadable")?;
    let (locked, busy) = if alone {
        (root.try_lock(), "check-running")
    } else {
        (root.try_lock_shared(), "prove-running")
    };
    match locked {
        Err(TryLockError::WouldBlock) => Err(busy),
        // Without locks on this volume no `prove` works, so a run needs none.
        Err(TryLockError::Error(_)) if alone => Err("lock-unavailable"),
        _ => Ok(root),
    }
}

/// Every directory with the name of a run, the newest first.
pub(super) fn ids(base: &Path) -> io::Result<Vec<String>> {
    let mut ids = Vec::new();
    for entry in base.read_dir()? {
        let entry = entry?;
        if let Ok(name) = entry.file_name().into_string()
            && run_id(&name)
            && entry.file_type()?.is_dir()
        {
            ids.push(name);
        }
    }
    ids.sort_unstable_by(|a, b| b.cmp(a));
    Ok(ids)
}

/// Removes one run. A directory that holds anything else stays: it was not made here, or it
/// has the only copy of a file that a `prove` of an older version could not put back.
fn remove(dir: &Path) -> io::Result<()> {
    let mut files = Vec::new();
    for entry in dir.read_dir()? {
        let entry = entry?;
        if !FILES.iter().any(|name| entry.file_name() == *name) || !entry.file_type()?.is_file() {
            return Ok(());
        }
        files.push(entry.path());
    }
    files.iter().try_for_each(fs::remove_file)?;
    fs::remove_dir(dir)
}

pub(super) fn write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    // On Windows the closed directory gives its rights to the file.
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)?.write_all(bytes)
}

pub(super) struct Run {
    pub id: String,
    pub dir: PathBuf,
    pub start_ms: u64,
}

impl Run {
    pub fn create(project: &str) -> Result<Self, &'static str> {
        let base = directory(project, true)?;
        let start_ms = now_ms();
        // Every console gets its own keys from the system. The name has to be new, not secret.
        let random = [(); 2].map(|()| RandomState::new().build_hasher().finish());
        let id = format!("{start_ms:012x}{:016x}{:04x}", random[0], random[1] as u16);
        let dir = base.join(&id);
        make_closed(&dir).map_err(|_| "record-unavailable")?;
        Ok(Self { id, dir, start_ms })
    }

    pub fn discard(&self) {
        let _ = fs::remove_dir(&self.dir);
    }

    fn save(&self, ended: &Ended, result: &Value) -> io::Result<()> {
        write(&self.dir.join("stdout.log"), &ended.stdout.bytes)?;
        write(&self.dir.join("stderr.log"), &ended.stderr.bytes)?;
        let partial = self.dir.join("result.tmp");
        write(&partial, result.to_string().as_bytes())?;
        rename(partial, self.dir.join("result.json"))
    }

    pub fn finish(&self, ended: &Ended, mut status: &'static str, mut result: Value) -> Reply {
        if self.save(ended, &result).is_err() {
            // The observation stands, but `show` could not repeat it.
            status = "not-recorded";
            result["status"] = json!(status);
        }
        (verdict::code(status), result)
    }

    /// Keeps the newest runs. A run of another console that may still write is left alone.
    pub fn prune(&self) -> bool {
        let Some(base) = self.dir.parent() else {
            return false;
        };
        let Ok(ids) = ids(base) else { return false };
        ids.iter().skip(KEEP).fold(true, |ok, id| {
            let dir = base.join(id);
            let start = u64::from_str_radix(&id[..12], 16).unwrap_or(0);
            let done = dir.join("result.json").exists() || start + DEAD_MS < self.start_ms;
            let gone = |e: &io::Error| e.kind() == ErrorKind::NotFound;
            ok && (!done || remove(&dir).as_ref().err().is_none_or(gone))
        })
    }
}

fn read(base: &Path, id: &str) -> Result<Value, &'static str> {
    let dir = base.join(id);
    if !dir.symlink_metadata().is_ok_and(|m| m.is_dir()) {
        return Err("unknown-run");
    }
    let bytes = fs::read(dir.join("result.json")).map_err(|e| match e.kind() {
        ErrorKind::NotFound => "unfinished-run",
        _ => "unreadable-record",
    })?;
    closed_json_bytes(&bytes)
        .filter(|result| result["run"] == id)
        .ok_or("unreadable-record")
}

pub(super) fn show(input: &[u8]) -> Result<Reply, &'static str> {
    let request = closed_json_bytes(input)
        .filter(|r| r.as_object().is_some_and(|o| o.len() == 3))
        .filter(|r| r["v"] == 1 && r["kind"] == "show")
        .ok_or("invalid-request")?;
    let wanted = match request.get("run") {
        Some(Value::Null) => None,
        Some(Value::String(id)) if run_id(id) => Some(id),
        _ => return Err("invalid-request"),
    };
    let project = super::project()?;
    let contract = project.contract.as_ref().ok_or("missing-contract")?;
    let base = directory(&contract.project, false)?;
    let mut newer_unfinished = 0;
    let result = if let Some(id) = wanted {
        read(&base, id)?
    } else {
        // Another checkout may carry the same project name.
        let root = json!(project.root.to_string_lossy());
        let ids = ids(&base).map_err(|_| "record-unavailable")?;
        let newest = ids.iter().find_map(|id| match read(&base, id) {
            Ok(result) if result["root"] == root => Some(result),
            Err("unfinished-run") => {
                newer_unfinished += 1;
                None
            }
            _ => None,
        });
        newest.ok_or("unknown-run")?
    };
    let id = result["run"].as_str().ok_or("unreadable-record")?;
    for name in ["stdout", "stderr"] {
        let log = fs::read(base.join(id).join(format!("{name}.log")));
        let digest = log.map(|bytes| json!(sha256(&bytes))).ok();
        if digest.as_ref() != Some(&result["logs"][name]["sha256"]) {
            return Err("log-changed");
        }
    }
    let contract_changed = result["contract"] != json!(project.hash);
    Ok((
        0,
        json!({"v":1,"kind":"shown","run":id,"contract_changed":contract_changed,
        "newer_unfinished":newer_unfinished,"result":result}),
    ))
}
