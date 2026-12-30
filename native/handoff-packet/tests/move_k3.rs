#![forbid(unsafe_code)]
#[cfg(unix)]
#[path = "support/shared_program.rs"]
mod shared_program;
use handoff_packet::{mir_cli::changes::snapshot_project, mir_core::memory::store};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::Read,
    path::Path,
    process::{Command, Output},
    time::Instant,
};

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/move/k3.json")).unwrap()
}

fn seed(db: &Path, head: &Value) {
    let conn = Connection::open(db).unwrap();
    let mut entries = store::migrations();
    entries.retain(|m| m.version.as_str() <= head.as_str().unwrap_or("019"));
    store::apply_entries(&conn, &entries).unwrap();
    conn.execute_batch("UPDATE schema_migrations SET applied_at='fixed'")
        .unwrap();
}

fn outcome(out: Output) -> Value {
    json!([
        out.status.code(),
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap()
    ])
}

// Closing another descriptor for the database or SHM can release this process's
// SQLite locks on Unix. Keep all descriptors open until the child has exited.
fn files(root: &Path, held: &mut Vec<fs::File>) -> BTreeMap<String, Vec<u8>> {
    let mut result = BTreeMap::new();
    for entry in fs::read_dir(root).unwrap() {
        let path = entry.unwrap().path();
        if path.is_file() {
            let mut file = fs::File::open(&path).unwrap();
            let mut bytes = Vec::new();
            // Windows gives nobody the bytes of the index that SQLite holds as its locks.
            let locked = cfg!(windows) && path.to_str().unwrap().ends_with("-shm");
            let limit = if locked { 120 } else { u64::MAX };
            (&mut file).take(limit).read_to_end(&mut bytes).unwrap();
            held.push(file);
            result.insert(
                path.file_name().unwrap().to_str().unwrap().to_owned(),
                bytes,
            );
        }
    }
    result
}

fn run(data: &Value, case: &Value, id: &str) -> Value {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let db = root.join("memory.db");
    let wal = id.contains("-wal");
    let mut holder = None;
    match id {
        "missing" => (),
        "empty" => fs::write(&db, "").unwrap(),
        "unreadable" => fs::write(&db, "not a database").unwrap(),
        _ => {
            seed(&db, &case["head"]);
            let conn = Connection::open(&db).unwrap();
            if wal {
                conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0;")
                    .unwrap();
            }
            conn.execute_batch(
                "UPDATE schema_migrations SET applied_at='committed' WHERE version='001'",
            )
            .unwrap();
            if let Some(sql) = case["sql"].as_str() {
                conn.execute_batch(sql).unwrap();
            }
            if wal {
                assert!(root.join("memory.db-wal").metadata().unwrap().len() > 32);
                if id.ends_with("wal-writer") {
                    conn.execute_batch("BEGIN IMMEDIATE").unwrap();
                }
                holder = Some(conn);
            }
        }
    }
    // A nonzero first byte makes SQLite attempt recovery even on a read-only open.
    if id == "journal" || id == "cold-journal" {
        let bytes = if id == "journal" {
            b"sentinel"
        } else {
            b"\0entinel"
        };
        fs::write(root.join("memory.db-journal"), bytes).unwrap();
    }
    if case["local"] == true {
        fs::create_dir_all(root.join("src/mir/core/engine/memory/migrations")).unwrap();
    }
    let mut held = Vec::new();
    let mut before = files(&root, &mut held);
    let start = Instant::now();
    let out = Command::new(env!("CARGO_BIN_EXE_mir"))
        .env_clear()
        .env("HOME", &root)
        .env("TMPDIR", std::env::temp_dir())
        .current_dir(&root)
        .args(
            data["argv"]
                .as_array()
                .unwrap()
                .iter()
                .map(|a| a.as_str().unwrap()),
        )
        .output()
        .unwrap();
    let elapsed = start.elapsed();

    let mut actual = outcome(out);
    let mut after = files(&root, &mut held);
    if case["want"] == "sync" {
        // The writer switches the file to WAL: format, change counter and its copy.
        for files in [&mut before, &mut after] {
            let header = files.get_mut("memory.db").unwrap();
            for field in [18..20, 24..28, 92..96] {
                header[field].fill(0);
            }
        }
        // Its lock removes a journal that holds nothing to recover.
        before.remove("memory.db-journal");
    }
    let changed: Vec<_> = after
        .keys()
        .filter(|k| before.get(*k) != after.get(*k))
        .collect();
    eprintln!("{id} {actual} {elapsed:?} changed={changed:?}");
    let effect = if before.get("memory.db") != after.get("memory.db")
        || before.get("memory.db-wal") != after.get("memory.db-wal")
    {
        let reader =
            Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        if reader.table_exists(None, "external_chunks_vec").unwrap() {
            "vector-ddl"
        } else {
            "db-changed"
        }
    } else {
        "same"
    };
    drop(holder);
    actual.as_array_mut().unwrap().push(effect.into());
    eprintln!("case {id} {actual}");
    if effect == "same" && wal {
        // Only aReadMark[1..=4] in SQLite's WAL-index header may change.
        before.get_mut("memory.db-shm").unwrap()[104..120]
            .copy_from_slice(&after["memory.db-shm"][104..120]);
    }
    assert!(
        before == after,
        "{id}: unexpected database or sidecar changes"
    );
    if id.ends_with("wal-writer") {
        assert!(elapsed.as_secs_f64() >= 4.9, "{id}: {elapsed:?}");
    }
    actual
}

#[test]
fn unknown_ledger_cannot_fall_through() {
    let data = fixture();
    assert_eq!(
        json!(
            store::migrations()
                .into_iter()
                .map(|m| m.name)
                .collect::<Vec<_>>()
        ),
        data["ledger"]
    );
    for case in data["cases"].as_array().unwrap() {
        let id = case["id"].as_str().unwrap();
        let actual = run(&data, case, id);
        assert_eq!(
            actual,
            data["expected"][case["want"].as_str().unwrap()],
            "{id}"
        );
        if let Some(wal_id) = case["wal_id"].as_str() {
            assert_eq!(
                run(&data, case, wal_id),
                actual,
                "{wal_id}: live WAL must match the plain database"
            );
        }
    }
}

#[test]
fn malformed_ledger_metadata() {
    let data = fixture();
    for id in ["nullable", "blob"] {
        let case = data["cases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["id"] == id)
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("memory.db");
        seed(&db, &case["head"]);
        Connection::open(&db)
            .unwrap()
            .execute_batch(case["sql"].as_str().unwrap())
            .unwrap();
        let before = snapshot_project(dir.path()).unwrap();
        assert!(
            matches!(store::ledger::inspect(&db), Err(store::Error::Snapshot(_))),
            "{case}"
        );
        assert_eq!(snapshot_project(dir.path()).unwrap(), before, "{case}");
    }
}

#[test]
fn writer_rechecks_schema_before_configuration() {
    use store::ledger::{Schema, inspect};
    for change in ["remove", "replace", "rename"] {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("memory.db");
        seed(&db, &Value::Null);
        let Schema::Current(verified) = inspect(&db).unwrap() else {
            panic!("expected 019");
        };
        match change {
            "remove" => fs::remove_file(&db).unwrap(),
            "replace" => {
                fs::rename(&db, dir.path().join("original")).unwrap();
                seed(&db, &json!("017"));
            }
            "rename" => Connection::open(&db)
                .unwrap()
                .execute_batch("UPDATE schema_migrations SET name='other' WHERE version='018'")
                .unwrap(),
            _ => unreachable!(),
        }
        let before = snapshot_project(dir.path()).unwrap();
        let result = verified.connect_sync(&store::lock_root());
        if change == "remove" {
            assert!(result.is_err(), "writer recreated missing database");
        } else {
            assert!(
                matches!(result, Err(store::Error::Snapshot(_))),
                "{change}: writer must reject changed schema before configure"
            );
        }
        assert_eq!(snapshot_project(dir.path()).unwrap(), before, "{change}");
    }
}

#[cfg(unix)]
#[test]
fn daily_sync_runs_on_a_deployed_database() {
    use std::{io::Write, process::Stdio};

    let expected = &fixture()["deployed-shape"];
    for live in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let root = base.join("project");
        let db = root.join(".mir/memory.db");
        let home = base.join("home");
        let capabilities = base.join("capabilities");
        let console = capabilities.join("active/plugins/mir-lifecycle-hooks/bin/mir");
        for path in [&home, &root.join("docs"), console.parent().unwrap()] {
            fs::create_dir_all(path).unwrap();
        }
        shared_program::link(env!("CARGO_BIN_EXE_mir"), &console);
        fs::write(
            root.join("harness_a.toml"),
            expected["config"].as_str().unwrap(),
        )
        .unwrap();
        let doc = root.join("docs/x.md");
        fs::write(&doc, "Initial.\n").unwrap();
        let run = |args: [&str; 2]| {
            Command::new(&console)
                .env_clear()
                .env("HOME", &home)
                .env("TMPDIR", &base)
                .current_dir(&root)
                .args(args)
                .output()
                .unwrap()
        };
        let migrated = run(["migrate", "up"]);
        assert!(migrated.status.success(), "{migrated:?}");
        let reader = Connection::open(&db).unwrap();
        assert_eq!(
            store::schema_version(&reader).unwrap().as_deref(),
            Some("019")
        );
        let initial = outcome(run(["context", "sync"]));
        eprintln!("deployed-shape initial {initial}");
        assert_eq!(
            initial, expected["initial"],
            "deployed project must sync without any binding"
        );
        let indexed = |reader: &Connection| {
            reader
                .query_row(
                    "SELECT owner,file_hash FROM external_archives a
                     JOIN external_documents d ON a.id=d.archive_id
                     WHERE slug='sample-docs' AND relative_path='docs/x.md'",
                    [],
                    |r| Ok(json!([r.get::<_, String>(0)?, r.get::<_, String>(1)?])),
                )
                .unwrap()
        };
        assert_eq!(
            indexed(&reader),
            json!([expected["owner"], expected["before"]])
        );
        let reader = live.then_some(reader);
        let wal = root.join(".mir/memory.db-wal");
        assert_eq!(wal.metadata().is_ok_and(|m| m.len() > 32), live);
        fs::write(&doc, "Deployed edit.\n").unwrap();

        // Reuse the central_sync process setup from post_edit_memory_sync.rs,
        // with the migrated file and the built console in place of its stubs.
        fs::write(
            root.join(".mir/bootstrap-receipt.json"),
            json!({
                "schema_version":1,"mode":"central_form","status":"ready",
                "console":{"executable":console}
            })
            .to_string(),
        )
        .unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_project-hooks"))
            .arg("post-edit-memory-sync")
            .env_clear()
            .env("CLAUDE_PROJECT_DIR", &root)
            .env("HOME", &home)
            .env("TMPDIR", &base)
            .env("MIR_CAPABILITY_HOME", &capabilities)
            .env("PATH", "/usr/bin:/bin")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(br#"{"tool_input":{"file_path":"docs/x.md"}}"#)
            .unwrap();
        let hook = outcome(child.wait_with_output().unwrap());
        let effect = indexed(&reader.unwrap_or_else(|| Connection::open(&db).unwrap()));
        eprintln!("deployed-shape live={live} {hook} {effect}");
        assert_eq!(hook, expected["hook"]);
        assert_eq!(
            effect,
            json!([expected["owner"], expected["after"]]),
            "hook must index the edit"
        );
    }
}

#[cfg(unix)]
#[test]
fn alias_above_database_parent_is_pinned_between_ledger_opens() {
    use store::ledger::{Schema, inspect};
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let root = base.join("project");
    fs::create_dir(&root).unwrap();
    let db = root.join("memory.db");
    seed(&db, &Value::Null);
    let alias = base.join("alias");
    std::os::unix::fs::symlink(&base, &alias).unwrap();
    let read = |conn: store::Connection| {
        conn.conn
            .query_row("SELECT count(*) FROM schema_migrations", [], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap()
    };
    let Schema::Current(plain) = inspect(&db).unwrap() else {
        panic!("expected 019")
    };
    let physical = read(plain.connect_sync(&store::lock_root()).unwrap());
    let via = alias.join("project/memory.db");
    let Schema::Current(verified) = inspect(&via).unwrap() else {
        panic!("expected 019")
    };
    fs::remove_file(alias).unwrap();
    assert_eq!(
        read(verified.connect_sync(&store::lock_root()).unwrap()),
        physical
    );
}
