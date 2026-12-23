//! Native writes matching the Python JobRegistry contract.
use crate::{executor_text::IoOperation, python_json::Value as PythonValue};
use rusqlite::{
    Connection, params_from_iter,
    types::{Value as SqlValue, ValueRef},
};
use serde_json::Value;
use std::{
    fs, io,
    path::{Path, PathBuf},
};

pub enum Error {
    Io(io::Error, IoOperation),
    Sql(rusqlite::Error),
    Text(crate::Error),
    Shape,
    #[cfg(unix)]
    ResumeProjectionMiss,
}
// Sweep exposes Debug diagnostics; operation metadata must not change those bytes.
impl std::fmt::Debug for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(error, _) => f.debug_tuple("Io").field(error).finish(),
            Self::Sql(error) => f.debug_tuple("Sql").field(error).finish(),
            Self::Text(error) => f.debug_tuple("Text").field(error).finish(),
            Self::Shape => f.write_str("Shape"),
            #[cfg(unix)]
            Self::ResumeProjectionMiss => f.write_str("ResumeProjectionMiss"),
        }
    }
}
impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Self::Io(e, IoOperation::Win32)
    }
}
impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Self::Sql(e)
    }
}
impl From<crate::Error> for Error {
    fn from(e: crate::Error) -> Self {
        Self::Text(e)
    }
}
pub type Result<T> = std::result::Result<T, Error>;
// JobRecord decodes argv and run metadata; identity remains opaque SQL data.
pub(crate) fn saved_json(value: ValueRef<'_>) -> std::result::Result<PythonValue, String> {
    let points = match value {
        ValueRef::Text(bytes) => std::str::from_utf8(bytes)
            .map_err(|e| e.to_string())?
            .chars()
            .map(u32::from)
            .collect(),
        ValueRef::Blob(bytes) => crate::mir_cli::bootstrap_adoption::json_bytes_codepoints(bytes)
            .map_err(|e| format!("UnicodeDecodeError: {e}"))?,
        value => {
            return Err(format!(
                "TypeError: the JSON object must be str, bytes or bytearray, not {}",
                match value {
                    ValueRef::Null => "NoneType",
                    ValueRef::Integer(_) => "int",
                    _ => "float",
                }
            ));
        }
    };
    crate::python_json::parse_codepoints(points).map_err(|e| format!("{}: {e}", e.exception))
}

pub(crate) fn saved_dict(value: &PythonValue) -> std::result::Result<PythonValue, String> {
    use crate::python_json::{Object, Value as Py};
    if !value.truthy() {
        return Ok(Py::Object(Object::default()));
    }
    if value.is_object() {
        return Ok(value.clone());
    }
    let mut object = Object::default();
    let Some(items) = value.as_array() else {
        return Err(if matches!(value, Py::String(_)) {
            "ValueError: dictionary update sequence element #0 has length 1; 2 is required".into()
        } else {
            format!("TypeError: '{}' object is not iterable", value.type_name())
        });
    };
    for (index, item) in items.iter().enumerate() {
        let pair = match item {
            Py::Array(items) => items.clone(),
            Py::String(text) => text
                .codepoints
                .iter()
                .map(|c| Py::String(crate::python_json::Text::new(vec![*c])))
                .collect(),
            Py::Object(object) => object.keys().cloned().map(Py::String).collect(),
            _ => {
                return Err(format!(
                    "TypeError: cannot convert dictionary update sequence element #{index} to a sequence"
                ));
            }
        };
        if pair.len() != 2 {
            return Err(format!(
                "ValueError: dictionary update sequence element #{index} has length {}; 2 is required",
                pair.len()
            ));
        }
        let key = match &pair[0] {
            Py::String(key) => key.clone(),
            Py::Null => "null".into(),
            Py::Bool(b) => b.to_string().into(),
            Py::Number(n) => n.py_str().into(),
            key => return Err(format!("TypeError: unhashable type: '{}'", key.type_name())),
        };
        object.insert(key, pair[1].clone());
    }
    Ok(Py::Object(object))
}
pub(crate) fn saved_dispatch_metadata(
    db: &Connection,
    id: &str,
) -> std::result::Result<Option<(PythonValue, Option<PythonValue>)>, String> {
    use rusqlite::OptionalExtension;
    db.query_row(
        "SELECT ai_run_metadata,dispatch_options_json FROM jobs WHERE job_id=?",
        [id],
        |r| {
            let metadata = r.get_ref(0)?;
            let options = r.get_ref(1)?;
            Ok((|| {
                Ok((
                    if metadata == ValueRef::Null {
                        PythonValue::Null
                    } else {
                        saved_json(metadata)?
                    },
                    if options == ValueRef::Null {
                        None
                    } else {
                        Some(saved_json(options)?)
                    },
                ))
            })())
        },
    )
    .optional()
    .map_err(crate::executor_text::sql_error)?
    .transpose()
}
const DDL: &str = include_str!("executor_registry.sql");
const EXTRA: &[&str] = &[
    "target_agent",
    "execution_backend",
    "resolved_model",
    "resolved_reasoning_effort",
    "agent_definition_path",
    "agent_definition_sha256",
    "identity_json",
    "dispatch_options_json",
    "ai_run_metadata",
    "dispatch_brief_path",
    "allow_harness_self_modify",
    "resume_count",
    "last_resumed_at",
];
const COLUMNS: &[&str] = &[
    "job_id",
    "change_id",
    "category",
    "family",
    "repo_root",
    "codex_args",
    "dispatch_brief_path",
    "allow_harness_self_modify",
    "resume_count",
    "last_resumed_at",
    "timeout_seconds",
    "status",
    "exit_code",
    "stdout",
    "stderr",
    "duration_seconds",
    "started_at",
    "completed_at",
    "cancel_requested",
    "target_agent",
    "execution_backend",
    "resolved_model",
    "resolved_reasoning_effort",
    "agent_definition_path",
    "agent_definition_sha256",
    "identity_json",
    "dispatch_options_json",
    "ai_run_metadata",
];

pub(crate) fn unsupported_binding(column: &str, kind: &str) -> String {
    let index = COLUMNS
        .iter()
        .position(|name| *name == column)
        .map_or(0, |i| i + 1);
    format!(
        "sqlite3.ProgrammingError: Error binding parameter {index}: type '{kind}' is not supported"
    )
}

fn quoted(text: &str) -> Result<String> {
    let encoded = serde_json::to_string(text).map_err(|_| Error::Shape)?;
    let mut out = String::new();
    for c in encoded.chars() {
        if c.is_ascii() && c != '\u{7f}' {
            out.push(c);
        } else {
            for unit in c.encode_utf16(&mut [0; 2]) {
                out.push_str(&format!("\\u{unit:04x}"));
            }
        }
    }
    Ok(out)
}
pub(crate) fn quoted_points(points: &[u32]) -> Result<String> {
    let mut out = String::from("\"");
    for &point in points {
        if let Some(c) = char::from_u32(point) {
            let encoded = quoted(&c.to_string())?;
            out.push_str(&encoded[1..encoded.len() - 1]);
        } else {
            out.push_str(&format!("\\u{point:04x}"));
        }
    }
    out.push('"');
    Ok(out)
}
pub(crate) fn python_float(value: f64) -> Result<String> {
    let encoded = serde_json::to_string(&value).map_err(|_| Error::Shape)?;
    let sign = if encoded.starts_with('-') { "-" } else { "" };
    let magnitude = encoded.trim_start_matches('-');
    let (mantissa, exponent) = match magnitude.split_once(['e', 'E']) {
        Some((m, e)) => (m, e.parse::<i32>().map_err(|_| Error::Shape)?),
        None => (magnitude, 0),
    };
    let decimal = mantissa.find('.').unwrap_or(mantissa.len()) as i32;
    let all: String = mantissa.chars().filter(|c| *c != '.').collect();
    let Some(first) = all.find(|c| c != '0') else {
        return Ok(format!("{sign}0.0"));
    };
    let exponent = exponent + decimal - first as i32 - 1;
    let digits = all[first..].trim_end_matches('0');
    if !(-4..16).contains(&exponent) {
        let fraction = if digits.len() > 1 {
            format!(".{}", &digits[1..])
        } else {
            String::new()
        };
        return Ok(format!(
            "{sign}{}{fraction}e{}{:02}",
            &digits[..1],
            if exponent < 0 { '-' } else { '+' },
            exponent.abs()
        ));
    }
    if exponent < 0 {
        return Ok(format!(
            "{sign}0.{}{}",
            "0".repeat((-exponent - 1) as usize),
            digits
        ));
    }
    let decimal = (exponent + 1) as usize;
    if decimal >= digits.len() {
        return Ok(format!(
            "{sign}{digits}{}.0",
            "0".repeat(decimal - digits.len())
        ));
    }
    Ok(format!(
        "{sign}{}.{}",
        &digits[..decimal],
        &digits[decimal..]
    ))
}

pub(crate) fn json(value: &Value, spaced: bool) -> Result<String> {
    Ok(match value {
        Value::String(s) => quoted(s)?,
        Value::Array(items) => format!(
            "[{}]",
            items
                .iter()
                .map(|v| json(v, spaced))
                .collect::<Result<Vec<_>>>()?
                .join(if spaced { ", " } else { "," })
        ),
        Value::Object(items) => format!(
            "{{{}}}",
            items
                .iter()
                .map(|(k, v)| Ok(format!(
                    "{}{}{}",
                    quoted(k)?,
                    if spaced { ": " } else { ":" },
                    json(v, spaced)?
                )))
                .collect::<Result<Vec<_>>>()?
                .join(if spaced { ", " } else { "," })
        ),
        Value::Number(n) if n.is_f64() => python_float(n.as_f64().ok_or(Error::Shape)?)?,
        _ => value.to_string(),
    })
}
fn sql(value: &Value) -> Result<SqlValue> {
    Ok(match value {
        Value::Null => SqlValue::Null,
        Value::Bool(b) => SqlValue::Integer(i64::from(*b)),
        Value::String(s) => SqlValue::Text(s.clone()),
        Value::Number(n) => {
            if let Some(n) = n.as_i64() {
                SqlValue::Integer(n)
            } else {
                SqlValue::Real(n.as_f64().ok_or(Error::Shape)?)
            }
        }
        _ => return Err(Error::Shape),
    })
}
fn redact(pattern: &str, text: &str, replacement: &str) -> Result<String> {
    let mut out = String::new();
    let mut end = 0;
    for m in crate::captures(pattern, text, true)? {
        out.push_str(&text[end..m.start]);
        out.push_str(replacement);
        end = m.end;
    }
    out.push_str(&text[end..]);
    Ok(out)
}
/// Redact before truncating by Unicode scalar count, as in jobs.py.
pub fn sanitize(text: &str) -> Result<String> {
    let mut out = redact(
        r"-----BEGIN (?:[A-Z0-9 ]+ )?PRIVATE KEY-----(?s:.)*?(?:-----END (?:[A-Z0-9 ]+ )?PRIVATE KEY-----|\z)",
        text,
        "[REDACTED_PRIVATE_KEY]",
    )?;
    let secret = r"(?:[a-z0-9]+[_-])*(?:api[_-]?key|access[_-]?key|authorization|bearer|password|secret|token)(?:[_-]?key)?";
    let pat = format!(
        r#"\b({secret})(["']?)(\s*(?:=|:)\s*)("[^"]*"|'[^']*'|(?:(?:bearer|basic)\s+)?[^\s,;]+)"#
    );
    let mut replaced = String::new();
    let mut end = 0;
    for m in crate::captures(&pat, &out, true)? {
        replaced.push_str(&out[end..m.start]);
        let group = |i: usize| m.groups[i].as_deref().unwrap_or("");
        replaced.push_str(group(1));
        if group(2).is_empty() {
            replaced.push_str("=[REDACTED]");
        } else {
            replaced.push_str(group(2));
            replaced.push_str(group(3));
            let quote = group(4).chars().next().filter(|c| matches!(c, '\'' | '"'));
            if let Some(c) = quote {
                replaced.push(c);
            }
            replaced.push_str("[REDACTED]");
            if let Some(c) = quote {
                replaced.push(c);
            }
        }
        end = m.end;
    }
    replaced.push_str(&out[end..]);
    out = redact(r"\bbearer\s+[^\s,;]+", &replaced, "Bearer [REDACTED]")?;
    out = redact(
        r"\b(?:sk[-_](?:proj[-_]|svcacct[-_]|ant[-_])?[a-z0-9_-]{12,}|(?:gh[pousr]|github_pat)_[a-z0-9_]{20,}|xox[baprs]-[a-z0-9-]{12,}|AKIA[A-Z0-9]{16}|AIza[0-9A-Za-z_-]{20,})",
        &out,
        "[REDACTED_TOKEN]",
    )?;
    const MARKER: &str = "\n...[truncated]...\n";
    if out.chars().count() > 16384 {
        out = out.chars().take(16384 - MARKER.len()).collect::<String>() + MARKER;
    }
    Ok(out)
}
fn private(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
            }
            #[cfg(windows)]
            {
                // Like Python chmod(0600), Windows changes the read-only
                // attribute here; it does not replace inherited ACLs.
                let mut permissions = meta.permissions();
                // Clearing the attribute is the intent; the lint targets Unix modes.
                #[allow(clippy::permissions_set_readonly_false)]
                permissions.set_readonly(false);
                fs::set_permissions(path, permissions)?;
            }
            Ok(())
        }
        Ok(_) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}
pub struct JobRegistry {
    db: Connection,
    path: PathBuf,
}

#[cfg(all(test, unix))]
pub(crate) mod claim_test_hooks {
    thread_local! {
        pub(crate) static AFTER_CHECKS: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(None) };
        pub(crate) static BEFORE_COMMIT: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(None) };
    }
}

#[cfg(all(test, unix))]
#[test]
fn account_resume_open_rejects_mismatched_sqlite_access_mode() {
    use rusqlite::OpenFlags;
    let scratch = tempfile::tempdir().unwrap();
    let path = scratch.path().canonicalize().unwrap().join("jobs.db");
    drop(JobRegistry::open(&path).unwrap());
    assert!(matches!(
        JobRegistry::open_resume(&path, OpenFlags::SQLITE_OPEN_READ_ONLY, false),
        Err(Error::Shape)
    ));
}

impl JobRegistry {
    #[cfg(unix)]
    pub(crate) fn check_resume_header(path: &Path) -> Result<()> {
        use std::{io::Read, os::unix::fs::OpenOptionsExt};

        // WAL readers can create shared-memory sidecars even on a read-only open.
        let mut header = [0; 100];
        fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)?
            .read_exact(&mut header)?;
        if &header[..16] != b"SQLite format 3\0" || header[18..20] != [1, 1] {
            return Err(Error::Shape);
        }
        Ok(())
    }

    #[cfg(unix)]
    pub(crate) fn open_resume_read_only(path: &Path) -> Result<Self> {
        Self::check_resume_header(path)?;
        Self::open_resume(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY, true)
    }

    #[cfg(unix)]
    pub(crate) fn open_resume_existing(path: &Path) -> Result<Self> {
        Self::open_resume(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE, false)
    }

    #[cfg(unix)]
    fn open_resume(path: &Path, mode: rusqlite::OpenFlags, readonly: bool) -> Result<Self> {
        use rusqlite::OpenFlags;
        let db = Connection::open_with_flags(path, mode | OpenFlags::SQLITE_OPEN_NOFOLLOW)?;
        if db.is_readonly("main")? != readonly {
            return Err(Error::Shape);
        }
        db.busy_timeout(std::time::Duration::ZERO)?;
        db.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA temp_store=MEMORY;")?;
        if readonly {
            db.execute_batch("PRAGMA query_only=ON;")?;
        }
        Ok(Self {
            db,
            path: path.into(),
        })
    }

    #[cfg(unix)]
    pub(crate) fn claim_resume(
        &self,
        saved: &crate::executor_resume::SavedAccountResume,
        claim: crate::executor_resume::ClaimedAccountResume,
        model: &str,
        effort: &str,
    ) -> Result<crate::executor_resume::AccountResumeClaim> {
        use crate::executor_resume::{AccountResumeClaim, SavedAccountResume};
        use rusqlite::{Transaction, TransactionBehavior, params};

        let transaction = Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)?;
        let update = || {
            Self::check_resume_schema(&transaction)?;
            // Compare the raw admitted fields under the write reservation. Passing
            // the comparison into the UPDATE makes a stale generation a zero-row write.
            let current = SavedAccountResume::read_generation(&transaction, &claim.job_id)?;
            #[cfg(test)]
            if let Some(pause) = claim_test_hooks::AFTER_CHECKS.take() {
                pause();
            }
            let changed = transaction.execute(
                "UPDATE main.jobs
                    SET resume_count=?,last_resumed_at=?,status='running',exit_code=NULL,
                        stdout=NULL,stderr=NULL,duration_seconds=NULL,completed_at=NULL,cancel_requested=0,
                        ai_run_metadata=?,execution_backend='codex',resolved_model=?,resolved_reasoning_effort=?
                  WHERE job_id=? AND status IN ('failed','cancelled') AND ?",
                params![claim.resume_count, claim.resumed_at, json(&claim.history, false)?,
                    model, effort, claim.job_id, current.as_ref() == Some(saved)],
            )?;
            if changed == 0 {
                return Ok(AccountResumeClaim::Lost);
            }
            if changed != 1 {
                return Err(Error::Shape);
            }
            #[cfg(test)]
            if let Some(replace) = claim_test_hooks::BEFORE_COMMIT.take() {
                replace();
            }
            Self::check_resume_db_unmoved(&transaction)?;
            transaction.execute_batch("COMMIT")?;
            Ok(AccountResumeClaim::Claimed(claim))
        };
        let result = update();
        transaction.finish()?;
        result
    }

    #[cfg(unix)]
    fn check_resume_db_unmoved(db: &Connection) -> Result<()> {
        if !crate::executor_registry_file::main_file_unmoved(db) {
            return Err(Error::Shape);
        }
        Ok(())
    }

    #[cfg(unix)]
    pub(crate) fn check_resume_schema(db: &Connection) -> Result<()> {
        let supported: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_list('jobs')
                           WHERE schema='main' AND type='table')
                AND NOT EXISTS(SELECT 1 FROM main.sqlite_schema WHERE type='trigger')",
            [],
            |row| row.get(0),
        )?;
        if !supported {
            return Err(Error::Shape);
        }
        let mut stmt =
            db.prepare("SELECT name,pk,hidden FROM pragma_table_xinfo('jobs','main')")?;
        let mut rows = stmt.query([])?;
        let mut modern_columns = 0;
        while let Some(row) = rows.next()? {
            let name: String = row.get(0)?;
            if row.get::<_, i64>(1)? != i64::from(name == "job_id") || row.get::<_, i64>(2)? != 0 {
                return Err(Error::Shape);
            }
            modern_columns += usize::from(COLUMNS.contains(&name.as_str()));
        }
        if modern_columns != COLUMNS.len() {
            return Err(Error::Shape);
        }
        Ok(())
    }

    /// Check the resolved path before an account mutation opens the registry.
    #[cfg(unix)]
    pub fn account_path_allowed(path: &Path, root: &Path) -> bool {
        use std::os::unix::fs::MetadataExt;

        // A concurrent process of the same user can still replace a parent after this check.
        // This check covers the database file; SQLite sidecars remain outside its scope.
        // The local policy reader can still follow links when reading project configuration.
        path.parent()
            .is_some_and(|parent| crate::account_executor::mutation_parent_allowed(parent, root))
            && match fs::symlink_metadata(path) {
                Ok(metadata) => !metadata.is_file() || metadata.nlink() == 1,
                Err(error) => error.kind() == io::ErrorKind::NotFound,
            }
    }

    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent)?;
        }
        let mut options = fs::OpenOptions::new();
        options.read(true).write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        match options.open(path) {
            Ok(_) => (),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                if !fs::symlink_metadata(path)?.is_file() {
                    return Err(Error::Shape);
                }
                private(path)?;
            }
            Err(e) => return Err(Error::Io(e, IoOperation::Read)),
        }
        let resolved = crate::supply::plain(fs::canonicalize(path)?);
        let db = Connection::open_with_flags(
            &resolved,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        db.busy_timeout(std::time::Duration::from_secs(5))?;
        db.execute_batch(DDL)?;
        let names = db
            .prepare("PRAGMA table_info(jobs)")?
            .query_map([], |r| r.get::<_, String>(1))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        // Python executescript/ALTER statements run in autocommit mode.
        for name in EXTRA {
            if !names.iter().any(|n| n == name) {
                let kind = if matches!(*name, "allow_harness_self_modify" | "resume_count") {
                    "INTEGER NOT NULL DEFAULT 0"
                } else {
                    "TEXT"
                };
                db.execute_batch(&format!("ALTER TABLE jobs ADD COLUMN {name} {kind}"))?;
            }
        }
        let registry = Self {
            db,
            path: path.to_owned(),
        };
        registry.protect()?;
        Ok(registry)
    }
    /// The registry for a question. A question creates none, so without a file it gets an
    /// empty one that lives as long as this value.
    pub fn read(path: &Path) -> Result<Self> {
        if !fs::symlink_metadata(path).is_err_and(|e| e.kind() == io::ErrorKind::NotFound) {
            return Self::open(path);
        }
        let db = Connection::open_in_memory()?;
        db.execute_batch(DDL)?;
        Ok(Self {
            db,
            path: path.to_owned(),
        })
    }
    pub fn connection(&self) -> &Connection {
        &self.db
    }
    fn protect(&self) -> Result<()> {
        for suffix in ["", "-journal", "-shm", "-wal"] {
            let mut path = self.path.as_os_str().to_owned();
            path.push(suffix);
            private(Path::new(&path))?;
        }
        Ok(())
    }
    fn write(&self, query: &str, values: &[SqlValue]) -> Result<usize> {
        // Like `with self._conn`, roll back both statement and commit failures,
        // including trigger FAIL (which preserves partial statement changes).
        let transaction = self.db.unchecked_transaction()?;
        let result = transaction
            .execute(query, params_from_iter(values))
            .and_then(|changed| transaction.execute_batch("COMMIT").map(|()| changed));
        // Explicit finish also surfaces rollback errors; Drop alone discards them.
        // A trigger's ROLLBACK may already have ended the transaction.
        transaction.finish()?;
        let changed = result?;
        self.protect()?;
        Ok(changed)
    }
    /// Insert a complete serialized Python JobRecord (including its defaults).
    pub fn insert(&self, record: &Value) -> Result<()> {
        let mut values = Vec::new();
        for name in COLUMNS {
            let value = &record[*name];
            values.push(match *name {
                "codex_args" => {
                    let args = value
                        .as_array()
                        .ok_or(Error::Shape)?
                        .iter()
                        .map(|v| Ok(Value::String(sanitize(v.as_str().ok_or(Error::Shape)?)?)))
                        .collect::<Result<Vec<_>>>()?;
                    SqlValue::Text(json(&Value::Array(args), true)?)
                }
                "ai_run_metadata" if !value.is_null() => SqlValue::Text(json(value, false)?),
                "stdout" | "stderr" if !value.is_null() => {
                    SqlValue::Text(sanitize(value.as_str().ok_or(Error::Shape)?)?)
                }
                _ => sql(value)?,
            });
        }
        let placeholders = vec!["?"; COLUMNS.len()].join(",");
        self.write(
            &format!(
                "INSERT INTO jobs ({}) VALUES ({placeholders})",
                COLUMNS.join(",")
            ),
            &values,
        )?;
        Ok(())
    }
    pub fn update_route_metadata(
        &self,
        id: &str,
        backend: &Value,
        model: &Value,
        effort: &Value,
    ) -> Result<()> {
        self.write("UPDATE jobs SET execution_backend=?,resolved_model=?,resolved_reasoning_effort=? WHERE job_id=?", &[sql(backend)?,sql(model)?,sql(effort)?,SqlValue::Text(id.into())])?;
        Ok(())
    }
    pub fn update_ai_run_metadata(&self, id: &str, metadata: &Value) -> Result<()> {
        let value = if metadata.is_null() {
            SqlValue::Null
        } else {
            SqlValue::Text(json(metadata, false)?)
        };
        self.write(
            "UPDATE jobs SET ai_run_metadata=? WHERE job_id=?",
            &[value, SqlValue::Text(id.into())],
        )?;
        Ok(())
    }
    pub(crate) fn update_python_metadata(&self, id: &str, metadata: &PythonValue) -> Result<()> {
        let values = [
            SqlValue::Text(metadata.json_sorted(false)),
            SqlValue::Text(id.into()),
        ];
        self.write("UPDATE jobs SET ai_run_metadata=? WHERE job_id=?", &values)?;
        Ok(())
    }
    pub fn update_status(&self, id: &str, status: &str, options: &Value) -> Result<()> {
        let (sets, mut values) = Self::status_update(status, options)?;
        values.push(SqlValue::Text(id.into()));
        self.write(
            &format!("UPDATE jobs SET {} WHERE job_id=?", sets.join(",")),
            &values,
        )?;
        Ok(())
    }
    fn status_update(status: &str, options: &Value) -> Result<(Vec<String>, Vec<SqlValue>)> {
        let mut sets = vec!["status=?".to_owned()];
        let mut values = vec![SqlValue::Text(status.into())];
        for name in [
            "exit_code",
            "stdout",
            "stderr",
            "duration_seconds",
            "completed_at",
        ] {
            let value = &options[name];
            if !value.is_null() {
                sets.push(format!("{name}=?"));
                values.push(if matches!(name, "stdout" | "stderr") {
                    SqlValue::Text(sanitize(value.as_str().ok_or(Error::Shape)?)?)
                } else {
                    sql(value)?
                });
            } else if options["clear_existing_result"] == true {
                sets.push(format!("{name}=NULL"));
            }
        }
        Ok((sets, values))
    }

    #[cfg(unix)]
    pub(crate) fn project_resume(
        &self,
        root: &Path,
        claim: &crate::executor_resume::ClaimedAccountResume,
        metadata: Option<&Value>,
        status: &str,
        options: &Value,
    ) -> Result<()> {
        use rusqlite::{Transaction, TransactionBehavior};
        let (mut sets, mut values) = Self::status_update(status, options)?;
        if let Some(metadata) = metadata {
            sets.push("ai_run_metadata=?".into());
            values.push(SqlValue::Text(json(metadata, false)?));
        }
        values.extend([
            SqlValue::Text(claim.job_id.clone()),
            SqlValue::Text(root.to_str().ok_or(Error::Shape)?.into()),
            SqlValue::Integer(claim.resume_count),
            SqlValue::Text(claim.resumed_at.clone()),
            SqlValue::Text(json(&claim.history, false)?),
        ]);
        let tx = Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)?;
        let result = (|| {
            Self::check_resume_schema(&tx)?;
            let changed = tx.execute(
                &format!(
                    "UPDATE main.jobs SET {} WHERE job_id=? AND repo_root=? COLLATE BINARY
                        AND status='running' AND resume_count=? AND last_resumed_at=?
                        AND ai_run_metadata=? COLLATE BINARY",
                    sets.join(","),
                ),
                params_from_iter(values),
            )?;
            if changed != 1 {
                return Err(Error::ResumeProjectionMiss);
            }
            Self::check_resume_db_unmoved(&tx)?;
            tx.execute_batch("COMMIT")?;
            Ok(())
        })();
        tx.finish()?;
        result
    }

    pub fn cancel(&self, id: &str) -> Result<bool> {
        Ok(self.write(
            "UPDATE jobs SET cancel_requested=1 WHERE job_id=?",
            &[SqlValue::Text(id.into())],
        )? > 0)
    }
    pub fn mark_resumed(&self, id: &str, at: &str) -> Result<()> {
        self.write("UPDATE jobs SET resume_count=COALESCE(resume_count,0)+1,last_resumed_at=?,status='running',exit_code=NULL,stdout=NULL,stderr=NULL,duration_seconds=NULL,completed_at=NULL,cancel_requested=0 WHERE job_id=?",&[SqlValue::Text(at.into()),SqlValue::Text(id.into())])?;
        Ok(())
    }
    pub fn record_artifact_sweep(
        &self,
        id: &str,
        path: &str,
        files: i64,
        bytes: i64,
        at: &str,
    ) -> Result<()> {
        self.write(
            "INSERT INTO artifact_sweeps (job_id,path,files,bytes,swept_at) VALUES (?,?,?,?,?)",
            &[
                SqlValue::Text(id.into()),
                SqlValue::Text(path.into()),
                SqlValue::Integer(files),
                SqlValue::Integer(bytes),
                SqlValue::Text(at.into()),
            ],
        )?;
        Ok(())
    }
}
