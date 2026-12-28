#![cfg(unix)]
#![forbid(unsafe_code)]
#[path = "../src/digest.rs"]
mod digest;

use handoff_packet::{
    mir_cli::migrate,
    mir_core::memory::store::{
        self, Error, MemoryLock, MemoryMode, VecLoading, admit_existing,
        ledger::{self, Schema},
    },
};
use rusqlite::{Connection, trace};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs,
    io::Read as _,
    os::unix::fs::{MetadataExt as _, symlink},
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::Mutex,
    time::{Duration, Instant},
};

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/move/b5.json")).unwrap()
}

type Files = BTreeMap<OsString, (u64, Vec<u8>)>;

struct Case {
    dir: tempfile::TempDir,
    project: PathBuf,
    locks: PathBuf,
    db: PathBuf,
    /// An idle connection of a process that takes no lease.
    live: Option<Connection>,
    /// SQLite's reader needs a WAL index as soon as the WAL holds data.
    wal_index: bool,
    // Closing another descriptor of a live database would drop its SQLite locks.
    held: Vec<fs::File>,
}

impl Case {
    fn new(case: &Value) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let (project, locks) = (base.join("project"), base.join("locks"));
        fs::create_dir_all(project.join(".mir")).unwrap();
        fs::create_dir(&locks).unwrap();
        let db = project.join(if case["default_path"] == true {
            ".mir/memory.db"
        } else {
            "memory.db"
        });
        seed(&db, case["head"].as_str().unwrap_or("019"));
        let c = Connection::open(&db).unwrap();
        if ["wal", "live", "leftover"].iter().any(|k| case[*k] == true) {
            c.execute_batch("PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0;")
                .unwrap();
        }
        c.execute_batch("UPDATE external_archives SET owner='family:sample'")
            .unwrap();
        c.execute_batch(case["sql"].as_str().unwrap_or("")).unwrap();
        let mut live = Some(c);
        if case["leftover"] == true {
            // As in a copied file set: committed frames, no index, no connection.
            let wal = db.with_file_name("memory.db-wal");
            let kept = [&db, &wal].map(|path| (path.clone(), fs::read(path).unwrap()));
            live = None;
            for (path, bytes) in kept {
                fs::write(path, bytes).unwrap();
            }
        } else if case["live"] != true {
            live = None;
        }
        for (suffix, body) in case["files"].as_object().into_iter().flatten() {
            let mut path = db.clone().into_os_string();
            path.push(suffix);
            fs::write(path, body.as_str().unwrap()).unwrap();
        }
        let real = base.join("real.db");
        match case["link"].as_str() {
            Some("symbolic") => {
                fs::rename(&db, &real).unwrap();
                symlink(real, &db).unwrap();
            }
            Some("hard") => fs::hard_link(&db, real).unwrap(),
            _ => (),
        }
        if case["remove"] == true {
            fs::remove_file(&db).unwrap();
        }
        Self {
            dir,
            project,
            locks,
            db,
            live,
            wal_index: case["live"] == true || case["leftover"] == true,
            held: Vec::new(),
        }
    }

    /// Paths, identities and bytes of the database and its sidecars.
    fn files(&mut self) -> Files {
        let mut files = Files::new();
        for entry in fs::read_dir(self.db.parent().unwrap()).unwrap() {
            let path = entry.unwrap().path();
            if path.is_file() {
                let mut file = fs::File::open(&path).unwrap();
                let mut bytes = Vec::new();
                file.read_to_end(&mut bytes).unwrap();
                let name = path.file_name().unwrap().to_owned();
                files.insert(name, (file.metadata().unwrap().ino(), bytes));
                self.held.push(file);
            }
        }
        if self.wal_index {
            files.remove(&OsString::from("memory.db-shm"));
        }
        files
    }

    fn mir<'a>(&self, args: impl IntoIterator<Item = &'a str>) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_mir"));
        command
            .env_clear()
            .env("HOME", self.dir.path())
            .current_dir(&self.project)
            .arg("migrate")
            .args(args);
        command
    }

    fn upgrade_command(&self) -> Command {
        let locks = self.locks.to_str().unwrap();
        let mut command = self.mir(["up", "--existing-only", "--lock-root", locks]);
        if self.db.parent() == Some(&self.project) {
            command.args(["--db", "memory.db"]);
        }
        command
    }

    fn upgrade(&self) -> Value {
        outcome(self.upgrade_command().output().unwrap())
    }

    fn lock(&self, mode: MemoryMode) -> std::io::Result<store::MemoryLease> {
        MemoryLock::open(&self.db, &self.locks, mode)?.acquire(Duration::ZERO)
    }
}

fn outcome(out: Output) -> Value {
    json!([
        out.status.code(),
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap()
    ])
}

fn seed(db: &Path, head: &str) {
    let c = Connection::open(db).unwrap();
    let mut entries = store::migrations();
    entries.retain(|m| m.version.as_str() <= head);
    store::apply_entries(&c, &entries).unwrap();
    c.execute_batch(
        "UPDATE schema_migrations SET applied_at='fixed';
         INSERT INTO external_archives(slug,root_path,mode,owner,created_at)
           VALUES ('docs','docs','indexed','family:old','fixed');",
    )
    .unwrap();
}

/// Ledger names, archive columns and the archive row, without any other content.
fn shape(c: &Connection) -> Value {
    let list = |sql| {
        c.prepare(sql)
            .unwrap()
            .query_map([], |r| r.get::<_, String>(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
    };
    json!({
        "ledger": list("SELECT name FROM schema_migrations ORDER BY rowid"),
        "columns": list("SELECT name FROM pragma_table_xinfo('external_archives') ORDER BY cid"),
        "archives": list("SELECT slug || ' ' || owner FROM external_archives"),
    })
}

fn error(e: &Error) -> Value {
    json!([e.python_class(), e.to_string()])
}

fn check(case: &Value) {
    let data = fixture();
    let id = case["id"].as_str().unwrap();
    let mut t = Case::new(case);
    let want = case["want"].as_str().unwrap();
    let before = t.files();
    assert_eq!(t.upgrade(), data["expected"][want], "{id}");
    let after = t.files();
    let locks: Vec<_> = fs::read_dir(&t.locks)
        .unwrap()
        .map(|e| e.unwrap().metadata().unwrap().len())
        .collect();
    if ["missing", "untrusted"].contains(&want) {
        assert!(locks.is_empty(), "{id}: {locks:?}");
    } else {
        assert_eq!(locks, [0], "{id}");
    }
    if !want.starts_with("upgraded") {
        assert!(
            after == before,
            "{id}: a refusal or an exact 019 must write nothing"
        );
        return;
    }
    let owned;
    let c = match &t.live {
        Some(c) => c,
        None => {
            assert_eq!(after.len(), 1, "{id}: sidecars remain");
            owned = Connection::open(&t.db).unwrap();
            &owned
        }
    };
    let names: Vec<_> = store::migrations().into_iter().map(|m| m.name).collect();
    let actual = shape(c);
    assert_eq!(actual["ledger"], json!(names), "{id}");
    assert_eq!(actual["archives"], json!(["docs family:sample"]), "{id}");
    assert!(matches!(
        ledger::inspect(&t.db).unwrap(),
        Schema::Current(_)
    ));
    // Once: the second run reads the same files and leaves them alone.
    let before = t.files();
    assert_eq!(t.upgrade(), data["expected"]["current"], "{id}: repeated");
    assert!(t.files() == before, "{id}: the repeated run wrote");
}

#[test]
fn hole_is_not_a_pending_upgrade() {
    let data = fixture();
    for case in data["cases"].as_array().unwrap() {
        if case["id"].as_str().unwrap().starts_with("hole") {
            check(case);
        }
    }
}

#[test]
fn only_an_exact_existing_ledger_is_admitted() {
    let data = fixture();
    for case in data["cases"].as_array().unwrap() {
        if !case["id"].as_str().unwrap().starts_with("hole") {
            check(case);
        }
    }
    // The same absent path without the modifier is still a clean initialization.
    let t = Case::new(&json!({"remove": true}));
    let fresh = t.mir(["up", "--db", "memory.db"]).output().unwrap();
    assert_eq!(outcome(fresh), data["expected"]["fresh"]);
    assert_eq!(fs::read_dir(&t.locks).unwrap().count(), 0);
}

#[test]
fn a_shared_reader_blocks_the_upgrade() {
    let mut t = Case::new(&json!({"head": "017"}));
    let reader = t.lock(MemoryMode::Read).unwrap();
    let before = t.files();
    assert_eq!(t.upgrade(), fixture()["expected"]["busy"]);
    assert!(t.files() == before);
    drop(reader);
    assert_eq!(t.upgrade(), fixture()["expected"]["upgraded"]);
}

#[test]
fn the_lease_covers_the_whole_upgrade() {
    let t = Case::new(&json!({"head": "017", "live": true}));
    let writer = t.live.as_ref().unwrap();
    // A foreign writer holds the upgrade at its first DDL statement.
    writer.execute_batch("BEGIN IMMEDIATE").unwrap();
    let child = t
        .upgrade_command()
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let start = Instant::now();
    while t.lock(MemoryMode::Read).is_ok() {
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "no lease was taken"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    std::thread::sleep(Duration::from_secs(1));
    let during = t.lock(MemoryMode::Read).map(|_| ()).map_err(|e| e.kind());
    writer.execute_batch("ROLLBACK").unwrap();
    let out = outcome(child.wait_with_output().unwrap());
    assert_eq!(during, Err(std::io::ErrorKind::TimedOut), "{out}");
    assert_eq!(out, fixture()["expected"]["upgraded"]);
    assert!(t.lock(MemoryMode::Write).is_ok());
}

#[test]
fn another_file_is_never_opened_after_admission() {
    let data = &fixture()["swaps"];
    let cases = data["cases"].as_array().unwrap().iter();
    for id in cases.map(|v| v.as_str().unwrap()).chain(["removed"]) {
        for head in ["017", "018", "019"] {
            let mut t = Case::new(&json!({"head": head}));
            let admitted = admit_existing(&t.db, &t.locks).unwrap();
            let other = t.dir.path().join("other");
            match id {
                "removed" => fs::remove_file(&t.db).unwrap(),
                "edited" => Connection::open(&t.db)
                    .unwrap()
                    .execute_batch("DELETE FROM schema_migrations WHERE version='014'")
                    .unwrap(),
                "lock" => {
                    let lock = fs::read_dir(&t.locks).unwrap().next().unwrap().unwrap();
                    fs::write(&other, "").unwrap();
                    fs::rename(other, lock.path()).unwrap();
                }
                _ => {
                    seed(&other, "017");
                    if id == "other-hole" {
                        Connection::open(&other)
                            .unwrap()
                            .execute_batch("DELETE FROM schema_migrations WHERE version='014'")
                            .unwrap();
                    }
                    fs::rename(other, &t.db).unwrap();
                }
            }
            let before = t.files();
            let refused = admitted.connect(VecLoading::Bundled).map(|_| ());
            let want = if id == "removed" {
                "removed"
            } else {
                "changed"
            };
            assert_eq!(error(&refused.unwrap_err()), data[want], "{id} {head}");
            assert!(t.files() == before, "{id} {head}: the other file changed");
        }
    }
}

#[test]
fn parser_keeps_up_alone_as_released() {
    let data = fixture();
    for case in data["parser"].as_array().unwrap() {
        let mut t = Case::new(&json!({"head": "017"}));
        let before = t.files();
        let argv = case["argv"].as_array().unwrap();
        let argv: Vec<_> = argv.iter().map(|a| a.as_str().unwrap()).collect();
        let want = match case["want"].as_str() {
            Some(name) => &data["expected"][name],
            None => &case["want"],
        };
        let actual = outcome(t.mir(argv.clone()).output().unwrap());
        assert_eq!(actual, *want, "{argv:?}");
        assert!(t.files() == before, "{argv:?}");
    }
    // An injected connector can create a file, so its entry never learns the modifier.
    let argv = [
        "up",
        "--existing-only",
        "--lock-root",
        "/",
        "--db",
        "absent.db",
    ];
    let connect = |_: &Path| -> Result<store::Connection, Error> {
        panic!("the injected connector must not run")
    };
    let (code, _, stderr) = migrate::main(&argv, Path::new("/"), connect, |_| ());
    let stderr = String::from_utf8(stderr).unwrap();
    assert_eq!(code, 2);
    assert!(stderr.ends_with("unrecognized arguments: --existing-only --lock-root /\n"));
}

static STATEMENTS: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

fn record(event: trace::TraceEvent<'_>) {
    if let trace::TraceEvent::Stmt(_, sql) = event {
        let code = sql.lines().find(|l| !l.is_empty() && !l.starts_with("--"));
        let verb = code.and_then(|l| l.split_whitespace().next()).unwrap_or("");
        let verb = verb.trim_end_matches(';').to_uppercase();
        if ["BEGIN", "ALTER", "INSERT", "COMMIT", "ROLLBACK"].contains(&verb.as_str()) {
            let digest = digest::sha256(sql.as_bytes());
            STATEMENTS.lock().unwrap().push((verb, digest));
        }
    }
}

#[test]
fn aborted_ledger_insert_rolls_back_the_column() {
    let data = fixture();
    let mut t = Case::new(&json!({"head": "017", "wal": true}));
    let pre = fs::read(&t.db).unwrap();
    let before = shape(&Connection::open(&t.db).unwrap());

    let admitted = admit_existing(&t.db, &t.locks).unwrap();
    let c = admitted.connect(VecLoading::Bundled).unwrap();
    for mode in [MemoryMode::Read, MemoryMode::Write] {
        let busy = t.lock(mode).map(|_| ()).unwrap_err();
        assert_eq!(busy.kind(), std::io::ErrorKind::TimedOut);
    }
    // The message proves that the column existed when the ledger row was refused.
    c.conn
        .execute_batch(
            "CREATE TEMP TRIGGER fault BEFORE INSERT ON main.schema_migrations BEGIN
               SELECT CASE WHEN EXISTS(
                 SELECT 1 FROM pragma_table_xinfo('external_archives') WHERE name='historical_glob'
               ) THEN RAISE(ABORT,'after the column') ELSE RAISE(ABORT,'before the column') END;
             END",
        )
        .unwrap();
    let statements = trace::TraceEventCodes::SQLITE_TRACE_STMT;
    c.conn.trace_v2(statements, Some(record));
    let failure = error(&store::apply_migrations(&c.conn).unwrap_err());
    c.conn.trace_v2(trace::TraceEventCodes::empty(), None);
    assert_eq!(failure, json!(["IntegrityError", "after the column"]));
    let trace = STATEMENTS.lock().unwrap().clone();
    let verbs: Vec<_> = trace.iter().map(|(verb, _)| verb.as_str()).collect();
    assert_eq!(verbs, ["BEGIN", "ALTER", "INSERT", "ROLLBACK"]);
    assert!(c.conn.is_autocommit());
    let rolled_back = shape(&c.conn);
    assert_eq!(rolled_back, before);
    drop(c);
    drop(admitted);

    let aborted = t.files();
    assert_eq!(aborted.len(), 1, "{:?}", aborted.keys());
    assert!(matches!(ledger::inspect(&t.db).unwrap(), Schema::Legacy017));
    let post = t.db.with_file_name("post.db");
    fs::copy(&t.db, &post).unwrap();
    let retry = t.upgrade();
    assert_eq!(retry, data["expected"]["upgraded"]);
    let retried = shape(&Connection::open(&t.db).unwrap());

    let Some(evidence) = std::env::var_os("MIR_MOVE_EVIDENCE").map(PathBuf::from) else {
        return;
    };
    let digest = |bytes: &[u8]| digest::sha256(bytes);
    let post = fs::read(post).unwrap();
    let after = fs::read(&t.db).unwrap();
    let migrations = store::migrations();
    let last = migrations.last().unwrap();
    let ledger: String = migrations
        .iter()
        .map(|m| format!("{} {}\n", digest(m.body.as_bytes()), m.name))
        .collect();
    let report = json!({
        "format": "mir.move.preledger/1",
        "fault": "TEMP BEFORE INSERT trigger with RAISE(ABORT) on the ledger, after admission",
        "migration": {"name": last.name, "sha256": digest(last.body.as_bytes())},
        "migrations_sha256": digest(ledger.as_bytes()),
        "sources": {
            "src/mir_core/memory/store.rs":
                digest(include_bytes!("../src/mir_core/memory/store.rs")),
            "src/mir_core/memory/store/access.rs":
                digest(include_bytes!("../src/mir_core/memory/store/access.rs")),
            "src/mir_core/memory/store/ledger.rs":
                digest(include_bytes!("../src/mir_core/memory/store/ledger.rs")),
            "src/mir_cli/migrate.rs": digest(include_bytes!("../src/mir_cli/migrate.rs")),
            "src/mir.rs": digest(include_bytes!("../src/mir.rs")),
        },
        "console_sha256": digest(&fs::read(env!("CARGO_BIN_EXE_mir")).unwrap()),
        "statements": trace,
        "error": failure,
        "before": before,
        "after_abort": rolled_back,
        "retry": retry,
        "after_retry": retried,
        "databases": {
            "pre.db": digest(&pre),
            "post-abort.db": digest(&post),
            "post-retry.db": digest(&after),
        },
    });
    for (name, bytes) in [
        ("pre.db", pre),
        ("post-abort.db", post),
        ("post-retry.db", after),
    ] {
        fs::write(evidence.join(name), bytes).unwrap();
    }
    let report = serde_json::to_string_pretty(&report).unwrap() + "\n";
    fs::write(evidence.join("trace.json"), report).unwrap();
}
