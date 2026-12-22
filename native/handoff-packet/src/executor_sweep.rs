//! Conservative library sweeps. Callers own admission; no providers or CLI routing.
//! The account preview contract excludes concurrent replacement of a validated directory by the
//! account user or any other user with write access to the checkout directories.
use crate::{executor_local::LocalConfig, executor_registry::JobRegistry};
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use std::{
    borrow::Cow,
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
enum Mode<'a> {
    Project {
        apply: bool,
        #[cfg(not(unix))]
        marker: std::marker::PhantomData<&'a ()>,
    },
    #[cfg(unix)]
    Account {
        jobs: &'a [Job],
        worktrees: &'a [Worktree],
    },
}
impl Mode<'_> {
    fn project(apply: bool) -> Self {
        Self::Project {
            apply,
            #[cfg(not(unix))]
            marker: std::marker::PhantomData,
        }
    }

    fn account(self) -> bool {
        match self {
            Self::Project { .. } => false,
            #[cfg(unix)]
            Self::Account { .. } => true,
        }
    }

    fn git(self, root: &Path, tree: Option<&Worktree>, args: &[&str]) -> Result<Option<Output>> {
        let worktree = tree.map_or(root, |tree| tree.path.as_path());
        #[cfg(unix)]
        if self.account() {
            let git = root.join(".git");
            let git_dir = tree
                .and_then(|tree| tree.git_dir.as_deref())
                .unwrap_or(&git);
            return account_git(worktree, git_dir, args);
        }
        Ok(git(worktree, args).ok())
    }

    fn paths(self, repo: &Path, db: &Path) -> Result<(PathBuf, PathBuf)> {
        if self.account() {
            return Ok((repo.to_owned(), db.to_owned()));
        }
        Ok((resolved(repo)?, resolved(db)?))
    }
}

#[cfg(unix)]
fn open_account_reader(path: &Path) -> rusqlite::Result<Connection> {
    // Admission excludes SQLite sidecars. Immutable URI mode also prevents
    // SQLite from creating a shared-memory file for a checkpointed WAL DB.
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut uri = String::from("file:");
    for &byte in path.as_os_str().as_encoded_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'.' | b'-' | b'_') {
            uri.push(char::from(byte));
        } else {
            uri.push('%');
            uri.push(char::from(HEX[usize::from(byte >> 4)]));
            uri.push(char::from(HEX[usize::from(byte & 0x0f)]));
        }
    }
    uri.push_str("?immutable=1");
    let connection = Connection::open_with_flags(
        uri,
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_URI
            | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    // SQLite can spill a read-only sort to disk unless temp storage is in memory.
    connection.pragma_update(None, "temp_store", "MEMORY")?;
    connection.pragma_update(None, "trusted_schema", "OFF")?;
    Ok(connection)
}

fn job_scope_filter(account_root: Option<&str>) -> &'static str {
    if account_root.is_some() {
        // Compare the persisted canonical pin as data. Never resolve it on disk.
        " WHERE repo_root COLLATE BINARY = ?1"
    } else {
        ""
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
        if mode.account() {
            return Ok(Self {
                writer: None,
                reader: None,
            });
        }
        if matches!(mode, Mode::Project { apply: true, .. }) {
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
    fn jobs<'a>(&self, mode: Mode<'a>) -> Result<Cow<'a, [Job]>> {
        #[cfg(unix)]
        if let Mode::Account { jobs, .. } = mode {
            return Ok(Cow::Borrowed(jobs));
        }
        #[cfg(not(unix))]
        let _ = mode;
        self.connection()
            .map_or_else(|| Ok(vec![]), |db| read_jobs(db, None).map_err(err))
            .map(Cow::Owned)
    }
}

fn read_jobs(db: &Connection, account_root: Option<&str>) -> rusqlite::Result<Vec<Job>> {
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
    let filter = job_scope_filter(account_root);
    let account = account_root.is_some();
    let required_text = |row: &rusqlite::Row<'_>, index, member| {
        if account {
            job_text(row, index, member, true)?.ok_or(rusqlite::Error::InvalidColumnType(
                index,
                member.into(),
                rusqlite::types::Type::Null,
            ))
        } else {
            row.get(index)
        }
    };
    db.prepare(&format!(
            "SELECT job_id,status,started_at,completed_at,timeout_seconds,{metadata} FROM jobs{filter} ORDER BY started_at DESC"
        ))
        ?
        .query_map(rusqlite::params_from_iter(account_root), |row| {
            Ok(Job {
                id: required_text(row, 0, "job_id")?,
                status: required_text(row, 1, "status")?,
                started: required_text(row, 2, "started_at")?,
                completed: job_text(row, 3, "completed_at", account)?,
                timeout: row.get(4)?,
                metadata: job_text(row, 5, "ai_run_metadata", account)?,
            })
        })
        ?
        .collect::<std::result::Result<Vec<_>, _>>()
}

#[derive(Clone)]
struct Job {
    id: String,
    status: String,
    started: String,
    completed: Option<String>,
    timeout: i64,
    metadata: Option<String>,
}
#[cfg(unix)]
fn account_jobs(path: &Path, root: &str) -> Result<Option<Vec<Job>>> {
    use std::{
        io::ErrorKind,
        os::unix::fs::MetadataExt,
        sync::mpsc::{self, RecvTimeoutError},
        thread,
        time::{Duration, Instant},
    };

    const DB_BYTES: u64 = 268_435_456;
    const QUERY_TIMEOUT: Duration = Duration::from_secs(10);
    let db_limit = || {
        err(crate::account_executor::file_limit(
            &path.display().to_string(),
            DB_BYTES,
        ))
    };
    for suffix in ["-journal", "-wal", "-shm"] {
        let mut sidecar = path.as_os_str().to_owned();
        sidecar.push(suffix);
        if !git_entry_missing(Path::new(&sidecar)) {
            return Ok(None);
        }
    }
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Some(vec![])),
        Ok(metadata) if metadata.is_file() && metadata.nlink() == 1 => {
            if metadata.len() > DB_BYTES {
                return Err(db_limit());
            }
        }
        _ => return Ok(None),
    }
    let Ok(connection) = open_account_reader(path) else {
        return Ok(None);
    };

    // Interrupt SQLite even when preparing or sorting has yet to yield a row.
    // Keep interrupting until the reader exits, including between statements.
    let interrupt = connection.get_interrupt_handle();
    let (done, stopped) = mpsc::channel::<()>();
    let deadline = Instant::now() + QUERY_TIMEOUT;
    let watchdog = thread::spawn(move || {
        if stopped.recv_timeout(deadline.saturating_duration_since(Instant::now()))
            == Err(RecvTimeoutError::Timeout)
        {
            loop {
                interrupt.interrupt();
                if stopped.recv_timeout(Duration::from_millis(1)) != Err(RecvTimeoutError::Timeout)
                {
                    break;
                }
            }
        }
    });
    let jobs = (|| {
        // Measure SQLite's opened database before reading the ledger schema or rows.
        let Ok(pages) =
            connection.pragma_query_value(None, "page_count", |row| row.get::<_, u32>(0))
        else {
            return Ok(None);
        };
        let Ok(page_bytes) =
            connection.pragma_query_value(None, "page_size", |row| row.get::<_, u32>(0))
        else {
            return Ok(None);
        };
        if u64::from(pages) * u64::from(page_bytes) > DB_BYTES {
            return Err(db_limit());
        }
        match stored_jobs(&connection, root) {
            Ok(jobs) => Ok(jobs),
            Err(rusqlite::Error::FromSqlConversionFailure(_, _, error))
                if error
                    .downcast_ref::<std::io::Error>()
                    .is_some_and(|error| error.kind() == ErrorKind::FileTooLarge) =>
            {
                Err(err(error))
            }
            Err(_) => Ok(None),
        }
    })();
    drop(done);
    let _ = watchdog.join();
    if Instant::now() >= deadline {
        return Err(format!("{} query exceeds 10 seconds", path.display()));
    }
    jobs
}

#[cfg(unix)]
fn stored_jobs(db: &Connection, root: &str) -> rusqlite::Result<Option<Vec<Job>>> {
    let supported: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_list('jobs')
         WHERE schema='main' AND name='jobs' COLLATE NOCASE AND type='table')
         AND NOT EXISTS(SELECT 1 FROM sqlite_master WHERE type='trigger')",
        [],
        |row| row.get(0),
    )?;
    if !supported {
        return Ok(None);
    }
    let mut statement = db.prepare("PRAGMA table_xinfo(jobs)")?;
    let columns = statement
        .query_map([], |row| {
            Ok((row.get::<_, String>(1)?, row.get::<_, i64>(6)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let required = [
        "job_id",
        "repo_root",
        "status",
        "started_at",
        "completed_at",
        "timeout_seconds",
    ];
    if !required.iter().all(|member| {
        columns
            .iter()
            .any(|(name, hidden)| name.eq_ignore_ascii_case(member) && *hidden == 0)
    }) || columns
        .iter()
        .any(|(name, hidden)| name == "ai_run_metadata" && *hidden != 0)
    {
        return Ok(None);
    }
    // Bound the saved pin even on rows that the scope predicate will exclude.
    let mut scope = db.prepare("SELECT repo_root FROM jobs")?;
    let mut rows = scope.query([])?;
    while let Some(row) = rows.next()? {
        check_job_text(row, 0, "repo_root")?;
    }
    let jobs = read_jobs(db, Some(root))?;
    if jobs.iter().any(|job| {
        job.metadata.as_deref().is_some_and(|text| {
            !serde_json::from_str::<Value>(text)
                .is_ok_and(|value| value.is_null() || value.is_object())
        })
    }) {
        return Ok(None);
    }
    Ok(Some(jobs))
}

fn job_text(
    row: &rusqlite::Row<'_>,
    index: usize,
    member: &str,
    account: bool,
) -> rusqlite::Result<Option<String>> {
    #[cfg(not(unix))]
    let _ = (member, account);
    #[cfg(unix)]
    if account {
        check_job_text(row, index, member)?;
    }
    row.get(index)
}

#[cfg(unix)]
fn check_job_text(row: &rusqlite::Row<'_>, index: usize, member: &str) -> rusqlite::Result<()> {
    if let rusqlite::types::ValueRef::Text(text) = row.get_ref(index)? {
        const TEXT_BYTES: u64 = 65_536;
        if text.len() as u64 > TEXT_BYTES {
            return Err(rusqlite::Error::FromSqlConversionFailure(
                index,
                rusqlite::types::Type::Text,
                Box::new(crate::account_executor::file_limit(member, TEXT_BYTES)),
            ));
        }
    }
    Ok(())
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
    #[cfg(unix)]
    git_dir: Option<PathBuf>,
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
    if !mode.account() {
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
        let runtime_present = if mode.account() {
            fs::symlink_metadata(&runtime).is_ok()
        } else {
            runtime.exists() || link(&runtime)
        };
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
                    #[cfg(unix)]
                    git_dir: None,
                    branch: branch.trim_start_matches("refs/heads/").into(),
                    id: id.into(),
                });
            }
        }
    }
    result.sort_by(|a, b| a.display.cmp(&b.display));
    Ok(result)
}
#[cfg(unix)]
fn real_directory(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_dir())
}

#[cfg(unix)]
fn git_entry_missing(path: &Path) -> bool {
    matches!(fs::symlink_metadata(path), Err(error) if error.kind() == std::io::ErrorKind::NotFound)
}

#[cfg(unix)]
fn bounded_git(command: &mut Command) -> std::io::Result<Output> {
    use std::{
        io::{self, Read},
        os::{fd::OwnedFd, unix::net::UnixStream},
        process::Stdio,
        thread,
        time::{Duration, Instant},
    };

    const OUTPUT_BYTES: u64 = 1_048_576;
    const TIMEOUT: Duration = Duration::from_secs(10);
    let (mut stdout, child_stdout) = UnixStream::pair()?;
    let (mut stderr, child_stderr) = UnixStream::pair()?;
    stdout.set_nonblocking(true)?;
    stderr.set_nonblocking(true)?;
    let mut child = command
        .stdin(Stdio::null())
        .stdout(OwnedFd::from(child_stdout))
        .stderr(OwnedFd::from(child_stderr))
        .spawn()?;
    // Command retains its copies of the descriptors across spawn.
    command.stdout(Stdio::null()).stderr(Stdio::null());
    let deadline = Instant::now() + TIMEOUT;
    let result = (|| {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let mut eof = [false; 2];
        let mut buffer = [0; 8192];
        loop {
            if Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "git exceeds 10 seconds",
                ));
            }
            let mut progress = false;
            for (index, (stream, bytes)) in [(&mut stdout, &mut out), (&mut stderr, &mut err)]
                .into_iter()
                .enumerate()
            {
                if eof[index] {
                    continue;
                }
                match stream.read(&mut buffer) {
                    Ok(0) => eof[index] = true,
                    Ok(size) => {
                        bytes.extend_from_slice(&buffer[..size]);
                        progress = true;
                    }
                    Err(error)
                        if matches!(
                            error.kind(),
                            io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                        ) => {}
                    Err(error) => return Err(error),
                }
            }
            if (out.len() + err.len()) as u64 > OUTPUT_BYTES {
                return Err(crate::account_executor::file_limit(
                    "git output",
                    OUTPUT_BYTES,
                ));
            }
            if eof == [true, true]
                && let Some(status) = child.try_wait()?
            {
                return Ok(Output {
                    status,
                    stdout: out,
                    stderr: err,
                });
            }
            if !progress {
                thread::sleep(Duration::from_millis(2));
            }
        }
    })();
    if result.is_err() {
        let _ = child.kill();
        child.wait()?;
    }
    result
}

#[cfg(unix)]
pub(crate) struct AccountScan {
    entries: usize,
}

#[cfg(unix)]
impl AccountScan {
    pub(crate) fn new() -> Self {
        Self { entries: 0 }
    }

    pub(crate) fn entry(&mut self, directory: &Path) -> Result<()> {
        self.entries += 1;
        if self.entries > 10_000 {
            return Err(format!(
                "{} scan exceeds 10000 entries",
                directory.display()
            ));
        }
        Ok(())
    }

    fn depth(&self, directory: &Path, depth: usize) -> Result<()> {
        if depth > 4 {
            return Err(format!("{} scan exceeds depth 4", directory.display()));
        }
        Ok(())
    }
}

#[cfg(unix)]
#[derive(Clone, Copy)]
pub(crate) enum GitMetadataTree {
    Sweep { omit_registrations: bool },
    Objects,
    Refs,
}

#[cfg(unix)]
pub(crate) fn scan_git_metadata(
    path: &Path,
    tree: GitMetadataTree,
    scan: &mut AccountScan,
) -> Result<bool> {
    if !matches!(tree, GitMetadataTree::Sweep { .. }) {
        match fs::symlink_metadata(path) {
            Ok(metadata) if metadata.is_dir() => scan.entry(path)?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(true),
            _ => return Ok(false),
        }
    }
    let object_files = matches!(tree, GitMetadataTree::Objects);
    scan_git_metadata_entries(path, tree, object_files, scan, 0)
}

#[cfg(unix)]
fn scan_git_metadata_entries(
    path: &Path,
    tree: GitMetadataTree,
    object_files: bool,
    scan: &mut AccountScan,
    depth: usize,
) -> Result<bool> {
    use std::os::unix::fs::MetadataExt;

    let sweep = matches!(tree, GitMetadataTree::Sweep { .. });
    if sweep {
        scan.depth(path, depth)?;
    }
    let omit_registrations = depth == 0
        && matches!(
            tree,
            GitMetadataTree::Sweep {
                omit_registrations: true
            }
        );
    let transient_refs = matches!(tree, GitMetadataTree::Refs);
    let Ok(entries) = fs::read_dir(path) else {
        return Ok(false);
    };
    for entry in entries {
        scan.entry(path)?;
        let Ok(entry) = entry else {
            return Ok(false);
        };
        let name = entry.file_name();
        // Even with optional locks disabled, status refreshes a shared index's mtime.
        if sweep
            && depth == 0
            && name
                .as_encoded_bytes()
                .get(..b"sharedindex.".len())
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"sharedindex."))
        {
            return Ok(false);
        }
        if (omit_registrations && name == "worktrees")
            || (transient_refs && name.as_encoded_bytes().ends_with(b".lock"))
        {
            continue;
        }
        let path = entry.path();
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if transient_refs && error.kind() == std::io::ErrorKind::NotFound => {
                continue;
            }
            Err(_) => return Ok(false),
        };
        if metadata.is_dir() {
            let object_files =
                (omit_registrations && name == "objects") || (object_files && name != "info");
            if !scan_git_metadata_entries(&path, tree, object_files, scan, depth + 1)? {
                return Ok(false);
            }
        } else if !metadata.is_file() || (!object_files && metadata.nlink() != 1) {
            return Ok(false);
        }
    }
    Ok(true)
}

#[cfg(unix)]
fn metadata_text(path: &Path, member: &str, limit: u64) -> Result<Option<String>> {
    match crate::account_executor::sweep_file(path, member, limit) {
        Ok(bytes) => Ok(bytes.and_then(|bytes| String::from_utf8(bytes).ok())),
        Err(error) if error.kind() == std::io::ErrorKind::FileTooLarge => Err(err(error)),
        Err(_) => Ok(None),
    }
}

#[cfg(unix)]
fn local_git_head(head: &str) -> bool {
    let head = head.trim_end_matches(['\r', '\n']);
    if let Some(reference) = head.strip_prefix("ref: refs/") {
        return !reference.is_empty()
            && !reference.contains("..")
            && reference.split('/').all(|part| {
                !part.is_empty()
                    && !part.starts_with('.')
                    && !part.ends_with(".lock")
                    && !part.bytes().any(|c| {
                        c <= b' '
                            || matches!(c, 127 | b'~' | b'^' | b':' | b'?' | b'*' | b'[' | b'\\')
                    })
            })
            && !reference.contains("@{")
            && !reference.ends_with('.');
    }
    head.len() == 40 && head.bytes().all(|c| c.is_ascii_hexdigit())
}

#[cfg(unix)]
pub(crate) fn account_git_allowed(repo: &Path, scan: &mut AccountScan) -> Result<bool> {
    let git = repo.join(".git");
    if !real_directory(&git)
        || !scan_git_metadata(
            &git,
            GitMetadataTree::Sweep {
                omit_registrations: true,
            },
            scan,
        )?
        || !real_directory(&git.join("objects"))
        || !real_directory(&git.join("refs"))
        || !git_entry_missing(&git.join("commondir"))
        || !git_entry_missing(&git.join("objects/info/alternates"))
        || !git_entry_missing(&git.join("objects/info/http-alternates"))
        || !metadata_text(&git.join("HEAD"), ".git/HEAD", 4096)?
            .is_some_and(|head| local_git_head(&head))
        || metadata_text(&git.join("config"), ".git/config", 65_536)?.is_none()
    {
        return Ok(false);
    }
    // This command only parses the named file and does not expand includes.
    let Some(result) = account_git(
        repo,
        &git,
        &[
            "config",
            "--no-includes",
            "--null",
            "--list",
            "--file",
            ".git/config",
        ],
    )?
    else {
        return Ok(false);
    };
    let boolean = |value: &str| {
        matches!(
            value.to_ascii_lowercase().as_str(),
            "" | "true" | "false" | "yes" | "no" | "on" | "off" | "0" | "1"
        )
    };
    Ok(result.status.success()
        && String::from_utf8(result.stdout).is_ok_and(|config| {
            config.split_terminator('\0').all(|record| {
                let (key, value) = record.split_once('\n').unwrap_or((record, ""));
                match key {
                    "core.repositoryformatversion" => value == "0",
                    "core.bare" => matches!(
                        value.to_ascii_lowercase().as_str(),
                        "false" | "no" | "off" | "0"
                    ),
                    "core.filemode"
                    | "core.logallrefupdates"
                    | "core.ignorecase"
                    | "core.precomposeunicode"
                    | "core.symlinks" => boolean(value),
                    "user.name" | "user.email" => true,
                    _ => false,
                }
            })
        }))
}

#[cfg(unix)]
fn account_git(root: &Path, git_dir: &Path, args: &[&str]) -> Result<Option<Output>> {
    use std::io::ErrorKind;

    match bounded_git(
        crate::account_executor::sweep_git()
            .current_dir(root)
            .arg("--git-dir")
            .arg(git_dir)
            .arg("--work-tree")
            .arg(root)
            .args(args),
    ) {
        Ok(output) => Ok(Some(output)),
        Err(error) if matches!(error.kind(), ErrorKind::FileTooLarge | ErrorKind::TimedOut) => {
            Err(err(error))
        }
        Err(_) => Ok(None),
    }
}

#[cfg(unix)]
fn has_no_nested_checkout(directory: &Path, depth: usize, scan: &mut AccountScan) -> Result<bool> {
    scan.depth(directory, depth)?;
    if depth != 0 && !git_entry_missing(&directory.join(".git")) {
        return Ok(false);
    }
    let Ok(entries) = fs::read_dir(directory) else {
        return Ok(false);
    };
    for entry in entries {
        scan.entry(directory)?;
        let Ok(entry) = entry else {
            return Ok(false);
        };
        let Ok(kind) = entry.file_type() else {
            return Ok(false);
        };
        if entry.file_name() != ".git"
            && kind.is_dir()
            && !has_no_nested_checkout(&entry.path(), depth + 1, scan)?
        {
            return Ok(false);
        }
    }
    Ok(true)
}

#[cfg(unix)]
fn account_worktree(
    reserved: &Path,
    registration: &Path,
    scan: &mut AccountScan,
) -> Result<Option<Worktree>> {
    let name = registration.file_name().and_then(|name| name.to_str());
    if !name.is_some_and(|name| !name.contains(['\r', '\n']))
        || !real_directory(registration)
        || !scan_git_metadata(
            registration,
            GitMetadataTree::Sweep {
                omit_registrations: false,
            },
            scan,
        )?
    {
        return Ok(None);
    }
    let Some(gitdir) = metadata_text(&registration.join("gitdir"), "registration gitdir", 4096)?
    else {
        return Ok(None);
    };
    let marker = Path::new(gitdir.trim_end_matches('\n'));
    let Some(tree) = marker.parent() else {
        return Ok(None);
    };
    let Some(id) = tree.file_name().and_then(|name| name.to_str()) else {
        return Ok(None);
    };
    // Check the registered spelling before probing any worktree path.
    if !identity(id)
        || marker.as_os_str() != reserved.join(id).join(".git").as_os_str()
        || !real_directory(tree)
    {
        return Ok(None);
    }
    let marker_contents = metadata_text(marker, "worktree .git file", 4096)?;
    let common = metadata_text(
        &registration.join("commondir"),
        "registration commondir",
        4096,
    )?;
    let head = metadata_text(&registration.join("HEAD"), "registration HEAD", 4096)?;
    let branch = format!("refs/heads/mir-dispatch/{id}");
    if marker_contents
        .as_deref()
        .and_then(|value| value.trim_end_matches('\n').strip_prefix("gitdir: "))
        != registration.to_str()
        || common.as_deref().map(|value| value.trim_end_matches('\n')) != Some("../..")
        || head.as_deref().map(|value| value.trim_end_matches('\n'))
            != Some(format!("ref: {branch}").as_str())
        || !has_no_nested_checkout(tree, 0, scan)?
    {
        return Ok(None);
    }
    Ok(Some(Worktree {
        path: tree.to_owned(),
        display: tree.to_owned(),
        registered: tree.to_owned(),
        git_dir: Some(registration.to_owned()),
        identity: None,
        branch,
        id: id.to_owned(),
    }))
}

#[cfg(unix)]
fn list_account(repo: &Path, scan: &mut AccountScan) -> Result<Vec<Worktree>> {
    let mir = repo.join(".mir");
    let reserved = mir.join("dispatch-worktrees");
    let registrations = repo.join(".git/worktrees");
    if !real_directory(&mir)
        || !crate::account_executor::mutation_parent_allowed(&mir, repo)
        || !real_directory(&reserved)
        || !real_directory(&registrations)
        || !crate::account_executor::mutation_parent_allowed(&reserved, repo)
    {
        return Ok(vec![]);
    }
    // Git's worktree listing can resolve worktree paths before filtering.
    // Read the local registrations so excluded paths are never visited.
    let mut worktrees = vec![];
    for entry in fs::read_dir(&registrations).map_err(err)? {
        scan.entry(&registrations)?;
        let entry = entry.map_err(err)?;
        if let Some(tree) = account_worktree(&reserved, &entry.path(), scan)? {
            worktrees.push(tree);
        }
    }
    worktrees.sort_by(|a, b| a.display.cmp(&b.display));
    Ok(worktrees)
}
#[cfg(unix)]
pub(crate) fn account_preview(
    repo: &Path,
    db: &Path,
    now: &str,
    grace_seconds: i64,
    retention_days: i64,
    scan: &mut AccountScan,
) -> Result<Option<(Value, Value)>> {
    let Some(jobs) = account_jobs(db, &wire(repo)?)? else {
        return Ok(None);
    };
    let worktrees = list_account(repo, scan)?;
    let mode = Mode::Account {
        jobs: &jobs,
        worktrees: &worktrees,
    };
    Ok(Some((
        sweep_state(repo, db, now, grace_seconds, mode, |_, _| Ok(()))?,
        sweep_artifacts(repo, db, now, retention_days, mode, |_, _| Ok(()))?,
    )))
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
    sweep_state(repo, db, now, grace_seconds, Mode::project(apply), observer)
}

fn sweep_state(
    repo: &Path,
    db: &Path,
    now: &str,
    grace_seconds: i64,
    mode: Mode,
    mut observer: impl FnMut(&str, &Path) -> Result<()>,
) -> Result<Value> {
    let apply = matches!(mode, Mode::Project { apply: true, .. });
    let (repo, db) = mode.paths(repo, db)?;
    let ledger = Ledger::open(&db, mode)?;
    let jobs = ledger.jobs(mode)?;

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
    #[cfg(unix)]
    let listed = if let Mode::Account { worktrees, .. } = mode {
        Ok(worktrees.to_vec())
    } else {
        list(&repo)
    };
    #[cfg(not(unix))]
    let listed = list(&repo);
    let worktrees = match listed {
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
    sweep_artifacts(
        repo,
        db,
        now,
        retention_days,
        Mode::project(apply),
        observer,
    )
}

fn sweep_artifacts(
    repo: &Path,
    db: &Path,
    now: &str,
    retention_days: i64,
    mode: Mode,
    mut observer: impl FnMut(&str, &Path) -> Result<()>,
) -> Result<Value> {
    let apply = matches!(mode, Mode::Project { apply: true, .. });
    if retention_days < 0 {
        return Err("artifact_retention_days must be a non-negative integer".into());
    }
    let (repo, db) = mode.paths(repo, db)?;
    let receipt_at = receipt_time(now)?;
    let floor =
        timestamp(now).ok_or("invalid now")? - i128::from(retention_days) * 86400 * 1_000_000;
    let tasks = repo.join("tasks");
    let root = tasks.join("dispatch");
    let mut expired = vec![];
    let mut removed = vec![];
    let mut errors = vec![];
    #[cfg(unix)]
    let tasks_allowed = !mode.account()
        || (real_directory(&tasks)
            && crate::account_executor::mutation_parent_allowed(&tasks, &repo));
    #[cfg(not(unix))]
    let tasks_allowed = true;
    if link(&tasks) || (tasks_allowed && link(&root)) {
        return Ok(
            json!({"retention_days":retention_days,"expired":[],"removed":[],"errors":["artifact root is a symlink"]}),
        );
    }
    #[cfg(unix)]
    let probe_artifacts = !mode.account()
        || (tasks_allowed
            && real_directory(&root)
            && crate::account_executor::mutation_parent_allowed(&root, &repo));
    #[cfg(not(unix))]
    let probe_artifacts = true;
    let ledger = Ledger::open(&db, mode)?;
    let jobs = ledger.jobs(mode)?;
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
        if completed >= floor || !probe_artifacts {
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
            #[cfg(unix)]
            if mode.account() && !crate::account_executor::mutation_parent_allowed(&path, &repo) {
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
