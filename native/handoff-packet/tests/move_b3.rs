#![forbid(unsafe_code)]

#[path = "support/memory_readers.rs"]
mod memory_readers;

use handoff_packet::mir_core::memory::store::{self, Error, MemoryLock, MemoryMode};
use memory_readers::{Case, bits, mode, repository, symlink};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{
    cell::Cell,
    ffi::OsString,
    fs,
    path::Path,
    sync::Barrier,
    time::{Duration, Instant},
};

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/move/b3.json")).unwrap()
}

fn case(state: &Value) -> Case {
    Case::new(&fixture(), state, |_, _| ())
}

fn lock_file(t: &Case) -> std::path::PathBuf {
    drop(t.lock(MemoryMode::Read).unwrap());
    let mut names = fs::read_dir(&t.locks).unwrap();
    names.next().unwrap().unwrap().path()
}

#[test]
fn projection_apply_takes_shared_db_lock() {
    let data = fixture();
    let mut t = case(&json!({}));
    let apply = &data["apply"];
    let writer = t.lock(MemoryMode::Write).unwrap();
    let start = Instant::now();
    let before = t.files();
    let blocked = t.run(&apply["argv"]);
    assert_eq!(blocked, data["refusals"]["locked"]["line"]);
    assert!(start.elapsed() >= Duration::from_secs(5));
    assert!(t.files() == before, "a refused read wrote the projection");
    t.check("exclusive lease", "locked");
    drop(writer);

    let reader = t.lock(MemoryMode::Read).unwrap();
    let answer = t.run(&apply["argv"]);
    assert_eq!(answer, apply["answer"]);
    let written = fs::read_to_string(t.project().join("out.md")).unwrap();
    assert_eq!(written, apply["file"].as_str().unwrap());
    let mut after = t.files();
    after.insert("out.md".into(), before[&OsString::from("out.md")].clone());
    assert!(after == before, "only the projection may change");
    drop(reader);
}

#[test]
fn every_state_keeps_its_answer_and_its_files() {
    Case::check_states(&fixture(), |_, _| ());
}

#[test]
fn first_readers_at_once_share_one_new_lock() {
    let t = case(&json!({}));
    for round in 0..10 {
        let locks = t.locks.join(round.to_string());
        fs::create_dir(&locks).unwrap();
        let start = Barrier::new(8);
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    start.wait();
                    MemoryLock::open(&t.db, &locks, MemoryMode::Read).unwrap();
                });
            }
        });
        assert_eq!(fs::read_dir(&locks).unwrap().count(), 1);
    }
}

#[test]
fn only_an_unusable_lock_directory_is_read_past() {
    for row in fixture()["locks"].as_array().unwrap() {
        let id = row["id"].as_str().unwrap();
        // Windows has no modes, and there the rights of others are not asked.
        if cfg!(windows) && (row["mode"].is_u64() || id.ends_with("open to others")) {
            continue;
        }
        let mut t = case(&json!({}));
        let base = t.dir.path().canonicalize().unwrap();
        let real = base.join("real");
        let mir = t.db.parent().unwrap().to_owned();
        match id {
            "absent" => fs::remove_dir(&t.locks).unwrap(),
            "file" => t.locks = base.join("project/out.md"),
            "linked directory" => {
                fs::rename(&t.locks, &real).unwrap();
                symlink(&real, &t.locks).unwrap();
            }
            "linked database" => {
                fs::rename(&t.db, mir.join("real.db")).unwrap();
                symlink(mir.join("real.db"), &t.db).unwrap();
                repository(t.project());
            }
            "hard-linked database" => fs::hard_link(&t.db, &real).unwrap(),
            "database directory open to others" => mode(&mir, 0o777),
            "linked lock" => {
                let lock = lock_file(&t);
                fs::rename(&lock, &real).unwrap();
                symlink(&real, lock).unwrap();
            }
            "hard-linked lock" => fs::hard_link(lock_file(&t), &real).unwrap(),
            _ => mode(&t.locks, row["mode"].as_u64().unwrap() as u32),
        }
        t.check(id, row["want"].as_str().unwrap());
        if row["mode"].is_u64() {
            mode(&t.locks, 0o700);
        }
        if let Ok(locks) = fs::read_dir(&t.locks) {
            assert_eq!(locks.count() as u64, row["locks"], "{id}");
        }
    }
}

#[test]
fn a_change_during_the_read_is_read_once_more() {
    for locks in ["locks", "none"] {
        for change in ["commit", "replace"] {
            let t = case(&json!({"wal": "closed"}));
            let root = t.dir.path().canonicalize().unwrap().join(locks);
            let (runs, writer) = (Cell::new(0), Cell::new(None));
            let count = |c: &Connection| -> Result<i64, Error> {
                Ok(c.query_row("SELECT count(*) FROM facts", [], |r| r.get(0))?)
            };
            let commit = |path: &Path| {
                let c = Connection::open(path).unwrap();
                c.execute_batch("INSERT INTO facts(status) VALUES ('active')")
                    .unwrap();
                c
            };
            let answer = store::read(&t.db, &root, None, |c| {
                runs.set(runs.get() + 1);
                let before = count(&c.conn)?;
                if change == "commit" {
                    writer.set(Some(commit(&t.db)));
                } else {
                    let new = t.dir.path().join("new");
                    fs::copy(&t.db, &new).unwrap();
                    drop(commit(&new));
                    let replaced = fs::rename(new, &t.db);
                    assert_eq!(replaced.is_ok(), cfg!(unix), "{replaced:?}");
                }
                Ok([before, count(&c.conn)?])
            });
            // Nobody replaces an open database on Windows, so there one run is enough.
            if cfg!(windows) && change == "replace" {
                assert_eq!((answer.unwrap(), runs.get()), ([5, 5], 1), "{locks}");
                continue;
            }
            // The second answer: it holds the first change and, in one transaction,
            // neither shows its own change nor asks for a third run.
            assert_eq!(answer.unwrap(), [6, 6], "{locks} {change}");
            assert_eq!(runs.get(), 2, "{locks} {change}");
        }
    }
}

#[test]
fn a_projection_replaces_one_name_and_never_the_database() {
    let data = fixture();
    for row in data["outputs"].as_array().unwrap() {
        let id = row["id"].as_str().unwrap();
        let mut t = case(&json!({}));
        let project = t.project().to_owned();
        let (out, real) = (project.join("out.md"), project.join("real.md"));
        if let Some(to) = row["link"].as_str() {
            fs::rename(&out, &real).unwrap();
            symlink(project.join(to), &out).unwrap();
        }
        match id {
            "hard link" | "directory" => {
                fs::remove_file(&out).unwrap();
                if id == "directory" {
                    fs::create_dir(&out).unwrap();
                } else {
                    fs::hard_link(&t.db, &out).unwrap();
                }
            }
            "mode" => mode(&out, 0o640),
            "read-only" => mode(&out, 0o444),
            _ => (),
        }
        let before = t.files();
        let path = row["path"].as_str().unwrap_or("out.md");
        let mut argv = data["apply"]["argv"].clone();
        argv[6] = json!(path);
        let actual = t.run(&argv);
        let mut after = t.files();
        if row["want"].is_array() {
            let want = match id {
                "directory" if cfg!(windows) => json!([
                    1,
                    "",
                    "PermissionError: [Errno 13] Permission denied: '@PROJECT@/out.md'\n"
                ]),
                "read-only" if cfg!(windows) => {
                    json!([1, "", "RuntimeError: Access is denied. (os error 5)\n"])
                }
                _ => row["want"].clone(),
            };
            assert_eq!(actual, want, "{id}");
        } else {
            let applied = format!("render applied \u{2192} {path}\n");
            assert_eq!(actual, json!([0, applied, ""]), "{id}");
            let path = project.join(path);
            assert!(!path.is_symlink(), "{id}");
            let written = fs::read_to_string(&path).unwrap();
            assert!(written.contains("- **fruit**: apple"), "{id}: {written}");
            let new = bits(&project.join("harness_a.toml"));
            let wanted = if cfg!(unix) && id == "mode" {
                0o100640
            } else {
                new
            };
            assert_eq!(bits(&path), wanted, "{id}");
            if path == out {
                after.insert("out.md".into(), before[&OsString::from("out.md")].clone());
            }
        }
        assert!(after == before, "{id}: another file changed");
    }
}
