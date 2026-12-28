#![forbid(unsafe_code)]
use handoff_packet::{mir_cli::changes::snapshot_project, mir_core::memory::store};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::{fs, process::Command};

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/move/k4.json")).unwrap()
}

// K9 outcome 3 keeps the first line and identifies the predicate on line two.
fn refusal(f: &Value, id: &str) -> Value {
    let mut expected = f["outputs"]["refuse"].clone();
    let check = f["k9_checks"][id].as_str().unwrap();
    expected[1] = format!("{}check={check}\n", expected[1].as_str().unwrap()).into();
    expected
}

fn outcome(output: std::process::Output) -> Value {
    json!([
        output.status.code(),
        String::from_utf8(output.stdout).unwrap(),
        String::from_utf8(output.stderr).unwrap()
    ])
}

fn replay(f: &Value, case: &Value, fleet: bool) {
    let id = case[0].as_str().unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let db = root.join(".mir/memory.db");
    fs::create_dir(root.join(".mir")).unwrap();
    let conn = Connection::open(&db).unwrap();
    store::apply_migrations(&conn).unwrap();
    conn.execute_batch("UPDATE schema_migrations SET applied_at='fixed'")
        .unwrap();
    let source = if fleet { "cedar" } else { "your-harness" };
    let mut config = String::from("[memory]\n");
    let mut archives = vec![];
    for (slug, path) in [("fresh", "docs"), ("last", "mirror/tree")] {
        if id == "empty" || (slug == "last" && id == "daily") {
            continue;
        }
        let dir = root.join(path);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("x.md"), "Sentinel.\n").unwrap();
        config.push_str(&format!(
            "[[memory.external_archives]]\nslug='{slug}'\nroot='{path}'\n"
        ));
        let mut a = f["archive"].clone();
        a["slug"] = json!(slug);
        a["root"] = json!(dir);
        archives.push(json!({"archive":a,"classifier_id":"yoke-v1","deliver_documents":false}));
        if slug == "last" {
            let stored = if id == "renamed-mirror" {
                root.join("old/tree")
            } else {
                dir
            };
            conn.execute(
                f["seed"].as_str().unwrap(),
                params![stored.to_str(), format!("family:{source}")],
            )
            .unwrap();
            conn.execute("INSERT INTO external_documents(archive_id,relative_path,file_hash,source_slug) VALUES(1,'x.md',?,?)",params![f["hash"].as_str(),source]).unwrap();
            conn.execute_batch(
                "INSERT INTO external_store_meta VALUES('schema_metadata_version:archive:1','5')",
            )
            .unwrap();
        }
    }
    match id {
        "empty-stale" => {
            archives.clear();
            config = "[memory]\n".into();
        }
        "late" => {
            fs::create_dir(root.join("stale")).unwrap();
            fs::write(root.join("stale/x.md"), "Sentinel.\n").unwrap();
            conn.execute("INSERT INTO external_archives(slug,root_path,mode,glob_include,owner,created_at) VALUES('stale',?,'indexed','**/*.md',?,'fixed')",params![root.join("stale").to_str(),format!("family:{source}")]).unwrap();
        }
        "missing-tree" | "file-root" => {
            fs::rename(root.join("mirror/tree"), root.join("away")).unwrap();
            if id == "file-root" {
                fs::write(root.join("mirror/tree"), "sentinel").unwrap();
            }
        }
        #[cfg(unix)]
        "ancestor" => {
            fs::rename(root.join("mirror"), root.join("other")).unwrap();
            std::os::unix::fs::symlink("other", root.join("mirror")).unwrap();
        }
        _ => {
            if let Some(sql) = case[4].as_str() {
                conn.execute_batch(sql).unwrap();
            }
        }
    }
    let stale = |c: &Connection| {
        c.prepare(
            "SELECT a.*,d.* FROM external_archives a LEFT JOIN external_documents d
            ON d.archive_id=a.id WHERE slug=? ORDER BY d.id",
        )
        .unwrap()
        .query_map([if id == "late" { "stale" } else { "last" }], |row| {
            (0..row.as_ref().column_count())
                .map(|i| row.get::<_, rusqlite::types::Value>(i))
                .collect::<rusqlite::Result<Vec<_>>>()
        })
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap()
    };
    let original = (!fleet && matches!(id, "late" | "empty-stale")).then(|| stale(&conn));
    drop(conn);
    fs::write(root.join("harness_a.toml"), config).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_mir"));
    cmd.env_clear()
        .env("TMPDIR", std::env::temp_dir())
        .current_dir(&root)
        .args(["context", "sync"]);
    if fleet {
        let mut review = json!({"root":root,"database":db,"slug":"cedar","approval":{"family":"cedar","archives":archives}});
        let plan = &mut review["approval"];
        match id {
            "wrong-plan" => plan["archives"][0]["archive"]["root"] = json!(root),
            "unknown-classifier" => plan["archives"][0]["classifier_id"] = json!("unknown"),
            "no-delivery" => plan["archives"][0]["deliver_documents"] = json!(true),
            "wrong-root" => review["root"] = json!(root.join("docs")),
            "wrong-database" => review["database"] = json!(root.join("other.db")),
            "mismatched-family" => plan["family"] = json!("other"),
            "bad-binding" => review = json!({}),
            _ => (),
        }
        if id != "missing-profile" {
            fs::write(root.join(".mir/repo-profile.toml"), "[repo]\nslug='cedar'").unwrap();
        }
        if id != "unbound" {
            fs::write(root.join("review.json"), review.to_string()).unwrap();
        }
        cmd.args(["--scan-approval", "review.json"]);
        if id == "other-database" {
            // The review names the configured database; the command is pointed at a copy of it.
            fs::copy(&db, root.join("other.db")).unwrap();
            cmd.args(["--db", "other.db"]);
        }
    }
    let before = snapshot_project(&root).unwrap();
    let actual = outcome(cmd.output().unwrap());
    let after = snapshot_project(&root).unwrap();
    let c = store::connect_read_only(&db).unwrap().conn;
    let rows = c
        .prepare(
            "SELECT json_array(slug,owner,relative_path,source_slug,file_hash,
                    last_scanned_at IS NOT NULL,a.id,root_path)
             FROM external_archives a LEFT JOIN external_documents d ON a.id=d.archive_id
             ORDER BY a.id",
        )
        .unwrap()
        .query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .map(|r| serde_json::from_str::<Value>(&r.unwrap()).unwrap())
        .collect::<Vec<_>>();
    let ddl = c.table_exists(None, "external_chunks_vec").unwrap();
    eprintln!(
        "{id} fleet={fleet} {actual} same={} ddl={ddl} {rows:?}",
        before == after
    );
    let want = case[if fleet { 3 } else { 2 }].as_str().unwrap();
    if let Some(original) = original {
        assert_eq!(stale(&c), original, "{id}: stale row or documents changed");
    }
    if want == "refuse" {
        assert_eq!(
            rows.iter()
                .map(|r| r[0].as_str().unwrap())
                .collect::<Vec<_>>(),
            if id == "late" {
                vec!["last", "stale"]
            } else {
                vec!["last"]
            },
            "{id}: registry changed"
        );
        assert_eq!(before, after, "{id}: file effects");
        assert!(!ddl);
        assert_eq!(actual, refusal(f, id), "{id} fleet={fleet}");
    } else {
        // K9 outcome 4 leaves a populated, unconfigured registry untouched, even DDL.
        let untouched = id == "empty-stale";
        let output = if untouched { "untouched" } else { want };
        assert_eq!(actual, f["outputs"][output], "{id} fleet={fleet}");
        // No archive, no table for chunk vectors.
        assert_eq!(ddl, !untouched && !rows.is_empty());
        if untouched {
            assert_eq!(before, after);
        }
        let rows: Vec<_> = rows
            .iter()
            .filter(|r| r[0] != "stale" && id != "empty-stale")
            .collect();
        let slugs: &[&str] = match want {
            "empty" => &[],
            "daily" => &["fresh"],
            _ => &["last", "fresh"],
        };
        assert_eq!(rows.len(), slugs.len());
        for (i, (r, slug)) in rows.iter().zip(slugs).enumerate() {
            assert_eq!(r[0], *slug);
            assert_eq!(r[1], format!("family:{source}"));
            assert_eq!(r[2], "x.md");
            // K5 owns source propagation on new fleet inserts.
            if !fleet || *slug == "last" {
                assert_eq!(r[3], source);
            }
            assert_eq!(r[4], f["hash"]);
            assert_eq!(r[5], 1);
            assert_eq!(r[6], if id == "late" && i == 1 { 3 } else { i + 1 });
            let policy: String = c.query_row(
                "SELECT json_array(mode,glob_include,glob_exclude,historical_glob,chunk_size,chunk_overlap)
                 FROM external_archives WHERE slug=?",
                [slug], |row| row.get(0),
            ).unwrap();
            assert_eq!(policy, r#"["indexed","**/*.md",null,null,800,100]"#, "{id}");
            let dir = if *slug == "last" {
                "mirror/tree"
            } else {
                "docs"
            };
            assert_eq!(r[7], json!(root.join(dir).canonicalize().unwrap()));
        }
    }
}

#[test]
fn late_stale_root_leaves_registry_exact() {
    let f = fixture();
    replay(&f, &f["cases"][0], true);
    replay(&f, &f["cases"][0], false);
}

#[test]
fn archive_twins() {
    let f = fixture();
    for fleet in [true, false] {
        for case in f["cases"].as_array().unwrap() {
            if cfg!(windows) && case[0] == "ancestor" {
                continue;
            }
            replay(&f, case, fleet);
        }
    }
    for id in f["fleet_only"].as_array().unwrap() {
        replay(&f, &json!([id, "pair", null, "refuse"]), true);
    }
}
#[test]
fn daily_project_changes() {
    let f = fixture();
    for id in ["daily-policy-change", "daily-moved-project"] {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let mut root = base.join("original");
        fs::create_dir_all(root.join("docs")).unwrap();
        fs::write(root.join("docs/x.md"), "Sentinel.\n").unwrap();
        let config = "[memory]\n[[memory.external_archives]]\nslug='fresh'\nroot='docs'\n";
        fs::write(root.join("harness_a.toml"), config).unwrap();
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_mir"));
        assert!(
            cmd.env_clear()
                .current_dir(&root)
                .args(["migrate", "up"])
                .output()
                .unwrap()
                .status
                .success()
        );
        for (pass, key) in f["daily"][id].as_array().unwrap().iter().enumerate() {
            let changed = pass != 0 && id == "daily-policy-change";
            if pass == 1 {
                if changed {
                    fs::write(
                        root.join("harness_a.toml"),
                        format!("{config}glob_include=['**/*.md','**/*.txt']\nchunk_size=512\n"),
                    )
                    .unwrap();
                } else {
                    fs::rename(&root, base.join("moved")).unwrap();
                    root = base.join("moved");
                }
            }
            let actual = outcome(
                Command::new(env!("CARGO_BIN_EXE_mir"))
                    .env_clear()
                    .env("TMPDIR", &base)
                    .current_dir(&root)
                    .args(["context", "sync"])
                    .output()
                    .unwrap(),
            );
            assert_eq!(
                actual,
                f["outputs"][key.as_str().unwrap()],
                "{id} pass {pass}"
            );
            let c = store::connect_read_only(&root.join(".mir/memory.db"))
                .unwrap()
                .conn;
            let row: String = c.query_row("SELECT json_array(root_path,glob_include,chunk_size,relative_path,file_hash,owner,source_slug,
                (SELECT COUNT(*) FROM external_chunks WHERE document_id=d.id))
                FROM external_archives a JOIN external_documents d ON d.archive_id=a.id WHERE slug='fresh'",[],|r| r.get(0)).unwrap();
            eprintln!("{id} pass {pass} {actual} {row}");
            assert_eq!(
                serde_json::from_str::<Value>(&row).unwrap(),
                json!([
                    root.join("docs"),
                    if changed {
                        "**/*.md,**/*.txt"
                    } else {
                        "**/*.md"
                    },
                    if changed { 512 } else { 800 },
                    "x.md",
                    f["hash"],
                    "family:your-harness",
                    "your-harness",
                    1
                ])
            );
        }
    }
}

#[test]
fn daily_wal_only() {
    let f = fixture();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    fs::create_dir(root.join(".mir")).unwrap();
    fs::create_dir(root.join("docs")).unwrap();
    fs::write(root.join("docs/x.md"), "Sentinel.\n").unwrap();
    fs::write(
        root.join("harness_a.toml"),
        "[[memory.external_archives]]\nslug='last'\nroot='docs'\n",
    )
    .unwrap();
    let db = root.join(".mir/memory.db");
    let c = Connection::open(&db).unwrap();
    store::apply_migrations(&c).unwrap();
    c.execute_batch("PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0")
        .unwrap();
    c.set_db_config(
        rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE,
        true,
    )
    .unwrap();
    c.execute(
        f["seed"].as_str().unwrap(),
        params![root.join("docs").to_str(), "family:your-harness"],
    )
    .unwrap();
    c.execute(
        "INSERT INTO external_documents(archive_id,relative_path,file_hash,source_slug)
         VALUES(1,'x.md',?,'your-harness')",
        [f["hash"].as_str()],
    )
    .unwrap();
    c.execute_batch(
        "INSERT INTO external_store_meta VALUES('schema_metadata_version:archive:1','5')",
    )
    .unwrap();
    drop(c);
    assert!(root.join(".mir/memory.db-wal").metadata().unwrap().len() > 32);
    let main = root.join("main.db");
    fs::copy(&db, &main).unwrap();
    let count = |path| {
        store::connect_read_only(path)
            .unwrap()
            .conn
            .query_row("SELECT count(*) FROM external_archives", [], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap()
    };
    assert_eq!(count(&main), 0);
    let actual = outcome(
        Command::new(env!("CARGO_BIN_EXE_mir"))
            .env_clear()
            .env("TMPDIR", std::env::temp_dir())
            .current_dir(&root)
            .args(["context", "sync"])
            .output()
            .unwrap(),
    );
    eprintln!("daily-wal-only {actual}");
    assert_eq!(
        actual,
        f["outputs"][f["daily"]["daily-wal-only"][0].as_str().unwrap()]
    );
    assert_eq!(count(&db), 1);
}

#[test]
fn standalone_library_registration() {
    use handoff_packet::mir_cli::context::do_sync;
    use handoff_packet::mir_core::memory::external_store::{ExternalStore, Registration};
    let f = fixture();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let docs = root.join("archive");
    fs::create_dir(&docs).unwrap();
    fs::write(docs.join("x.md"), "Sentinel.\n").unwrap();
    let db = root.join("memory.db");
    {
        let c = store::connect(
            &db,
            store::ConnectOptions {
                timeout: None,
                vec_loading: store::VecLoading::Bundled,
            },
        )
        .unwrap();
        store::apply_migrations(&c.conn).unwrap();
        let es = ExternalStore::new(&c, &|| "fixed".into()).unwrap();
        let id = es
            .register(&Registration {
                slug: "last".into(),
                root_path: docs.to_str().unwrap().into(),
                owner: "family:your-harness".into(),
                mode: "indexed".into(),
                glob_include: vec!["**/*.md".into()],
                glob_exclude: vec![],
                historical_glob: vec![],
                chunk_size: 800,
                chunk_overlap: 100,
            })
            .unwrap();
        es.scan(id, None).unwrap();
        let other = ExternalStore::new(&c, &|| "fixed".into()).unwrap();
        let omitted = json!({"memory":{}});
        let empty = json!({"memory":{"external_archives":[]}});
        assert_eq!(do_sync(&other, &omitted, &root, &root).unwrap().0, 2);
        assert_eq!(
            do_sync(&es, &empty, &root, &root).unwrap(),
            (0, f["outputs"]["untouched"][1].as_str().unwrap().into())
        );
        c.conn
            .execute("UPDATE external_archives SET owner='changed'", [])
            .unwrap();
        assert_eq!(do_sync(&es, &omitted, &root, &root).unwrap().0, 2);
    }
    fs::write(docs.join("gamma.md"), "Second.\n").unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_mir"));
    command
        .env_clear()
        .env("TMPDIR", std::env::temp_dir())
        .current_dir(&root)
        .args(["context", "sync", "--db"])
        .arg(&db);
    let before = snapshot_project(&root).unwrap();
    let expected = &f["daily"]["standalone-library"];
    assert_eq!(
        outcome(command.output().unwrap()),
        refusal(&f, "standalone-library")
    );
    assert_eq!(snapshot_project(&root).unwrap(), before);
    Connection::open(&db)
        .unwrap()
        .execute(
            "UPDATE external_archives SET owner='family:your-harness'",
            [],
        )
        .unwrap();
    let actual = outcome(command.output().unwrap());
    eprintln!("standalone-library {actual}");
    assert_eq!(actual, f["outputs"][expected[1].as_str().unwrap()]);
    let c = store::connect_read_only(&db).unwrap().conn;
    let docs: i64 = c
        .query_row(
            "SELECT count(*) FROM external_documents d JOIN external_archives a
             ON a.id=d.archive_id WHERE owner='family:your-harness'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(docs, 2);
}

fn standalone_sync(root: &std::path::Path, db: &std::path::Path) -> Value {
    outcome(
        Command::new(env!("CARGO_BIN_EXE_mir"))
            .env_clear()
            .env("TMPDIR", std::env::temp_dir())
            .current_dir(root)
            .args(["context", "sync", "--db"])
            .arg(db)
            .output()
            .unwrap(),
    )
}

fn register(db: &Connection, slug: &str, path: &str) {
    db.execute(
        "INSERT INTO external_archives(slug,root_path,mode,glob_include,owner,created_at)
        VALUES(?,?,'indexed','**/*.md','family:your-harness','fixed')",
        params![slug, path],
    )
    .unwrap();
}

#[test]
fn empty_absent_registration_keeps_the_other_scan() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let path = root.join("memory.db");
    let db = Connection::open(&path).unwrap();
    store::apply_migrations(&db).unwrap();
    fs::create_dir(root.join("docs")).unwrap();
    fs::write(root.join("docs/b.md"), "New.").unwrap();
    register(&db, "valid", root.join("docs").to_str().unwrap());
    register(&db, "old", root.join("removed").to_str().unwrap());
    drop(db);
    assert_eq!(
        standalone_sync(&root, &path),
        json!([
            0,
            "valid: inserted=1 reindexed=0 unchanged=0 deleted=0\nold: inserted=0 reindexed=0 unchanged=0 deleted=0\n",
            ""
        ])
    );
    let db = Connection::open(path).unwrap();
    let row: (String,String) = db.query_row("SELECT slug,relative_path FROM external_archives a JOIN external_documents d ON a.id=d.archive_id",[],|r|Ok((r.get(0)?,r.get(1)?))).unwrap();
    assert_eq!(row, ("valid".into(), "b.md".into()));
}

#[test]
fn relative_registration_scans_once_then_refuses_populated_root() {
    for stored in ["docs", "./docs/"] {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let path = root.join("memory.db");
        let db = Connection::open(&path).unwrap();
        store::apply_migrations(&db).unwrap();
        fs::create_dir(root.join("docs")).unwrap();
        fs::write(root.join("docs/a.md"), "First.").unwrap();
        register(&db, "notes", stored);
        drop(db);
        assert_eq!(
            standalone_sync(&root, &path),
            json!([
                0,
                "notes: inserted=1 reindexed=0 unchanged=0 deleted=0\n",
                ""
            ])
        );
        fs::write(root.join("docs/b.md"), "Second.").unwrap();
        let before = snapshot_project(&root).unwrap();
        assert_eq!(
            standalone_sync(&root, &path),
            json!([
                2,
                "archive sync refused: archive plan mismatch\ncheck=root archive=notes\n",
                ""
            ])
        );
        assert_eq!(snapshot_project(&root).unwrap(), before);
        let row:(String,String) = Connection::open(path).unwrap().query_row("SELECT root_path,relative_path FROM external_archives a JOIN external_documents d ON a.id=d.archive_id",[],|r|Ok((r.get(0)?,r.get(1)?))).unwrap();
        assert_eq!(row, (stored.into(), "a.md".into()));
    }
}

#[cfg(unix)]
#[test]
fn alias_above_standalone_archive_matches_physical_scan() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let root = base.join("project");
    fs::create_dir_all(root.join("docs")).unwrap();
    fs::write(root.join("docs/x.md"), "Sentinel.").unwrap();
    let alias = base.join("alias");
    std::os::unix::fs::symlink(&base, &alias).unwrap();
    let run = |project: &std::path::Path, path: std::path::PathBuf| {
        let db = Connection::open(&path).unwrap();
        store::apply_migrations(&db).unwrap();
        register(&db, "notes", project.join("docs").to_str().unwrap());
        db.execute("INSERT INTO external_documents(archive_id,relative_path,file_hash,source_slug) VALUES(1,'x.md','old','your-harness')",[]).unwrap();
        drop(db);
        let out = standalone_sync(&base, &path);
        let row:(String,String,String,String)=Connection::open(path).unwrap().query_row("SELECT root_path,owner,file_hash,source_slug FROM external_archives a JOIN external_documents d ON a.id=d.archive_id",[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).unwrap();
        (out, row)
    };
    let physical = run(&root, root.join("plain.db"));
    assert_eq!(physical.0[0], 0);
    let via = alias.join("project");
    assert_eq!(run(&via, via.join("via.db")), physical);
    let separate = base.join("separate");
    fs::create_dir(&separate).unwrap();
    assert_eq!(run(&via, separate.join("external.db")), physical);
}
