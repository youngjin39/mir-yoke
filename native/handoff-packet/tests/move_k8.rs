#![forbid(unsafe_code)]
use handoff_packet::{
    mir_cli::{
        changes::snapshot_project,
        context::{do_sync, do_sync_with_embedding},
    },
    mir_core::memory::{
        external_store::{ExternalStore, HelperError, Registration},
        store,
    },
};
use rusqlite::{Connection, types::Value as Cell};
use serde_json::{Value, json};
use std::{fs, path::Path, process::Command};

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/move/k8.json")).unwrap()
}

fn lines(c: &Connection, sql: &str) -> Vec<String> {
    c.prepare(sql)
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

/// Every column and rowid that one archive owns.
fn owned(c: &Connection, slug: &str) -> Vec<Vec<Cell>> {
    let id = format!("(SELECT id FROM external_archives WHERE slug='{slug}')");
    [
        format!("SELECT * FROM external_archives WHERE id={id}"),
        format!("SELECT * FROM external_documents WHERE archive_id={id} ORDER BY id"),
        format!(
            "SELECT k.* FROM external_chunks k JOIN external_documents d ON d.id=k.document_id
             WHERE d.archive_id={id} ORDER BY k.id"
        ),
        format!(
            "SELECT rowid,* FROM external_store_meta WHERE key LIKE '%:archive:'||{id} ORDER BY key"
        ),
    ]
    .iter()
    .flat_map(|sql| {
        let mut stmt = c.prepare(sql).unwrap();
        let width = stmt.column_count();
        stmt.query_map([], |r| (0..width).map(|i| r.get(i)).collect())
            .unwrap()
            .collect::<rusqlite::Result<Vec<Vec<Cell>>>>()
            .unwrap()
    })
    .collect()
}

struct Project {
    tmp: tempfile::TempDir,
    name: String,
    archives: Vec<Value>,
    embedding: String,
}

impl Project {
    fn new(f: &Value, case: &Value) -> Self {
        let name = case["project"].as_str().unwrap().to_owned();
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join(&name);
        fs::create_dir_all(root.join(".mir")).unwrap();
        fs::write(
            root.join(".mir/repo-profile.toml"),
            f["profile"].as_str().unwrap(),
        )
        .unwrap();
        store::apply_migrations(&Connection::open(root.join(".mir/memory.db")).unwrap()).unwrap();
        Self {
            tmp,
            name,
            archives: case["archives"].as_array().unwrap().clone(),
            embedding: String::new(),
        }
    }

    fn root(&self) -> std::path::PathBuf {
        self.tmp.path().canonicalize().unwrap().join(&self.name)
    }

    fn db(&self) -> Connection {
        Connection::open(self.root().join(".mir/memory.db")).unwrap()
    }

    fn write(&self, file: &str, bytes: &[u8]) {
        let path = self.root().join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        // The one before may be closed to every writer.
        let _ = fs::remove_file(&path);
        fs::write(path, bytes).unwrap();
    }

    /// The configuration and the review always describe the same archives.
    fn sync(&self, route: &str) -> Value {
        let root = self.root();
        let mut config = format!("[memory]\n{}", self.embedding);
        let mut approved = vec![];
        for a in &self.archives {
            let [slug, dir, id, globs] = [&a[0], &a[1], &a[2], &a[3]];
            config.push_str(&format!(
                "[[memory.external_archives]]\nslug={slug}\nroot={dir}\nhistorical_glob={globs}\n"
            ));
            let dir = match dir.as_str().unwrap() {
                "." => root.clone(),
                dir => root.join(dir),
            };
            approved.push(json!({"classifier_id":id,"deliver_documents":false,"archive":{
                "slug":slug,"root":dir,"mode":"indexed","glob_include":["**/*.md"],"glob_exclude":[],
                "historical_glob":globs,"chunk_size":800,"chunk_overlap":100}}));
        }
        fs::write(root.join("harness_a.toml"), config).unwrap();
        let review = json!({"root":root,"database":root.join(".mir/memory.db"),"slug":"cedar",
            "approval":{"family":"cedar","archives":approved}});
        fs::write(root.join("review.json"), review.to_string()).unwrap();
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_mir"));
        cmd.env_clear()
            .env("TMPDIR", self.tmp.path())
            .env("NO_PROXY", "*")
            .current_dir(self.tmp.path().join(&self.name))
            .args(["context", "sync"]);
        match route {
            "reviewed" => cmd.args(["--scan-approval", "review.json"]),
            "backfill" => cmd.arg("--reindex-missing-vectors"),
            "daily" => &mut cmd,
            other => panic!("unknown route {other}"),
        };
        let out = cmd.output().unwrap();
        json!([
            out.status.code(),
            String::from_utf8(out.stdout).unwrap(),
            String::from_utf8(out.stderr).unwrap()
        ])
    }
}

/// Run one step. `docs` and `meta` list the whole tables, with rowids.
fn step(p: &mut Project, f: &Value, step: &Value, at: &str) {
    let mut fields = step.as_object().unwrap().clone();
    let Some(route) = fields.remove("sync") else {
        for (key, value) in fields {
            match key.as_str() {
                "write" => value.as_object().unwrap().iter().for_each(|(file, text)| {
                    p.write(
                        file,
                        f["files"][text.as_str().unwrap()]
                            .as_str()
                            .unwrap()
                            .as_bytes(),
                    )
                }),
                #[cfg(unix)]
                "unreadable" => {
                    use std::os::unix::fs::PermissionsExt;
                    let file = value.as_str().unwrap();
                    p.write(file, b"");
                    let closed = fs::Permissions::from_mode(0o0);
                    fs::set_permissions(p.root().join(file), closed).unwrap();
                }
                "remove" => fs::remove_file(p.root().join(value.as_str().unwrap())).unwrap(),
                "sql" => p.db().execute_batch(value.as_str().unwrap()).unwrap(),
                "archive" => {
                    let old = p.archives.iter_mut().find(|a| a[0] == value[0]).unwrap();
                    *old = value;
                }
                "embedding" => p.embedding = value.as_str().unwrap().into(),
                _ => panic!("{at}: unknown field {key}"),
            }
        }
        return;
    };
    let kept = fields.remove("kept");
    let same = fields.remove("same");
    let before = kept
        .as_ref()
        .map(|slug| owned(&p.db(), slug.as_str().unwrap()));
    let database = || {
        let mut files = snapshot_project(&p.root()).unwrap();
        files.retain(|name, _| name.starts_with(".mir/"));
        files
    };
    let files = same.as_ref().map(|_| database());
    let out = p.sync(route.as_str().unwrap());
    let c = p.db();
    let docs = lines(
        &c,
        "SELECT d.id||' '||a.slug||'/'||relative_path||' '||ifnull(doc_category,'-')||' '||
         ifnull(layer,'-')||' '||status||' '||ifnull(title,'-')
         FROM external_documents d JOIN external_archives a ON a.id=d.archive_id ORDER BY d.id",
    );
    let meta = lines(
        &c,
        "SELECT rowid||' '||key||'='||value FROM external_store_meta ORDER BY rowid",
    );
    let after = kept.as_ref().map(|slug| owned(&c, slug.as_str().unwrap()));
    drop(c);
    let actual = json!({"out":out,"docs":docs,"meta":meta});
    eprintln!("{at} {actual}");
    // A missing or additional expected field fails here too.
    assert_eq!(actual, Value::Object(fields), "{at}");
    assert_eq!(after, before, "{at}: rows of {kept:?}");
    if let Some(same) = same {
        assert_eq!(same, true, "{at}");
        assert_eq!(Some(database()), files, "{at}: database files");
    }
}

fn replay(name: &str) {
    let f = fixture();
    let case = &f["cases"][name];
    // Windows has no mode that closes a file to its owner.
    if cfg!(windows) && case.to_string().contains("\"unreadable\"") {
        return;
    }
    let mut p = Project::new(&f, case);
    for (i, s) in case["steps"].as_array().unwrap().iter().enumerate() {
        step(&mut p, &f, s, &format!("{name} step {i}"));
    }
}

macro_rules! cases {
    ($($name:ident)*) => {
        $(#[test]
        fn $name() {
            replay(stringify!($name));
        })*
        #[test]
        fn every_case_runs() {
            let f = fixture();
            let names: std::collections::BTreeSet<_> = [$(stringify!($name)),*].into();
            assert_eq!(names, f["cases"].as_object().unwrap().keys().map(String::as_str).collect());
        }
    };
}
cases! {
    old_version_keeps_operator_statuses
    another_id_refreshes_only_its_archive
    changed_glob_computes_statuses_anew
    changed_glob_survives_a_failed_scan_and_another_id
    changed_glob_survives_a_sync_without_a_scan
    failed_refresh_and_retry_match_one_success
    failed_archive_keeps_the_other_current
    id_and_registration_commit_together
    text_only_retry_keeps_operator_statuses
    unknown_id_stops_only_its_archive
    daily_uses_the_project_of_the_review
    current_archive_without_id_is_refreshed
    daily_without_id
    interrupted_review_is_finished_by_daily
    interrupted_first_review_is_finished_by_daily
    way_back_restores_the_statuses_of_a_classifier
    waiting_glob_belongs_to_one_archive_and_ends_with_a_reindex
    recorded_id_stops_a_running_daily_sync
    another_glob_or_review_stops_a_running_scan
}

/// The embedding factory runs after the registrations and before the first document,
/// so a whole review of another process fits between them.
#[test]
fn review_in_the_middle_stops_the_daily_sync() {
    let f = fixture();
    let case = json!({"project":"project","archives":[["plans","tasks","task-log-v1",[]]]});
    let p = Project::new(&f, &case);
    p.write("tasks/log/a.md", b"One.\n");
    assert_eq!(p.sync("daily")[0], 0);
    p.write("tasks/log/a.md", b"Two.\n");
    let root = p.root();
    let c = store::connect(&root.join(".mir/memory.db"), None).unwrap();
    let db = ExternalStore::new(&c, &|| "fixed".into()).unwrap();
    let config = json!({"memory":{"external_archives":[{"slug":"plans","root":"tasks"}]}});
    let mut reviewed = vec![];
    let out = do_sync_with_embedding(&db, &config, &root, &root, false, || {
        assert_eq!(p.sync("reviewed")[0], 0);
        reviewed = owned(&p.db(), "plans");
        p.write("tasks/log/new.md", b"New.\n");
        Ok(None)
    });
    let refused =
        "plans: archive sync refused: another sync changed the classifier or the historical glob\n";
    assert_eq!(out.unwrap(), (1, refused.into()));
    assert_eq!(owned(&p.db(), "plans"), reviewed);
}

/// Two synced archives with one edited document each. `plans` comes first.
fn edited_pair() -> (Project, Value) {
    let archives = json!([
        ["plans", "tasks", "yoke-v1", ["tasks/a.md"]],
        ["notes", "docs", "yoke-v1", []]
    ]);
    let p = Project::new(
        &fixture(),
        &json!({"project":"project","archives":archives}),
    );
    for text in ["One.\n", "Two.\n"] {
        p.write("tasks/log/a.md", text.as_bytes());
        p.write("docs/n.md", text.as_bytes());
        if text == "One.\n" {
            assert_eq!(p.sync("daily")[0], 0);
        }
    }
    let config = json!({"memory":{
        "vector_mode":"optional","embedding":{"enabled":true,"fingerprint":"synthetic"},
        "external_archives":[{"slug":"plans","root":"tasks","historical_glob":["tasks/a.md"]},
            {"slug":"notes","root":"docs"}]}});
    (p, config)
}

fn assert_only_plans_refused(out: (i32, String)) {
    let refused =
        "plans: archive sync refused: another sync changed the classifier or the historical glob\n";
    assert_eq!(out.0, 1);
    assert!(out.1.starts_with(refused), "{}", out.1);
    assert!(out.1.contains("notes: inserted=0 reindexed=1"), "{}", out.1);
}

/// Another sync holds the write lock and commits `change` while this one waits for it.
/// A comparison before the lock would still see the former values.
fn change_while_waiting(change: &str, edited: bool) {
    let (p, config) = edited_pair();
    if !edited {
        p.write("tasks/log/a.md", b"One.\n");
    }
    let root = p.root();
    let c = store::connect(&root.join(".mir/memory.db"), None).unwrap();
    let db = ExternalStore::new(&c, &|| "fixed".into()).unwrap();
    let (mut other_sync, mut expected) = (None, vec![]);
    let out = do_sync_with_embedding(&db, &config, &root, &root, false, || {
        let other = p.db();
        other
            .execute_batch(&format!(
                "BEGIN IMMEDIATE; {change};
                 DELETE FROM external_store_meta WHERE key='schema_metadata_version:archive:1'"
            ))
            .unwrap();
        expected = owned(&other, "plans");
        other_sync = Some(std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(700));
            other.execute_batch("COMMIT").unwrap();
        }));
        Ok(None)
    });
    other_sync.unwrap().join().unwrap();
    assert_only_plans_refused(out.unwrap());
    assert_eq!(owned(&p.db(), "plans"), expected);
}

const RECORD_ID: &str =
    "INSERT INTO external_store_meta(key,value) VALUES('classifier_id:archive:1','task-log-v1')";

#[test]
fn id_recorded_while_a_document_waits_for_the_lock() {
    change_while_waiting(RECORD_ID, true);
}

#[test]
fn id_recorded_while_the_markers_wait_for_the_lock() {
    change_while_waiting(RECORD_ID, false);
}

#[test]
fn glob_list_of_the_same_length_is_another_glob() {
    change_while_waiting(
        "UPDATE external_archives SET historical_glob='tasks/b.md' WHERE id=1",
        true,
    );
}

/// The id arrives with the last transaction of the first pass, before the text-only retry.
#[test]
fn id_recorded_before_the_text_only_retry() {
    let (p, config) = edited_pair();
    let root = p.root();
    p.db()
        .execute_batch(&format!(
            "CREATE TRIGGER other AFTER UPDATE OF last_scanned_at ON external_archives
             WHEN OLD.id=1 AND NOT EXISTS(SELECT 1 FROM external_store_meta
                WHERE key='classifier_id:archive:1')
             BEGIN {RECORD_ID}; END"
        ))
        .unwrap();
    let options = store::ConnectOptions {
        timeout: None,
        vec_loading: store::VecLoading::Bundled,
    };
    let c = store::connect(&root.join(".mir/memory.db"), options).unwrap();
    let db = ExternalStore::new(&c, &|| "fixed".into()).unwrap();
    let mut encode = |_: &[String]| {
        Err(HelperError {
            kind: "RuntimeError",
            message: "down".into(),
        })
    };
    let out = do_sync_with_embedding(&db, &config, &root, &root, false, || Ok(Some(&mut encode)));
    assert_only_plans_refused(out.unwrap());
}

/// The standalone route takes its archives from the store, so it corrects the
/// spelling of a root and the owner. An archive with an unknown id keeps both.
#[cfg(unix)]
#[test]
fn unknown_id_keeps_the_stored_root_and_owner() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    fs::create_dir(base.join("docs")).unwrap();
    fs::create_dir(base.join(".mir")).unwrap();
    let profile = fixture()["profile"].as_str().unwrap().to_owned();
    fs::write(base.join(".mir/repo-profile.toml"), profile).unwrap();
    std::os::unix::fs::symlink(&base, base.join("alias")).unwrap();
    let path = base.join("library.db");
    let c = Connection::open(&path).unwrap();
    store::apply_migrations(&c).unwrap();
    c.execute(
        "INSERT INTO external_archives(slug,root_path,mode,glob_include,owner,created_at)
         VALUES('notes',?,'indexed','**/*.md','family:your-harness','fixed')",
        [base.join("alias/docs").to_str()],
    )
    .unwrap();
    c.execute_batch(
        "INSERT INTO external_store_meta VALUES('classifier_id:archive:1','future-v1')",
    )
    .unwrap();
    let before = owned(&c, "notes");
    let out = Command::new(env!("CARGO_BIN_EXE_mir"))
        .env_clear()
        .env("TMPDIR", &base)
        .current_dir(&base)
        .args(["context", "sync", "--db"])
        .arg(&path)
        .output()
        .unwrap();
    assert_eq!(
        (out.status.code(), String::from_utf8(out.stdout).unwrap()),
        (
            Some(1),
            "notes: archive sync refused: unknown classifier 'future-v1'\n".into()
        )
    );
    assert_eq!(owned(&c, "notes"), before);
}

/// `register` pins its rows in the B18 record, so a library list keeps the old rule.
#[test]
fn library_list_computes_statuses_anew_after_a_changed_glob() {
    let f = fixture();
    let tmp = tempfile::tempdir().unwrap();
    let root: &Path = &tmp.path().canonicalize().unwrap();
    fs::create_dir(root.join("docs")).unwrap();
    fs::write(
        root.join("docs/old.md"),
        f["files"]["plain"].as_str().unwrap(),
    )
    .unwrap();
    let c = store::connect(&root.join("library.db"), None).unwrap();
    store::apply_migrations(&c.conn).unwrap();
    let db = ExternalStore::new(&c, &|| "fixed".into()).unwrap();
    for (globs, expected) in [
        (vec!["docs/old.md".to_owned()], "expired"),
        (vec![], "active"),
    ] {
        db.register(&Registration {
            slug: "notes".into(),
            root_path: root.join("docs").to_str().unwrap().into(),
            mode: "indexed".into(),
            owner: "synthetic".into(),
            glob_include: vec!["**/*.md".into()],
            glob_exclude: vec![],
            historical_glob: globs,
            chunk_size: 800,
            chunk_overlap: 100,
        })
        .unwrap();
        assert_eq!(
            do_sync(&db, &json!({"memory":{}}), root, root).unwrap().0,
            0
        );
        let status = lines(&c.conn, "SELECT status FROM external_documents");
        assert_eq!(status, [expected]);
    }
}
