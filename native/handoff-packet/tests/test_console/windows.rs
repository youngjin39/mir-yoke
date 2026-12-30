//! What only Windows has: a job in place of a process group, programs by their ending.
use super::run::{Case, wait_for};
use serde_json::json;
use std::{fs, path::Path, process::Command, sync::OnceLock, thread::sleep, time::Duration};

/// The fake tool, built once. The other systems have a shell script in its place.
pub fn stand_in() -> &'static [u8] {
    static BUILD: OnceLock<Vec<u8>> = OnceLock::new();
    BUILD.get_or_init(|| {
        let folder = tempfile::tempdir().unwrap();
        let source = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/test_console/stand_in.rs"
        );
        let program = folder.path().join("tool.exe");
        let mut build = Command::new("rustc");
        build.args(["--edition=2024", source, "-o"]).arg(&program);
        assert!(build.status().unwrap().success());
        fs::read(program).unwrap()
    })
}

/// The grandchild writes every 20 ms as long as it lives.
fn assert_ended(beat: &Path) {
    sleep(Duration::from_millis(300));
    let before = fs::metadata(beat).unwrap().len();
    sleep(Duration::from_millis(500));
    assert_eq!(fs::metadata(beat).unwrap().len(), before);
}

#[test]
fn the_deadline_ends_all_that_the_tool_started() {
    let project = Case::new("pytest");
    project.declare(&json!({"timeout_s": 2}));
    project.tool("2 passed in 0.01s\n", "", "stubborn");
    let r = project.run(4);
    assert_ended(&project.at("beat"));
    assert_eq!(
        [&r["status"], &r["ended_by"], &r["exit"], &r["group_ended"]],
        [
            &json!("timeout"),
            &json!("timeout"),
            &json!(null),
            &json!(true)
        ],
        "{r}"
    );
    assert!(r["duration_ms"].as_u64().unwrap() >= 2000, "{r}");
    assert_eq!(project.show(&json!(null), 0)["result"], r);
}

#[test]
fn a_console_that_is_ended_takes_the_tool_with_it() {
    let project = Case::new("pytest");
    project.tool("2 passed in 0.01s\n", "", "stubborn");
    let mut console = project.start("run", &project.request(), &[]);
    wait_for(&project.at("beat"));
    console.kill().unwrap();
    console.wait().unwrap();
    assert_ended(&project.at("beat"));
}

#[test]
fn a_command_file_runs_and_a_script_for_another_system_does_not() {
    let project = Case::new("pytest");
    fs::remove_file(project.program("pytest")).unwrap();
    let scripts = project.root.join("scripts");
    fs::write(scripts.join("pytest"), "#!/bin/sh\n").unwrap();
    assert_eq!(project.view()["checks"][0]["refusal"], "tool-missing");
    let file = "@echo %1> ..\\ran\r\n@echo 2 passed in 0.01s\r\n@exit /b 0\r\n";
    fs::write(scripts.join("pytest.cmd"), file).unwrap();
    let r = project.run(0);
    assert_eq!(r["tool"], json!(scripts.join("pytest.cmd")));
    assert_eq!(fs::read_to_string(project.at("ran")).unwrap(), "-q\r\n");
}

#[test]
fn prove_says_that_it_is_closed() {
    let project = Case::new("pytest");
    let r = project.call("prove", &json!({}), 3);
    assert_eq!(
        [&r["reason"], &r["gaps"]],
        [&json!("platform-not-built"), &json!(["no-shown-restore"])]
    );
}
