#![forbid(unsafe_code)]
use handoff_packet::mir_cli::changes::snapshot_project;
use handoff_packet::mir_core::memory::approval::{ScanApproval, approve_scan};
use handoff_packet::mir_core::{config::loader::load_config, memory::family::Family};
use serde_json::{Value, json};
use std::{fs, path::Path};

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/move/k2.json")).unwrap()
}

fn merge(mut base: Value, patch: &Value) -> Value {
    if let Some(fields) = patch.as_object() {
        base.as_object_mut().unwrap().extend(fields.clone());
    }
    base
}

fn archive(f: &Value, key: &Value) -> Value {
    merge(
        f["archive"].clone(),
        &f["archives"][key.as_str().unwrap()][1],
    )
}

fn approval(f: &Value, case: &Value, root: &Path) -> Value {
    let header = &f["headers"][case[4].as_str().unwrap()];
    let archives: Vec<_> = case[5]
        .as_array()
        .unwrap()
        .iter()
        .map(|key| {
            let mut a = archive(f, key);
            let path = a["root"].as_str().unwrap();
            a["root"] = json!(if path == "." {
                root.to_owned()
            } else {
                root.join(path)
            });
            json!({
                "classifier_id":format!("fixture-{}-v1",key.as_str().unwrap()),
                "deliver_documents":case[6],
                "archive":a
            })
        })
        .collect();
    let embedding =
        (!header[2].is_null()).then(|| merge(f["memory"]["embedding"].clone(), &header[2]));
    json!({"family":case[1],"vector_mode":header[1],"embedding":embedding,"archives":archives})
}

fn observe(root: &Path, family: &Family, text: Option<&str>, policy: &Value) -> String {
    let approval = serde_json::from_value(policy.clone()).unwrap();
    match approve_scan(root, family, text, &approval) {
        Ok(plan) => {
            assert_eq!(plan.family(), family);
            assert_eq!(json!(plan.vector_mode()), policy["vector_mode"]);
            let mut actual = json!(plan.archives());
            let mut expected = policy["archives"].clone();
            for rows in [&mut actual, &mut expected] {
                rows.as_array_mut()
                    .unwrap()
                    .sort_by_key(|a| a["archive"]["slug"].to_string());
            }
            assert_eq!(actual, expected);
            let embedding = &policy["embedding"];
            assert_eq!(
                plan.embedding(),
                (policy["archives"][0]["deliver_documents"] == true).then_some(embedding)
            );
            "ok".into()
        }
        Err(reason) => format!("{reason:?}"),
    }
}

fn replay(f: &Value, case: &Value) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::write(root.join("sentinel"), b"unchanged").unwrap();
    let slug = case[1].as_str().unwrap();
    let family = Family::decode(slug, format!("[repo]\nslug='{slug}'").as_bytes()).unwrap();
    let header = &f["headers"][case[2].as_str().unwrap()];
    let archives = case[3].as_array().unwrap();
    let input = header[0].as_str().map(|s| {
        let mut text = s.to_owned();
        for key in archives {
            text.push_str("\n[[memory.external_archives]]\n");
            text.push_str(f["archives"][key.as_str().unwrap()][0].as_str().unwrap());
        }
        fs::write(root.join("harness_a.toml"), &text).unwrap();
        text
    });
    let before = snapshot_project(&root).unwrap();
    match load_config(Some(&root), &root, &root) {
        Err(e) => assert_eq!(case[7], e.class, "{}", case[0]),
        Ok(old) => {
            assert_eq!(case[7], "ok", "{}", case[0]);
            let mut memory = f["memory"].clone();
            if !header[1].is_null() {
                memory["vector_mode"] = header[1].clone();
            }
            memory["embedding"] = merge(memory["embedding"].clone(), &header[2]);
            memory["external_archives"] = archives.iter().map(|key| archive(f, key)).collect();
            let expected = json!({"memory":memory});
            assert_eq!(old.to_dict(), expected, "{}", case[0]);
            assert_eq!(
                old.to_json().as_bytes(),
                expected.to_string().as_bytes(),
                "{}",
                case[0]
            );
        }
    }
    assert_eq!(snapshot_project(&root).unwrap(), before);
    let policy = approval(f, case, &root);
    let actual = observe(&root, &family, input.as_deref(), &policy);
    assert_eq!(snapshot_project(&root).unwrap(), before);
    assert_eq!(actual, case[8], "scan decision for {}", case[0]);
}

#[test]
fn scan_config_requires_exact_contract() {
    let f = fixture();
    let cases = f["cases"].as_array().unwrap();
    assert_eq!(cases[0][0], "extra");
    replay(&f, &cases[1]);
    replay(&f, &cases[0]);
}

#[test]
fn replay_scan_contract() {
    let f = fixture();
    for case in f["cases"].as_array().unwrap() {
        replay(&f, case);
    }
}

#[test]
fn policy_is_closed_and_independent() {
    let f = fixture();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let family = Family::decode("sample", b"[repo]\nslug='sample'").unwrap();
    let input = Some("[memory]\n[[memory.external_archives]]\nslug='docs'\nroot='docs'");
    let policy = approval(&f, &f["cases"][1], &root);
    assert_eq!(observe(&root, &family, input, &policy), "ok");
    for patch in f["policy_changes"].as_array().unwrap() {
        let mut changed = policy.clone();
        *changed.pointer_mut(patch[0].as_str().unwrap()).unwrap() = patch[1].clone();
        assert_eq!(
            observe(&root, &family, input, &changed),
            patch[2],
            "{patch}"
        );
    }
    for key in ["", "/archives/0", "/archives/0/archive"] {
        let mut changed = policy.clone();
        changed.pointer_mut(key).unwrap()["unknown"] = json!(true);
        assert!(serde_json::from_value::<ScanApproval>(changed).is_err());
    }
    for key in ["classifier_id", "deliver_documents", "archive"] {
        let mut changed = policy.clone();
        changed["archives"][0].as_object_mut().unwrap().remove(key);
        assert!(serde_json::from_value::<ScanApproval>(changed).is_err());
    }
    assert_eq!(fs::read_dir(root).unwrap().count(), 0);
}
