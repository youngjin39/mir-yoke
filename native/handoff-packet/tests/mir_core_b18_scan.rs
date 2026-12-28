use handoff_packet::mir_cli::context::do_sync;
use handoff_packet::mir_core::memory::{distill, external_store as es, store};
use serde_json::{Value, json};
use std::path::Path;
#[path = "support/external_replay.rs"]
mod support;
use support::{clean_paths, connect, rows, schema};

const CLOCK: &str = "2026-01-02T00:00:00+00:00";
fn clock() -> String {
    CLOCK.into()
}
fn write(root: &Path, name: &str, text: &[u8]) {
    let path = root.join(name);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}
fn observed<T: serde::Serialize>(result: Result<T, es::HelperError>) -> Value {
    match result {
        Ok(v) => json!({"value": v}),
        Err(e) => json!({"error": [e.kind, e.message]}),
    }
}
fn state(c: &store::Connection, tmp: &Path) -> Value {
    let mut out = json!({});
    for table in [
        "external_archives",
        "external_documents",
        "external_chunks",
        "external_store_meta",
    ] {
        let mut stmt = c
            .conn
            .prepare(&format!("SELECT * FROM {table} ORDER BY 1"))
            .unwrap();
        let n = stmt.column_count();
        let rows = stmt
            .query_map([], |r| {
                (0..n)
                    .map(|i| {
                        Ok(match r.get_ref(i)? {
                            rusqlite::types::ValueRef::Null => Value::Null,
                            rusqlite::types::ValueRef::Integer(n) => json!(n),
                            rusqlite::types::ValueRef::Text(s) => {
                                let s = std::str::from_utf8(s)
                                    .unwrap()
                                    .replace(tmp.to_str().unwrap(), "<tmp>")
                                    .replace(CLOCK, "<clock>");
                                let s = if s.starts_with("<tmp>") {
                                    s.replace('\\', "/")
                                } else {
                                    s
                                };
                                if s.chars().count() > 100 {
                                    json!([
                                        s.chars().count(),
                                        es::chunk_text(&s, i64::MAX, 0).unwrap()[0].text_hash
                                    ])
                                } else {
                                    json!(s)
                                }
                            }
                            other => panic!("unexpected {other:?}"),
                        })
                    })
                    .collect::<Result<Vec<_>, rusqlite::Error>>()
            })
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        let mut rows = json!(rows);
        if table == "external_store_meta" {
            // After a failure the provider has no marker, and the console one that says so.
            let markers = rows.as_array_mut().unwrap();
            markers.retain(|row| row[1] != "5 incomplete");
        }
        out[table] = rows;
    }
    out["fts"] = json!(
        c.conn
            .query_row("SELECT count(*) FROM external_chunks_fts", [], |r| r
                .get::<_, i64>(0))
            .unwrap()
    );
    out["vectors"] = rows(
        &c.conn,
        "SELECT rowid,length(embedding) FROM external_chunks_vec ORDER BY rowid",
    );
    out
}
fn registration(root: &Path) -> es::Registration {
    es::Registration {
        slug: "sample".into(),
        root_path: root.to_str().unwrap().into(),
        mode: "indexed".into(),
        owner: "synthetic".into(),
        chunk_size: 8,
        chunk_overlap: 0,
        glob_include: vec![],
        glob_exclude: vec![],
        historical_glob: vec![],
    }
}
fn replay(name: &str, tmp: &Path) -> Value {
    let c = connect(&tmp.join("synthetic.db"));
    store::apply_migrations(&c.conn).unwrap();
    let db = es::ExternalStore::new(&c, &clock).unwrap();
    if let Some(mode) = name.strip_prefix("register.") {
        let mut a = registration(&tmp.join("archive"));
        match mode {
            "empty_slug" => a.slug.clear(),
            "odd_slug" => a.slug = "../a b".into(),
            "mode" => a.mode = "invalid".into(),
            "empty_root" => a.root_path.clear(),
            "size" => a.chunk_size = 0,
            "overlap" => a.chunk_overlap = 8,
            "negative" => a.chunk_overlap = -1,
            "file_root" => write(tmp, "archive", b"abcdefghij"),
            "missing_root" | "duplicate" => (),
            _ => panic!("unknown {mode}"),
        }
        let first = observed(db.register(&a));
        let mut result = json!({"first":first, "state":state(&c,tmp)});
        if mode == "duplicate" {
            a.owner = "changed".into();
            result["second"] = json!(db.register(&a).unwrap());
            result["after"] = state(&c, tmp);
        }
        if ["missing_root", "file_root", "size", "overlap", "negative"].contains(&mode) {
            if ["size", "overlap", "negative"].contains(&mode) {
                write(&tmp.join("archive"), "a.md", b"abcdefghij");
            }
            result["scan"] = json!(db.scan(1, None).unwrap());
            result["after"] = state(&c, tmp);
        }
        return json!({"value":result});
    }
    if let Some(mode) = name.strip_prefix("guard.") {
        let root = tmp.join("archive");
        write(&root, "a.md", b"abcdefghij");
        write(tmp, "outside.md", b"abcdefghij");
        write(&root, "bad.md", b"ab\xffcd");
        let names: &[&str] = if mode == "symlink" {
            #[cfg(unix)]
            {
                use std::os::unix::fs::symlink;
                symlink(root.join("a.md"), root.join("inner.md")).unwrap();
                symlink(tmp.join("outside.md"), root.join("outer.md")).unwrap();
                symlink(tmp, root.join("dir")).unwrap();
            }
            &["inner.md", "outer.md", "dir/outside.md"]
        } else {
            &[
                "a.md",
                "../outside.md",
                "sub/../a.md",
                "bad.md",
                "absent.md",
            ]
        };
        let id = db.register(&registration(&root)).unwrap();
        let row = db.fetch_archive(id).unwrap();
        let reads: Vec<Value> = names
            .iter()
            .map(|n| observed(db.read_file(&row, n)))
            .collect();
        let mut result = json!({"value":{
            "fetch":observed(db.fetch_archive(999).map(|_| Value::Null)),"read":reads}});
        clean_paths(&mut result, tmp);
        return result;
    }
    if let Some(mode) = name.strip_prefix("scan.") {
        let root = tmp.join("archive");
        for name in [
            "a.md",
            "b.md",
            "docs/decisions/c.md",
            "tasks/handoffs/h.md",
            ".ai-harness/rules/r.md",
            "docs/old.md",
            "skip.md",
            "note.txt",
        ] {
            write(&root, name, b"# Title\n\nabcdefghij");
        }
        write(&root, "empty.md", b"");
        write(&root, "docs/status.md", b"---\nstatus: archived\n---\nbody");
        if mode == "frontmatter" {
            write(
                &root,
                "docs/mirror.md",
                b"---\nsource: Mirrored-Summary\n---\nbody",
            );
            write(&root, "docs/dep.md", b"---\nstatus: Deprecated\n---\nbody");
            write(
                &root,
                "docs/live.md",
                b"---\nstatus: accepted\nsource: manual\n---\nbody",
            );
        }
        let mut a = registration(&root);
        if mode == "immutable" {
            a.mode = mode.into();
        }
        a.glob_include = vec!["**/*.md".into()];
        a.glob_exclude = vec!["skip.md".into()];
        a.historical_glob = vec!["docs/old.md".into()];
        let id = db.register(&a).unwrap();
        let batches = std::cell::RefCell::new(Vec::<Vec<String>>::new());
        let mut encode = |texts: &[String]| {
            batches.borrow_mut().push(texts.to_vec());
            if mode == "failure" && batches.borrow().len() == 2 {
                return Err(es::HelperError {
                    kind: "RuntimeError",
                    message: "synthetic mid-scan failure".into(),
                });
            }
            Ok(texts
                .iter()
                .map(|_| {
                    let mut v = vec![0.; es::DEFAULT_EMBED_DIM];
                    v[0] = 1.;
                    v
                })
                .collect())
        };
        let first = db
            .scan_with_vectors(id, Some(&mut encode), Some("fake"), Some(2))
            .unwrap();
        let mut result =
            json!({"first":first, "state":state(&c,tmp),"calls":batches.borrow().clone()});
        let persisted = connect(&tmp.join("synthetic.db"));
        result["committed"] = state(&persisted, tmp);
        drop(persisted);
        batches.borrow_mut().clear();
        match mode {
            "modified" | "immutable" => write(&root, "a.md", b"changed"),
            "deleted" => std::fs::remove_file(root.join("a.md")).unwrap(),
            "renamed" => std::fs::rename(root.join("a.md"), root.join("renamed.md")).unwrap(),
            "metadata" => {
                c.conn
                    .execute(
                        "DELETE FROM external_store_meta WHERE key != \
                    'external_embedding_fingerprint'",
                        [],
                    )
                    .unwrap();
                c.conn
                    .execute("UPDATE external_documents SET title='stale'", [])
                    .unwrap();
            }
            "content" | "history" | "exclude" => {
                match mode {
                    "content" => a.chunk_size = 4,
                    "history" => a.historical_glob.clear(),
                    "exclude" => a.glob_exclude.push("a.md".into()),
                    _ => unreachable!(),
                }
                db.register(&a).unwrap();
                result["sentinel"] = state(&c, tmp);
            }
            _ => (),
        }
        result["replay"] = json!(
            db.scan_with_vectors(id, Some(&mut encode), Some("fake"), Some(2))
                .unwrap()
        );
        result["after"] = state(&c, tmp);
        result["replay_calls"] = json!(batches.borrow().clone());
        return json!({"value":result});
    }
    if name == "index.direct" {
        let root = tmp.join("archive");
        write(&root, "a.md", "\u{e9}\u{4e2d}\n\n# Tail".as_bytes());
        let mut a = registration(&root);
        a.chunk_size = 4;
        a.chunk_overlap = 1;
        let id = db.register(&a).unwrap();
        let archive = db.fetch_archive(id).unwrap();
        let mut result = json!({"id":db.index_file(&archive,"a.md").unwrap(),
            "duplicate":observed(db.index_file(&archive,"a.md")),
            "missing":observed(db.index_file(&archive,"absent.md")),
            "state":state(&c,tmp)});
        for (k, v) in schema(&c.conn).as_object().unwrap() {
            result[k] = v.clone();
        }
        clean_paths(&mut result, tmp);
        return json!({"value":result});
    }
    if name == "sync.relative" {
        write(tmp, "one/a.md", b"abcdefghij");
        write(tmp, "two/b.md", b"abcdefghij");
        let archives: Vec<_> = [("one", "sub/../one"), ("two", "./two/")]
            .iter()
            .map(|(n, r)| {
                json!({"slug":n,"root":r,"mode":"indexed","glob_include":[],
                    "glob_exclude":[],"historical_glob":[],"chunk_size":8,"chunk_overlap":0})
            })
            .collect();
        let cfg = json!({"memory":{"external_archives":archives,
            "embedding":{"enabled":false}}});
        let (mut exits, mut stdout) = (vec![], String::new());
        for _ in 0..2 {
            let (code, text) = do_sync(&db, &cfg, tmp, &tmp.join("home")).unwrap();
            exits.push(code);
            stdout.push_str(&text);
        }
        return json!({"value":{"exits":exits,"stdout":stdout,"state":state(&c,tmp)}});
    }
    let mode = name.strip_prefix("sync.").unwrap();
    write(tmp, "one/a.md", b"abcdefghij");
    write(tmp, "two/b.md", b"abcdefghij");
    if mode == "failure" {
        write(tmp, "two/bad.md", &[255]);
    }
    let archives: Vec<_> = if mode == "empty" {
        vec![]
    } else {
        ["one", "missing", "two"]
            .iter()
            .map(|n| {
                json!({"slug":n,"root":n,"mode":"indexed","glob_include":[],
                    "glob_exclude":[],"historical_glob":[],"chunk_size":8,"chunk_overlap":0})
            })
            .collect()
    };
    let mut stdout = String::new();
    let mut exits = vec![];
    for _ in 0..2 {
        let cfg = json!({"memory":{"external_archives":archives,
            "embedding":{"enabled":false}}});
        let (code, text) = do_sync(&db, &cfg, tmp, &tmp.join("home")).unwrap();
        exits.push(code);
        stdout.push_str(&text);
    }
    json!({"value":{"args":{"action":"sync","db":"synthetic.db", "project_root":".",
        "reindex_missing_vectors":false},"exits":exits,"stdout":stdout,"state":state(&c,tmp)}})
}
/// What the console does otherwise on purpose. For the provider a file without a text for the
/// index is a failure, and after each failure the next scan writes every document again.
fn as_the_console(name: &str, record: &Value) -> Value {
    let mut expected = record.clone();
    if name == "sync.failure" {
        let value = &mut expected["value"];
        value["exits"] = json!([0, 0]);
        let mut stdout = value["stdout"].as_str().unwrap().to_owned();
        for (from, to) in [
            ("[failed] bad.md: insert: bad.md: ", "[skipped] bad.md: "),
            (" failed=1", " skipped=1"),
            ("reindexed=1 unchanged=0", "reindexed=0 unchanged=1"),
        ] {
            assert!(stdout.contains(from), "{from}");
            stdout = stdout.replace(from, to);
        }
        value["stdout"] = json!(stdout);
        let markers = &mut value["state"]["external_store_meta"];
        assert_eq!(markers[0], json!(["schema_metadata_version", "1"]));
        markers[0][1] = json!("5");
        let last = json!(["schema_metadata_version:archive:3", "5"]);
        markers.as_array_mut().unwrap().push(last);
    }
    // The scan after a failure: only the document that failed is new.
    if name == "scan.failure" {
        let replay = &mut expected["value"]["replay"];
        replay["unchanged"] = replay["reindexed"].take();
        replay["reindexed"] = json!(0);
    }
    expected
}
#[test]
fn frozen_records() {
    let records: Value = serde_json::from_str(include_str!("fixtures/w2/b18-scan.json")).unwrap();
    let (mut replayed, mut exempt, mut spared) = (0, 0, 0);
    for (name, expected) in records.as_object().unwrap() {
        if cfg!(windows) && name == "guard.symlink" {
            // Unprivileged Windows processes cannot create the reference's symbolic links.
            exempt += 1;
            continue;
        }
        let tmp = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
        // Exempt: the provider sends every text again, the console only the texts that are new
        // to their document. The other chunk size cuts `hij` again, the other glob cuts nothing.
        let mut expected = as_the_console(name, expected);
        let calls = expected.pointer_mut("/value/replay_calls");
        if let Some(calls) = calls.and_then(Value::as_array_mut) {
            let all = calls.len();
            calls.retain(|texts| match name.as_str() {
                "scan.content" => *texts != json!(["hij"]),
                "scan.exclude" => false,
                _ => true,
            });
            spared += all - calls.len();
        }
        assert_eq!(replay(name, tmp.path()), expected, "{name}");
        replayed += 1;
    }
    let expected = if cfg!(windows) { (27, 1) } else { (28, 0) };
    assert_eq!((replayed, exempt), expected);
    // The requests of the provider that the console does not send: 6 and 12.
    assert_eq!(spared, 18);
}

#[test]
fn declared_family_changes_only_identity() {
    let records: Value = serde_json::from_str(include_str!("fixtures/w2/b18-scan.json")).unwrap();
    for name in ["sync.multiple", "sync.failure", "sync.relative"] {
        let tmp = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
        write(
            tmp.path(),
            ".mir/repo-profile.toml",
            b"[repo]\nslug='cedar'",
        );
        let mut expected = as_the_console(name, &records[name]);
        let state = &mut expected["value"]["state"];
        for row in state["external_archives"].as_array_mut().unwrap() {
            assert_eq!(row[8], "family:your-harness");
            row[8] = json!("family:cedar");
        }
        for row in state["external_documents"].as_array_mut().unwrap() {
            assert_eq!(row[9], "your-harness");
            row[9] = json!("cedar");
        }
        assert_eq!(replay(name, tmp.path()), expected, "{name}");
    }
}

#[test]
fn omitted_list_keeps_the_project_family_on_direct_registrations() {
    let tmp = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let root = tmp.path();
    write(root, ".mir/repo-profile.toml", b"[repo]\nslug='cedar'");
    write(root, "docs/x.md", b"Sentinel.");
    let c = connect(&root.join("synthetic.db"));
    store::apply_migrations(&c.conn).unwrap();
    let db = es::ExternalStore::new(&c, &clock).unwrap();
    let mut a = registration(&root.join("docs"));
    a.owner = "family:your-harness".into();
    a.glob_include.push("**/*.md".into());
    db.register(&a).unwrap();
    let run = || do_sync(&db, &json!({"memory":{}}), root, root).unwrap();
    for _ in 0..2 {
        assert_eq!(run().0, 0);
        assert_eq!(
            rows(
                &c.conn,
                "SELECT owner,source_slug FROM external_archives a
            JOIN external_documents d ON a.id=d.archive_id"
            ),
            json!([["family:cedar", "cedar"]])
        );
    }
    a.owner = "family:other".into();
    db.register(&a).unwrap();
    assert_eq!(run().0, 2);
}

#[cfg(unix)]
#[test]
fn alias_above_direct_archive_matches_physical_registration_and_sync() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let root = base.join("project");
    let alias = base.join("alias");
    std::os::unix::fs::symlink(&base, &alias).unwrap();
    write(&root, "docs/x.md", b"Sentinel.");
    let run = |project: &Path, name: &str| {
        let c = connect(&base.join(name));
        store::apply_migrations(&c.conn).unwrap();
        let db = es::ExternalStore::new(&c, &clock).unwrap();
        let mut a = registration(&project.join("docs"));
        a.glob_include.push("**/*.md".into());
        let id = db.register(&a).unwrap();
        let before = db.fetch_archive(id).unwrap().registration.root_path;
        let output = do_sync(&db, &json!({"memory":{}}), project, &base).unwrap();
        (output, before, state(&c, &base))
    };
    let plain = run(&root, "plain.db");
    assert_eq!(plain.0.0, 0);
    assert_eq!(run(&alias.join("project"), "via.db"), plain);
}

const RECORD: &str = "docs/decisions/adr-01-store.md";
/// A migrated store with the project itself as its archive, as the starter kit sets it up.
fn project_archive(root: &Path) -> store::Connection {
    write(
        root,
        RECORD,
        b"---\nid: ADR-01\nstatus: accepted\n---\n# Store\n\nText.\n",
    );
    write(root, "docs/other/b.md", b"# Other\n");
    let c = connect(&root.join("synthetic.db"));
    store::apply_migrations(&c.conn).unwrap();
    let mut a = registration(root);
    a.owner = "family:your-harness".into();
    a.glob_include = vec!["PROJECT.md".into(), "docs/**/*.md".into()];
    a.glob_exclude = vec!["docs/_archive/**".into()];
    let db = es::ExternalStore::new(&c, &clock).unwrap();
    db.register(&a).unwrap();
    c
}
fn scan(c: &store::Connection) -> es::ScanResult {
    let db = es::ExternalStore::new(c, &clock).unwrap();
    db.scan(1, None).unwrap()
}
fn ingest(c: &store::Connection, root: &Path) -> distill::IngestResult {
    let now = std::time::SystemTime::now;
    let globs = distill::DEFAULT_WHITELIST;
    distill::ingest_markdown_file(&root.join(RECORD), &c.conn, root, globs, now).unwrap()
}
/// The documents that the store names as the source of a fact.
fn sources(c: &store::Connection) -> Value {
    rows(
        &c.conn,
        "SELECT d.relative_path, count(*) FROM fact_documents l
         JOIN external_documents d ON d.id=l.document_id GROUP BY 1",
    )
}

/// A folder that is away for one sync, as on another branch, took the links of its facts along.
#[test]
fn a_document_that_comes_back_is_the_source_of_its_facts_again() {
    let tmp = tempfile::tempdir().unwrap();
    let root = &tmp.path().canonicalize().unwrap();
    let c = project_archive(root);
    assert_eq!(scan(&c).inserted, 2);
    assert_eq!(ingest(&c, root).facts_inserted, 2);
    let linked = json!([[RECORD, 2]]);
    assert_eq!(sources(&c), linked);
    let (here, away) = (root.join("docs/decisions"), root.join("away"));
    std::fs::rename(&here, &away).unwrap();
    assert_eq!(scan(&c).deleted, 1);
    assert_eq!(sources(&c), json!([]));
    std::fs::rename(&away, &here).unwrap();
    assert_eq!(scan(&c).inserted, 1);
    assert_eq!(sources(&c), linked);
    // An ingest without a change mends a store that lost the links before.
    c.conn.execute("DELETE FROM fact_documents", []).unwrap();
    assert!(ingest(&c, root).no_op);
    assert_eq!(sources(&c), linked);
    // The facts of a file that is not indexed stay without a document.
    std::fs::rename(&here, &away).unwrap();
    scan(&c);
    assert_eq!(sources(&c), json!([]));
}

#[cfg(unix)]
fn mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

#[cfg(unix)]
#[test]
fn a_folder_that_cannot_be_read_is_a_failure_and_keeps_its_documents() {
    let tmp = tempfile::tempdir().unwrap();
    let root = &tmp.path().canonicalize().unwrap();
    let c = project_archive(root);
    scan(&c);
    ingest(&c, root);
    let folder = root.join("docs/decisions");
    // Without the right to list, and without the right to look at what the list names.
    for bits in [0, 0o600] {
        mode(&folder, bits);
        let blocked = std::fs::read(root.join(RECORD)).is_err();
        let result = scan(&c);
        mode(&folder, 0o755);
        if !blocked {
            return; // The superuser reads everything.
        }
        assert_eq!((result.deleted, result.unchanged), (0, 1), "{bits:o}");
        let [(name, reason)] = &result.failed[..] else {
            panic!("{bits:o}: {:?}", result.failed);
        };
        assert_eq!(name, "docs/decisions");
        assert!(reason.contains("not listed"), "{reason}");
        assert_eq!(sources(&c), json!([[RECORD, 2]]));
    }
    // A folder that the globs of the archive leave out is nobody's failure.
    let left_out = ["docs/_archive", "private"];
    for name in left_out {
        std::fs::create_dir(root.join(name)).unwrap();
        mode(&root.join(name), 0);
    }
    let result = scan(&c);
    for name in left_out {
        mode(&root.join(name), 0o755);
    }
    assert_eq!((result.failed, result.unchanged), (vec![], 2));
}

/// A link and a file in another encoding never get into the index. They used to fail each sync
/// and to make it write every other document again.
#[cfg(unix)]
#[test]
fn a_file_that_cannot_be_indexed_is_named_and_costs_the_others_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let root = &tmp.path().canonicalize().unwrap();
    let c = project_archive(root);
    write(root, "docs/latin.md", b"caf\xe9");
    std::os::unix::fs::symlink("other/b.md", root.join("docs/link.md")).unwrap();
    let db = es::ExternalStore::new(&c, &clock).unwrap();
    let cfg = json!({"memory":{"external_archives":[{"slug":"sample","root":".",
        "mode":"indexed","glob_include":["docs/**/*.md"]}],"embedding":{"enabled":false}}});
    let run = || do_sync(&db, &cfg, root, root).unwrap();
    let (code, text) = run();
    assert_eq!(code, 0, "{text}");
    assert!(
        text.contains("  [skipped] docs/link.md: symbolic links are not indexed\n"),
        "{text}"
    );
    assert!(
        text.contains("  [skipped] docs/latin.md: not utf-8 ("),
        "{text}"
    );
    assert!(
        text.ends_with("sample: inserted=2 reindexed=0 unchanged=0 deleted=0 skipped=2\n"),
        "{text}"
    );
    let (code, text) = run();
    assert_eq!(code, 0, "{text}");
    assert!(
        text.ends_with("sample: inserted=0 reindexed=0 unchanged=2 deleted=0 skipped=2\n"),
        "{text}"
    );
    // A stored document that became such a file has no text any more.
    write(root, "docs/other/b.md", b"caf\xe9");
    let text = run().1;
    assert!(
        text.ends_with("sample: inserted=0 reindexed=0 unchanged=1 deleted=1 skipped=3\n"),
        "{text}"
    );
}

#[cfg(unix)]
#[test]
fn a_failed_document_does_not_make_the_next_sync_write_the_others() {
    let tmp = tempfile::tempdir().unwrap();
    let root = &tmp.path().canonicalize().unwrap();
    let c = project_archive(root);
    scan(&c);
    let file = root.join("docs/other/b.md");
    mode(&file, 0);
    if std::fs::read(&file).is_ok() {
        return; // The superuser reads everything.
    }
    for _ in 0..2 {
        let result = scan(&c);
        assert_eq!((result.failed.len(), result.reindexed), (1, 0));
        assert_eq!(result.unchanged, 1);
    }
    mode(&file, 0o644);
    let result = scan(&c);
    assert_eq!((result.failed.len(), result.reindexed), (0, 0));
}
