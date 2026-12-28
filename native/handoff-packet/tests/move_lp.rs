#![cfg(unix)]
#![forbid(unsafe_code)]

use handoff_packet::mir_cli::r#loop::PLAN_PATH;
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::fs::{MetadataExt as _, PermissionsExt as _},
    path::Path,
    process::Command,
};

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

/// `mir loop mark` once for each step and status, all at the same time.
fn marks(root: &Path, wanted: &[(usize, &str)]) -> Vec<Value> {
    std::thread::scope(|scope| {
        let runs: Vec<_> = wanted
            .iter()
            .map(|(step, status)| {
                let argv = json!(["mark", "--step", step.to_string(), "--status", status]);
                scope.spawn(move || mir_loop(root, &argv))
            })
            .collect();
        runs.into_iter().map(|run| run.join().unwrap()).collect()
    })
}

/// Two sessions work with one plan: each mark arrives, and one of them gets the step.
#[test]
fn marks_at_the_same_time_lose_nothing_and_give_a_step_to_one() {
    for _ in 0..8 {
        let dir = tempfile::tempdir().unwrap();
        let plan = dir.path().join(PLAN_PATH);
        fs::create_dir(plan.parent().unwrap()).unwrap();
        let steps: String = (1..=8).map(|n| format!("Step {n}: TODO\n")).collect();
        fs::write(&plan, format!("# Plan\n\n## Active\n{steps}")).unwrap();
        fs::set_permissions(&plan, fs::Permissions::from_mode(0o644)).unwrap();
        let claims = marks(dir.path(), &[(1, "IN_PROGRESS"); 4]);
        let won = |answer: &&Value| answer[1].as_str().unwrap().contains("\"changed\": true");
        assert_eq!(claims.iter().filter(won).count(), 1, "{claims:?}");
        let every: Vec<_> = (1..=8).map(|n| (n, "DONE")).collect();
        for answer in marks(dir.path(), &every) {
            assert_eq!(answer[0], 0, "{answer}");
        }
        let text = fs::read_to_string(&plan).unwrap();
        assert_eq!(text.matches(": DONE").count(), 8, "{text}");
        assert_eq!(plan.metadata().unwrap().mode() & 0o777, 0o644);
        // Neither the lock nor a cut write leaves a file.
        assert_eq!(fs::read_dir(plan.parent().unwrap()).unwrap().count(), 1);
    }
}

/// A reason is one field of one line. Anything else would write other lines and fields.
#[test]
fn a_reason_that_is_more_than_one_field_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let plan = dir.path().join(PLAN_PATH);
    fs::create_dir(plan.parent().unwrap()).unwrap();
    fs::write(&plan, "# Plan\n\n## Active\nStep 1: TODO | brief=b\n").unwrap();
    let before = state(&plan);
    for reason in ["a\n## New", "a\rb", "a\u{2028}b", "a | brief=evil", "a |"] {
        let argv = json!([
            "mark", "--step", "1", "--status", "FAILED", "--reason", reason
        ]);
        let answer = mir_loop(dir.path(), &argv);
        let said = "[mir loop] a reason is one line without ` | `\n";
        assert_eq!(answer, json!([1, "", said]), "{reason:?}");
        assert_eq!(state(&plan), before, "{reason:?}");
    }
}
