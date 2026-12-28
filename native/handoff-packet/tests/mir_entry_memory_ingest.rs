#[path = "support/relation_root.rs"]
mod relation_root;
#[cfg(unix)]
#[path = "support/shared_program.rs"]
mod shared_program;

use handoff_packet::mir_core::memory::store;
use rusqlite::{Connection, OpenFlags, types::ValueRef};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

const ADR: &str = "docs/decisions/adr-main.md";
const MARKDOWN: &str =
    "---\ntitle: <private>p</private><secret>s</secret><noindex>n</noindex>\n---\nbody\n";
const INVALID: &str = "---\nmemory_relations: broken\n---\nbody\n";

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
        fs::create_dir_all(root.join("docs/decisions")).unwrap();
        fs::create_dir(&bin).unwrap();
        let mir = bin.join(format!("mir{}", std::env::consts::EXE_SUFFIX));
        #[cfg(unix)]
        shared_program::link(env!("CARGO_BIN_EXE_mir"), &mir);
        #[cfg(windows)]
        fs::copy(env!("CARGO_BIN_EXE_mir"), &mir).unwrap();
        let project = Self {
            _temp: temp,
            root,
            mir,
        };
        initialize(&project.db());
        project
    }

    fn db(&self) -> PathBuf {
        self.root.join(".mir/memory.db")
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(&self.mir)
            .arg("memory")
            .args(args)
            .env_clear()
            .env("HOME", &self.root)
            .env("TMPDIR", self.mir.parent().unwrap())
            .env("PATH", self.mir.parent().unwrap())
            .current_dir(&self.root)
            .output()
            .unwrap()
    }
}

fn initialize(db: &Path) {
    let conn = Connection::open(db).unwrap();
    store::apply_migrations(&conn).unwrap();
}

fn snapshot(db: &Path) -> Value {
    let conn = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let mut state = json!({"transaction": !conn.is_autocommit()});
    for table in [
        "content_items",
        "entities",
        "facts",
        "audit_log",
        "fact_links",
        "provenance",
        "fact_documents",
    ] {
        let mut stmt = conn
            .prepare(&format!("SELECT * FROM {table} ORDER BY rowid"))
            .unwrap();
        let columns = stmt.column_count();
        let rows = stmt
            .query_map([], |row| {
                (0..columns)
                    .map(|column| {
                        Ok(match row.get_ref(column)? {
                            ValueRef::Null => Value::Null,
                            ValueRef::Integer(n) => json!(n),
                            ValueRef::Real(n) => json!(n),
                            ValueRef::Text(s) => json!(std::str::from_utf8(s).unwrap()),
                            ValueRef::Blob(_) => panic!("unexpected blob in {table}"),
                        })
                    })
                    .collect::<rusqlite::Result<Vec<_>>>()
            })
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        state[table] = json!(rows);
    }
    state
}

fn b11(case: &str) -> Value {
    let records: Value = serde_json::from_str(include_str!("fixtures/w2/b11-ingest.json")).unwrap();
    records[case]["value"].clone()
}

fn assert_b11_rows(actual: &Value, expected: &Value, project: &Project) {
    let mut actual = relation_root::normalize(actual.clone(), &project.root);
    let mut expected = expected.clone();
    // Only the library fixture runs with a frozen clock.
    for (table, column) in [("content_items", 4), ("content_items", 5), ("facts", 6)] {
        let timestamp = actual[table][0][column].take();
        assert!(timestamp.as_str().is_some_and(|s| s.ends_with("+00:00")));
        expected[table][0][column] = Value::Null;
    }
    assert_eq!(actual, expected);
}

fn assert_ingest_output(out: &Output, code: i32, stdout: &str, stderr: &str) {
    #[cfg(windows)]
    let (stdout, stderr) = (stdout.replace('\n', "\r\n"), stderr.replace('\n', "\r\n"));
    assert_eq!(out.status.code(), Some(code), "{out:?}");
    assert_eq!(out.stdout, stdout.as_bytes(), "{out:?}");
    assert_eq!(out.stderr, stderr.as_bytes(), "{out:?}");
}

#[test]
fn first_ingest_and_rerun_match_b11() {
    let project = Project::new();
    fs::write(project.root.join(ADR), MARKDOWN).unwrap();
    let expected = b11("cli.normal");
    let mut lines = expected[2]["stdout"]
        .as_str()
        .unwrap()
        .split_inclusive('\n');

    assert_ingest_output(
        &project.run(&["ingest-md", ADR]),
        0,
        lines.next().unwrap(),
        "",
    );
    let committed = snapshot(&project.db());
    assert_b11_rows(&committed, &expected[0][1], &project);

    assert_ingest_output(
        &project.run(&["ingest-md", ADR]),
        0,
        lines.next().unwrap(),
        "",
    );
    assert_eq!(snapshot(&project.db()), committed);
}

#[test]
fn default_whitelist_rejects_markdown_without_writing() {
    let project = Project::new();
    fs::write(project.root.join("notes.md"), MARKDOWN).unwrap();
    let before = snapshot(&project.db());
    let expected = b11("paths.0");
    let reason = expected[0][0]["value"]["no_op_reason"].as_str().unwrap();
    let stdout = format!("no_op[{reason}]: hash=n/a\u{2026}\n");
    assert_ingest_output(&project.run(&["ingest-md", "notes.md"]), 0, &stdout, "");
    assert_eq!(snapshot(&project.db()), before);
}

#[test]
fn invalid_relation_returns_two_without_writing() {
    let project = Project::new();
    fs::write(project.root.join(ADR), INVALID).unwrap();
    let before = snapshot(&project.db());
    let expected = b11("cli.invalid");
    let stderr = expected[2]["stderr"].as_str().unwrap();
    let stderr = stderr.split_inclusive('\n').next().unwrap();
    assert_ingest_output(&project.run(&["ingest-md", ADR]), 2, "", stderr);
    assert_eq!(snapshot(&project.db()), before);
}

#[test]
fn explicit_db_and_repeated_whitelist_match_b11_override() {
    let project = Project::new();
    fs::write(project.root.join("notes.md"), MARKDOWN).unwrap();
    let elsewhere = project.root.parent().unwrap().join("other.db");
    initialize(&elsewhere);
    let before = snapshot(&project.db());
    let expected = b11("cli.override");
    let stdout = expected[2]["stdout"].as_str().unwrap();
    let out = project.run(&[
        "ingest-md",
        "notes.md",
        "--db",
        elsewhere.to_str().unwrap(),
        "--whitelist=*.md",
        "--whitelist",
        "other/*.md",
    ]);
    assert_ingest_output(&out, 0, stdout.split_inclusive('\n').next().unwrap(), "");
    assert_eq!(snapshot(&project.db()), before);
    assert_b11_rows(&snapshot(&elsewhere), &expected[0][1], &project);
}

#[test]
fn argument_errors_match_python_argparse() {
    let project = Project::new();
    // Run on a scratch copy of the Python reference source:
    // PYTHONDONTWRITEBYTECODE=1 PYTHONPATH=src python -m mir.cli memory ingest-md
    // Repeat with `docs/decisions/adr-main.md --unknown` to get the parent usage.
    assert_ingest_output(
        &project.run(&["ingest-md"]),
        2,
        "",
        concat!(
            "usage: mir memory ingest-md [-h] [--db DB] [--whitelist WHITELIST] path\n",
            "mir memory ingest-md: error: the following arguments are required: path\n",
        ),
    );
    assert_ingest_output(
        &project.run(&["ingest-md", ADR, "--unknown"]),
        2,
        "",
        concat!(
            "usage: mir memory [-h]\n",
            "                  {insert,inspect,replace,retire,query,ingest-md,render,reconcile-missing,doctor,gc,backfill-vec}\n",
            "                  ...\n",
            "mir memory: error: unrecognized arguments: --unknown\n",
        ),
    );
}

const LASTING: &str = "---\ntitle: Lasting decision\nkeywords: [walnut]\n---\nbody\n";

/// `reconcile-missing` ends the facts of a deleted document. The same text brings them back.
#[test]
fn a_document_that_comes_back_has_its_facts_again() {
    let project = Project::new();
    let path = project.root.join(ADR);
    let said = |args: &[&str]| {
        let out = project.run(args);
        assert_eq!(out.status.code(), Some(0), "{args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    fs::write(&path, LASTING).unwrap();
    assert!(said(&["ingest-md", ADR]).starts_with("ingested: facts+=2 "));
    fs::remove_file(&path).unwrap();
    assert_eq!(said(&["reconcile-missing"]).trim_end(), "expired=2");
    assert!(said(&["query", "walnut"]).starts_with("no matches"));

    fs::write(&path, LASTING).unwrap();
    let again = said(&["ingest-md", ADR]);
    assert!(again.starts_with("ingested: facts+=2 "), "{again}");
    assert!(said(&["query", "walnut"]).contains("walnut"));
    // The old facts stay expired, and that is no reason to store the text again.
    let again = said(&["ingest-md", ADR]);
    assert!(again.starts_with("no_op[unchanged]"), "{again}");
}

/// A fact that is no longer current from the start, or a collection, is no return of a document.
#[test]
fn a_document_of_history_is_stored_once() {
    let project = Project::new();
    let relation = "status: rejected\nmemory_relations: [[REQ-1, depends_on, CAP-A]]\n---\nbody\n";
    let texts = [
        LASTING.to_owned(),
        LASTING.replace("---\nbody", "status: archived\n---\nbody"),
        LASTING.replace("---\nbody\n", relation),
    ];
    for text in texts {
        fs::write(project.root.join(ADR), &text).unwrap();
        let first = project.run(&["ingest-md", ADR]);
        assert!(first.stdout.starts_with(b"ingested: "), "{first:?}");
        assert!(project.run(&["gc"]).status.success());
        for _ in 0..2 {
            let again = project.run(&["ingest-md", ADR]);
            assert!(again.stdout.starts_with(b"no_op[unchanged]"), "{again:?}");
        }
    }
}

/// A document is missing when it is gone, not when the command starts in another folder.
#[test]
fn reconcile_from_another_folder_ends_no_fact_of_a_present_document() {
    let project = Project::new();
    let path = project.root.join(ADR);
    fs::write(&path, LASTING).unwrap();
    assert!(project.run(&["ingest-md", ADR]).status.success());
    let elsewhere = project.root.with_file_name("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    let count = |args: &[&str]| {
        let out = Command::new(&project.mir)
            .args(["memory", "reconcile-missing", "--db"])
            .arg(project.db())
            .args(args)
            .env_clear()
            .env("HOME", &project.root)
            .env("TMPDIR", project.mir.parent().unwrap())
            .current_dir(&elsewhere)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(0), "{out:?}");
        String::from_utf8(out.stdout).unwrap().trim_end().to_owned()
    };
    assert_eq!(count(&["--dry-run"]), "dry_run: would_expire=0");
    assert_eq!(count(&[]), "expired=0");
    fs::remove_file(&path).unwrap();
    assert_eq!(count(&[]), "expired=2");
}

#[test]
fn query_runs_without_bound_python() {
    let project = Project::new();
    let out = project.run(&["query", "sample"]);
    assert_ingest_output(&out, 0, "no matches for 'sample'\n", "");
}

#[cfg(unix)]
fn paired_database_paths(args: &[&str]) {
    let project = Project::new();
    let base = project.root.parent().unwrap();
    let alias = base.join("alias");
    std::os::unix::fs::symlink(base, &alias).unwrap();
    fs::write(project.root.join(ADR), MARKDOWN).unwrap();
    let db = project.db();
    let via = alias.join(db.strip_prefix(base).unwrap());
    let seed = base.join("seed");
    fs::copy(&db, &seed).unwrap();
    let run = |path: &Path| {
        let mut argv = args.to_vec();
        argv.extend(["--db", path.to_str().unwrap()]);
        let out = project.run(&argv);
        assert!(out.status.success(), "{out:?}");
        let mut rows = snapshot(&db);
        for (table, col) in [("content_items", 4), ("content_items", 5), ("facts", 6)] {
            for row in rows[table].as_array_mut().unwrap() {
                assert!(row[col].take().as_str().unwrap().ends_with("+00:00"));
            }
        }
        if matches!(args[0], "insert" | "ingest-md") {
            assert_eq!(rows["facts"].as_array().unwrap().len(), 1);
        }
        (out, rows)
    };
    let expected = run(&db);
    fs::copy(seed, &db).unwrap();
    assert_eq!(run(&via), expected);
}

#[cfg(unix)]
#[test]
fn insert_alias_above_database_parent() {
    paired_database_paths(&[
        "insert",
        "--subject",
        "fruit",
        "--predicate",
        "note",
        "--object",
        "banana",
    ]);
}

#[cfg(unix)]
#[test]
fn ingest_alias_above_database_parent() {
    paired_database_paths(&["ingest-md", ADR]);
}

#[cfg(unix)]
#[test]
fn readers_alias_above_database_parent() {
    for args in [
        &["query", "sample"][..],
        &["render"],
        &["gc"],
        &["reconcile-missing"],
    ] {
        paired_database_paths(args);
    }
}
