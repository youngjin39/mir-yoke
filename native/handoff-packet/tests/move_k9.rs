#![forbid(unsafe_code)]
use handoff_packet::{
    mir_cli::changes::{changed_paths, snapshot_project},
    mir_core::memory::{
        external_store::{DEFAULT_EMBED_DIM, ExternalStore, Registration},
        store,
    },
};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::{fs, path::Path, process::Command};

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/move/k9.json")).unwrap()
}

fn sync(root: &Path, f: &Value, fleet: bool, expected: &Value, unchanged: bool) {
    let before = snapshot_project(root).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_mir"));
    cmd.env_clear()
        .env("TMPDIR", root.parent().unwrap())
        .current_dir(root);
    for key in if fleet {
        &["argv", "fleet"][..]
    } else {
        &["argv"][..]
    } {
        cmd.args(
            f[key]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap()),
        );
    }
    let out = cmd.output().unwrap();
    let actual = json!([
        out.status.code(),
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap()
    ]);
    let changes = changed_paths(&before, &snapshot_project(root).unwrap());
    eprintln!("fleet={fleet} {actual} changed={changes:?}");
    assert_eq!(actual, *expected);
    if unchanged {
        assert!(
            changes.is_empty(),
            "unexpected database or sidecar changes: {changes:?}"
        );
    }
}

fn project() -> tempfile::TempDir {
    let tmp = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    fs::create_dir_all(tmp.path().join("project/.mir")).unwrap();
    tmp
}

fn connect(root: &Path) -> store::Connection {
    store::connect(
        &root.join(".mir/memory.db"),
        store::ConnectOptions {
            timeout: None,
            vec_loading: store::VecLoading::Bundled,
        },
    )
    .unwrap()
}

fn seed(root: &Path, f: &Value, shape: &str, enabled: bool) -> Value {
    let c = connect(root);
    store::apply_migrations(&c.conn).unwrap();
    let es = ExternalStore::new(&c, &|| "fixed".into()).unwrap();
    let mut config = "[memory]\n".to_owned();
    let mut review = f["review"].clone();
    review["root"] = json!(root);
    review["database"] = json!(root.join(".mir/memory.db"));
    if enabled {
        config.push_str(f["embedding_config"].as_str().unwrap());
        review["approval"]["vector_mode"] = json!("required");
        review["approval"]["embedding"] = f["embedding"].clone();
    }
    let mut archives = vec![];
    for row in f[shape].as_array().unwrap() {
        let slug = row[0].as_str().unwrap();
        let rel = row[1].as_str().unwrap();
        let dir = root.join(rel);
        fs::create_dir_all(&dir).unwrap();
        let dir = dir.canonicalize().unwrap();
        config.push_str(&format!(
            "[[memory.external_archives]]\nslug='{slug}'\nroot='{rel}'\n"
        ));
        let mut a = f["archive"].clone();
        a["archive"]["slug"] = json!(slug);
        a["archive"]["root"] = json!(dir);
        a["deliver_documents"] = json!(enabled);
        archives.push(a);
        let id = es
            .register(&Registration {
                slug: slug.into(),
                root_path: dir.to_str().unwrap().into(),
                mode: "indexed".into(),
                owner: row[3].as_str().unwrap().into(),
                glob_include: vec!["**/*.md".into()],
                glob_exclude: vec![],
                historical_glob: vec![],
                chunk_size: 800,
                chunk_overlap: 100,
            })
            .unwrap();
        let sources = row[4].as_array().unwrap();
        for i in 0..sources.len() {
            fs::write(dir.join(format!("{i}.md")), f["file"].as_str().unwrap()).unwrap();
        }
        let mut encode = |texts: &[String]| {
            let mut v = vec![0.; DEFAULT_EMBED_DIM];
            v[id as usize] = 1.;
            Ok(vec![v; texts.len()])
        };
        let scan = es
            .scan_with_vectors(id, Some(&mut encode), Some("synthetic"), None)
            .unwrap();
        assert!(scan.failed.is_empty());
        assert_eq!(es.vector_coverage(id).unwrap().0 as usize, sources.len());
        c.conn
            .execute(
                "UPDATE external_archives SET root_path=? WHERE id=?",
                params![row[2].as_str(), id],
            )
            .unwrap();
        for (i, source) in sources.iter().enumerate() {
            assert_eq!(c.conn.execute("UPDATE external_documents SET source_slug=?,status='expired' WHERE archive_id=? AND relative_path=?",
                params![source.as_str(),id,format!("{i}.md")]).unwrap(), 1);
        }
    }
    review["approval"]["archives"] = json!(archives);
    fs::write(root.join("harness_a.toml"), config).unwrap();
    fs::write(
        root.join(".mir/repo-profile.toml"),
        f["profile"].as_str().unwrap(),
    )
    .unwrap();
    fs::write(root.join("review.json"), review.to_string()).unwrap();
    review
}

fn rows(c: &Connection, sql: &str) -> Vec<Vec<rusqlite::types::Value>> {
    let mut stmt = c.prepare(sql).unwrap();
    let width = stmt.column_count();
    stmt.query_map([], |r| (0..width).map(|i| r.get(i)).collect())
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

fn convert(shape: &str, enabled: bool) {
    let f = fixture();
    let tmp = project();
    let root = tmp.path().join("project");
    let review = seed(&root, &f, shape, enabled);
    let content = || {
        let c = connect(&root);
        rows(
            &c.conn,
            "SELECT d.id,d.archive_id,d.relative_path,d.file_hash,d.byte_len,d.vec_indexed_at,
            d.status,d.title,d.doc_category,d.layer,d.frontmatter_json,k.*,v.rowid,v.embedding
            FROM external_documents d JOIN external_chunks k ON k.document_id=d.id
            JOIN external_chunks_vec v ON v.rowid=k.id ORDER BY k.id",
        )
    };
    let before = content();
    let mut identities = vec![];
    for (row, a) in f[shape]
        .as_array()
        .unwrap()
        .iter()
        .zip(review["approval"]["archives"].as_array().unwrap())
    {
        for _ in row[4].as_array().unwrap() {
            identities.push(json!([
                row[0],
                a["archive"]["root"],
                f["effects"]["convert"][0],
                f["effects"]["convert"][1]
            ]));
        }
    }
    assert_eq!(before.len(), identities.len());
    let expected = &f[if shape == "mixed" {
        "mixed_output"
    } else {
        "single_output"
    }];
    for (fleet, unchanged) in [(true, false), (true, true), (false, true)] {
        sync(&root, &f, fleet, expected, unchanged);
        assert_eq!(content(), before);
        let actual: String = connect(&root).conn.query_row(
            "SELECT json_group_array(json_array(a.slug,a.root_path,a.owner,d.source_slug) ORDER BY a.id,d.id)
             FROM external_archives a LEFT JOIN external_documents d ON d.archive_id=a.id", [], |r| r.get(0)).unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&actual).unwrap(),
            json!(identities)
        );
    }
}

#[test]
fn relative_and_project_roots_converge_once() {
    convert("single", false);
    convert("dot", false);
}

#[test]
fn mixed_keeps_vectors_without_embedding() {
    convert("mixed", false);
}

#[test]
fn mixed_keeps_vectors_with_required_embedding() {
    convert("mixed", true);
}

#[test]
fn admission_refusals_preserve_every_file() {
    let f = fixture();
    for case in f["refusals"].as_array().unwrap() {
        let tmp = project();
        let root = tmp.path().join("project");
        let mut review = seed(&root, &f, "mixed", false);
        let db = root.join(".mir/memory.db");
        let outside = tmp.path().join("outside");
        fs::create_dir(&outside).unwrap();
        let config = root.join("harness_a.toml");
        let id = case[0].as_str().unwrap();
        eprintln!("{id}");
        match id {
            "outside" => {
                let text = fs::read_to_string(&config)
                    .unwrap()
                    .replace("'docs'", &format!("'{}'", outside.display()));
                fs::write(config, text).unwrap();
                review["approval"]["archives"][0]["archive"]["root"] = json!(outside);
                Connection::open(&db)
                    .unwrap()
                    .execute(
                        "UPDATE external_archives SET root_path=? WHERE id=1",
                        [outside.to_str()],
                    )
                    .unwrap();
            }
            #[cfg(unix)]
            "symlink" => {
                std::os::unix::fs::symlink(&outside, root.join("link")).unwrap();
                Connection::open(&db)
                    .unwrap()
                    .execute(
                        "UPDATE external_archives SET root_path='link' WHERE id=1",
                        [],
                    )
                    .unwrap();
            }
            #[cfg(not(unix))]
            "symlink" => continue,
            "no-config" => fs::remove_file(config).unwrap(),
            "missing-list" => fs::write(config, "[memory]\n").unwrap(),
            "classifier" => review["approval"]["archives"][1]["classifier_id"] = json!("unknown"),
            "envelope" => {
                review["previous_slug"] = review["slug"].clone();
                fs::write(db, "invalid").unwrap();
            }
            _ => Connection::open(db)
                .unwrap()
                .execute_batch(case[1].as_str().unwrap())
                .unwrap(),
        }
        fs::write(root.join("review.json"), review.to_string()).unwrap();
        sync(&root, &f, true, &case[2], true);
    }
}

#[test]
fn daily_without_configuration_counts_without_writing() {
    let f = fixture();
    for (shape, expected) in [("empty", "empty"), ("mixed", "unconfigured")] {
        let tmp = project();
        let root = tmp.path().join("project");
        let db = root.join(".mir/memory.db");
        if shape == "mixed" {
            seed(&root, &f, shape, false);
            fs::remove_file(root.join("harness_a.toml")).unwrap();
        } else {
            store::apply_migrations(&Connection::open(&db).unwrap()).unwrap();
        }
        for pass in 0..2 {
            sync(
                &root,
                &f,
                false,
                &f[expected],
                shape == "mixed" || pass == 1,
            );
        }
    }
}

#[test]
fn invalid_database_and_review_are_checked_in_order() {
    let f = fixture();
    let tmp = project();
    let root = tmp.path().join("project");
    sync(&root, &f, false, &f["missing_db"], true);
    fs::write(root.join(".mir/memory.db"), "invalid").unwrap();
    sync(&root, &f, false, &f["invalid_db"], true);
    fs::write(root.join("review.json"), "{}").unwrap();
    sync(&root, &f, true, &f["refusals"][8][2], true);
}

fn sync_at(root: &Path, db: &Path, reviewed: bool) -> Value {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_mir"));
    cmd.env_clear()
        .env("TMPDIR", root.parent().unwrap())
        .current_dir(root)
        .args(["context", "sync", "--project-root"])
        .arg(root)
        .arg("--db")
        .arg(db);
    if reviewed {
        cmd.arg("--scan-approval").arg(root.join("review.json"));
    }
    let out = cmd.output().unwrap();
    json!([
        out.status.code(),
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap()
    ])
}

#[test]
fn reviewed_database_uses_filesystem_case_and_refuses_another_file() {
    let f = fixture();
    let tmp = project();
    let root = tmp.path().join("project");
    seed(&root, &f, "single", false);
    let upper = root.join(".mir/MEMORY.DB");
    let db = root.join(".mir/memory.db");
    let other = root.join(".mir/other.db");
    fs::copy(&db, &other).unwrap();
    assert_eq!(
        sync_at(&root, &other, true),
        json!([
            2,
            "archive sync refused: archive plan mismatch\ncheck=database archive=-\n",
            ""
        ])
    );
    if upper.is_file() {
        assert_eq!(upper.canonicalize().unwrap(), db.canonicalize().unwrap());
        assert_eq!(sync_at(&root, &upper, true), f["single_output"]);
    }
}

#[cfg(unix)]
fn paired_sync(reviewed: bool) {
    let f = fixture();
    let tmp = project();
    let root = tmp.path().join("project");
    let alias = tmp.path().join("alias");
    std::os::unix::fs::symlink(tmp.path(), &alias).unwrap();
    seed(&root, &f, "single", false);
    let db = root.join(".mir/memory.db");
    let original = fs::read(&db).unwrap();
    let run = |project: &Path| {
        fs::write(&db, &original).unwrap();
        let c = connect(&root);
        c.conn
            .execute(
                "UPDATE external_archives SET root_path=?,owner='family:your-harness'",
                [project.join("docs").to_str()],
            )
            .unwrap();
        c.conn
            .execute(
                "UPDATE external_documents SET source_slug='your-harness'",
                [],
            )
            .unwrap();
        drop(c);
        let out = sync_at(project, &project.join(".mir/memory.db"), reviewed);
        let c = connect(&root);
        (
            out,
            rows(
                &c.conn,
                "SELECT a.*,d.* FROM external_archives a JOIN external_documents d ON a.id=d.archive_id",
            ),
        )
    };
    let plain = run(&root);
    assert_eq!(plain.0, f["single_output"]);
    assert_eq!(run(&alias.join("project")), plain);
    if reviewed {
        std::os::unix::fs::symlink(".mir/..", root.join("back")).unwrap();
        connect(&root)
            .conn
            .execute(
                "UPDATE external_archives SET root_path=?",
                [root.join("back/docs").to_str()],
            )
            .unwrap();
        assert_eq!(sync_at(&root, &db, true), f["refusals"][2][2]);
    }
}

#[cfg(unix)]
#[test]
fn alias_above_project_matches_daily_sync() {
    paired_sync(false);
}

#[cfg(unix)]
#[test]
fn alias_above_project_matches_reviewed_sync() {
    paired_sync(true);
}
