//! Connection and migration parity with memory/store.py (explicit bundled vec loading).
//! BORROWED-FROM: codenamev/claude_memory@d0e523cd06d6adeae4744d89736f79564d9db41d
//! lib/claude_memory/store/sqlite_store.rb#SqliteStore (MIT).
use super::migration_head::{ARCHIVE_GLOBS, Kind, look};
use rusqlite::{Connection as Sqlite, OpenFlags, Transaction, TransactionBehavior};
use std::{
    ffi::CString,
    fmt,
    path::{Path, PathBuf},
    time::Duration,
};

mod access;
pub mod ledger;
mod link;
pub use access::{MemoryLease, MemoryLock, MemoryMode};
pub use link::admit;

#[derive(Debug)]
pub enum Error {
    Sql(rusqlite::Error),
    Io(std::io::Error),
    Nul(std::ffi::NulError),
    InvalidAlias(String),
    Snapshot(&'static str),
    /// The line of a refused migration.
    Migration(String),
}
impl Error {
    pub fn python_hierarchy(&self) -> Vec<&'static str> {
        let mut classes = vec![self.python_class()];
        if matches!(self, Self::Snapshot(_)) {
            classes.push("RuntimeError");
        }
        classes.extend(["Exception", "BaseException", "object"]);
        classes
    }
    pub fn python_class(&self) -> &'static str {
        match self {
            Self::Sql(rusqlite::Error::MultipleStatement) => "ProgrammingError",
            Self::Sql(rusqlite::Error::SqliteFailure(e, _))
                if e.code == rusqlite::ErrorCode::NotADatabase =>
            {
                "DatabaseError"
            }
            Self::Sql(rusqlite::Error::SqliteFailure(e, _))
                if e.code == rusqlite::ErrorCode::ConstraintViolation =>
            {
                "IntegrityError"
            }
            Self::Sql(_) => "OperationalError",
            Self::Io(_) => "OSError",
            Self::Nul(_) => "ValueError",
            Self::InvalidAlias(_) => "ValueError",
            Self::Snapshot(_) => "ReadOnlySnapshotUnavailable",
            Self::Migration(_) => "RuntimeError",
        }
    }
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sql(rusqlite::Error::SqliteFailure(e, _))
                if e.code == rusqlite::ErrorCode::CannotOpen =>
            {
                f.write_str("unable to open database file")
            }
            Self::Sql(e) => e.fmt(f),
            Self::Io(e) => e.fmt(f),
            Self::Nul(_) => f.write_str("embedded null character"),
            Self::InvalidAlias(alias) => write!(f, "invalid SQL alias: {alias}"),
            Self::Snapshot(message) => f.write_str(message),
            Self::Migration(line) => f.write_str(line.trim_end()),
        }
    }
}
impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(match self {
            Self::Sql(e) => e,
            Self::Io(e) => e,
            Self::Nul(e) => e,
            Self::InvalidAlias(_) | Self::Snapshot(_) | Self::Migration(_) => return None,
        })
    }
}
impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Self::Sql(e)
    }
}
impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}
pub struct Connection {
    pub conn: Sqlite,
    pub vec_available: bool,
    pub vec_reason: &'static str,
    vec_error: Option<String>,
    writer: Option<Writer>,
}
impl Connection {
    /// The lease of the next write, for a connection from `connect_sync`. Take it before
    /// the transaction and keep it until after the commit. Other connections need none.
    pub(crate) fn write_lease(&self) -> Result<Option<MemoryLease>, Error> {
        self.writer.as_ref().map_or(Ok(None), Writer::lease)
    }
    /// True after `write_lease` failed: a later write would wait and fail as well.
    pub(crate) fn lease_refused(&self) -> bool {
        self.writer.as_ref().is_some_and(|w| w.refused.get())
    }
    /// Optional Python-compatible reason; the legacy field remains caller-compatible.
    pub fn vec_reason(&self) -> Option<&str> {
        if self.vec_available {
            None
        } else {
            Some(self.vec_error.as_deref().unwrap_or(self.vec_reason))
        }
    }
}
#[derive(Clone, Copy)]
pub enum VecLoading {
    Disabled,
    Bundled,
    /// Inject unavailable loading without process-global state, as in the Python oracle.
    Unavailable(&'static str),
}
pub struct ConnectOptions {
    pub timeout: Option<f64>,
    pub vec_loading: VecLoading,
}
impl From<Option<f64>> for ConnectOptions {
    fn from(timeout: Option<f64>) -> Self {
        Self {
            timeout,
            vec_loading: VecLoading::Disabled,
        }
    }
}
// Register only on this connection; no global extension or dynamic loading permission.
#[allow(unsafe_code)]
fn load_sqlite_vec(conn: &Sqlite) -> Result<(), rusqlite::Error> {
    type Init = unsafe extern "C" fn(
        *mut rusqlite::ffi::sqlite3,
        *mut *mut std::ffi::c_char,
        *const rusqlite::ffi::sqlite3_api_routines,
    ) -> std::ffi::c_int;
    let mut message: *mut std::ffi::c_char = std::ptr::null_mut();
    // SAFETY: sqlite-vec 0.1.9 exports this exact C ABI but declares an untyped symbol.
    // Its crate builds SQLITE_CORE, so pApi is unused. On failure the init writes an
    // sqlite3_mprintf string through pzErrMsg, which points at the live local `message`.
    // The connection owns a live handle, used synchronously with no outstanding statements.
    let rc = unsafe {
        let init: Init = std::mem::transmute(sqlite_vec::sqlite3_vec_init as *const ());
        init(conn.handle(), &mut message, std::ptr::null())
    };
    let detail = (!message.is_null()).then(|| {
        // SAFETY: a non-null message is a NUL-terminated sqlite3_mprintf allocation that
        // this function owns; it is copied once and then released with sqlite3_free.
        unsafe {
            let text = std::ffi::CStr::from_ptr(message)
                .to_string_lossy()
                .into_owned();
            rusqlite::ffi::sqlite3_free(message.cast());
            text
        }
    });
    if rc == rusqlite::ffi::SQLITE_OK {
        Ok(())
    } else {
        Err(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rc),
            detail,
        ))
    }
}
pub fn connect(path: &Path, options: impl Into<ConnectOptions>) -> Result<Connection, Error> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let conn = Sqlite::open_with_flags(
        own_name(path)?,
        OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    configure(conn, options.into())
}

fn configure(conn: Sqlite, options: ConnectOptions) -> Result<Connection, Error> {
    let ConnectOptions {
        timeout,
        vec_loading,
    } = options;
    conn.busy_timeout(wait(timeout))?;
    conn.execute_batch(
        "PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA foreign_keys=ON;",
    )?;
    Ok(with_vectors(conn, vec_loading))
}

fn wait(timeout: Option<f64>) -> Duration {
    Duration::from_millis((timeout.unwrap_or(5.0).max(0.0) * 1000.0) as u64)
}

fn with_vectors(conn: Sqlite, vec_loading: VecLoading) -> Connection {
    let (vec_available, vec_reason, vec_error) = match vec_loading {
        VecLoading::Disabled => (false, "vec loading disabled by caller", None),
        VecLoading::Unavailable(reason) => (false, reason, None),
        VecLoading::Bundled => match load_sqlite_vec(&conn) {
            Ok(()) => (true, "", None),
            Err(e) => (
                false,
                "load_extension failed",
                Some(format!("load_extension failed: {e}")),
            ),
        },
    };
    Connection {
        conn,
        vec_available,
        vec_reason,
        vec_error,
        writer: None,
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationEntry {
    pub version: String,
    pub name: String,
    pub body: String,
}
pub fn migrations() -> Vec<MigrationEntry> {
    macro_rules! embedded {
        ($($name:literal),*) => { vec![$(MigrationEntry {
            version: $name[..3].into(), name: $name.into(),
            body: include_str!(concat!(
                "../../../../../src/mir/core/engine/memory/migrations/", $name
            )).into(),
        }),*] };
    }
    embedded!(
        "001_initial.sql",
        "002_metaswarm_fields.sql",
        "003_mir_additions.sql",
        "004_indexes_and_search.sql",
        "014_canonicalize_predicates.sql",
        "015_external_store.sql",
        "016_mir_sign_nonces.sql",
        "017_adr53_context_metadata.sql",
        "018_external_archive_history_globs.sql",
        "019_vec_index_meta.sql"
    )
}
pub fn discover(root: &Path) -> Result<Vec<MigrationEntry>, Error> {
    let pattern = regex::Regex::new(r"^([0-9]{3})_[a-z0-9_]+\.sql$")
        .map_err(|e| Error::Io(std::io::Error::other(e)))?;
    let mut entries = Vec::new();
    for entry in std::fs::read_dir(root)? {
        let entry = entry?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| std::io::Error::other("non-UTF-8 migration filename"))?;
        if let Some(m) = pattern.captures(&name) {
            entries.push(MigrationEntry {
                version: m[1].into(),
                name,
                body: std::fs::read_to_string(entry.path())?,
            });
        }
    }
    entries.sort_by(|a, b| a.version.cmp(&b.version));
    Ok(entries)
}
pub const SCHEMA_MIGRATIONS_DDL: &str = concat!(
    "CREATE TABLE IF NOT EXISTS schema_migrations (\n  version    TEXT PRIMARY KEY,\n",
    "  name       TEXT NOT NULL,\n  applied_at TEXT NOT NULL\n);"
);
pub fn complete_statements(body: &str) -> Result<Vec<String>, Error> {
    let (mut buffer, mut statements) = (String::new(), Vec::new());
    for line in body.split_inclusive('\n') {
        buffer.push_str(line);
        if complete(&buffer)? {
            statements.push(buffer.trim().into());
            buffer.clear();
        }
    }
    if !buffer.trim().is_empty() {
        statements.push(buffer.trim().into());
    }
    Ok(statements)
}
// SQLite's trigger-aware parser avoids a second SQL grammar. No connection access.
#[allow(unsafe_code)]
fn complete(sql: &str) -> Result<bool, Error> {
    let text = CString::new(sql).map_err(Error::Nul)?;
    // SAFETY: text owns a NUL-terminated buffer alive for this synchronous call.
    Ok(unsafe { rusqlite::ffi::sqlite3_complete(text.as_ptr()) } != 0)
}
pub fn apply_entries(conn: &Sqlite, entries: &[MigrationEntry]) -> Result<Vec<String>, Error> {
    if !conn.is_autocommit() {
        conn.execute_batch("COMMIT")?;
    }
    conn.execute_batch(SCHEMA_MIGRATIONS_DDL)?;
    let before = applied_versions(conn)?;
    let mut applied = Vec::new();
    for m in entries.iter().filter(|m| !before.contains(&m.version)) {
        // Another session can have applied it since the look above.
        let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
        if applied_versions(&tx)?.contains(&m.version) {
            continue;
        }
        run_statements(&tx, m)?;
        record(&tx, m)?;
        tx.commit()?;
        applied.push(m.version.clone());
    }
    Ok(applied)
}
fn applied_versions(conn: &Sqlite) -> Result<std::collections::HashSet<String>, Error> {
    let mut statement = conn.prepare("SELECT version FROM schema_migrations")?;
    let versions = statement.query_map([], |r| r.get(0))?;
    Ok(versions.collect::<Result<_, _>>()?)
}
fn run_statements(conn: &Sqlite, m: &MigrationEntry) -> Result<(), Error> {
    for statement in complete_statements(&m.body)? {
        conn.execute(&statement, [])?;
    }
    Ok(())
}
fn record(conn: &Sqlite, m: &MigrationEntry) -> Result<(), Error> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(std::io::Error::other)?;
    conn.execute(
        concat!(
            "INSERT INTO schema_migrations(version, name, applied_at) VALUES (?, ?, ",
            "strftime('%Y-%m-%dT%H:%M:%S', ?, 'unixepoch') || printf('.%06d+00:00', ?))"
        ),
        rusqlite::params![
            m.version,
            m.name,
            now.as_secs().to_string(),
            now.subsec_micros()
        ],
    )?;
    Ok(())
}
/// Brings a store to the last migration in one transaction. `Error::Migration` is a refusal and
/// wrote nothing. A store that needs nothing is not locked.
pub fn apply_migrations(conn: &Sqlite) -> Result<Vec<String>, Error> {
    if !conn.is_autocommit() {
        conn.execute_batch("COMMIT")?;
    }
    let entries = migrations();
    let kind = look(conn)?.map_err(Error::Migration)?;
    if kind == Kind::Common && conn.table_exists(None, "schema_migrations")? {
        let before = applied_versions(conn)?;
        if entries.iter().all(|m| before.contains(&m.version)) {
            return Ok(Vec::new());
        }
    }
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    // Another session can have changed the store since that look.
    let kind = look(&tx)?.map_err(Error::Migration)?;
    tx.execute_batch(SCHEMA_MIGRATIONS_DDL)?;
    let before = applied_versions(&tx)?;
    let mut applied = Vec::new();
    for m in &entries {
        let renamed = kind == Kind::Harness018 && m.name == ARCHIVE_GLOBS;
        if !renamed && before.contains(&m.version) {
            continue;
        }
        run_statements(&tx, m)?;
        if renamed {
            // The row stays in its place: `ledger` checks the order.
            tx.execute(
                "UPDATE schema_migrations SET name=?1 WHERE version=?2",
                [&m.name, &m.version],
            )?;
        } else {
            record(&tx, m)?;
        }
        applied.push(m.version.clone());
    }
    tx.commit()?;
    Ok(applied)
}

/// One existing database of a known kind, held under the exclusive memory lease: exactly 017, 018 of
/// either Mir program, or 019.
pub struct ExistingDatabase {
    lease: MemoryLease,
    admitted: SnapshotState,
    /// No sidecar holds data, so an immutable reader sees the whole database.
    quiet: bool,
    current: bool,
}

/// Admits the controlled upgrade. It creates no database, changes none, and refuses
/// every ledger that `ledger::inspect` does not know, whatever its highest version is.
pub fn admit_existing(path: &Path, lock_root: &Path) -> Result<ExistingDatabase, Error> {
    let target = admit(path)?;
    let path = target.as_deref().unwrap_or(path);
    let lease = MemoryLock::open(path, lock_root, MemoryMode::Write)?.acquire(wait(None))?;
    let path = lease.database();
    let admitted = immutable_snapshot_state(path)?;
    let quiet = check_snapshot(&admitted, &admitted).is_ok();
    // An ordinary reader leaves new sidecars beside a closed WAL database. The bundled
    // SQLite reads this URI under any open flags; another build would refuse the name.
    let target = if quiet {
        immutable_uri(path).into()
    } else {
        path.to_owned()
    };
    let current = ledger::admit(&target)?;
    Ok(ExistingDatabase {
        lease,
        admitted,
        quiet,
        current,
    })
}

impl ExistingDatabase {
    /// Opens the admitted file, never a new or another one. An exact 019 opens read-only,
    /// so that `apply_migrations` on it cannot write. Drop the connection before `self`.
    pub fn connect(&self, vec_loading: VecLoading) -> Result<Connection, Error> {
        let path = self.lease.database();
        let open = |mode| Sqlite::open_with_flags(path, mode | OpenFlags::SQLITE_OPEN_NO_MUTEX);
        let conn = match (self.current, self.quiet) {
            (false, _) => open(OpenFlags::SQLITE_OPEN_READ_WRITE)?,
            (true, true) => open_immutable(path)?,
            (true, false) => open(OpenFlags::SQLITE_OPEN_READ_ONLY)?,
        };
        // SQLite has the file but has read nothing. `configure` can change its journal mode.
        let same = immutable_snapshot_state(path).is_ok_and(|now| now == self.admitted);
        if !same || self.lease.verify().is_err() {
            return Err(Error::Snapshot(
                "memory.db changed between admission and open",
            ));
        }
        if self.current {
            return Ok(with_vectors(conn, vec_loading));
        }
        configure(
            conn,
            ConnectOptions {
                timeout: None,
                vec_loading,
            },
        )
    }
}

pub fn schema_version(conn: &Sqlite) -> Result<Option<String>, Error> {
    Ok(
        conn.query_row("SELECT MAX(version) FROM schema_migrations", [], |r| {
            r.get(0)
        })?,
    )
}
pub fn latest_schema_version() -> Option<String> {
    migrations().last().map(|m| m.version.clone())
}
/// 018 is read and written like the last one: it lacks only a table that no command here uses.
pub fn is_supported_schema(version: Option<&str>) -> bool {
    version == Some("018") || version == latest_schema_version().as_deref()
}

pub fn current_fact_filter_sql(alias: &str) -> Result<String, Error> {
    if !alias
        .bytes()
        .enumerate()
        .all(|(i, b)| b == b'_' || b.is_ascii_alphabetic() || (i > 0 && b.is_ascii_digit()))
        || alias.is_empty()
    {
        return Err(Error::InvalidAlias(crate::executor_execute::repr(alias)));
    }
    Ok(format!(
        concat!(
            "AND NOT EXISTS (\n",
            "      SELECT 1 FROM facts terminal\n",
            "       WHERE terminal.subject_entity_id = {alias}.subject_entity_id\n",
            "         AND terminal.predicate = 'status' AND terminal.status = 'active'\n",
            "         AND terminal.polarity = 'asserted' AND (\n",
            "           lower(trim(terminal.object_literal)) IN ('archived', 'rejected', ",
            "'superseded', 'superseded-design', 'historical', 'historical-snapshot', ",
            "'historical-manual-snapshot', 'historical-ledger', 'applied-ledger-v1', ",
            "'done')\n",
            "           OR lower(trim(terminal.object_literal)) LIKE 'historical%'\n",
            "           OR lower(trim(terminal.object_literal)) LIKE 'superseded%'\n",
            "         ))",
        ),
        alias = alias
    ))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SnapshotFileState {
    device: u64,
    inode: u64,
    size: u64,
    mtime_ns: i128,
    ctime_ns: i128,
}
impl SnapshotFileState {
    pub fn inode(&self) -> u64 {
        self.inode
    }
    pub fn size(&self) -> u64 {
        self.size
    }
    pub fn fields(&self) -> [&'static str; 5] {
        ["device", "inode", "size", "mtime_ns", "ctime_ns"]
    }
}
#[cfg(unix)]
pub fn snapshot_file_state(path: &Path) -> Result<Option<SnapshotFileState>, Error> {
    let stat = match std::fs::metadata(path) {
        Ok(stat) => stat,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    Ok(Some(metadata_state(&stat)))
}
#[cfg(unix)]
fn metadata_state(stat: &std::fs::Metadata) -> SnapshotFileState {
    use std::os::unix::fs::MetadataExt;
    SnapshotFileState {
        device: stat.dev(),
        inode: stat.ino(),
        size: stat.len(),
        mtime_ns: i128::from(stat.mtime()) * 1_000_000_000 + i128::from(stat.mtime_nsec()),
        ctime_ns: i128::from(stat.ctime()) * 1_000_000_000 + i128::from(stat.ctime_nsec()),
    }
}
#[cfg(unix)]
pub fn snapshot_handle_state(file: &std::fs::File) -> Result<SnapshotFileState, Error> {
    Ok(metadata_state(&file.metadata()?))
}
// Python 3.12 stat uses creation time for ctime on Windows.
#[cfg(windows)]
pub fn snapshot_file_state(path: &Path) -> Result<Option<SnapshotFileState>, Error> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };
    let file = match std::fs::OpenOptions::new()
        .access_mode(0)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
    {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    snapshot_handle_state(&file).map(Some)
}
#[cfg(windows)]
#[allow(unsafe_code)] // The existing Win32 call borrows an owned file handle.
pub fn snapshot_handle_state(file: &std::fs::File) -> Result<SnapshotFileState, Error> {
    use std::os::windows::{fs::MetadataExt, io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    let stat = file.metadata()?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: file owns a live handle; info is writable for this synchronous call.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let ns = |ticks| (i128::from(ticks) - 116_444_736_000_000_000i128) * 100;
    Ok(SnapshotFileState {
        device: u64::from(info.dwVolumeSerialNumber),
        inode: (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
        size: stat.file_size(),
        mtime_ns: ns(stat.last_write_time()),
        ctime_ns: ns(stat.creation_time()),
    })
}
pub type SnapshotState = std::collections::BTreeMap<&'static str, Option<SnapshotFileState>>;
pub fn immutable_snapshot_state(path: &Path) -> Result<SnapshotState, Error> {
    let mut state = SnapshotState::new();
    for (key, suffix) in [("database", ""), ("wal", "-wal"), ("journal", "-journal")] {
        state.insert(key, suffixed_state(path, suffix)?);
    }
    Ok(state)
}
fn suffixed_state(path: &Path, suffix: &str) -> Result<Option<SnapshotFileState>, Error> {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    snapshot_file_state(Path::new(&name))
}
pub fn assert_immutable_snapshot_state(path: &Path, expected: &SnapshotState) -> Result<(), Error> {
    check_snapshot(&immutable_snapshot_state(path)?, expected)
}
const CHANGED: Error = Error::Snapshot(concat!(
    "immutable read refused because SQLite database or journal files changed ",
    "during the snapshot interval"
));
fn check_snapshot(current: &SnapshotState, expected: &SnapshotState) -> Result<(), Error> {
    for (key, message) in [
        (
            "wal",
            "immutable read refused because a non-empty SQLite WAL is present",
        ),
        (
            "journal",
            "immutable read refused because a non-empty SQLite rollback journal is present",
        ),
    ] {
        if current[key].is_some_and(|s| s.size > 0) {
            return Err(Error::Snapshot(message));
        }
    }
    if current != expected {
        return Err(CHANGED);
    }
    Ok(())
}
fn resolved(path: &Path) -> Result<PathBuf, Error> {
    match path.canonicalize() {
        Ok(path) => Ok(path),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(std::path::absolute(path)?),
        Err(e) => Err(e.into()),
    }
}
/// The name under which SQLite opens a database that may be a link. On Unix it follows the link by
/// itself; on Windows it would keep a WAL beside the link, which no other program looks at.
pub fn own_name(path: &Path) -> Result<PathBuf, Error> {
    if cfg!(windows) {
        return resolved(path).map(crate::supply::plain);
    }
    Ok(path.to_owned())
}
/// Optimistic validation, not a SQLite lock. Final validation also runs on body errors.
pub fn immutable_snapshot_guard<T>(
    path: &Path,
    body: impl FnOnce() -> Result<T, Error>,
) -> Result<T, Error> {
    let path = resolved(path)?;
    let before = immutable_snapshot_state(&path)?;
    assert_immutable_snapshot_state(&path, &before)?;
    let result = body();
    assert_immutable_snapshot_state(&path, &before)?;
    result
}
pub fn connect_read_only(path: &Path) -> Result<Connection, Error> {
    let path = resolved(path)?;
    let conn = immutable_snapshot_guard(&path, || open_immutable(&path))?;
    Ok(Connection {
        conn,
        vec_available: false,
        vec_reason: "vec loading disabled by immutable reader",
        vec_error: None,
        writer: None,
    })
}

fn immutable_uri(path: &Path) -> String {
    let uri = file_uri(path.as_os_str().as_encoded_bytes(), cfg!(windows));
    format!("{uri}?mode=ro&immutable=1")
}
fn open_immutable(path: &Path) -> Result<Sqlite, Error> {
    let raw = Sqlite::open_with_flags(
        immutable_uri(path),
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_URI
            | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    raw.execute_batch("PRAGMA query_only=ON")?;
    Ok(raw)
}

/// Runs a complete read under one shared lease. `lock_root` is the approved lock
/// directory; nothing here looks for one. `timeout` bounds the wait for the lease.
/// Do all reading and rendering in `body`: its value is returned only if no file changed.
pub fn guarded_read<T>(
    path: &Path,
    lock_root: &Path,
    options: impl Into<ConnectOptions>,
    body: impl FnOnce(&Connection) -> Result<T, Error>,
) -> Result<T, Error> {
    let options = options.into();
    let lease =
        MemoryLock::open(path, lock_root, MemoryMode::Read)?.acquire(wait(options.timeout))?;
    read_under_lease(&lease, options.vec_loading, body)
}

/// The read of `guarded_read` for a caller that already holds a lease of either kind.
/// A late change wins over the value and over the error of `body`.
pub fn read_under_lease<T>(
    lease: &MemoryLease,
    vec_loading: VecLoading,
    body: impl FnOnce(&Connection) -> Result<T, Error>,
) -> Result<T, Error> {
    read_unchanged(lease.database(), Some(lease), vec_loading, body)
}

fn read_unchanged<T>(
    path: &Path,
    lease: Option<&MemoryLease>,
    vec_loading: VecLoading,
    body: impl FnOnce(&Connection) -> Result<T, Error>,
) -> Result<T, Error> {
    let before = guarded_state(path)?;
    check_snapshot(&before, &before)?;
    let result = open_immutable(path).and_then(|conn| body(&with_vectors(conn, vec_loading)));
    let after = guarded_state(path).map_err(|_| CHANGED)?;
    check_snapshot(&after, &before)?;
    if let Some(lease) = lease {
        lease.verify().map_err(|_| CHANGED)?;
    }
    result
}

/// The lock directory of an ordinary command: the temp directory of its process, where
/// the Hub engine puts the same lock. `std::env::temp_dir` has another rule on macOS.
pub fn lock_root() -> PathBuf {
    let root = if cfg!(windows) {
        std::env::temp_dir()
    } else {
        let root = std::env::var_os("TMPDIR").filter(|root| !root.is_empty());
        PathBuf::from(root.unwrap_or_else(|| "/tmp".into()))
    };
    root.canonicalize().unwrap_or(root)
}

/// The lease of an ordinary command on a resolved path. A lock directory that gives no
/// trusted lease returns `None`, and the command goes on without one. A lease that others
/// hold for the whole wait refuses, and so does a file that is not the plain one.
fn ordinary_lease(
    path: &Path,
    lock_root: &Path,
    mode: MemoryMode,
    timeout: Option<f64>,
) -> Result<Option<MemoryLease>, Error> {
    use std::io::ErrorKind::{InvalidData, TimedOut};
    let lock = MemoryLock::open(path, lock_root, mode);
    match lock.and_then(|lock| lock.acquire(wait(timeout))) {
        Ok(lease) => Ok(Some(lease)),
        Err(e) if access::directory_is_unusable(&e) => Ok(None),
        Err(e) if e.kind() == TimedOut => {
            let busy = rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY);
            let text = Some("database is locked".into());
            Err(rusqlite::Error::SqliteFailure(busy, text).into())
        }
        Err(e) if e.kind() == InvalidData => Err(untrusted()),
        Err(e) => Err(e.into()),
    }
}
fn untrusted() -> Error {
    let text = "the database or its lock is not a plain trusted file, or it changed";
    std::io::Error::new(std::io::ErrorKind::InvalidData, text).into()
}

/// An ordinary writer of one existing database. A short command holds one exclusive lease
/// for all its work. A sync takes one for each write, always for the file it admitted.
struct Writer {
    path: PathBuf,
    lock_root: PathBuf,
    timeout: Option<f64>,
    /// Device and inode under the first lease.
    file: std::cell::Cell<Option<(u64, u64)>>,
    refused: std::cell::Cell<bool>,
}
impl Writer {
    fn new(path: &Path, lock_root: &Path, timeout: Option<f64>) -> Result<Self, Error> {
        admit(path)?;
        Ok(Self {
            path: resolved(path)?,
            lock_root: lock_root.to_owned(),
            timeout,
            file: Default::default(),
            refused: Default::default(),
        })
    }
    /// Comes before SQLite's own write lock. In the other order two writers could each
    /// hold what the other one waits for.
    fn lease(&self) -> Result<Option<MemoryLease>, Error> {
        self.refused.set(true);
        let lease = ordinary_lease(&self.path, &self.lock_root, MemoryMode::Write, self.timeout)?;
        self.same_file()?;
        self.refused.set(false);
        Ok(lease)
    }
    fn same_file(&self) -> Result<(), Error> {
        let now = snapshot_file_state(&self.path)?.map(|s| (s.device, s.inode));
        let admitted = self.file.get().or(now);
        self.file.set(admitted);
        if now.is_none() || now != admitted {
            return Err(untrusted());
        }
        Ok(())
    }
    /// Never creates a database. Its ledger is checked on the writing connection, before
    /// the journal mode can change; `legacy` says whether an exact 017 will do.
    fn open(
        &self,
        lease: Option<&MemoryLease>,
        vec_loading: VecLoading,
        legacy: bool,
    ) -> Result<Connection, Error> {
        let path = crate::supply::plain(self.path.clone());
        let opened = ledger::open(&path, wait(self.timeout), legacy);
        // An exchanged file explains every other error.
        self.same_file()?;
        if lease.is_some_and(|lease| lease.verify().is_err()) {
            return Err(untrusted());
        }
        let options = ConnectOptions {
            timeout: self.timeout,
            vec_loading,
        };
        configure(opened?, options)
    }
}

/// The write of an ordinary command on an existing database at exactly 017, 018 or 019: facts
/// are the same in all. `body` runs once, after the lease, the file and the ledger are
/// admitted, and the lease ends after the connection has closed.
pub fn write<T>(
    path: &Path,
    lock_root: &Path,
    options: impl Into<ConnectOptions>,
    body: impl FnOnce(&Connection) -> Result<T, Error>,
) -> Result<T, Error> {
    let ConnectOptions {
        timeout,
        vec_loading,
    } = options.into();
    let writer = Writer::new(path, lock_root, timeout)?;
    let lease = writer.lease()?;
    let conn = writer.open(lease.as_ref(), vec_loading, true)?;
    let result = body(&conn);
    // The close folds the WAL into the database, still under the lease.
    drop(conn);
    result
}

/// The read of an ordinary command. A quiet database is read as `guarded_read` does. One
/// with data in its WAL or journal, or one that changed meanwhile, is read by SQLite's own
/// reader instead: `body` then runs a second time, so it must only return its result.
///
/// An exclusive lease held for the whole wait refuses. A lock directory that cannot be
/// used does not: the same read goes on without a lease.
pub fn read<T>(
    path: &Path,
    lock_root: &Path,
    options: impl Into<ConnectOptions>,
    body: impl Fn(&Connection) -> Result<T, Error>,
) -> Result<T, Error> {
    let ConnectOptions {
        timeout,
        vec_loading,
    } = options.into();
    admit(path)?;
    let path = resolved(path)?;
    let lease = ordinary_lease(&path, lock_root, MemoryMode::Read, timeout)?;
    // Every reader reports an unreadable file here, before its own work.
    let body = |c: &Connection| {
        c.conn.query_row("PRAGMA schema_version", [], |_| Ok(()))?;
        body(c)
    };
    match read_unchanged(&path, lease.as_ref(), vec_loading, body) {
        Err(Error::Snapshot(_)) => {
            let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
            let conn = Sqlite::open_with_flags(crate::supply::plain(path), flags)?;
            conn.busy_timeout(wait(timeout))?;
            let conn = with_vectors(conn, vec_loading);
            // One transaction: other connections can commit between two statements.
            conn.conn.execute_batch("PRAGMA query_only=ON; BEGIN")?;
            body(&conn)
        }
        result => result,
    }
}

/// True for the database, a sidecar or another name of one of them. An absent sidecar
/// counts by its name: a file created there would become part of the database.
pub fn is_database_file(database: &Path, other: &Path) -> bool {
    let database = resolved(database).unwrap_or_else(|_| database.to_owned());
    let identity = |path: &Path| {
        let state = snapshot_file_state(path).ok().flatten()?;
        Some((state.device, state.inode))
    };
    let (file, directory) = (identity(other), other.parent().map(resolved));
    let name = |path: &Path| path.file_name().map(std::ffi::OsStr::to_ascii_lowercase);
    ["", "-wal", "-shm", "-journal"].iter().any(|suffix| {
        let mut member = database.clone().into_os_string();
        member.push(suffix);
        let member = Path::new(&member);
        let same_name = name(member) == name(other)
            && matches!(&directory, Some(Ok(dir)) if Some(dir.as_path()) == member.parent());
        same_name || (file.is_some() && identity(member) == file)
    })
}

/// Released callers compare the three keys of `immutable_snapshot_state`. A guarded
/// read also watches the WAL index: another connection can come or go in it alone.
fn guarded_state(path: &Path) -> Result<SnapshotState, Error> {
    let mut state = immutable_snapshot_state(path)?;
    state.insert("shm", suffixed_state(path, "-shm")?);
    Ok(state)
}

// Resolved native paths; the platform argument makes both URI grammars testable.
fn file_uri(path: &[u8], windows: bool) -> String {
    let normalized;
    let path = if windows {
        normalized = path
            .iter()
            .map(|&b| if b == b'\\' { b'/' } else { b })
            .collect::<Vec<_>>();
        normalized
            .strip_prefix(b"//?/UNC")
            .unwrap_or_else(|| normalized.strip_prefix(b"//?/").unwrap_or(&normalized))
    } else {
        path
    };
    let prefix = if windows && path.get(1) == Some(&b':') {
        "file:///"
    } else if windows && path.starts_with(b"//") {
        "file:"
    } else if windows {
        "file:/"
    } else {
        "file://"
    };
    let mut uri = prefix.to_string();
    for (i, b) in path.iter().enumerate() {
        if b.is_ascii_alphanumeric() || b"/-._~".contains(b) || (windows && i == 1 && *b == b':') {
            uri.push(char::from(*b));
        } else {
            uri.push_str(&format!("%{b:02X}"));
        }
    }
    uri
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn file_uri_matches_path_as_uri() {
        for (path, windows, expected) in [
            ("/tmp/a b/\u{e9}?#", false, "file:///tmp/a%20b/%C3%A9%3F%23"),
            (r"C:\a b\db", true, "file:///C:/a%20b/db"),
            (r"\\server\share\a b", true, "file://server/share/a%20b"),
            (r"\\?\C:\a b\db", true, "file:///C:/a%20b/db"),
            (
                r"\\?\UNC\server\share\a b",
                true,
                "file://server/share/a%20b",
            ),
        ] {
            assert_eq!(file_uri(path.as_bytes(), windows), expected);
        }
    }
}
