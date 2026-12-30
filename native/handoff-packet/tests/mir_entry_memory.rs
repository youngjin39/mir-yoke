#![forbid(unsafe_code)]
#[path = "support/console_captures.rs"]
mod console_captures;
#[cfg(unix)]
#[path = "support/shared_program.rs"]
mod shared_program;

use handoff_packet::mir_core::memory::store;
use rusqlite::{Connection, types::ValueRef};
use serde_json::{Value, json};
use std::{fs, path::Path, process::Command};

fn snapshot(path: &Path, tables: &Value) -> Value {
    let db = Connection::open(path).unwrap();
    let mut state = json!({"mode": db.query_row("PRAGMA journal_mode", [], |r| r.get::<_, String>(0)).unwrap()});
    for table in tables.as_array().unwrap() {
        let table = table.as_str().unwrap();
        let mut stmt = db
            .prepare(&format!("SELECT * FROM {table} ORDER BY rowid"))
            .unwrap();
        let width = stmt.column_count();
        let rows = stmt
            .query_map([], |row| {
                (0..width)
                    .map(|col| {
                        Ok(match row.get_ref(col)? {
                            ValueRef::Null => Value::Null,
                            ValueRef::Integer(n) => json!(n),
                            ValueRef::Real(n) => json!(n),
                            ValueRef::Text(bytes) => {
                                let value = std::str::from_utf8(bytes).unwrap();
                                if table == "facts"
                                    && matches!(col, 6 | 7)
                                    && value.ends_with("+00:00")
                                {
                                    assert!(value.contains('T'));
                                    json!("<UTC>")
                                } else {
                                    json!(value)
                                }
                            }
                            ValueRef::Blob(_) => panic!("unexpected blob in {table}"),
                        })
                    })
                    .collect::<rusqlite::Result<Vec<_>>>()
            })
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        state[table] = json!(rows);
    }
    state
}

fn check_files(root: &Path, dir: &Path, db: Option<&Path>, files: &mut Value) {
    for entry in fs::read_dir(dir).unwrap() {
        let p = entry.unwrap().path();
        if p.is_dir() {
            check_files(root, &p, db, files);
        } else if Some(p.as_path()) != db {
            let name = p
                .strip_prefix(root)
                .unwrap()
                .to_str()
                .unwrap()
                .replace('\\', "/");
            assert_eq!(
                fs::read(&p).unwrap(),
                files[&name]
                    .as_str()
                    .unwrap_or_else(|| panic!("unexpected {name}"))
                    .as_bytes()
            );
            files.as_object_mut().unwrap().remove(&name);
        }
    }
}

#[test]
fn frozen_memory_console() {
    let data: Value = serde_json::from_str(include_str!("fixtures/memory-console.json")).unwrap();
    let data = console_captures::current(data);
    let temp = tempfile::tempdir().unwrap();
    let base = handoff_packet::supply::plain(temp.path().canonicalize().unwrap());
    let bin = base.join("bin");
    fs::create_dir(&bin).unwrap();
    let mir = bin.join(format!("mir{}", std::env::consts::EXE_SUFFIX));
    #[cfg(unix)]
    shared_program::link(env!("CARGO_BIN_EXE_mir"), &mir);
    #[cfg(windows)]
    fs::copy(env!("CARGO_BIN_EXE_mir"), &mir).unwrap();
    let mut failures = vec![];
    for (name, case) in data["cases"].as_object().unwrap() {
        let root = base.join(name);
        fs::create_dir(&root).unwrap();
        let setup = &case["setup"];
        let mut files = setup["files"].clone();
        for (file, content) in files.as_object().unwrap() {
            let path = root.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content.as_str().unwrap()).unwrap();
        }
        let db = setup["db"].as_str().map(|p| root.join(p));
        let before = db.as_ref().map(|p| {
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            let conn = Connection::open(p).unwrap();
            store::apply_migrations(&conn).unwrap();
            conn.pragma_update(None, "journal_mode", setup["mode"].as_str().unwrap())
                .unwrap();
            if setup["seed"] == true {
                conn.execute_batch(data["seed"].as_str().unwrap()).unwrap();
            }
            drop(conn);
            snapshot(p, &data["tables"])
        });
        let output = Command::new(&mir)
            .arg("memory")
            .args(
                case["argv"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| v.as_str().unwrap()),
            )
            .env_clear()
            .env("HOME", &root)
            .env("TMPDIR", &bin)
            .env("PATH", &bin)
            .current_dir(&root)
            .output()
            .unwrap();
        let stdout = case["stdout"].as_str().unwrap().replace(
            "<cwd>/.mir/memory.db",
            &handoff_packet::windows_path::shown(root.join(".mir/memory.db").display()),
        );
        // D-013: preserve the error without Python stack frames.
        let stderr = match name.as_str() {
            "query.no-schema" => "OperationalError: no such table: facts_fts\n",
            _ if name.ends_with(".invalid") => "DatabaseError: file is not a database\n",
            _ => case["stderr"].as_str().unwrap(),
        };
        if output.status.code() != Some(case["exit"].as_i64().unwrap() as i32)
            || output.stdout != stdout.as_bytes()
            || output.stderr != stderr.as_bytes()
        {
            failures.push(format!(
                "{name}: {output:?}, expected {} {stdout:?} {stderr:?}",
                case["exit"]
            ));
            continue;
        }
        let mut expected = before.unwrap_or_default();
        for (key, value) in case["effects"].as_object().unwrap() {
            // D-014: a read cannot initialize an empty file or switch DELETE to WAL.
            if key == "empty.db"
                || (key == "mode"
                    && matches!(
                        name.as_str(),
                        "query.delete"
                            | "gc.delete"
                            | "render.delete"
                            | "render-write.delete"
                            | "reconcile-missing.delete"
                    ))
            {
                continue;
            }
            if key.ends_with(".md") {
                let text = value.as_str().unwrap();
                // A file that is written again keeps its line ends on Windows.
                let before = files[key].as_str().unwrap_or_default();
                files[key] = if cfg!(windows) && before.contains("\r\n") {
                    text.replace('\n', "\r\n").into()
                } else {
                    text.into()
                };
            } else {
                expected[key] = value.clone();
            }
        }
        check_files(&root, &root, db.as_deref(), &mut files);
        assert_eq!(files, json!({}), "{name}");
        if let Some(p) = db {
            assert!(p.is_file(), "{name}");
            assert_eq!(snapshot(&p, &data["tables"]), expected, "{name}");
        }
        println!("passed {name}");
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
