#![cfg(unix)]
#![forbid(unsafe_code)]

use handoff_packet::{mir_cli::r#loop as cli, mir_core::conductor::dispatch_brief::atomic_write};
use serde_json::{Value, json};
use std::{
    fs,
    io::Error,
    os::unix::fs::{MetadataExt as _, PermissionsExt as _},
    path::{Path, PathBuf},
    process::Command,
};

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/move/f3.json")).unwrap()
}

fn case(id: &str) -> Value {
    let cases = fixture()["cases"].as_array().unwrap().clone();
    cases.into_iter().find(|c| c["id"] == id).unwrap()
}

struct Project(tempfile::TempDir);

impl Project {
    fn new(plan: &Value) -> Self {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("tasks")).unwrap();
        fs::write(dir.path().join(cli::PLAN_PATH), plan.as_str().unwrap()).unwrap();
        Self(dir)
    }

    fn plan(&self) -> PathBuf {
        self.0.path().join(cli::PLAN_PATH)
    }

    /// The plan's identity and text. A write gives it a new inode.
    fn state(&self) -> (u64, String) {
        let text = fs::read(self.plan()).unwrap();
        let text = String::from_utf8(text).unwrap();
        (self.plan().metadata().unwrap().ino(), text)
    }

    /// Exit code, standard output and standard error.
    fn run(&self, argv: &Value) -> Value {
        let argv = argv.as_array().unwrap().iter();
        let out = Command::new(env!("CARGO_BIN_EXE_mir"))
            .env_clear()
            .env("HOME", self.0.path())
            .current_dir(self.0.path())
            .arg("loop")
            .args(argv.map(|a| a.as_str().unwrap()))
            .output()
            .unwrap();
        let text = |bytes| String::from_utf8(bytes).unwrap();
        json!([out.status.code(), text(out.stdout), text(out.stderr)])
    }

    fn check(&self, id: &str, runs: &Value) {
        for run in runs.as_array().unwrap() {
            let before = self.state();
            let what = format!("{id}: {}", run["argv"]);
            assert_eq!(self.run(&run["argv"]), run["want"], "{what}");
            match run["plan"].as_str() {
                Some(plan) => assert_eq!(self.state().1, plan, "{what}"),
                None => assert_eq!(self.state(), before, "{what}: the plan was written"),
            }
            assert_eq!(entries(&self.plan()), 1, "{what}: a temporary file remains");
        }
    }
}

fn entries(plan: &Path) -> usize {
    fs::read_dir(plan.parent().unwrap()).unwrap().count()
}

#[test]
fn other_section_duplicate_id_stays_untouched() {
    let case = case("pinned, active and later");
    Project::new(&case["plan"]).check("first", &case["runs"]);
}

#[test]
fn mark_takes_the_step_that_next_names_or_the_only_other_one() {
    for case in fixture()["cases"].as_array().unwrap() {
        let id = case["id"].as_str().unwrap();
        Project::new(&case["plan"]).check(id, &case["runs"]);
    }
}

#[test]
fn a_failed_write_leaves_the_plan_and_no_temporary_file() {
    let case = case("pinned, active and later");
    let mark = &case["runs"][1];
    let t = Project::new(&case["plan"]);
    let (before, tasks) = (t.state(), t.plan().parent().unwrap().to_owned());
    // The temporary file cannot be created.
    fs::set_permissions(&tasks, fs::Permissions::from_mode(0o555)).unwrap();
    let out = t.run(&mark["argv"]);
    fs::set_permissions(&tasks, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!((&out[0], &out[1]), (&json!(1), &json!("")), "{out}");
    assert_eq!((t.state(), entries(&t.plan())), (before.clone(), 1));
    // It is complete, and cannot take the plan's place.
    let argv: Vec<_> = mark["argv"].as_array().unwrap().iter().collect();
    let argv: Vec<_> = argv.iter().map(|a| a.as_str().unwrap()).collect();
    let failed = cli::main_with_write(&argv, t.0.path(), |path, text| {
        assert_eq!(text, mark["plan"], "the text to write");
        atomic_write(path, text, |temporary, _| {
            assert!(temporary.exists());
            Err(Error::other("replace failed"))
        })
    });
    assert_eq!(failed.unwrap_err().message, "replace failed");
    assert_eq!((t.state(), entries(&t.plan())), (before, 1));
    // The same command succeeds afterwards.
    t.check("again", &json!([mark]));
}
