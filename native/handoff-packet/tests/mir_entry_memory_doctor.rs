#[path = "support/parent_help.rs"]
mod parent_help;
#[cfg(unix)]
#[path = "support/shared_program.rs"]
mod shared_program;

use handoff_packet::mir_core::memory::store;
use rusqlite::Connection;
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

struct Project {
    _temp: tempfile::TempDir,
    root: PathBuf,
    mir: PathBuf,
}

impl Project {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let base = handoff_packet::supply::plain(temp.path().canonicalize().unwrap());
        let root = base.join("sample project");
        let bin = base.join("bin");
        fs::create_dir_all(root.join(".mir")).unwrap();
        fs::create_dir(root.join("docs")).unwrap();
        fs::create_dir(&bin).unwrap();
        let mir = bin.join(format!("mir{}", std::env::consts::EXE_SUFFIX));
        #[cfg(unix)]
        shared_program::link(env!("CARGO_BIN_EXE_mir"), &mir);
        #[cfg(windows)]
        fs::copy(env!("CARGO_BIN_EXE_mir"), &mir).unwrap();
        fs::write(
            root.join("harness_a.toml"),
            "[memory]\nenabled=true\nrequired=true\nbackend=\"sqlite_fts5\"\n\
             db_path=\".mir/db\"\nvector_mode=\"off\"\n[memory.embedding]\n\
             enabled=false\nrequired=false\n[[memory.external_archives]]\n\
             slug=\"docs\"\nroot=\"docs\"\n",
        )
        .unwrap();
        Self {
            _temp: temp,
            root,
            mir,
        }
    }

    fn db(&self) -> PathBuf {
        self.root.join(".mir/db")
    }

    fn run(&self, args: &[&str], cwd: &Path) -> Output {
        Command::new(&self.mir)
            .args(args)
            .env_clear()
            .env("HOME", &self.root)
            .env("TMPDIR", self.mir.parent().unwrap())
            .env("PATH", self.mir.parent().unwrap())
            .current_dir(cwd)
            .output()
            .unwrap()
    }
}

fn b14_command(case: &str) -> Value {
    let records: Value =
        serde_json::from_str(include_str!("fixtures/w2/b14-gc-doctor.json")).unwrap();
    parent_help::current(&records[case]["value"]["command"])
}

fn assert_output(out: &Output, code: i32, stdout: &str, stderr: &str) {
    assert_eq!(out.status.code(), Some(code), "{out:?}");
    assert_eq!(out.stdout, stdout.as_bytes(), "{out:?}");
    assert_eq!(out.stderr, stderr.as_bytes(), "{out:?}");
}

fn assert_b14(project: &Project, out: &Output, case: &str) {
    let expected = b14_command(case);
    let stdout = expected["stdout"].as_str().unwrap();
    let stdout = if case == "doctor.missing.False" {
        stdout.replace("<tmp>/.mir/db", &project.db().to_string_lossy())
    } else if matches!(case, "doctor.missing.True" | "doctor.relative_root.True") {
        let path = if case == "doctor.missing.True" {
            project.db()
        } else {
            project.root.join("nowhere")
        };
        let fixture_path = if case == "doctor.missing.True" {
            "<tmp>/.mir/db"
        } else {
            "<tmp>/nowhere"
        };
        let encoded =
            handoff_packet::python_json::Value::from(&serde_json::json!(path)).json_sorted(false);
        stdout.replace(fixture_path, &encoded[1..encoded.len() - 1])
    } else {
        stdout.to_owned()
    };
    // The records opened the store without sqlite-vec. The console has it and says so.
    let [stdout, stderr] = [stdout.as_str(), expected["stderr"].as_str().unwrap()].map(|text| {
        text.replace(
            r#""sqlite_vec":"unavailable""#,
            r#""sqlite_vec":"available""#,
        )
        .replace(
            "sqlite-vec unavailable, FTS5-only mode: fixture unavailable\n",
            "",
        )
    });
    assert_output(
        out,
        expected["exit"].as_i64().unwrap() as i32,
        &stdout,
        &stderr,
    );
}

#[test]
fn healthy_store_matches_b14_and_rolls_back() {
    let project = Project::new();
    let db = project.db();
    let conn = Connection::open(&db).unwrap();
    store::apply_migrations(&conn).unwrap();
    let text = "alpha betagamma\n";
    fs::write(project.root.join("docs/note.md"), text).unwrap();
    conn.execute(
        "INSERT INTO external_archives(id,slug,root_path,mode,owner,created_at,last_scanned_at)
         VALUES (1,'docs',?,'indexed','family:docs','2030-01-01','2030-01-01'),
                (2,'other',?,'indexed','family:other','2030-01-01',NULL)",
        [
            project.root.join("docs").to_str().unwrap(),
            project.root.join("other").to_str().unwrap(),
        ],
    )
    .unwrap();
    conn.execute_batch(
        "INSERT INTO external_store_meta VALUES ('schema_metadata_version:archive:1','5');
         INSERT INTO external_documents(id,archive_id,relative_path,file_hash)
         VALUES (1,1,'note.md','h');",
    )
    .unwrap();
    conn.execute(
        "INSERT INTO external_chunks VALUES (1,1,0,0,?,'h')",
        [text.len() as i64],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO external_chunks_fts(rowid,content) VALUES (1,?)",
        [text],
    )
    .unwrap();
    drop(conn);

    for (args, cwd, case) in [
        (
            vec!["memory", "doctor", "--project-root", "sample project"],
            project.root.parent().unwrap(),
            "doctor.ready.False",
        ),
        (
            vec!["memory", "doctor", "--json"],
            project.root.as_path(),
            "doctor.ready.True",
        ),
    ] {
        let out = project.run(&args, cwd);
        assert_b14(&project, &out, case);
        let conn =
            Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        for table in ["facts", "entities", "facts_fts"] {
            let count: i64 = conn
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                    row.get(0)
                })
                .unwrap();
            assert_eq!(count, 0, "probe rows persisted in {table}");
        }
    }
}

#[test]
fn missing_database_matches_b14_without_creation() {
    let project = Project::new();
    for (args, case) in [
        (vec!["memory", "doctor"], "doctor.missing.False"),
        (vec!["memory", "doctor", "--json"], "doctor.missing.True"),
    ] {
        let out = project.run(&args, &project.root);
        assert!(
            !project.db().exists(),
            "doctor created the missing database"
        );
        assert_b14(&project, &out, case);
    }
}

#[test]
fn failed_fts_check_matches_b14() {
    let project = Project::new();
    let conn = Connection::open(project.db()).unwrap();
    store::apply_migrations(&conn).unwrap();
    conn.execute_batch("DROP TRIGGER facts_fts_ai").unwrap();
    drop(conn);
    for (args, case) in [
        (vec!["memory", "doctor"], "doctor.fts_broken.False"),
        (vec!["memory", "doctor", "--json"], "doctor.fts_broken.True"),
    ] {
        assert_b14(&project, &project.run(&args, &project.root), case);
    }
}

#[test]
fn invalid_root_matches_b14() {
    let project = Project::new();
    let out = project.run(
        &["memory", "doctor", "--project-root", "nowhere", "--json"],
        &project.root,
    );
    assert_b14(&project, &out, "doctor.relative_root.True");
}

#[test]
fn argument_errors_match_python_argparse() {
    let project = Project::new();
    let out = project.run(&["memory", "doctor", "--db", "absent.db"], &project.root);
    let expected = b14_command("doctor.db_option.False")["stderr"]
        .as_str()
        .unwrap()
        .replace("<tmp>/.mir/db", "absent.db");
    assert_output(&out, 2, "", &expected);

    let out = project.run(&["memory", "doctor", "--project-root"], &project.root);
    assert_output(
        &out,
        2,
        "",
        concat!(
            "usage: mir memory doctor [-h] [--project-root PROJECT_ROOT] [--json]\n",
            "mir memory doctor: error: argument --project-root: expected one argument\n"
        ),
    );
}

#[test]
fn query_uses_cwd_default_even_with_doctor_config() {
    let project = Project::new();
    let out = project.run(&["memory", "query", "sample"], &project.root);
    let path = project.root.join(".mir/memory.db");
    let message = format!(
        "no memory.db at {} — run `mir migrate up` first\n",
        path.display()
    );
    #[cfg(windows)]
    let message = message.replace('\n', "\r\n");
    assert_output(&out, 2, &message, "");
    assert!(!path.exists());
}

#[cfg(unix)]
#[test]
fn linked_database_leaf_uses_external_wal() {
    let p = Project::new();
    let store_dir = p.root.parent().unwrap().join("store");
    fs::create_dir(&store_dir).unwrap();
    let target = store_dir.join("memory.db");
    let db = Connection::open(&target).unwrap();
    db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0;")
        .unwrap();
    store::apply_migrations(&db).unwrap();
    fs::write(
        p.root.join("harness_a.toml"),
        "[memory]\ndb_path='.mir/memory.db'\n",
    )
    .unwrap();
    std::os::unix::fs::symlink(target, p.root.join(".mir/memory.db")).unwrap();
    let git = Command::new("git")
        .args(["init", "-q"])
        .current_dir(&p.root)
        .status();
    assert!(git.unwrap().success());
    // `run` has no other PATH, and the link is refused where Git cannot be asked.
    std::os::unix::fs::symlink("/usr/bin/git", p.mir.with_file_name("git")).unwrap();
    let cases: &[(&[&str], i32, &str)] = &[
        (
            &[
                "memory",
                "insert",
                "--subject",
                "p",
                "--predicate",
                "q",
                "--object",
                "r",
            ],
            0,
            "fact id=1\n",
        ),
        // `p` is the name of the subject.
        (&["memory", "query", "p"], 0, "  #1  p  q  r\n"),
        (
            &["memory", "query", "p", "--db", ".mir/memory.db"],
            0,
            "  #1  p  q  r\n",
        ),
        (
            &["memory", "gc"],
            0,
            "dry_run: would_expire=0 kept_active=1\n",
        ),
        (&["memory", "reconcile-missing"], 0, "expired=0\n"),
        (&["context", "sync"], 0, "no archives configured\n"),
    ];
    for (args, status, stdout) in cases {
        assert_output(&p.run(args, &p.root), *status, stdout, "");
        for name in ["memory.db-wal", "memory.db-shm"] {
            assert!(store_dir.join(name).is_file());
            assert!(!p.root.join(".mir").join(name).exists());
        }
    }
    assert_eq!(
        db.query_row("SELECT object_literal FROM facts", [], |r| r
            .get::<_, String>(0))
            .unwrap(),
        "r"
    );
}
