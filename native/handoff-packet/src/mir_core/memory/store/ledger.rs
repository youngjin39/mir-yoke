//! Existing database admission. MAX(version) cannot prove the migration sequence.
use super::super::migration_head::{ARCHIVE_GLOBS, HARNESS_018, VECTOR_META, look};
use super::{Connection, Error, OpenFlags, Path, Sqlite, VecLoading, Writer, migrations};
use rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE as KEEP_WAL;

pub enum Schema<'a> {
    Legacy017,
    /// Exactly 018 or 019: this program writes both.
    Current(VerifiedDatabase<'a>),
}

pub struct VerifiedDatabase<'a>(std::borrow::Cow<'a, Path>);

impl VerifiedDatabase<'_> {
    /// The writer of a sync. This call holds one exclusive lease, and each later write
    /// takes its own through `Connection::write_lease`: a scan can be longer than a
    /// reader waits.
    pub fn connect_sync(self, lock_root: &Path) -> Result<Connection, Error> {
        let writer = Writer::new(&self.0, lock_root, None)?;
        let lease = writer.lease()?;
        // The path may now name a different database: the schema is checked again.
        let mut conn = writer.open(lease.as_ref(), VecLoading::Bundled, false)?;
        conn.writer = Some(writer);
        Ok(conn)
    }
}

pub fn inspect(path: &Path) -> Result<Schema<'_>, Error> {
    // A live memory server can leave committed schema changes in the WAL.
    let path = crate::adoption_fs::database_path(path);
    let mut reader = Sqlite::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    Ok(if check(&mut reader)? {
        Schema::Current(VerifiedDatabase(path))
    } else {
        Schema::Legacy017
    })
}

/// True at exactly 018 or 019, false at exactly 017: asked as an ordinary read, which leaves no
/// sidecar beside a closed database. `timeout` bounds the wait for a writer.
pub fn is_current(path: &Path, lock_root: &Path, timeout: f64) -> Result<bool, Error> {
    super::read(path, lock_root, Some(timeout), |c| check_schema(&c.conn))
}

const INVALID: Error = Error::Snapshot("unverified memory.db schema");

/// Opens an existing database for writing and checks its ledger on that connection,
/// before anything can change it. `legacy` admits an exact 017 too.
pub(super) fn open(
    path: &Path,
    timeout: std::time::Duration,
    legacy: bool,
) -> Result<Sqlite, Error> {
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let mut conn = Sqlite::open_with_flags(path, flags)?;
    conn.busy_timeout(timeout)?;
    // The close after a refusal must not fold a WAL that others left into the database.
    let wal = super::suffixed_state(path, "-wal")?;
    conn.set_db_config(KEEP_WAL, wal.is_some_and(|wal| wal.size > 0))?;
    if !check(&mut conn)? && !legacy {
        return Err(INVALID);
    }
    conn.set_db_config(KEEP_WAL, false)?;
    Ok(conn)
}

fn check(conn: &mut Sqlite) -> Result<bool, Error> {
    let tx = conn.transaction()?;
    let current = check_schema(&tx)?;
    tx.commit()?;
    Ok(current)
}

/// True at exactly 018 or 019, false at exactly 017.
pub(crate) fn check_schema(conn: &Sqlite) -> Result<bool, Error> {
    match head(conn)? {
        Head::Legacy017 => Ok(false),
        Head::Common018 | Head::Common019 => Ok(true),
        Head::Harness018 => Err(INVALID),
    }
}

/// The controlled upgrade: true for a store that needs none. It also admits 018 of Mir Harness,
/// and refuses a table or a column that the ledger does not name.
pub(super) fn admit(path: &Path) -> Result<bool, Error> {
    let path = crate::adoption_fs::database_path(path);
    let mut reader = Sqlite::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let tx = reader.transaction()?;
    let head = head(&tx)?;
    look(&tx)?.map_err(|_| INVALID)?;
    tx.commit()?;
    Ok(matches!(head, Head::Common019))
}

enum Head {
    Legacy017,
    Harness018,
    Common018,
    Common019,
}

fn head(conn: &Sqlite) -> Result<Head, Error> {
    // Preserve SQLite's empty-file diagnostic without creating vector tables.
    conn.prepare("SELECT 1 FROM external_archives LIMIT 0")?;
    let tables: i64 = conn.query_row(
        "SELECT count(*) FROM sqlite_schema WHERE type='table' AND rootpage>0
         AND name IN ('schema_migrations','external_archives')",
        [],
        |row| row.get(0),
    )?;
    if tables != 2 {
        return Err(INVALID);
    }
    let mut columns =
        conn.prepare("SELECT * FROM pragma_table_xinfo('schema_migrations') ORDER BY cid")?;
    let mut fields = columns.query([])?;
    for (i, name) in ["version", "name", "applied_at"].iter().enumerate() {
        let field = fields.next()?.ok_or(INVALID)?;
        if field.get::<_, String>(1)? != *name
            || field.get::<_, String>(2)? != "TEXT"
            || field.get::<_, i64>(3)? != i64::from(i != 0)
            || field.get_ref(4)? != rusqlite::types::ValueRef::Null
            || field.get::<_, i64>(5)? != i64::from(i == 0)
            || field.get::<_, i64>(6)? != 0
        {
            return Err(INVALID);
        }
    }
    if fields.next()?.is_some() {
        return Err(INVALID);
    }

    // Sorting by version would conceal out-of-order application.
    let mut stmt = conn.prepare(
        "SELECT version, name, typeof(applied_at) FROM schema_migrations ORDER BY rowid",
    )?;
    let mut rows = stmt.query([])?;
    let (mut head, mut harness) = (None, false);
    for migration in migrations() {
        let Some(row) = rows.next()? else {
            if ["018", "019"].contains(&migration.version.as_str()) {
                break;
            }
            return Err(INVALID);
        };
        let name: String = row.get(1)?;
        harness |= migration.version == "018" && name == HARNESS_018;
        if row.get::<_, String>(0)? != migration.version
            || name != migration.name && !(harness && migration.version == "018")
            || row.get::<_, String>(2)? != "text"
        {
            return Err(INVALID);
        }
        head = Some(migration.name);
    }
    if rows.next()?.is_some() {
        return Err(INVALID);
    }
    let head = match (head.as_deref(), harness) {
        (Some(VECTOR_META), false) => Head::Common019,
        (Some(ARCHIVE_GLOBS), false) => Head::Common018,
        (Some(ARCHIVE_GLOBS), true) => Head::Harness018,
        (Some(name), false) if name.starts_with("017") => Head::Legacy017,
        _ => return Err(INVALID),
    };
    // The table of 019 is compared as well. An 018 may have others: nothing here uses them.
    if matches!(head, Head::Common019) {
        look(conn)?.map_err(|_| INVALID)?;
    }

    let mut columns =
        conn.prepare("SELECT * FROM pragma_table_xinfo('external_archives') ORDER BY cid")?;
    let mut fields = columns.query([])?;
    for name in [
        "id",
        "slug",
        "root_path",
        "mode",
        "glob_include",
        "glob_exclude",
        "chunk_size",
        "chunk_overlap",
        "owner",
        "created_at",
        "last_scanned_at",
    ] {
        let field = fields.next()?.ok_or(INVALID)?;
        if field.get::<_, String>(1)? != name || field.get::<_, i64>(6)? != 0 {
            return Err(INVALID);
        }
    }
    if matches!(head, Head::Common018 | Head::Common019) {
        let field = fields.next()?.ok_or(INVALID)?;
        if field.get::<_, String>(1)? != "historical_glob"
            || field.get::<_, String>(2)? != "TEXT"
            || field.get::<_, i64>(3)? != 0
            || field.get_ref(4)? != rusqlite::types::ValueRef::Null
            || field.get::<_, i64>(5)? != 0
            || field.get::<_, i64>(6)? != 0
        {
            return Err(INVALID);
        }
    }
    if fields.next()?.is_some() {
        return Err(INVALID);
    }
    Ok(head)
}
