#![cfg(unix)]
#![forbid(unsafe_code)]

use handoff_packet::mir_core::memory::{
    external_store::{self, ExternalStore},
    store::{
        self, ConnectOptions, Connection, Error, MemoryLock, MemoryMode, VecLoading, guarded_read,
        read_under_lease,
    },
    vector_index,
};
use serde_json::{Value, json};
use std::{
    cell::Cell,
    collections::BTreeMap,
    ffi::OsString,
    fs,
    io::Write as _,
    os::unix::fs::{MetadataExt as _, PermissionsExt as _, symlink},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/move/b2.json")).unwrap()
}

struct Case {
    dir: tempfile::TempDir,
    db: PathBuf,
    locks: PathBuf,
}

impl Case {
    fn new(case: &Value) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let (project, locks) = (base.join("project"), base.join("locks"));
        fs::create_dir(&project).unwrap();
        fs::create_dir(&locks).unwrap();
        let db = project.join("memory.db");
        seed(&db, "before");
        if let Some(sql) = case["sql"].as_str() {
            rusqlite::Connection::open(&db)
                .unwrap()
                .execute_batch(sql)
                .unwrap();
        }
        for (suffix, body) in case["files"].as_object().into_iter().flatten() {
            fs::write(side(&db, suffix), body.as_str().unwrap()).unwrap();
        }
        Self { dir, db, locks }
    }

    fn lock(&self, mode: MemoryMode) -> std::io::Result<store::MemoryLease> {
        MemoryLock::open(&self.db, &self.locks, mode)?.acquire(Duration::ZERO)
    }

    fn read<T>(&self, body: impl FnOnce(&Connection) -> Result<T, Error>) -> Result<T, Error> {
        guarded_read(&self.db, &self.locks, options(false), body)
    }

    /// Everything that a read could leave behind, with modes and bytes.
    fn files(&self) -> BTreeMap<OsString, (u32, u64, Vec<u8>)> {
        fs::read_dir(self.db.parent().unwrap())
            .unwrap()
            .map(|entry| {
                let path = entry.unwrap().path();
                let stat = path.symlink_metadata().unwrap();
                let name = path.file_name().unwrap().to_owned();
                (name, (stat.mode(), stat.ino(), fs::read(path).unwrap()))
            })
            .collect()
    }

    /// Bytes in each lock file.
    fn lock_files(&self) -> Vec<u64> {
        fs::read_dir(&self.locks)
            .unwrap()
            .map(|entry| entry.unwrap().metadata().unwrap().len())
            .collect()
    }
}

fn seed(db: &Path, value: &str) {
    let c = rusqlite::Connection::open(db).unwrap();
    c.execute_batch("CREATE TABLE items(value TEXT)").unwrap();
    c.execute("INSERT INTO items VALUES (?)", [value]).unwrap();
}

fn side(db: &Path, suffix: &str) -> PathBuf {
    let mut name = db.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}

fn options(vectors: bool) -> ConnectOptions {
    ConnectOptions {
        timeout: Some(fixture()["wait_ms"].as_f64().unwrap() / 1000.),
        vec_loading: if vectors {
            VecLoading::Bundled
        } else {
            VecLoading::Disabled
        },
    }
}

fn first(c: &Connection) -> Result<String, Error> {
    Ok(c.conn
        .query_row("SELECT value FROM items ORDER BY rowid", [], |r| r.get(0))?)
}

fn observed(result: Result<String, Error>) -> Value {
    match result {
        Ok(value) => json!({"value": value}),
        Err(Error::Io(e)) => json!({"error": ["OSError", format!("{:?}", e.kind())]}),
        Err(e) => json!({"error": [e.python_class(), e.to_string()]}),
    }
}

fn outcome<T>(result: std::io::Result<T>) -> String {
    match result {
        Ok(_) => "ok".into(),
        Err(e) => format!("{:?}", e.kind()),
    }
}

fn change(t: &Case, case: &Value) {
    let text = |v: &Value| v.as_str().unwrap().to_owned();
    let old = t.dir.path().join("old");
    // Rename a complete file over the old one, so that only identity must differ.
    let swap = |path: &Path, body: &[u8]| {
        let new = t.dir.path().join("new");
        fs::write(&new, body).unwrap();
        fs::rename(new, path).unwrap();
    };
    if let Some(write) = case["write"].as_array() {
        fs::write(side(&t.db, &text(&write[0])), text(&write[1])).unwrap();
    } else if let Some(suffix) = case["remove"].as_str() {
        fs::remove_file(side(&t.db, suffix)).unwrap();
    } else if let Some(suffix) = case["append"].as_str() {
        let path = side(&t.db, suffix);
        let mut file = fs::File::options().append(true).open(path).unwrap();
        file.write_all(b"x").unwrap();
    } else if let Some(pair) = case["swap"].as_array() {
        let path = side(&t.db, &text(&pair[0]));
        let body = pair[1]
            .as_str()
            .map_or_else(|| fs::read(&path).unwrap(), |body| body.into());
        swap(&path, &body);
    } else if let Some(kind) = case["directory"].as_str() {
        let project = t.db.parent().unwrap();
        fs::rename(project, &old).unwrap();
        match kind {
            "link" => symlink(&old, project).unwrap(),
            "file" => fs::write(project, "").unwrap(),
            _ => {
                fs::create_dir(project).unwrap();
                fs::copy(old.join("memory.db"), &t.db).unwrap();
            }
        }
    } else {
        assert_eq!(case["lock"], true, "{case}");
        for entry in fs::read_dir(&t.locks).unwrap() {
            swap(&entry.unwrap().path(), b"");
        }
    }
}

#[test]
fn sidecar_swap_after_open_discards_body() {
    let data = fixture();
    let mut wrong = Vec::new();
    for case in data["races"].as_array().unwrap() {
        for body_fails in [false, true] {
            let t = Case::new(case);
            let actual = observed(t.read(|c| {
                let value = first(c)?;
                change(&t, case);
                if body_fails {
                    return Err(Error::Snapshot("body error"));
                }
                Ok(value)
            }));
            let want = &data["expected"][case["want"].as_str().unwrap()];
            if actual != *want {
                wrong.push(format!("{} body_fails={body_fails}: {actual}", case["id"]));
            }
        }
    }
    assert!(wrong.is_empty(), "left the read:\n{}", wrong.join("\n"));
}

#[test]
fn states_before_the_read_are_kept() {
    let data = fixture();
    for case in data["states"].as_array().unwrap() {
        let id = case["id"].as_str().unwrap();
        let t = Case::new(case);
        let project = t.db.parent().unwrap();
        let mode = |path: &Path, bits| {
            fs::set_permissions(path, fs::Permissions::from_mode(bits)).unwrap();
        };
        if case["remove"] == true {
            fs::remove_file(&t.db).unwrap();
        }
        if case["link"] == true {
            fs::rename(&t.db, t.dir.path().join("real.db")).unwrap();
            symlink(t.dir.path().join("real.db"), &t.db).unwrap();
        }
        if case["read_only"] == true {
            mode(&t.db, 0o444);
            mode(project, 0o555);
        }
        let before = t.files();
        let ran = Cell::new(false);
        let actual = observed(t.read(|c| {
            ran.set(true);
            first(c)
        }));
        let after = t.files();
        if case["read_only"] == true {
            mode(project, 0o755);
        }
        assert_eq!(
            actual,
            data["expected"][case["want"].as_str().unwrap()],
            "{id}"
        );
        let refused = !["value", "invalid"].contains(&case["want"].as_str().unwrap());
        assert_eq!(ran.get(), !refused, "{id}: a refusal comes before the body");
        assert_eq!(after, before, "{id}: a read must leave no trace");
        let locks: &[u64] = match id {
            "absent" | "linked" => &[],
            _ => &[0],
        };
        assert_eq!(t.lock_files(), locks, "{id}");
    }
}

#[test]
fn lease_spans_open_through_final_validation() {
    let data = fixture();
    // The lock comes before the first look at the files: a WAL refusal here would
    // describe a state that the writer may still be changing.
    let t = Case::new(&json!({"files": {"-wal": "x"}}));
    let writer = t.lock(MemoryMode::Write).unwrap();
    let start = Instant::now();
    let ran = Cell::new(false);
    let blocked = t.read(|c| {
        ran.set(true);
        first(c)
    });
    assert_eq!(observed(blocked), data["expected"]["busy"]);
    let wait = Duration::from_millis(data["wait_ms"].as_u64().unwrap());
    assert!((wait..Duration::from_secs(2)).contains(&start.elapsed()));
    assert!(!ran.get(), "the body ran beside a writer");
    drop(writer);

    /// Dropped by the read after the final validation refused it.
    struct Value<'a>(&'a Case, &'a Cell<Option<String>>);
    impl Drop for Value<'_> {
        fn drop(&mut self) {
            self.1.set(Some(outcome(self.0.lock(MemoryMode::Write))));
        }
    }
    let t = Case::new(&json!({}));
    let dropped = Cell::new(None);
    let result = t.read(|c| {
        first(c)?;
        assert_eq!(outcome(t.lock(MemoryMode::Read)), "ok");
        assert_eq!(outcome(t.lock(MemoryMode::Write)), "TimedOut");
        fs::write(side(&t.db, "-shm"), "x").unwrap();
        Ok(Value(&t, &dropped))
    });
    let refused = result.map(|_| "left".to_owned());
    assert_eq!(observed(refused), data["expected"]["changed"]);
    assert_eq!(dropped.take().as_deref(), Some("TimedOut"));
    assert_eq!(outcome(t.lock(MemoryMode::Write)), "ok");
}

#[test]
fn only_the_locked_file_is_read() {
    let data = fixture();
    let t = Case::new(&json!({}));
    let lease = t.lock(MemoryMode::Read).unwrap();
    assert_eq!(lease.database(), t.db);
    let read = || observed(read_under_lease(&lease, VecLoading::Disabled, first));
    assert_eq!(read(), data["expected"]["value"]);
    let other = t.dir.path().join("other");
    seed(&other, "after");
    fs::rename(other, &t.db).unwrap();
    assert_eq!(read(), data["expected"]["changed"]);
}

const CLOCK: &dyn Fn() -> String = &|| "fixed".into();

fn index(t: &Case, table: &Value) {
    fs::remove_file(&t.db).unwrap();
    let c = store::connect(&t.db, options(true)).unwrap();
    assert!(c.vec_available, "{:?}", c.vec_reason());
    store::apply_migrations(&c.conn).unwrap();
    c.conn
        .execute_batch(
            "INSERT INTO external_archives(id,slug,root_path,mode,owner,created_at)
               VALUES (1,'docs','/synthetic','indexed','family:your-harness','fixed');
             INSERT INTO external_documents(id,archive_id,relative_path,file_hash)
               VALUES (1,1,'docs/a.md','00');
             INSERT INTO external_chunks(id,document_id,chunk_index,byte_start,byte_end,text_hash)
               VALUES (1,1,0,0,8,'00');
             INSERT INTO external_chunks_fts(rowid,content) VALUES (1,'sentinel');
             INSERT INTO external_store_meta VALUES ('external_embedding_fingerprint','seed');",
        )
        .unwrap();
    match table.as_str() {
        Some("vec0") => {
            let dim = external_store::DEFAULT_EMBED_DIM;
            external_store::ensure_external_vec_table(&c.conn, dim).unwrap();
            vector_index::upsert_vector(&c.conn, 1, &vector(), dim, "external_chunks_vec").unwrap();
        }
        Some("plain") => c
            .conn
            .execute_batch("CREATE TABLE external_chunks_vec(rowid INTEGER, embedding BLOB)")
            .unwrap(),
        _ => (),
    }
}

fn vector() -> Vec<f64> {
    let mut v = vec![0.; external_store::DEFAULT_EMBED_DIM];
    v[1] = 1.;
    v
}

#[test]
fn vectors_are_stated_and_never_created() {
    for case in fixture()["vectors"].as_array().unwrap() {
        let id = case["id"].as_str().unwrap();
        let t = Case::new(&json!({}));
        index(&t, &case["table"]);
        let before = t.files();
        assert_eq!(before.len(), 1, "{id}: the seed must close its WAL");
        let options = options(case["load"] == true);
        let actual = guarded_read(&t.db, &t.locks, options, |c| {
            let failed = |e: String| Error::Io(std::io::Error::other(e));
            let es = ExternalStore::for_reading(c, CLOCK).map_err(|e| failed(e.message))?;
            let mut encoded = 0;
            let mut encode = |texts: &[String]| {
                encoded += 1;
                Ok(vec![vector(); texts.len()])
            };
            let hits: Vec<_> = es
                .search("sentinel", 5, &[], false, Some(&mut encode), Some("seed"))
                .map_err(|e| failed(e.to_string()))?
                .iter()
                .map(|h| json!([h.relative_path, format!("{:.6}", h.score)]))
                .collect();
            let coverage = es.vector_coverage(1).map_err(|e| failed(e.message))?;
            Ok(json!({"absence": es.vector_absence(), "coverage": coverage,
                "encoded": encoded, "hits": hits}))
        });
        let actual = actual.unwrap_or_else(|e| json!(e.to_string()));
        let mut want = case.clone();
        for key in ["id", "table", "load"] {
            want.as_object_mut().unwrap().remove(key);
        }
        assert_eq!(actual, want, "{id}");
        assert_eq!(t.files(), before, "{id}: a read must leave no trace");
    }
}
