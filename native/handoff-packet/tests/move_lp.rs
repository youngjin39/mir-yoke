#![cfg(unix)]
#![forbid(unsafe_code)]

use handoff_packet::mir_cli::r#loop::PLAN_PATH;
use serde_json::{Value, json};
use std::{fs, os::unix::fs::MetadataExt as _, path::Path, process::Command};

/// The plan's identity and text. A write gives it a new inode.
fn state(plan: &Path) -> (u64, String) {
    let text = String::from_utf8(fs::read(plan).unwrap()).unwrap();
    (plan.metadata().unwrap().ino(), text)
}

/// Exit code, standard output and standard error of `mir loop` in `root`.
fn mir_loop(root: &Path, argv: &Value) -> Value {
    let argv = argv.as_array().unwrap().iter();
    let out = Command::new(env!("CARGO_BIN_EXE_mir"))
        .env_clear()
        .env("HOME", root)
        .current_dir(root)
        .arg("loop")
        .args(argv.map(|a| a.as_str().unwrap()))
        .output()
        .unwrap();
    let text = |bytes| String::from_utf8(bytes).unwrap();
    json!([out.status.code(), text(out.stdout), text(out.stderr)])
}

/// Runs every case of one group and reports all differences together.
fn check(group: &str, count: usize) {
    let fixture: Value = serde_json::from_str(include_str!("fixtures/move/lp.json")).unwrap();
    let cases = fixture["cases"].as_array().unwrap().iter();
    let cases: Vec<_> = cases.filter(|case| case["group"] == group).collect();
    assert_eq!(cases.len(), count);
    let mut failures = Vec::new();
    for case in cases {
        let dir = tempfile::tempdir().unwrap();
        let plan = dir.path().join(PLAN_PATH);
        fs::create_dir(plan.parent().unwrap()).unwrap();
        fs::write(&plan, case["plan"].as_str().unwrap()).unwrap();
        if let Some(policy) = case["policy"].as_str() {
            fs::create_dir(dir.path().join("harness")).unwrap();
            fs::write(dir.path().join("harness/project-policy.json"), policy).unwrap();
        }
        for run in case["runs"].as_array().unwrap() {
            let before = state(&plan);
            let answer = mir_loop(dir.path(), &run["argv"]);
            let after = state(&plan);
            let kept = match run["plan"].as_str() {
                Some(text) => after.1 == text,
                None => after == before,
            };
            if answer != run["want"] || !kept {
                let (id, argv, want) = (&case["id"], &run["argv"], &run["want"]);
                failures.push(format!(
                    "{id} {argv}\n  got {answer}\n want {want}\n plan {:?}",
                    after.1
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn a_moved_project_keeps_the_answers_of_its_own_cursor() {
    check("matrix", 12);
}

#[test]
fn a_status_may_stand_behind_the_text() {
    check("line", 4);
}

#[test]
fn the_project_chooses_the_section() {
    check("section", 12);
}

#[test]
fn a_project_may_read_only_its_active_section() {
    check("active", 6);
}

#[test]
fn a_marked_section_goes_before_an_open_one() {
    check("marked", 6);
}

#[test]
fn a_step_with_an_unknown_word_is_open_work() {
    check("word", 5);
}

#[test]
fn next_names_the_heading_and_the_step() {
    check("fields", 1);
}
