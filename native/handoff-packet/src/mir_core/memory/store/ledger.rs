//! Existing database admission. MAX(version) cannot prove the migration sequence.
use super::{
    ConnectOptions, Connection, Error, OpenFlags, Path, Sqlite, VecLoading, configure, migrations,
};

pub enum Schema<'a> {
    Legacy017,
    Current018(VerifiedDatabase<'a>),
}

pub struct VerifiedDatabase<'a>(std::borrow::Cow<'a, Path>);

impl VerifiedDatabase<'_> {
    pub fn connect_sync(self) -> Result<Connection, Error> {
        let mut conn = Sqlite::open_with_flags(
            self.0,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        // The path may now name a different database. Recheck before changing journal mode.
        if !check(&mut conn)? {
            return Err(INVALID);
        }
        configure(
            conn,
            ConnectOptions {
                timeout: None,
                vec_loading: VecLoading::Bundled,
            },
        )
    }
}

pub fn inspect(path: &Path) -> Result<Schema<'_>, Error> {
    // A live memory server can leave committed schema changes in the WAL.
    let path = crate::adoption_fs::database_path(path);
    let mut reader = Sqlite::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    Ok(if check(&mut reader)? {
        Schema::Current018(VerifiedDatabase(path))
    } else {
        Schema::Legacy017
    })
}

const INVALID: Error = Error::Snapshot("unverified memory.db schema");

fn check(conn: &mut Sqlite) -> Result<bool, Error> {
    let tx = conn.transaction()?;
    let current = check_schema(&tx)?;
    tx.commit()?;
    Ok(current)
}

fn check_schema(conn: &Sqlite) -> Result<bool, Error> {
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
    let mut head = None;
    for migration in migrations() {
        let Some(row) = rows.next()? else {
            if migration.version == "018" && head.as_deref() == Some("017") {
                break;
            }
            return Err(INVALID);
        };
        if row.get::<_, String>(0)? != migration.version
            || row.get::<_, String>(1)? != migration.name
            || row.get::<_, String>(2)? != "text"
        {
            return Err(INVALID);
        }
        head = Some(migration.version);
    }
    if rows.next()?.is_some() {
        return Err(INVALID);
    }
    let current = match head.as_deref() {
        Some("017") => false,
        Some("018") => true,
        _ => return Err(INVALID),
    };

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
    if current {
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
    Ok(current)
}
