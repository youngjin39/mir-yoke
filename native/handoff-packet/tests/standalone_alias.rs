#![cfg(unix)]
#![forbid(unsafe_code)]
use handoff_packet::mir_core::memory::store;
use rusqlite::{Connection, types::Value};
use std::{fs, process::Command};

type Output = (i32, String, String);
type Content = Vec<Vec<Value>>;

fn document(index: usize) -> String {
    let cases: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/move/k10-r2-02.json")).unwrap();
    cases["documents"][index].as_str().unwrap().to_owned()
}

struct Library {
    tmp: tempfile::TempDir,
    db: std::path::PathBuf,
    physical: std::path::PathBuf,
    alias: std::path::PathBuf,
}
impl Library {
    fn new(separate: bool, alias: bool) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let physical = base.join("v1/notes");
        fs::create_dir_all(&physical).unwrap();
        fs::write(physical.join("a.md"), document(0)).unwrap();
        std::os::unix::fs::symlink("v1", base.join("current")).unwrap();
        let alias_path = base.join("current/notes");
        let db = base.join(if separate {
            "separate/library.db"
        } else {
            "library.db"
        });
        fs::create_dir_all(db.parent().unwrap()).unwrap();
        let c = Connection::open(&db).unwrap();
        store::apply_migrations(&c).unwrap();
        // Historical registration: retain the spelling written by R/K.
        c.execute("INSERT INTO external_archives(slug,root_path,mode,glob_include,owner,created_at) VALUES('notes',?,'indexed','**/*.md','family:your-harness','fixed')", [if alias { &alias_path } else { &physical }.to_str().unwrap()]).unwrap();
        Self {
            tmp,
            db,
            physical,
            alias: alias_path,
        }
    }
    fn sync(&self) -> Output {
        let output = Command::new(env!("CARGO_BIN_EXE_mir"))
            .env_clear()
            .env("HOME", self.tmp.path().join("home"))
            .env("TMPDIR", self.tmp.path())
            .current_dir(self.tmp.path())
            .args(["context", "sync", "--db"])
            .arg(&self.db)
            .output()
            .unwrap();
        (
            output.status.code().unwrap(),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    }
    fn stored(&self) -> String {
        Connection::open(&self.db)
            .unwrap()
            .query_row("SELECT root_path FROM external_archives", [], |r| r.get(0))
            .unwrap()
    }
    fn rows(&self) -> Content {
        let c = Connection::open(&self.db).unwrap();
        // Exclude scan wall-clock and spelling; include metadata, chunk identity,
        // FTS hits and marker rowids.
        ["SELECT id,slug,mode,glob_include,glob_exclude,owner,created_at,historical_glob,chunk_size,chunk_overlap FROM external_archives ORDER BY id",
         "SELECT * FROM external_documents ORDER BY id",
         "SELECT * FROM external_chunks ORDER BY id",
         "SELECT rowid FROM external_chunks_fts WHERE external_chunks_fts MATCH 'Sentinel OR Second' ORDER BY rowid",
         "SELECT rowid,* FROM external_store_meta ORDER BY rowid"]
        .iter().flat_map(|sql| {
            let mut q = c.prepare(sql).unwrap();
            let n = q.column_count();
            q.query_map([], |r| (0..n).map(|i| r.get(i)).collect::<rusqlite::Result<Vec<Value>>>()).unwrap().collect::<rusqlite::Result<Vec<_>>>().unwrap()
        }).collect()
    }
    fn two_scans(&self) -> Vec<(Output, Content)> {
        let mut results = vec![];
        for n in 1..=2 {
            if n == 2 {
                fs::write(self.physical.join("b.md"), document(1)).unwrap();
            }
            let output = self.sync();
            assert_eq!(output.0, 0, "scan {n}: {output:?}");
            assert!(output.2.is_empty(), "{output:?}");
            let c = Connection::open(&self.db).unwrap();
            assert_eq!(
                c.query_row("SELECT count(*) FROM external_documents", [], |r| r
                    .get::<_, i64>(0))
                    .unwrap(),
                n
            );
            results.push((output, self.rows()));
        }
        assert_eq!(self.stored(), self.physical.to_str().unwrap());
        results
    }
}

#[test]
fn shared_alias_two_scans_and_historical_retry_match_physical() {
    let plain = Library::new(false, false);
    let linked = Library::new(false, true);
    let expected = plain.two_scans();
    assert_eq!(linked.two_scans(), expected);
    let c = Connection::open(&linked.db).unwrap();
    c.execute(
        "UPDATE external_archives SET root_path=?",
        [linked.alias.to_str().unwrap()],
    )
    .unwrap();
    drop(c);
    assert_eq!(linked.sync().0, 0);
    assert_eq!(linked.rows(), expected[1].1);
    assert_eq!(
        linked.stored(),
        linked.physical.canonicalize().unwrap().to_str().unwrap()
    );
}

#[test]
fn separate_layout_both_spellings_keep_k_behavior() {
    assert_eq!(
        Library::new(true, true).two_scans(),
        Library::new(true, false).two_scans()
    );
}

#[test]
fn physical_spelling_both_layouts_keep_k_behavior() {
    assert_eq!(
        Library::new(false, false).two_scans(),
        Library::new(true, false).two_scans()
    );
}

#[test]
fn links_at_or_below_root_and_populated_missing_root_keep_k_behavior() {
    let lib = Library::new(false, false);
    fs::create_dir(lib.tmp.path().join("outside")).unwrap();
    fs::write(lib.tmp.path().join("outside/hidden.md"), "Hidden.\n").unwrap();
    std::os::unix::fs::symlink(lib.tmp.path().join("outside"), lib.physical.join("linked"))
        .unwrap();
    std::os::unix::fs::symlink(lib.physical.join("a.md"), lib.physical.join("linked.md")).unwrap();
    let output = lib.sync();
    assert_eq!(output.0, 0, "{output:?}");
    assert!(
        format!("{}{}", output.1, output.2)
            .contains("[skipped] linked.md: symbolic links are not indexed"),
        "{output:?}"
    );
    let c = Connection::open(&lib.db).unwrap();
    assert_eq!(
        c.query_row("SELECT count(*) FROM external_documents", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        1
    );
    drop(c);
    fs::rename(&lib.physical, lib.tmp.path().join("away")).unwrap();
    std::os::unix::fs::symlink(lib.tmp.path().join("away"), &lib.physical).unwrap();
    let before = fs::read(&lib.db).unwrap();
    let output = lib.sync();
    assert_eq!(output.0, 2);
    assert!(output.1.contains("check=root archive=notes"), "{output:?}");
    assert_eq!(fs::read(&lib.db).unwrap(), before);
    fs::remove_file(&lib.physical).unwrap();
    let output = lib.sync();
    assert_eq!(output.0, 2);
    assert!(output.1.contains("check=root archive=notes"), "{output:?}");
    assert_eq!(fs::read(&lib.db).unwrap(), before);
}

#[test]
fn project_plan_keeps_internal_alias_boundary() {
    let lib = Library::new(false, true);
    let project = lib.tmp.path();
    fs::write(project.join("harness_a.toml"), "[[memory.external_archives]]\nslug='notes'\nroot='current/notes'\nmode='indexed'\nglob_include=['**/*.md']\n").unwrap();
    assert_eq!(lib.sync().0, 0);
    fs::write(lib.physical.join("b.md"), document(1)).unwrap();
    let output = lib.sync();
    assert_eq!(output.0, 0, "{output:?}");
    assert!(
        output
            .1
            .contains("inserted=1 reindexed=0 unchanged=1 deleted=0"),
        "{output:?}"
    );
    assert_eq!(lib.stored(), lib.physical.to_str().unwrap());
}

// S-prime resolves the database parent, never the database leaf.
fn project_database() -> Library {
    let mut lib = Library::new(false, true);
    let base = lib.tmp.path().canonicalize().unwrap();
    fs::create_dir(base.join(".mir")).unwrap();
    fs::rename(base.join("v1"), base.join(".mir/v1")).unwrap();
    fs::remove_file(base.join("current")).unwrap();
    std::os::unix::fs::symlink("v1", base.join(".mir/current")).unwrap();
    let db = base.join(".mir/memory.db");
    fs::rename(&lib.db, &db).unwrap();
    lib.db = db;
    lib.physical = base.join(".mir/v1/notes");
    lib.alias = base.join(".mir/current/notes");
    Connection::open(&lib.db)
        .unwrap()
        .execute(
            "UPDATE external_archives SET root_path=?",
            [lib.alias.to_str().unwrap()],
        )
        .unwrap();
    fs::write(base.join("harness_a.toml"), "[[memory.external_archives]]\nslug='notes'\nroot='.mir/current/notes'\nmode='indexed'\nglob_include=['**/*.md']\n").unwrap();
    lib
}

fn project_spelling_matches_literal(spelling: &str) {
    let mut lib = project_database();
    fs::write(
        lib.tmp.path().join("harness_a.toml"),
        "[memory]\nexternal_archives=[]\n",
    )
    .unwrap();
    let literal = lib.db.clone();
    let initial = fs::read(&literal).unwrap();
    let mut expected = vec![];
    for n in 0..2 {
        if n == 1 {
            fs::write(lib.physical.join("b.md"), document(1)).unwrap();
        }
        expected.push((lib.sync(), fs::read(&literal).unwrap()));
    }
    fs::remove_file(lib.physical.join("b.md")).unwrap();
    fs::write(&literal, initial).unwrap();
    let base = literal.parent().unwrap().parent().unwrap();
    // Case-equivalent spelling exists only on a case-insensitive filesystem.
    if spelling == ".MIR" && !base.join(spelling).exists() {
        return;
    }
    if spelling == "db-alias" {
        std::os::unix::fs::symlink(".mir", base.join(spelling)).unwrap();
    }
    lib.db = base.join(spelling).join("memory.db");
    assert_eq!(
        lib.db.canonicalize().unwrap(),
        literal.canonicalize().unwrap()
    );
    for (n, expected) in expected.into_iter().enumerate() {
        if n == 1 {
            fs::write(lib.physical.join("b.md"), document(1)).unwrap();
        }
        let actual = lib.sync();
        assert_eq!(actual, expected.0, "{spelling} scan {}", n + 1);
        assert!(
            fs::read(&literal).unwrap() == expected.1,
            "database bytes differ"
        );
    }
}

#[test]
fn project_db_parent_alias_matches_literal_two_scans() {
    project_spelling_matches_literal("db-alias");
}

#[test]
fn project_db_parent_case_matches_literal_two_scans() {
    project_spelling_matches_literal(".MIR");
}

#[test]
fn configured_project_db_spellings_match_literal_two_scans() {
    for spelling in ["db-alias", ".MIR"] {
        let mut lib = project_database();
        let literal = lib.db.clone();
        let initial = fs::read(&literal).unwrap();
        let expected = lib.two_scans();
        fs::remove_file(lib.physical.join("b.md")).unwrap();
        fs::write(&literal, initial).unwrap();
        let base = literal.parent().unwrap().parent().unwrap();
        if spelling == ".MIR" && !base.join(spelling).exists() {
            continue;
        }
        if spelling == "db-alias" {
            std::os::unix::fs::symlink(".mir", base.join(spelling)).unwrap();
        }
        lib.db = base.join(spelling).join("memory.db");
        assert_eq!(lib.two_scans(), expected);
    }
}

#[test]
fn literal_project_db_keeps_registration_and_bytes() {
    let lib = project_database();
    fs::write(
        lib.tmp.path().join("harness_a.toml"),
        "[memory]\nexternal_archives=[]\n",
    )
    .unwrap();
    let before = fs::read(&lib.db).unwrap();
    for n in 0..2 {
        if n == 1 {
            fs::write(lib.physical.join("b.md"), document(1)).unwrap();
        }
        let output = lib.sync();
        assert_eq!(output.0, 0, "{output:?}");
        assert!(output.1.contains("no archives configured"), "{output:?}");
        assert!(output.2.is_empty());
        assert_eq!(fs::read(&lib.db).unwrap(), before);
    }
}

#[test]
fn linked_database_leaf_keeps_context_and_memory_routes() {
    let lib = project_database();
    let outside = lib.tmp.path().join("outside.db");
    fs::rename(&lib.db, &outside).unwrap();
    std::os::unix::fs::symlink(&outside, &lib.db).unwrap();
    let git = Command::new("git")
        .args(["init", "-q"])
        .current_dir(lib.tmp.path())
        .status();
    assert!(git.unwrap().success());
    for explicit in [false, true] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_mir"));
        command
            .env_clear()
            .env("HOME", lib.tmp.path().join("home"))
            .current_dir(lib.tmp.path())
            .args(["context", "sync"]);
        if explicit {
            command.arg("--db").arg(&lib.db);
        }
        let output = command.output().unwrap();
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        assert!(output.stdout.starts_with(b"notes: "), "{output:?}");
        assert!(output.stderr.is_empty());
    }
    for args in [
        vec![
            "memory",
            "insert",
            "--subject",
            "p",
            "--predicate",
            "q",
            "--object",
            "r",
        ],
        vec!["memory", "query", "p"],
        vec!["memory", "query", "p", "--db", ".mir/memory.db"],
        vec!["memory", "gc"],
        vec!["memory", "reconcile-missing"],
        vec!["memory", "doctor"],
        vec!["memory", "ingest-md", "note.md"],
    ] {
        fs::write(lib.tmp.path().join("note.md"), "# Sentinel\n").unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_mir"))
            .env_clear()
            .env("HOME", lib.tmp.path().join("home"))
            .env("TMPDIR", lib.tmp.path())
            .current_dir(lib.tmp.path())
            .args(&args)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(0), "{args:?}: {output:?}");
        assert!(output.stderr.is_empty(), "{args:?}: {output:?}");
        assert!(
            fs::symlink_metadata(&lib.db)
                .unwrap()
                .file_type()
                .is_symlink()
        );
    }
}

#[test]
fn unresolvable_db_parent_keeps_prior_refusals() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    // A looping .mir and other link; a .mir link and a database below a closed folder.
    let (looping, closed) = (base.join("looping"), base.join("closed"));
    fs::create_dir_all(&looping).unwrap();
    symlink(".mir", looping.join(".mir")).unwrap();
    symlink("loop", looping.join("loop")).unwrap();
    fs::create_dir_all(closed.join("locked/inner/.mir")).unwrap();
    fs::write(closed.join("locked/inner/.mir/memory.db"), "not opened").unwrap();
    symlink("locked/inner/.mir", closed.join(".mir")).unwrap();
    fs::set_permissions(closed.join("locked"), fs::Permissions::from_mode(0o000)).unwrap();
    let os_error =
        |p: std::path::PathBuf| format!("OSError: {}\n", fs::canonicalize(p).unwrap_err());
    // (project, database, stderr of a refusal without --project-root), as 41321389 gives them;
    // every other run refuses with the missing-database line on stdout and exit 2.
    let cases = [
        (&looping, ".mir/memory.db", None),
        (
            &looping,
            "loop/memory.db",
            Some(os_error(looping.join("loop"))),
        ),
        (&closed, ".mir/memory.db", None),
        (
            &closed,
            "locked/inner/x.db",
            Some(os_error(closed.join("locked/inner"))),
        ),
    ];
    let mut seen = vec![];
    for (project, db, inferred) in &cases {
        let db = project.join(db);
        for root in [false, true] {
            let mut command = Command::new(env!("CARGO_BIN_EXE_mir"));
            command
                .env_clear()
                .env("HOME", base.join("home"))
                .current_dir(project)
                .args(["context", "sync", "--db"])
                .arg(&db);
            if root {
                command.arg("--project-root").arg(project);
            }
            let output = command.output().unwrap();
            let expected = match inferred.as_ref().filter(|_| !root) {
                Some(stderr) => (1, String::new(), stderr.clone()),
                None => (
                    2,
                    format!(
                        "no memory.db at {} — run 'mir migrate up' first\n",
                        db.display()
                    ),
                    String::new(),
                ),
            };
            let actual = (
                output.status.code().unwrap(),
                String::from_utf8(output.stdout).unwrap(),
                String::from_utf8(output.stderr).unwrap(),
            );
            seen.push(((db.clone(), root), actual, expected));
        }
    }
    fs::set_permissions(closed.join("locked"), fs::Permissions::from_mode(0o700)).unwrap();
    for (case, actual, expected) in seen {
        assert_eq!(actual, expected, "{case:?}");
    }
}
