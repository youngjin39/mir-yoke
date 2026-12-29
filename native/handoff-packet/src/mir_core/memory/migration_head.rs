//! Which store `mir migrate up` has before it, and which one a refusal names.
//! Mir Yoke owns this file. Mir Harness holds a copy with the same bytes, which is never edited there.
//!
//! Each program once had a migration 018 of its own: a table for the vector index in Mir Harness, a
//! column of `external_archives` in Mir Yoke. The column kept the number and the table is 019 now.
//! The number of a store therefore does not say what it holds: the name of its row 018 does, and
//! only if the column and the table are as that name says.
use rusqlite::{Connection, OptionalExtension as _, types::ValueRef};

pub const ARCHIVE_GLOBS: &str = "018_external_archive_history_globs.sql";
pub const VECTOR_META: &str = "019_vec_index_meta.sql";
/// What Mir Harness called its 018. It has the statement of `VECTOR_META`.
pub const HARNESS_018: &str = "018_vec_index_meta.sql";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The common row: what is missing is applied as it stands.
    Common,
    /// The table is there and the column is not. Row 018 gets the common name with the column.
    Harness018,
}

/// `Err` holds the line of a refusal. A ledger that cannot be compared is `Common`: the runner
/// reads it next and names the fault. Nothing here writes.
pub fn look(conn: &Connection) -> rusqlite::Result<Result<Kind, String>> {
    let ledger = columns(conn, "schema_migrations")?;
    let named = |name: &str| ledger.iter().any(|c| c.0.eq_ignore_ascii_case(name));
    if !ledger.is_empty() && !(named("version") && named("name")) {
        return Ok(Ok(Kind::Common));
    }
    let row = |version: &str| match ledger.is_empty() {
        true => Ok(None),
        false => recorded(conn, version),
    };
    let (globs, meta) = (row("018")?, row("019")?);
    for (version, found, own) in [("018", &globs, ARCHIVE_GLOBS), ("019", &meta, VECTOR_META)] {
        if let Some(name) = found.as_deref().filter(|n| ![own, HARNESS_018].contains(n)) {
            return Ok(refused(format!(
                "migration {version} of this memory DB is {name}, of this program {own}; no known \
                 Mir program made it"
            )));
        }
    }
    let harness = globs.as_deref() == Some(HARNESS_018);
    if meta.is_some() && (harness || globs.is_none()) || meta.as_deref() == Some(HARNESS_018) {
        return Ok(disagree("019 is recorded without the common 018"));
    }
    let archives = columns(conn, "external_archives")?;
    let mut globs_column = archives
        .iter()
        .filter(|c| c.0.eq_ignore_ascii_case(COLUMN.0));
    let column = Found::of(globs_column.next(), |c| shape(c) == COLUMN);
    let table = columns(conn, "vec_index_meta")?;
    let table = Found::of(Some(&table).filter(|t| !t.is_empty()), |t| {
        t.iter().map(shape).eq(TABLE)
    });
    for (what, found, expected) in [
        (
            "the column external_archives.historical_glob",
            column,
            globs.is_some() && !harness,
        ),
        ("the table vec_index_meta", table, harness || meta.is_some()),
    ] {
        let state = match (found, expected) {
            (Found::Exact, true) | (Found::Absent, false) => continue,
            (Found::Absent, true) => "is recorded and missing",
            (Found::Exact, false) => "is there and not recorded",
            (Found::Other, _) => "has another form",
        };
        return Ok(disagree(&format!("{what} {state}")));
    }
    Ok(Ok(if harness {
        Kind::Harness018
    } else {
        Kind::Common
    }))
}

fn refused(reason: String) -> Result<Kind, String> {
    Err(format!("migration refused, nothing applied: {reason}\n"))
}
fn disagree(reason: &str) -> Result<Kind, String> {
    refused(format!(
        "the ledger and the schema of this memory DB disagree: {reason}"
    ))
}

#[derive(Clone, Copy)]
enum Found {
    Absent,
    Exact,
    Other,
}
impl Found {
    fn of<T>(found: Option<T>, exact: impl Fn(T) -> bool) -> Self {
        match found.map(exact) {
            None => Self::Absent,
            Some(true) => Self::Exact,
            Some(false) => Self::Other,
        }
    }
}

/// Name, declared type, NOT NULL, whether it has a default, place in the primary key, hidden.
type Column = (String, String, bool, bool, i64, i64);
type Shape<'a> = (&'a str, &'a str, bool, bool, i64, i64);
const COLUMN: Shape<'static> = ("historical_glob", "TEXT", false, false, 0, 0);
const TABLE: [Shape<'static>; 2] = [
    ("key", "TEXT", false, false, 1, 0),
    ("value", "TEXT", true, false, 0, 0),
];
fn shape(c: &Column) -> Shape<'_> {
    (&c.0, &c.1, c.2, c.3, c.4, c.5)
}

/// None for a table that does not exist.
fn columns(conn: &Connection, table: &str) -> rusqlite::Result<Vec<Column>> {
    let sql = "SELECT name, type, \"notnull\", dflt_value IS NOT NULL, pk, hidden
               FROM pragma_table_xinfo(?1) ORDER BY cid";
    let mut statement = conn.prepare(sql)?;
    let read = |r: &rusqlite::Row<'_>| {
        Ok((
            r.get(0)?,
            r.get(1)?,
            r.get(2)?,
            r.get(3)?,
            r.get(4)?,
            r.get(5)?,
        ))
    };
    statement.query_map([table], read)?.collect()
}

fn recorded(conn: &Connection, version: &str) -> rusqlite::Result<Option<String>> {
    let sql = "SELECT name FROM schema_migrations WHERE version = ?1";
    let name = |r: &rusqlite::Row<'_>| {
        Ok(match r.get_ref(0)? {
            ValueRef::Text(name) => String::from_utf8_lossy(name).into_owned(),
            _ => "without a name".into(),
        })
    };
    conn.query_row(sql, [version], name).optional()
}
