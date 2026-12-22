#![forbid(unsafe_code)]
use handoff_packet::mir_core::memory::{
    approval::{ArchiveApproval, Refusal, approve_scan},
    classifier::Classifier,
    family::Family,
};
use serde_json::{Value, json};
use std::{fs, path::Path};

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/move/k7.json")).unwrap()
}

fn project(name: &str, run: impl FnOnce(&Path)) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join(name);
    fs::create_dir(&root).unwrap();
    fs::write(root.join("sentinel"), b"unchanged").unwrap();
    run(&root);
    assert_eq!(fs::read(root.join("sentinel")).unwrap(), b"unchanged");
    assert_eq!(fs::read_dir(root).unwrap().count(), 1);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

fn approval(root: &Path, id: &str, sub: &str, patterns: &Value) -> ArchiveApproval {
    let resolved = if sub == "." {
        root.to_owned()
    } else {
        root.join(sub)
    };
    serde_json::from_value(json!({
        "classifier_id": id, "deliver_documents": false,
        "archive": {
            "slug":"notes","root":resolved,"mode":"indexed","glob_include":["**/*.md"],
            "glob_exclude":[],"historical_glob":patterns,"chunk_size":800,"chunk_overlap":100
        }
    }))
    .unwrap()
}

fn observe(root: &Path, a: &ArchiveApproval, rel: &str, text: &str) -> Value {
    let classifier = Classifier::new(root, a).unwrap();
    let result = classifier.classify(rel, text).unwrap();
    json!([
        result.category,
        result.layer,
        result.status,
        result.title,
        result.frontmatter_json
    ])
}

fn replay(f: &Value, row: &Value) {
    let name = row[0].as_str().unwrap();
    let id = f["ids"][row[1].as_str().unwrap()].as_str().unwrap();
    let sub = row[2].as_str().unwrap();
    let rel = row[3].as_str().unwrap();
    let text = f["bodies"][row[4].as_str().unwrap()].as_str().unwrap();
    let expected = &f["results"][row[6].as_str().unwrap()];
    project(
        if name == "dot-named-docs" {
            "docs"
        } else {
            "project"
        },
        |root| {
            let family = Family::decode("project", b"[repo]\nslug='project'").unwrap();
            let review = json!({"family":"project","archives":[approval(root,id,sub,&row[5])]});
            let review = serde_json::from_value(review).unwrap();
            let config = format!(
                "[memory]\n[[memory.external_archives]]\nslug='notes'\nroot='{sub}'\nhistorical_glob={}",
                row[5]
            );
            let plan = approve_scan(root, &family, Some(&config), &review).unwrap();
            let actual = observe(root, plan.archives()[0], rel, text);
            assert_eq!(&actual, expected, "{name}: {id} {rel}");
            assert_eq!(
                serde_json::to_vec(&actual).unwrap(),
                serde_json::to_vec(expected).unwrap(),
                "{name}"
            );
        },
    );
}

#[test]
fn two_v5_families_disagree_on_same_path() {
    let f = fixture();
    let pair = f["pair"].as_array().unwrap();
    assert_eq!(pair.len(), 2);
    assert_eq!(
        &pair[0].as_array().unwrap()[2..6],
        &pair[1].as_array().unwrap()[2..6]
    );
    assert_ne!(pair[0][6], pair[1][6]);
    for row in pair {
        replay(&f, row);
    }
}

#[test]
fn reviewed_rules() {
    let f = fixture();
    let rows = f["cases"].as_array().unwrap();
    assert_eq!(rows.len(), 43);
    for row in rows {
        replay(&f, row);
    }
}

#[test]
fn freshness_requires_both_markers() {
    let f = fixture();
    let rows = f["freshness"].as_array().unwrap();
    assert_eq!(rows.len(), 8);
    for row in rows {
        project("project", |root| {
            let a = approval(root, f["ids"]["S"].as_str().unwrap(), ".", &json!([]));
            let classifier = Classifier::new(root, &a).unwrap();
            let actual = classifier.is_current(row[0].as_str(), row[1].as_str());
            assert_eq!(actual, row[2], "{row}");
        });
    }
}

#[test]
fn unknown_classifier_never_falls_back() {
    let f = fixture();
    let ids = f["refuse"].as_array().unwrap();
    assert_eq!(ids.len(), 6);
    for id in ids {
        project("project", |root| {
            let a = approval(root, id.as_str().unwrap(), ".", &json!([]));
            assert_eq!(
                Classifier::new(root, &a).map(|_| ()),
                Err(Refusal::Classifier),
                "{id}"
            );
        });
    }
}

#[test]
fn no_two_reviewed_ids_share_freshness() {
    let f = fixture();
    let ids: std::collections::BTreeSet<_> = f["ids"]
        .as_object()
        .unwrap()
        .values()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert_eq!(ids.len(), 5);
    for &selected in &ids {
        project("project", |root| {
            let a = approval(root, selected, ".", &json!([]));
            let classifier = Classifier::new(root, &a).unwrap();
            for &stored in &ids {
                assert_eq!(
                    classifier.is_current(Some("5"), Some(stored)),
                    selected == stored,
                    "selected {selected}, stored {stored}"
                );
            }
        });
    }
}
