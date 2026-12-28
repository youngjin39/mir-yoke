//! One row of migration numbers: every kind of store that `mir migrate up` can meet, made up here.
#![cfg(unix)]
#![forbid(unsafe_code)]
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

/// The schemas that the other program left. 018 of this program is that of the other one with the
/// column in the place of the table.
const OTHER: &str = include_str!("fixtures/stores_of_harness.json");
const GLOBS: &str = "018_external_archive_history_globs.sql";
const META: &str = "019_vec_index_meta.sql";
const HARNESS_018: &str = "018_vec_index_meta.sql";
const VECTOR_TABLE: &str =
    "CREATE TABLE vec_index_meta (\n  key TEXT PRIMARY KEY,\n  value TEXT NOT NULL\n)";
const COLUMN: &str = "ALTER TABLE external_archives ADD COLUMN historical_glob TEXT;";
const ROWS: &str = "INSERT INTO facts(id, predicate, object_literal) VALUES (7, 'use', 'cedar');
    INSERT INTO external_archives(id, slug, root_path, mode, owner, created_at)
      VALUES (3, 'kept', 'kept', 'indexed', 'family:kept', 'then');";

struct Store {
    dir: PathBuf,
    db: PathBuf,
    _root: tempfile::TempDir,
}

impl Store {
    fn empty() -> Self {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().canonicalize().unwrap();
        fs::create_dir(dir.join(".mir")).unwrap();
        let db = dir.join(".mir/memory.db");
        Self {
            dir,
            db,
            _root: root,
        }
    }

    /// A store in a rollback journal, so that a change of the journal mode is a change of the file.
    fn new(kind: &str) -> Self {
        let store = Self::empty();
        let c = store.open();
        let data: Value = serde_json::from_str(OTHER).unwrap();
        let of = if kind.starts_with("from_") {
            kind
        } else {
            "018_of_harness"
        };
        let made = &data["stores"][of];
        let objects = made["objects"].as_array().unwrap().iter();
        let objects = objects.map(|i| &data["objects"][i.as_u64().unwrap() as usize]);
        for object in objects.clone() {
            // A virtual table brings its own tables with it.
            let (name, sql) = (object[1].as_str().unwrap(), object[2].as_str().unwrap());
            if !(object[0] == "table" && name.contains("_fts_")) {
                c.execute_batch(sql).unwrap();
            }
        }
        for name in made["ledger"].as_array().unwrap() {
            record(&c, name.as_str().unwrap());
        }
        assert_eq!(schema(&c), json!(objects.collect::<Vec<_>>()), "{kind}");
        c.execute_batch(ROWS).unwrap();
        if matches!(kind, "017" | "018") {
            c.execute_batch(
                "DELETE FROM schema_migrations WHERE version='018'; DROP TABLE vec_index_meta;",
            )
            .unwrap();
        }
        if kind == "018" {
            c.execute_batch(COLUMN).unwrap();
            record(&c, GLOBS);
        }
        store
    }

    fn open(&self) -> Connection {
        Connection::open(&self.db).unwrap()
    }

    fn mir(&self, args: &[&str]) -> (i32, String, String) {
        let temp = self.dir.join("tmp");
        fs::create_dir_all(&temp).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_mir"))
            .args(args)
            .current_dir(&self.dir)
            .env_clear()
            .env("HOME", &self.dir)
            .env("TMPDIR", &temp)
            .env("PATH", "/usr/bin:/bin")
            .env("GIT_CEILING_DIRECTORIES", self.dir.parent().unwrap())
            .output()
            .unwrap();
        (
            out.status.code().unwrap(),
            String::from_utf8(out.stdout).unwrap(),
            String::from_utf8(out.stderr).unwrap(),
        )
    }

    /// Every file beside the database, with its bytes.
    fn files(&self) -> BTreeMap<String, Vec<u8>> {
        let entries = fs::read_dir(self.db.parent().unwrap()).unwrap();
        let entries = entries.map(|e| e.unwrap().path());
        let name = |p: &Path| p.file_name().unwrap().to_str().unwrap().to_owned();
        entries.map(|p| (name(&p), fs::read(&p).unwrap())).collect()
    }
}

fn record(c: &Connection, name: &str) {
    let sql = "INSERT INTO schema_migrations VALUES (?1, ?2, '2026-12-01T00:00:00.000001+00:00')";
    c.execute(sql, [&name[..3], name]).unwrap();
}

fn list(c: &Connection, sql: &str) -> Vec<Value> {
    let mut statement = c.prepare(sql).unwrap();
    let rows = statement.query_map([], |r| r.get::<_, String>(0)).unwrap();
    rows.map(|r| serde_json::from_str(&r.unwrap()).unwrap())
        .collect()
}

fn schema(c: &Connection) -> Value {
    let sql = "SELECT json_array(type, name, sql) FROM sqlite_schema WHERE sql IS NOT NULL
               ORDER BY rowid";
    list(c, sql).into()
}

fn sorted(schema: Value) -> Vec<String> {
    let mut all: Vec<_> = schema
        .as_array()
        .unwrap()
        .iter()
        .map(Value::to_string)
        .collect();
    all.sort();
    all
}

/// The ledger in its order, and the row that was there before.
fn content(c: &Connection) -> Value {
    json!([
        list(
            c,
            "SELECT json_quote(name) FROM schema_migrations ORDER BY rowid"
        ),
        list(c, "SELECT json_array(id, object_literal) FROM facts"),
        list(c, "SELECT json_array(id, slug) FROM external_archives"),
    ])
}

fn names(last: &[&str]) -> Vec<String> {
    let mut names: Vec<String> = [
        "001_initial.sql",
        "002_metaswarm_fields.sql",
        "003_mir_additions.sql",
        "004_indexes_and_search.sql",
        "014_canonicalize_predicates.sql",
        "015_external_store.sql",
        "016_mir_sign_nonces.sql",
        "017_adr53_context_metadata.sql",
    ]
    .map(String::from)
    .into();
    names.extend(last.iter().map(|n| n.to_string()));
    names
}

const CURRENT: &str = "already up to date\nschema_version: 019\nsqlite-vec: ok\n";

#[test]
fn up_brings_every_kind_of_store_to_019() {
    let other: Value = serde_json::from_str(OTHER).unwrap();
    let made = other["stores"]["from_empty"]["objects"].as_array().unwrap();
    let made = made
        .iter()
        .map(|i| other["objects"][i.as_u64().unwrap() as usize].clone());
    let expected = sorted(made.collect::<Vec<_>>().into());
    for (kind, applied) in [
        (
            "absent",
            "10: 001, 002, 003, 004, 014, 015, 016, 017, 018, 019",
        ),
        ("017", "2: 018, 019"),
        ("018", "1: 019"),
        ("018_of_harness", "2: 018, 019"),
    ] {
        let store = match kind {
            "absent" => Store::empty(),
            _ => Store::new(kind),
        };
        let (code, out, err) = store.mir(&["migrate", "up"]);
        let want = format!("applied {applied}\nschema_version: 019\nsqlite-vec: ok\n");
        assert_eq!((code, out, err), (0, want, String::new()), "{kind}");
        let c = store.open();
        // The other program leaves exactly these objects, whatever the store was before.
        assert_eq!(sorted(schema(&c)), expected, "{kind}");
        let kept = match kind {
            "absent" => json!([names(&[GLOBS, META]), [], []]),
            _ => json!([names(&[GLOBS, META]), [[7, "cedar"]], [[3, "kept"]]]),
        };
        assert_eq!(content(&c), kept, "{kind}");
        drop(c);
        let before = store.files();
        let again = store.mir(&["migrate", "up"]);
        assert_eq!(again, (0, CURRENT.into(), String::new()), "{kind}");
        assert!(store.files() == before, "{kind}: the second run wrote");
    }
}

/// The row of 019 cannot be written, so the column and the name of 018 are not there either.
#[test]
fn up_is_one_transaction() {
    for kind in ["017", "018_of_harness"] {
        let store = Store::new(kind);
        let c = store.open();
        c.execute_batch(
            "CREATE TRIGGER fault BEFORE INSERT ON schema_migrations WHEN NEW.version = '019'
             BEGIN SELECT RAISE(ABORT, 'injected'); END",
        )
        .unwrap();
        let before = (schema(&c), content(&c));
        drop(c);
        let (code, out, err) = store.mir(&["migrate", "up"]);
        assert_eq!((code, out.as_str()), (1, ""), "{kind}: {err}");
        assert!(err.ends_with("IntegrityError: injected\n"), "{err}");
        let c = store.open();
        assert_eq!((schema(&c), content(&c)), before, "{kind}");
        c.execute_batch("DROP TRIGGER fault").unwrap();
        drop(c);
        assert_eq!(store.mir(&["migrate", "up"]).0, 0, "{kind}");
    }
}

#[test]
fn a_refusal_names_the_fault_and_changes_no_file() {
    let glob = "the column external_archives.historical_glob";
    let table = "the table vec_index_meta";
    let row = |name: &str| {
        format!(
            "INSERT INTO schema_migrations VALUES ('{}', '{name}', 'then');",
            &name[..3]
        )
    };
    let cases = [
        // Another name.
        (
            "018",
            "UPDATE schema_migrations SET name='018_other.sql' WHERE version='018'".to_owned(),
            format!(
                "migration 018 of this memory DB is 018_other.sql, of this program {GLOBS}; no \
                 known Mir program made it"
            ),
        ),
        (
            "018",
            row("019_other.sql"),
            format!(
                "migration 019 of this memory DB is 019_other.sql, of this program {META}; no \
                 known Mir program made it"
            ),
        ),
        // A name without its change.
        ("017", row(GLOBS), format!("{glob} is recorded and missing")),
        (
            "017",
            row(HARNESS_018),
            format!("{table} is recorded and missing"),
        ),
        ("018", row(META), format!("{table} is recorded and missing")),
        (
            "018_of_harness",
            row(META),
            "019 is recorded without the common 018".into(),
        ),
        (
            "017",
            VECTOR_TABLE.to_owned() + ";" + &row(META),
            "019 is recorded without the common 018".into(),
        ),
        // A change without its name.
        (
            "017",
            COLUMN.into(),
            format!("{glob} is there and not recorded"),
        ),
        (
            "018_of_harness",
            COLUMN.into(),
            format!("{glob} is there and not recorded"),
        ),
        (
            "017",
            VECTOR_TABLE.into(),
            format!("{table} is there and not recorded"),
        ),
        (
            "018",
            VECTOR_TABLE.into(),
            format!("{table} is there and not recorded"),
        ),
        // Another form.
        (
            "018_of_harness",
            "ALTER TABLE vec_index_meta ADD COLUMN extra TEXT".into(),
            format!("{table} has another form"),
        ),
        (
            "017",
            "ALTER TABLE external_archives ADD COLUMN historical_glob INTEGER;".to_owned()
                + &row(GLOBS),
            format!("{glob} has another form"),
        ),
    ];
    for (kind, sql, reason) in &cases {
        // At rest in a rollback journal, and with rows that stand only in the WAL of a session.
        for live in [false, true] {
            let store = Store::new(kind);
            let c = store.open();
            if live {
                c.execute_batch("PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0")
                    .unwrap();
            }
            c.execute_batch(sql).unwrap();
            let held = live.then_some(c);
            let before = store.files();
            let named = reason.starts_with("migration");
            let why = "the ledger and the schema of this memory DB disagree: ";
            let why = if named { "" } else { why };
            let line = format!("migration refused, nothing applied: {why}{reason}\n");
            let got = store.mir(&["migrate", "up"]);
            assert_eq!(got, (2, String::new(), line), "{kind}: {sql}");
            let mut after = store.files();
            if live {
                // The marks of the readers are in the index of the WAL.
                after.insert("memory.db-shm".into(), before["memory.db-shm"].clone());
            }
            assert!(after == before, "{kind}: {sql}: a file changed");
            drop(held);
        }
    }
}

/// Stores are converted one after another, so the commands work before and after it.
#[test]
fn commands_read_and_write_a_store_before_and_after_its_conversion() {
    for (kind, last) in [
        ("018", &[GLOBS][..]),
        ("from_empty", &[GLOBS, META]),
        ("from_018", &[GLOBS, META]),
        ("from_018_of_harness", &[GLOBS, META]),
    ] {
        let store = Store::new(kind);
        let docs = store.dir.join("docs/decisions");
        fs::create_dir_all(&docs).unwrap();
        fs::write(store.dir.join("docs/cedar.md"), "# Cedar\n\nThe hill.\n").unwrap();
        let note = "---\ntitle: Note one\nstatus: active\n---\n# Note one\n";
        fs::write(docs.join("adr-1-note.md"), note).unwrap();
        fs::write(
            store.dir.join("harness_a.toml"),
            "[memory.embedding]\nbase_url = \"\"\n[[memory.external_archives]]\nslug = \"docs\"
root = \"docs\"\nmode = \"indexed\"\n",
        )
        .unwrap();
        let head = if last.len() == 1 { "018" } else { "019" };
        let status = format!("schema_version: {head}\n");
        for (args, answer) in [
            (&["migrate", "status"][..], status.as_str()),
            (
                &["context", "sync"],
                "docs: inserted=2 reindexed=0 unchanged=0 deleted=0\n",
            ),
            (&["context", "pull", "hill"], "docs:cedar.md"),
            (
                &["memory", "ingest-md", "docs/decisions/adr-1-note.md"],
                "ingested: facts+=",
            ),
            (&["memory", "query", "cedar"], "cedar"),
            (&["memory", "reconcile-missing"], "expired=0"),
            (&["memory", "gc", "--apply"], "expired=0"),
            (&["memory", "doctor"], "ready\n"),
        ] {
            let (code, out, err) = store.mir(args);
            assert!(
                code == 0 && out.contains(answer),
                "{kind}: {args:?}: {code} {out} {err}"
            );
        }
        let c = store.open();
        let ledger = list(
            &c,
            "SELECT json_quote(name) FROM schema_migrations ORDER BY rowid",
        );
        assert_eq!(json!(ledger), json!(names(last)), "{kind}");
        let stored = list(&c, "SELECT json(count(*)) FROM external_documents");
        assert_eq!(stored, [2], "{kind}");
    }
}

/// The exact schema that Mir Harness leaves behind, from each of the stores it can convert.
#[test]
fn a_store_that_the_other_program_converted_is_current_here() {
    for kind in ["from_empty", "from_018", "from_018_of_harness"] {
        let store = Store::new(kind);
        let before = store.open();
        let state = (schema(&before), content(&before));
        drop(before);
        let got = store.mir(&["migrate", "up"]);
        assert_eq!(got, (0, CURRENT.into(), String::new()), "{kind}");
        let c = store.open();
        assert_eq!((schema(&c), content(&c)), state, "{kind}");
    }
}

/// The controlled upgrade knows the same kinds, and an ordinary write refuses the one that it
/// cannot write until it is converted.
#[test]
fn the_controlled_upgrade_takes_the_same_kinds() {
    let up = |store: &Store| {
        let locks = store.dir.join("locks");
        fs::create_dir_all(&locks).unwrap();
        let locks = locks.to_str().unwrap();
        store.mir(&["migrate", "up", "--existing-only", "--lock-root", locks])
    };
    for (kind, applied) in [
        ("017", "2: 018, 019"),
        ("018", "1: 019"),
        ("018_of_harness", "2: 018, 019"),
    ] {
        let store = Store::new(kind);
        if kind == "018_of_harness" {
            let before = store.files();
            let insert = ["memory", "insert", "--subject", "a", "--predicate", "use"];
            let (code, out, err) = store.mir(&[&insert[..], &["--object", "b"]].concat());
            assert_eq!(code, 2, "{err}");
            assert!(out.contains("unverified memory.db schema"), "{out}{err}");
            assert!(store.files() == before);
        }
        let want = format!("applied {applied}\nschema_version: 019\nsqlite-vec: ok\n");
        assert_eq!(up(&store), (0, want, String::new()), "{kind}");
        assert_eq!(up(&store), (0, CURRENT.into(), String::new()), "{kind}");
        let expected = json!([names(&[GLOBS, META]), [[7, "cedar"]], [[3, "kept"]]]);
        assert_eq!(content(&store.open()), expected, "{kind}");
    }
    let refused = "mir migrate up --existing-only: refused, no migration applied: unverified \
                   memory.db schema\n";
    for (kind, sql) in [
        ("018", VECTOR_TABLE),
        ("018_of_harness", COLUMN),
        ("018_of_harness", "DROP TABLE vec_index_meta"),
    ] {
        let store = Store::new(kind);
        store.open().execute_batch(sql).unwrap();
        let before = store.files();
        assert_eq!(up(&store), (2, String::new(), refused.into()), "{kind}");
        assert!(store.files() == before, "{kind}: {sql}: a file changed");
    }
}
