//! Conservative library sweeps. Callers own admission; no providers or CLI routing.
use crate::{executor_local::LocalConfig, executor_registry::JobRegistry};
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

type Result<T> = std::result::Result<T, String>;
fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}
fn wire(path: &Path) -> Result<String> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| "non-UTF-8 path".into())
}
fn resolved(path: &Path) -> Result<PathBuf> {
    if path.exists() {
        return fs::canonicalize(path)
            .map(crate::supply::plain)
            .map_err(err);
    }
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    Ok(resolved(parent)?.join(path.file_name().ok_or("missing path name")?))
}
// pathlib resolves each link separately, without libc's chain-length limit or
// firmlink spelling changes. Keep this display/admission path separate from
// the physical path and device/inode checks used for removal.
#[cfg(windows)]
pub(crate) fn python_resolved(path: &Path) -> Result<PathBuf> {
    // Preserve Windows final-path normalization (including short-name expansion).
    resolved(path)
}
#[cfg(unix)]
pub(crate) fn python_resolved(path: &Path) -> Result<PathBuf> {
    fn walk(path: &Path, mut out: PathBuf, active: &mut BTreeSet<PathBuf>) -> (PathBuf, bool) {
        let mut unresolved = false;
        for part in path.components() {
            match part {
                std::path::Component::CurDir => continue,
                std::path::Component::ParentDir => {
                    out.pop();
                    continue;
                }
                _ => out.push(part.as_os_str()),
            }
            if !unresolved && let Ok(target) = fs::read_link(&out) {
                let link = out.clone();
                if active.insert(link.clone()) {
                    out.pop();
                    (out, unresolved) = walk(&target, out, active);
                    active.remove(&link);
                } else {
                    // realpath stops resolving the entire suffix after a loop;
                    // only lexical normalization continues, even across '..'.
                    unresolved = true;
                }
            }
        }
        (out, unresolved)
    }
    // Callers supply absolute paths, using the cwd already captured at admission.
    let output = crate::supply::plain(walk(path, PathBuf::new(), &mut BTreeSet::new()).0);
    // Python 3.12's non-strict realpath leaves a loop unresolved, then stat()
    // raises with the complete remaining path (including a DB filename).
    if let Err(error) = fs::metadata(&output) {
        let cycle = error.raw_os_error() == Some(libc::ELOOP);
        if cycle {
            return Err(format!(
                "RuntimeError: Symlink loop from {}",
                crate::executor_text::repr_points(&crate::executor_text::os_points(
                    output.as_os_str()
                ))
            ));
        }
    }
    Ok(output)
}
fn git(root: &Path, args: &[&str]) -> std::io::Result<Output> {
    Command::new("git")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
}
#[derive(Clone, Copy)]
struct Mode {
    apply: bool,
}
impl Mode {
    fn git(self, root: &Path, tree: Option<&Worktree>, args: &[&str]) -> Result<Option<Output>> {
        let worktree = tree.map_or(root, |tree| tree.path.as_path());
        Ok(git(worktree, args).ok())
    }
}
fn output(out: Output) -> Result<String> {
    String::from_utf8(out.stdout).map_err(err)
}
fn link(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| {
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            m.file_attributes() & 0x400 != 0
        }
        #[cfg(not(windows))]
        {
            m.file_type().is_symlink()
        }
    })
}
struct Ledger {
    writer: Option<JobRegistry>,
    reader: Option<Connection>,
}
impl Ledger {
    fn open(path: &Path, mode: Mode) -> Result<Self> {
        if mode.apply {
            return Ok(Self {
                writer: Some(JobRegistry::open(path).map_err(|e| format!("{e:?}"))?),
                reader: None,
            });
        }
        let reader = if path.exists() {
            Some(Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(err)?)
        } else {
            None
        };
        Ok(Self {
            writer: None,
            reader,
        })
    }
    fn connection(&self) -> Option<&Connection> {
        self.writer
            .as_ref()
            .map(JobRegistry::connection)
            .or(self.reader.as_ref())
    }
    fn jobs(&self) -> Result<Vec<Job>> {
        self.connection()
            .map_or_else(|| Ok(vec![]), |db| read_jobs(db).map_err(err))
    }
}

fn read_jobs(db: &Connection) -> rusqlite::Result<Vec<Job>> {
    // Missing optional metadata is supported by older read-only ledgers.
    let names = db
        .prepare("PRAGMA table_info(jobs)")?
        .query_map([], |r| r.get::<_, String>(1))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let metadata = if names.iter().any(|n| n == "ai_run_metadata") {
        "ai_run_metadata"
    } else {
        "NULL"
    };
    db.prepare(&format!(
            "SELECT job_id,status,started_at,completed_at,timeout_seconds,{metadata} FROM jobs ORDER BY started_at DESC"
        ))
        ?
        .query_map([], |row| {
            Ok(Job {
                id: row.get(0)?,
                status: row.get(1)?,
                started: row.get(2)?,
                completed: row.get(3)?,
                timeout: row.get(4)?,
                metadata: row.get(5)?,
            })
        })
        ?
        .collect::<std::result::Result<Vec<_>, _>>()
}

struct Job {
    id: String,
    status: String,
    started: String,
    completed: Option<String>,
    timeout: i64,
    metadata: Option<String>,
}
// Microsecond arithmetic avoids SQLite julianday rounding at strict boundaries.
fn timestamp(text: &str) -> Option<i128> {
    let re = regex::Regex::new(r"^(\d{4})-?(\d{2})-?(\d{2})(?:.(\d{2}):?(\d{2})(?::?(\d{2}))?(?:[.,](\d+))?(Z|[+-]\d{2}:?\d{2})?)?$").ok()?;
    let c = re.captures(text)?;
    let n = |i| {
        c.get(i)
            .map_or(Some(0), |m| m.as_str().parse::<i128>().ok())
    };
    let (mut y, m, d) = (n(1)?, n(2)?, n(3)?);
    let leap = y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    let days = match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if leap {
                29
            } else {
                28
            }
        }
        _ => return None,
    };
    if y == 0 || d < 1 || d > days || n(4)? > 23 || n(5)? > 59 || n(6)? > 59 {
        return None;
    }
    y -= i128::from(m <= 2);
    let era = y.div_euclid(400);
    let yo = y - era * 400;
    let mp = m + if m > 2 { -3 } else { 9 };
    let day = era * 146097 + yo * 365 + yo / 4 - yo / 100 + (153 * mp + 2) / 5 + d - 1 - 719468;
    let mut micros = ((day * 24 + n(4)?) * 3600 + n(5)? * 60 + n(6)?) * 1_000_000;
    if let Some(f) = c.get(7) {
        let mut s: String = f.as_str().chars().take(6).collect();
        while s.len() < 6 {
            s.push('0');
        }
        micros += s.parse::<i128>().ok()?;
    }
    if let Some(z) = c.get(8).filter(|z| z.as_str() != "Z") {
        let digits = z.as_str()[1..].replace(':', "");
        let h = digits[..2].parse::<i128>().ok()?;
        let m = digits[2..].parse::<i128>().ok()?;
        if h > 23 || m > 59 {
            return None;
        }
        micros -=
            (h * 3600 + m * 60) * 1_000_000 * if z.as_str().starts_with('-') { -1 } else { 1 };
    }
    Some(micros)
}
// Python normalizes now to UTC before storing the durable receipt.
fn receipt_time(text: &str) -> Result<String> {
    let micros = timestamp(text).ok_or("invalid now")?;
    let seconds = micros.div_euclid(1_000_000);
    let fraction = micros.rem_euclid(1_000_000);
    let day = seconds.div_euclid(86400);
    let z = day + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    year += i128::from(m <= 2);
    if !(1..=9999).contains(&year) {
        return Err("datetime overflow".into());
    }
    let tod = seconds.rem_euclid(86400);
    let frac = if fraction == 0 {
        String::new()
    } else {
        format!(".{fraction:06}")
    };
    Ok(format!(
        "{year:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}{frac}+00:00",
        tod / 3600,
        tod / 60 % 60,
        tod % 60
    ))
}
// Only NotFound authorizes a move; other lookup errors preserve the tree.
fn destination_absent(path: &Path) -> bool {
    matches!(fs::symlink_metadata(path), Err(error) if error.kind() == std::io::ErrorKind::NotFound)
}
// Device/inode identity is independent of path spelling and survives alias resolution.
fn directory_identity(path: &Path) -> std::io::Result<(u64, u64)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let metadata = fs::metadata(path)?;
        if !metadata.is_dir() {
            return Err(std::io::Error::other("worktree is not a directory"));
        }
        Ok((metadata.dev(), metadata.ino()))
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS;
        let file = fs::OpenOptions::new()
            .access_mode(0)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)?;
        if !file.metadata()?.is_dir() {
            return Err(std::io::Error::other("worktree is not a directory"));
        }
        let identity = crate::transcript_windows::identity(&file)?;
        Ok((identity.volume, identity.index))
    }
}
#[derive(Clone)]
struct Worktree {
    path: PathBuf,
    display: PathBuf,
    registered: PathBuf,
    identity: Option<(u64, u64)>,
    branch: String,
    id: String,
}
#[derive(PartialEq)]
struct Inspection {
    tip: Option<String>,
    status: Option<String>,
    reasons: Vec<String>,
}
// Walk without following symlinks. Git status omits empty directories, and
// index flags can suppress tracked changes. Unknown entries are data.
fn untracked_entry(
    root: &Path,
    tracked: &std::collections::HashSet<PathBuf>,
) -> std::io::Result<bool> {
    let mut pending = vec![root.to_owned()];
    while let Some(dir) = pending.pop() {
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) => {
                #[cfg(unix)]
                let looping = error.raw_os_error() == Some(libc::ELOOP);
                #[cfg(not(unix))]
                let looping = false;
                // An unreachable root contains no accessible tree data. Git's
                // independent inspection still decides whether it is removable.
                // Errors below an existing root must remain preservation reasons.
                if dir == root && (error.kind() == std::io::ErrorKind::NotFound || looping) {
                    return Ok(false);
                }
                return Err(error);
            }
        };
        for entry in entries {
            let entry = entry?;
            let path = entry.path();
            if path == root.join(".git") {
                continue;
            }
            let relative = path.strip_prefix(root).map_err(std::io::Error::other)?;
            if entry.file_type()?.is_dir() {
                if !tracked.iter().any(|p| p.starts_with(relative)) {
                    return Ok(true);
                }
                // A tracked gitlink owns its subtree; status checks submodule dirt.
                if !tracked.contains(relative) {
                    pending.push(path);
                }
            } else if !tracked.contains(relative) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}
fn inspect(repo: &Path, wt: &Worktree, mode: Mode) -> Result<Inspection> {
    let mut reasons = vec![];
    let mut unseen_entry = false;
    if [&wt.registered, &wt.display, &wt.path].iter().any(|path| {
        path.components().any(|component| {
            component
                .as_os_str()
                .to_string_lossy()
                .starts_with(".mir-sweep-quarantine-")
        })
    }) {
        reasons.push("quarantine-recovery-required".into());
    }
    match mode
        .git(repo, Some(wt), &["ls-files", "-v", "-z"])?
        .filter(|o| o.status.success())
        .and_then(|o| output(o).ok())
    {
        Some(entries) => {
            let mut tracked = std::collections::HashSet::new();
            for entry in entries.split('\0').filter(|s| !s.is_empty()) {
                if entry
                    .as_bytes()
                    .first()
                    .is_some_and(|b| b.is_ascii_lowercase() || *b == b'S')
                    && !reasons.iter().any(|s| s == "index-flags-present")
                {
                    reasons.push("index-flags-present".into());
                }
                if let Some(path) = entry.get(2..) {
                    tracked.insert(PathBuf::from(path));
                } else {
                    reasons.push("inspection-failed:index".into());
                }
            }
            match untracked_entry(&wt.path, &tracked) {
                Ok(true) => unseen_entry = true,
                Ok(false) => (),
                Err(_) => reasons.push("inspection-failed:tree-walk".into()),
            }
        }
        None => reasons.push("inspection-failed:index".into()),
    }
    let tip = mode
        .git(repo, None, &["rev-parse", &wt.branch])?
        .filter(|o| o.status.success())
        .and_then(|o| output(o).ok())
        .map(|s| s.trim().to_owned());
    if let Some(tip) = &tip {
        match mode
            .git(repo, None, &["merge-base", "--is-ancestor", tip, "HEAD"])?
            .and_then(|o| o.status.code())
        {
            Some(0) => (),
            Some(1) => reasons.push("unique-commit".into()),
            _ => reasons.push("inspection-failed:ancestry".into()),
        }
    } else {
        reasons.push("inspection-failed:branch-tip".into());
    }
    let status = |specs: &[&str]| -> Result<Option<String>> {
        let mut args = vec![
            "status",
            "--porcelain=v2",
            "-z",
            "--untracked-files=all",
            "--ignored=matching",
            "--",
        ];
        args.extend_from_slice(specs);
        Ok(mode
            .git(repo, Some(wt), &args)?
            .filter(|o| o.status.success())
            .and_then(|o| output(o).ok()))
    };
    let all = status(&["."])?;
    let other = status(&[".", ":(exclude).mir-dispatch", ":(exclude).mir-dispatch/**"])?;
    if let (Some(_), Some(other)) = (&all, &other) {
        let runtime = wt.path.join(".mir-dispatch");
        let runtime_present = runtime.exists() || link(&runtime);
        if runtime_present {
            reasons.push("runtime-evidence-present".into());
        }
        if !other.is_empty() {
            reasons.push("worktree-dirty".into());
        } else if unseen_entry && !runtime_present {
            reasons.push("untracked-tree-entry".into());
        }
    } else {
        reasons.push("inspection-failed:status".into());
    }
    Ok(Inspection {
        tip,
        status: all,
        reasons,
    })
}
fn list(repo: &Path) -> Result<Vec<Worktree>> {
    let out = git(repo, &["worktree", "list", "--porcelain", "-z"]).map_err(err)?;
    if !out.status.success() {
        return Err(String::from_utf8(out.stderr).map_err(err)?);
    }
    let text = output(out)?;
    let mut result = vec![];
    for record in text.split("\0\0") {
        let fields: Vec<_> = record
            .trim_matches('\0')
            .split('\0')
            .filter_map(|s| s.split_once(' '))
            .collect();
        let get = |key| fields.iter().find(|(k, _)| *k == key).map(|(_, v)| *v);
        if let (Some(path), Some(branch)) = (get("worktree"), get("branch"))
            && let Some(id) = branch.strip_prefix("refs/heads/mir-dispatch/")
        {
            let registered = PathBuf::from(path);
            // Git emits absolute paths. Retain baseline handling for relative listings.
            let absolute = if registered.is_absolute() {
                registered.clone()
            } else {
                resolved(&registered)?
            };
            let display = python_resolved(&absolute)?;
            let path = resolved(&display)?;
            if path != repo {
                result.push(Worktree {
                    identity: directory_identity(&path).ok(),
                    path,
                    display,
                    registered,
                    branch: branch.trim_start_matches("refs/heads/").into(),
                    id: id.into(),
                });
            }
        }
    }
    result.sort_by(|a, b| a.display.cmp(&b.display));
    Ok(result)
}
pub fn sweep_run_state(
    repo: &Path,
    db: &Path,
    now: &str,
    grace_seconds: i64,
    apply: bool,
) -> Result<Value> {
    sweep_run_state_with_observer(repo, db, now, grace_seconds, apply, |_, _| Ok(()))
}
/// Observer errors stop immediately; production callers normally use the wrapper.
pub fn sweep_run_state_with_observer(
    repo: &Path,
    db: &Path,
    now: &str,
    grace_seconds: i64,
    apply: bool,
    observer: impl FnMut(&str, &Path) -> Result<()>,
) -> Result<Value> {
    sweep_state(repo, db, now, grace_seconds, Mode { apply }, observer)
}

fn sweep_state(
    repo: &Path,
    db: &Path,
    now: &str,
    grace_seconds: i64,
    mode: Mode,
    mut observer: impl FnMut(&str, &Path) -> Result<()>,
) -> Result<Value> {
    let apply = mode.apply;
    let (repo, db) = (resolved(repo)?, resolved(db)?);
    let ledger = Ledger::open(&db, mode)?;
    let jobs = ledger.jobs()?;

    let now = timestamp(now).ok_or("invalid now")?;
    let mut stale: Vec<_> = jobs
        .iter()
        .filter(|j| {
            j.status == "running"
                && timestamp(&j.started).is_some_and(|t| {
                    now > t + (i128::from(j.timeout) + i128::from(grace_seconds)) * 1_000_000
                })
        })
        .map(|j| j.id.clone())
        .collect();
    stale.sort();
    let mut errors = vec![];
    let worktrees = match list(&repo) {
        Ok(w) => w,
        Err(e) => {
            // Python catches listing exceptions and reports str(exc), not its class.
            let message = e.strip_prefix("RuntimeError: ").unwrap_or(&e);
            errors.push(format!("list worktrees: {message}"));
            vec![]
        }
    };
    let orphans: Vec<_> = worktrees
        .into_iter()
        .filter(|w| !jobs.iter().any(|j| j.id == w.id && j.status == "running"))
        .collect();
    let mut removable = vec![];
    let mut preserved = vec![];
    let mut drifted = vec![];
    let mut removed = vec![];
    let inspections = orphans
        .iter()
        .map(|w| inspect(&repo, w, mode))
        .collect::<Result<Vec<_>>>()?;
    for (wt, initial) in orphans.iter().zip(inspections) {
        let path = wire(&wt.display)?;
        if !initial.reasons.is_empty() {
            preserved.push(json!({"path":path,"reasons":initial.reasons}));
            continue;
        }
        if apply {
            observer("before-reinspect", &wt.path)?;
            let repeated = inspect(&repo, wt, mode)?;
            if repeated != initial || !repeated.reasons.is_empty() {
                let mut reasons = vec!["apply-time-drift".to_owned()];
                reasons.extend(repeated.reasons);
                drifted.push(json!({"path":path,"reasons":reasons}));
                continue;
            }
            observer("before-remove", &wt.path)?;
            // Git matches resolved symlinks but requires the Data firmlink spelling.
            // Revalidate after the observer so retargeted aliases and replaced directories
            // cannot turn a previously inspected tree into authority to remove another.
            if resolved(&wt.registered).ok().as_ref() != Some(&wt.path)
                || resolved(&wt.display).ok().as_ref() != Some(&wt.path)
                || wt.identity.is_none()
                || directory_identity(&wt.path).ok() != wt.identity
                || directory_identity(&wt.registered).ok() != wt.identity
                || directory_identity(&wt.display).ok() != wt.identity
            {
                drifted.push(json!({"path":path,"reasons":["apply-time-drift:remove-refused"]}));
                continue;
            }
            // Rename first: writers using the old pathname cannot add unseen data
            // to the removal target. A crash leaves a registered quarantine which
            // subsequent sweeps report and never automatically delete.
            let quarantine = wt.display.with_file_name(format!(
                ".mir-sweep-quarantine-{}-{}",
                wt.id,
                std::process::id()
            ));
            let target = wire(&wt.display)?;
            let isolated = wire(&quarantine)?;
            // Git nests a move below an existing directory. Check the exact
            // pathname without following links, then verify identity after Git.
            if !destination_absent(&quarantine)
                || !git(&repo, &["worktree", "move", &target, &isolated])
                    .is_ok_and(|o| o.status.success())
            {
                drifted.push(json!({"path":path,"reasons":["apply-time-drift:remove-refused"]}));
                continue;
            }
            if directory_identity(&quarantine).ok() != wt.identity {
                drifted.push(json!({"path":path,"reasons":["apply-time-drift","quarantine-recovery-required"]}));
                continue;
            }
            let mut moved = wt.clone();
            moved.path = resolved(&quarantine)?;
            moved.display = quarantine.clone();
            moved.registered = quarantine;
            // The recovery reason belongs to a later invocation, not this check.
            let checked = inspect(&repo, &moved, mode).map(|mut check| {
                check
                    .reasons
                    .retain(|r| r != "quarantine-recovery-required");
                check
            });
            let safe = checked
                .as_ref()
                .is_ok_and(|check| check == &initial && check.reasons.is_empty());
            let removed_ok = safe
                && git(&repo, &["worktree", "remove", &isolated]).is_ok_and(|o| o.status.success());
            if !removed_ok {
                let restore_blocked = !destination_absent(&wt.display);
                let restored = !restore_blocked
                    && git(&repo, &["worktree", "move", &isolated, &target])
                        .is_ok_and(|o| o.status.success());
                if restored && directory_identity(&wt.display).ok() != wt.identity {
                    drifted.push(json!({"path":path,"reasons":["apply-time-drift","quarantine-recovery-required"]}));
                    continue;
                }
                if restore_blocked {
                    drifted.push(json!({"path":path,"reasons":["apply-time-drift:remove-refused","quarantine-recovery-required"]}));
                    continue;
                }
                // Preserve the existing non-force refusal diagnostic for ordinary
                // dirt; the newly visible hazards use the general drift reason.
                let ordinary_dirt = checked.as_ref().is_ok_and(|check| {
                    check.tip == initial.tip
                        && check.reasons == ["worktree-dirty"]
                        && check
                            .status
                            .as_ref()
                            .is_some_and(|s| !s.split('\0').any(|r| r.starts_with("! ")))
                });
                let mut reasons = if ordinary_dirt {
                    vec!["apply-time-drift:remove-refused".to_owned()]
                } else {
                    vec!["apply-time-drift".to_owned()]
                };
                if !ordinary_dirt && let Ok(check) = checked {
                    reasons.extend(check.reasons);
                }
                if !restored {
                    reasons.push("quarantine-recovery-required".into());
                }
                drifted.push(json!({"path":path,"reasons":reasons}));
                continue;
            }
            removed.push(path.clone());
            let reason = match git(&repo, &["branch", "-d", &wt.branch]) {
                Err(_) => Some("branch-delete-inspection-failed"),
                Ok(o) if !o.status.success() => Some("branch-delete-refused"),
                Ok(_) => None,
            };
            if let Some(reason) = reason {
                errors.push(format!("worktree {path}: {reason}"));
            }
        }
        removable.push(path);
    }
    preserved.extend(drifted);
    Ok(
        json!({"stale_jobs":stale,"orphan_worktrees":orphans.iter().map(|w|wire(&w.display)).collect::<Result<Vec<_>>>()?,"removable_worktrees":removable,"preserved_worktrees":preserved,"reaped_jobs":[],"removed_worktrees":removed,"errors":errors,"apply":apply}),
    )
}
fn identity(text: &str) -> bool {
    text.len() == 32
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn count(path: &Path) -> Result<(i64, i64)> {
    let mut files = 0;
    let mut bytes = 0;
    for entry in fs::read_dir(path).map_err(err)? {
        let entry = entry.map_err(err)?;
        let path = entry.path();
        if link(&path) {
            continue;
        }
        let meta = entry.metadata().map_err(err)?;
        if meta.is_file() {
            files += 1;
            bytes += i64::try_from(meta.len()).map_err(err)?;
        } else if meta.is_dir() {
            let (f, b) = count(&path)?;
            files += f;
            bytes += b;
        }
    }
    Ok((files, bytes))
}
pub fn sweep_terminal_artifacts(
    repo: &Path,
    db: &Path,
    now: &str,
    retention_days: i64,
    apply: bool,
) -> Result<Value> {
    sweep_terminal_artifacts_with_observer(repo, db, now, retention_days, apply, |_, _| Ok(()))
}
/// Read the repository-owned retention default using the existing native config seam.
pub fn sweep_terminal_artifacts_configured(
    repo: &Path,
    db: &Path,
    now: &str,
    retention_days: Option<&Value>,
    apply: bool,
) -> Result<Value> {
    let config = if retention_days.is_none_or(Value::is_null) {
        LocalConfig::load(repo).map_err(|e| format!("{e:?}"))?
    } else {
        LocalConfig::default()
    };
    let days = config
        .retention_days(retention_days)
        .map_err(|e| format!("{e:?}"))?
        .as_i64()
        .ok_or("retention overflow")?;
    sweep_terminal_artifacts(repo, db, now, days, apply)
}
pub fn sweep_terminal_artifacts_with_observer(
    repo: &Path,
    db: &Path,
    now: &str,
    retention_days: i64,
    apply: bool,
    observer: impl FnMut(&str, &Path) -> Result<()>,
) -> Result<Value> {
    sweep_artifacts(repo, db, now, retention_days, Mode { apply }, observer)
}

fn sweep_artifacts(
    repo: &Path,
    db: &Path,
    now: &str,
    retention_days: i64,
    mode: Mode,
    mut observer: impl FnMut(&str, &Path) -> Result<()>,
) -> Result<Value> {
    let apply = mode.apply;
    if retention_days < 0 {
        return Err("artifact_retention_days must be a non-negative integer".into());
    }
    let (repo, db) = (resolved(repo)?, resolved(db)?);
    let receipt_at = receipt_time(now)?;
    let floor =
        timestamp(now).ok_or("invalid now")? - i128::from(retention_days) * 86400 * 1_000_000;
    let tasks = repo.join("tasks");
    let root = tasks.join("dispatch");
    let mut expired = vec![];
    let mut removed = vec![];
    let mut errors = vec![];
    if link(&tasks) || link(&root) {
        return Ok(
            json!({"retention_days":retention_days,"expired":[],"removed":[],"errors":["artifact root is a symlink"]}),
        );
    }
    let ledger = Ledger::open(&db, mode)?;
    let jobs = ledger.jobs()?;
    for job in jobs.iter() {
        if job.status == "running" || !identity(&job.id) {
            continue;
        }
        let Some(completed) = job.completed.as_deref().filter(|s| !s.is_empty()) else {
            continue;
        };
        let Some(completed) = timestamp(completed) else {
            errors.push((job, format!("unparseable completed_at for {}", job.id)));
            continue;
        };
        if completed >= floor {
            continue;
        }
        let metadata: Value = job
            .metadata
            .as_deref()
            .map(serde_json::from_str)
            .transpose()
            .map_err(err)?
            .unwrap_or(Value::Null);
        let mut ids = BTreeSet::from([job.id.clone()]);
        if let Some(history) = metadata["dispatch_ids"].as_array() {
            for id in history
                .iter()
                .filter_map(Value::as_str)
                .filter(|s| identity(s))
            {
                ids.insert(id.into());
            }
        }
        if let Some(id) = metadata["dispatch_id"].as_str().filter(|s| identity(s)) {
            ids.insert(id.into());
        }
        for id in ids {
            let path = root.join(&id);
            if link(&path) || !path.is_dir() {
                continue;
            }
            expired.push(id.clone());
            if !apply {
                continue;
            }
            let (files, bytes) = count(&path)?;
            let registry = ledger.writer.as_ref().ok_or("missing writer")?;
            let path_text = wire(&path)?;
            let exists: bool = registry
                .connection()
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM artifact_sweeps WHERE job_id=?1 AND path=?2)",
                    rusqlite::params![job.id, path_text],
                    |r| r.get(0),
                )
                .map_err(err)?;
            if !exists {
                registry
                    .record_artifact_sweep(&job.id, &path_text, files, bytes, &receipt_at)
                    .map_err(|e| format!("{e:?}"))?;
            }
            observer("after-receipt", &path)?;
            if link(&path) || !path.is_dir() {
                errors.push((job, format!("remove {id}: shape changed before removal")));
                continue;
            }
            match fs::remove_dir_all(&path) {
                Ok(()) => removed.push(id),
                Err(e) => errors.push((job, format!("remove {id}: {e}"))),
            }
        }
    }
    expired.sort();
    removed.sort();
    errors.sort_by(|(a, _), (b, _)| b.started.cmp(&a.started).then_with(|| b.id.cmp(&a.id)));
    let errors: Vec<_> = errors.into_iter().map(|(_, error)| error).collect();
    Ok(json!({"retention_days":retention_days,"expired":expired,"removed":removed,"errors":errors}))
}
