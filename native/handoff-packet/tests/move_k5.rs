#![forbid(unsafe_code)]
use handoff_packet::{
    mir_cli::changes::snapshot_project,
    mir_core::memory::{external_store::ExternalStore, store},
};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::{fs, path::Path, process::Command};

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/move/k5.json")).unwrap()
}

// K9 outcome 3 keeps the first line and adds the failed admission check.
fn refusal(f: &Value, id: &str) -> Value {
    let mut expected = f["outputs"]["refuse"].clone();
    let check = f["k9_checks"][id].as_str().unwrap();
    expected[1] = format!("{}check={check}\n", expected[1].as_str().unwrap()).into();
    expected
}

fn project(
    f: &Value,
    profile: Option<&str>,
    (slug, family): (&str, &str),
    seed: &Value,
) -> tempfile::TempDir {
    let tmp = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let root = tmp.path();
    let path = root.join("docs");
    let db = root.join(".mir/memory.db");
    fs::create_dir(&path).unwrap();
    fs::create_dir(root.join(".mir")).unwrap();
    if let Some(text) = profile {
        fs::write(root.join(".mir/repo-profile.toml"), text).unwrap();
    }
    fs::write(root.join("harness_a.toml"), f["config"].as_str().unwrap()).unwrap();
    let mut archive = f["archive"].clone();
    archive["root"] = json!(path);
    let review = json!({"root":root, "database":db, "slug":slug, "approval":{"family":family,
        "archives":[{"archive":archive,"classifier_id":"yoke-v1","deliver_documents":false}]}});
    fs::write(root.join("review.json"), review.to_string()).unwrap();
    let c = Connection::open(db).unwrap();
    let mut entries = store::migrations();
    if seed.is_array() && seed[0].is_null() {
        // Only this synthetic variant relaxes migration 015's NOT NULL constraint.
        let ddl = &mut entries
            .iter_mut()
            .find(|e| e.version == "015")
            .unwrap()
            .body;
        *ddl = ddl.replace("owner             TEXT NOT NULL", "owner             TEXT");
    }
    store::apply_entries(&c, &entries).unwrap();
    c.execute_batch("UPDATE schema_migrations SET applied_at='fixed'")
        .unwrap();
    let write = |name| fs::write(path.join(name), f["file"][0].as_str().unwrap()).unwrap();
    write("x.md");
    if seed.is_array() {
        write("y.md");
        c.execute(
            f["seed"].as_str().unwrap(),
            params![path.to_str(), seed[0].as_str()],
        )
        .unwrap();
        for (i, file) in ["x.md", "y.md"].iter().enumerate() {
            c.execute(
                f["document"].as_str().unwrap(),
                params![file, f["file"][1].as_str(), seed[i + 1].as_str()],
            )
            .unwrap();
        }
        c.execute_batch(
            "INSERT INTO external_store_meta VALUES('schema_metadata_version:archive:1','5')",
        )
        .unwrap();
    }
    c.execute_batch(f["audit"].as_str().unwrap()).unwrap();
    tmp
}

fn read(root: &Path, sql: &str) -> Value {
    let c = store::connect_read_only(&root.join(".mir/memory.db"))
        .unwrap()
        .conn;
    let s: String = c.query_row(sql, [], |r| r.get(0)).unwrap();
    serde_json::from_str(&s).unwrap()
}

fn sync(root: &Path, fleet: bool) -> Value {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_mir"));
    cmd.env_clear()
        .env("TMPDIR", std::env::temp_dir())
        .current_dir(root)
        .args(["context", "sync"]);
    if fleet {
        cmd.args(["--scan-approval", "review.json"]);
    }
    let before = snapshot_project(root).unwrap();
    let out = cmd.output().unwrap();
    let tuple = json!([
        out.status.code(),
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap()
    ]);
    if !out.status.success() {
        assert_eq!(
            snapshot_project(root).unwrap(),
            before,
            "refusal effects {tuple}"
        );
    }
    eprintln!("fleet={fleet} {tuple}");
    tuple
}

fn pair(root: &Path) -> Value {
    read(root, "SELECT json_array(a.owner,x.source_slug,y.source_slug)
        FROM external_archives a JOIN external_documents x ON x.archive_id=a.id
        JOIN external_documents y ON y.archive_id=a.id
        WHERE a.slug='fresh' AND x.relative_path='x.md' AND y.relative_path='y.md'
        AND x.status='expired' AND y.status='expired' AND (SELECT count(*) FROM external_documents)=2")
}

fn observe(root: &Path, fleet: bool) -> Value {
    let out = sync(root, fleet);
    let updates = read(
        root,
        "SELECT json_group_array(field ORDER BY field) FROM writes",
    );
    json!([out, pair(root), updates])
}

const CEDAR: (&str, &str) = ("cedar", "cedar");

#[test]
fn second_run_keeps_converged_rows() {
    let f = fixture();
    let mut failures = vec![];
    for case in f["cases"].as_array().unwrap() {
        let profile = f["profiles"][case[1].as_str().unwrap()].as_str();
        for fleet in [false, true] {
            let tmp = project(&f, profile, CEDAR, &case[2]);
            let root = tmp.path();
            assert_eq!(pair(root), case[2]);
            let key = case[if fleet { 4 } else { 3 }].as_str().unwrap();
            let (rows, writes) = if key == "refuse" {
                (&case[2], json!([]))
            } else {
                (&f["targets"][case[5].as_str().unwrap()], case[6].clone())
            };
            for pass in 1..=if key == "refuse" { 1 } else { 2 } {
                // A review classifies the seeds once. Nothing changes after pass 1.
                let out = if key == "refuse" {
                    refusal(&f, case[0].as_str().unwrap())
                } else {
                    f["outputs"][if pass == 1 { key } else { "pair" }].clone()
                };
                let expected = json!([out, rows, writes]);
                let actual = observe(root, fleet);
                eprintln!("{} fleet={fleet} pass={pass} {actual}", case[0]);
                if actual != expected {
                    failures.push(json!([case[0], fleet, pass, actual, expected]));
                }
            }
        }
    }
    assert!(
        failures.is_empty(),
        "unexpected tuples, identities or writes: {}",
        json!(failures)
    );
}

fn renamed_project(f: &Value, seed: &Value, fields: &Value) -> tempfile::TempDir {
    let slug = f["renamed"]["slug"].as_str().unwrap();
    let profile = format!("[repo]\nslug='{slug}'");
    let tmp = project(f, Some(&profile), (slug, slug), seed);
    let file = tmp.path().join("review.json");
    let mut review: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    if let Some(extra) = fields.as_array() {
        review = json!([
            review["root"],
            review["database"],
            review["slug"],
            review["approval"]
        ]);
        review.as_array_mut().unwrap().extend_from_slice(extra);
    } else {
        review
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
    }
    fs::write(file, review.to_string()).unwrap();
    assert_eq!(pair(tmp.path()), *seed);
    tmp
}

#[test]
fn renamed_requires_explicit_fleet_review() {
    let f = fixture();
    let r = &f["renamed"];
    let mut failures = vec![];
    for shape in r["shapes"].as_array().unwrap() {
        let seed = &r["seeds"][shape.as_str().unwrap()];
        for route in r["routes"].as_array().unwrap() {
            let fields = if route[1] == true {
                &r["review"]
            } else {
                &json!({})
            };
            let tmp = renamed_project(&f, seed, fields);
            for (i, step) in route[2].as_array().unwrap().iter().enumerate() {
                let key = step[1].as_str().unwrap();
                let out = &f["outputs"][key];
                let expected = if key == "refuse" {
                    json!([refusal(&f, shape.as_str().unwrap()), seed, []])
                } else {
                    let after = &r["success"];
                    json!([out, r["seeds"][after[0].as_str().unwrap()], after[1]])
                };
                let actual = observe(tmp.path(), step[0] == "fleet");
                let id = format!("{shape}/{} pass {}", route[0], i + 1);
                eprintln!("{id} {actual}");
                if actual != expected {
                    failures.push(json!([id, actual, expected]));
                }
            }
        }
    }
    assert!(
        failures.is_empty(),
        "case, actual, expected: {}",
        json!(failures)
    );
}

#[test]
fn invalid_or_insufficient_review_preserves_rows() {
    let f = fixture();
    let r = &f["renamed"];
    for case in r["refusals"].as_array().unwrap() {
        let seed = &r["seeds"][case[1].as_str().unwrap()];
        let tmp = renamed_project(&f, seed, &case[2]);
        let actual = observe(tmp.path(), true);
        eprintln!("{} {actual}", case[0]);
        let out = refusal(&f, case[0].as_str().unwrap());
        assert_eq!(actual, json!([out, seed, []]), "{}", case[0]);
    }
}

#[test]
fn copied_database_is_refused() {
    let f = fixture();
    for fleet in [false, true] {
        let profile = f["profiles"]["declared"].as_str();
        let tmp = project(&f, profile, CEDAR, &f["copied"]);
        assert_eq!(sync(tmp.path(), fleet), refusal(&f, "copied-owner"));
    }
}

#[test]
fn mismatched_family_is_refused() {
    let f = fixture();
    let profile = f["profiles"]["declared"].as_str();
    for names in f["mismatched-family"].as_array().unwrap() {
        let review = (names[0].as_str().unwrap(), names[1].as_str().unwrap());
        let tmp = project(&f, profile, review, &Value::Null);
        assert_eq!(sync(tmp.path(), true), refusal(&f, "profile"), "{names}");
    }
}

#[test]
fn malformed_declaration_is_not_absence() {
    let f = fixture();
    for id in f["unresolved"].as_array().unwrap() {
        let profile = f["profiles"][id.as_str().unwrap()].as_str();
        let tmp = project(&f, profile, CEDAR, &Value::Null);
        assert_eq!(sync(tmp.path(), false), f["outputs"]["invalid"], "{id}");
        assert_eq!(sync(tmp.path(), true), refusal(&f, "profile"), "{id}");
    }
}

#[test]
fn unsafe_profile_is_not_absence() {
    let f = fixture();
    for id in f["unsafe"].as_array().unwrap() {
        let tmp = project(&f, f["profiles"]["declared"].as_str(), CEDAR, &Value::Null);
        let root = tmp.path();
        let parent = root.join(".mir");
        let path = parent.join("repo-profile.toml");
        let old = root.join("original");
        match id.as_str().unwrap() {
            #[cfg(unix)]
            "linked-file" | "linked-parent" => {
                let link = if id == "linked-file" { path } else { parent };
                fs::rename(&link, &old).unwrap();
                std::os::unix::fs::symlink(old, link).unwrap();
            }
            #[cfg(not(unix))]
            "linked-file" | "linked-parent" => continue,
            "directory" => {
                fs::rename(&path, old).unwrap();
                fs::create_dir(path).unwrap();
            }
            "hardlink" => fs::hard_link(path, old).unwrap(),
            "invalid-utf8" => fs::write(path, [0xff]).unwrap(),
            _ => panic!("unknown slot {id}"),
        }
        assert_eq!(sync(root, false), f["outputs"]["invalid"], "{id}");
        // A linked .mir changes the canonical database before Profile admission.
        let check = if id == "linked-parent" {
            "linked-parent"
        } else {
            "profile"
        };
        assert_eq!(sync(root, true), refusal(&f, check), "{id}");
    }
}

#[test]
fn unlisted_archive_keeps_both_sources() {
    let f = fixture();
    let tmp = renamed_project(&f, &f["unlisted"], &f["renamed"]["review"]);
    let root = tmp.path();
    let other = root.join("other");
    fs::create_dir(&other).unwrap();
    let c = Connection::open(root.join(".mir/memory.db")).unwrap();
    c.execute(
        "UPDATE external_archives SET slug='last',root_path=?",
        [other.to_str()],
    )
    .unwrap();
    drop(c);
    assert_eq!(sync(root, true), refusal(&f, "unlisted"));
    assert_eq!(sync(root, false), f["outputs"]["added-pair"]);
    let stored = read(
        root,
        "SELECT json_array(a.owner,x.source_slug,y.source_slug)
        FROM external_archives a JOIN external_documents x ON x.archive_id=a.id
        JOIN external_documents y ON y.archive_id=a.id
        WHERE a.slug='last' AND x.relative_path='x.md' AND y.relative_path='y.md'",
    );
    assert_eq!(stored, f["unlisted"]);
    assert_eq!(
        read(root, "SELECT json_group_array(field) FROM writes"),
        json!([])
    );
}

#[test]
fn unscoped_refresh_stamps_pre_017_document() {
    let f = fixture();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let docs = root.join("docs");
    fs::create_dir(&docs).unwrap();
    fs::create_dir(root.join(".mir")).unwrap();
    fs::write(docs.join("x.md"), f["file"][0].as_str().unwrap()).unwrap();
    let db = root.join(".mir/memory.db");
    let c = Connection::open(&db).unwrap();
    let entries = store::migrations();
    let old = entries.iter().position(|m| m.version == "017").unwrap();
    store::apply_entries(&c, &entries[..old]).unwrap();
    c.execute(
        f["seed"].as_str().unwrap(),
        params![docs.to_str(), f["targets"]["fallback"][0].as_str()],
    )
    .unwrap();
    c.execute(
        f["refresh"]["seed"].as_str().unwrap(),
        [f["file"][1].as_str()],
    )
    .unwrap();
    store::apply_entries(&c, &entries).unwrap();
    drop(c);
    let state = || {
        read(
            root,
            "SELECT json_array(source_slug,
        (SELECT value FROM external_store_meta WHERE key='schema_metadata_version:archive:1'),
        (SELECT value FROM external_store_meta WHERE key='schema_metadata_version'))
        FROM external_documents WHERE archive_id=1 AND relative_path='x.md'",
        )
    };
    assert_eq!(state(), f["refresh"]["before"]);
    let c = store::connect(&db, None).unwrap();
    let es = ExternalStore::new(&c, &|| "fixed".into()).unwrap();
    let result = es.scan(1, None).unwrap();
    assert_eq!(result.reindexed, 1);
    assert!(result.failed.is_empty());
    drop(c);
    assert_eq!(state(), f["refresh"]["after"]);
}

fn indexed(root: &Path) -> Value {
    read(
        root,
        "SELECT json_array(a.slug,a.owner,d.relative_path,d.source_slug,d.file_hash,d.byte_len,
        (SELECT count(*) FROM external_chunks), (SELECT count(*) FROM external_documents),
        (SELECT count(*) FROM writes))
        FROM external_archives a JOIN external_documents d ON a.id=d.archive_id",
    )
}

fn sequence(f: &Value, slug: &str, owner: &str, first: bool) {
    let profile = format!("[repo]\nslug='{slug}'");
    let tmp = project(f, Some(&profile), (slug, slug), &Value::Null);
    let root = tmp.path();
    for (i, step) in f["order"].as_array().unwrap().iter().enumerate() {
        let content = &f[step[1].as_str().unwrap()];
        let text = content[0].as_str().unwrap();
        if let Some(force) = step[2].as_str() {
            let c = Connection::open(root.join(".mir/memory.db")).unwrap();
            c.execute_batch(f[force].as_str().unwrap()).unwrap();
        } else if i == 2 {
            fs::write(root.join("docs/x.md"), text).unwrap();
        }
        let out = sync(root, if i == 0 || i == 5 { first } else { !first });
        let row = indexed(root);
        eprintln!("{slug} pass={i} {row}");
        assert_eq!(out, f["outputs"][step[0].as_str().unwrap()]);
        let expected = json!([
            "fresh",
            owner,
            "x.md",
            slug,
            content[1],
            text.len(),
            1,
            1,
            0
        ]);
        assert_eq!(row, expected);
    }
}

#[test]
fn family_round_trip_has_no_placeholder() {
    let f = fixture();
    for case in f["legacy"].as_array().unwrap() {
        let (slug, owner) = (case[0].as_str().unwrap(), case[1].as_str().unwrap());
        for first in [true, false] {
            sequence(&f, slug, owner, first);
        }
    }
}

#[test]
fn daily_sync_after_fleet_keeps_approved_family() {
    let f = fixture();
    let tmp = project(&f, f["profiles"]["declared"].as_str(), CEDAR, &Value::Null);
    let root = tmp.path();
    assert_eq!(sync(root, true), f["outputs"]["added"]);
    let row = indexed(root);
    eprintln!("fleet {row}");
    let daily = sync(root, false);
    eprintln!("daily {}", indexed(root));
    assert_eq!(daily, f["outputs"]["same"]);
    let expected = json!([
        "fresh",
        "family:cedar",
        "x.md",
        "cedar",
        f["file"][1],
        10,
        1,
        1,
        0
    ]);
    assert_eq!(row, expected);
    assert_eq!(indexed(root), row);
    sequence(&f, "cedar", "family:cedar", true);
    sequence(&f, "cedar", "family:cedar", false);
}
