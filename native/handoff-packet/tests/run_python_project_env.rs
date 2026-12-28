#![cfg(unix)]

#[path = "support/executable.rs"]
mod executable;
#[path = "support/shared_program.rs"]
mod shared_program;

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::TempDir;

const OLD_REFUSAL: &str = "[mir hook] external Mir Python unavailable; run setup.sh first (inside WSL on Windows hosts)\n";
const PROJECT_REFUSAL: &str = "[mir hook] external Mir Python unavailable; create the project environment with uv sync or add .venv under the project root\n";

fn fixture_python() -> PathBuf {
    std::env::var_os("Y_E2_PYTHON").map_or_else(
        || Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.venv/bin/python"),
        Into::into,
    )
}

fn fixture() -> TempDir {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    shared_program::link(env!("CARGO_BIN_EXE_mir"), dir.join("mir"));
    fs::create_dir(dir.join("project")).unwrap();
    fs::write(dir.join("project/helper.py"), "print('helper')\n").unwrap();
    temp
}

fn project_python(dir: &Path, name: &str) {
    let python = dir.join("project/.venv").join(name);
    fs::create_dir_all(python.parent().unwrap()).unwrap();
    symlink(fixture_python(), python).unwrap();
}

fn script(path: &Path, contents: &str) {
    executable::write(path, contents).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn fake_uv(dir: &Path) {
    script(
        &dir.join("uv"),
        r#"#!/bin/sh
printf '%s\n' "$@" > uv.args
shift 4
exec "$FIXTURE_PYTHON" "$@"
"#,
    );
}

fn check(dir: &Path, args: &[&str], code: i32, stdout: &str, stderr: &str) {
    let out = Command::new(dir.join("mir"))
        .arg("run-python")
        .args(args)
        .current_dir(dir)
        .env_clear()
        .env("HOME", dir)
        .env("PATH", dir)
        .env("FIXTURE_PYTHON", fixture_python())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(code), "{args:?}: {out:?}");
    assert_eq!(out.stdout, stdout.as_bytes(), "{args:?}: {out:?}");
    assert_eq!(out.stderr, stderr.as_bytes(), "{args:?}: {out:?}");
}

const HELPER: &[&str] = &["--project-root", "project", "--", "helper.py"];

#[test]
fn project_bin_python_runs_helper_first() {
    let temp = fixture();
    let dir = temp.path();
    project_python(dir, "bin/python");
    fs::create_dir(dir.join("project/.venv/Scripts")).unwrap();
    script(
        &dir.join("project/.venv/Scripts/python.exe"),
        "#!/bin/sh\nexit 9\n",
    );
    check(dir, HELPER, 0, "helper\n", "");
}

#[test]
fn project_root_equals() {
    let temp = fixture();
    project_python(temp.path(), "bin/python");
    check(
        temp.path(),
        &["--project-root=project", "--", "helper.py"],
        0,
        "helper\n",
        "",
    );
}

#[test]
fn project_scripts_python_skips_nonexecutable_bin() {
    let temp = fixture();
    let dir = temp.path();
    project_python(dir, "Scripts/python.exe");
    fs::create_dir(dir.join("project/.venv/bin")).unwrap();
    fs::write(dir.join("project/.venv/bin/python"), "").unwrap();
    check(dir, HELPER, 0, "helper\n", "");
}

#[test]
fn project_script_exit_code() {
    let temp = fixture();
    project_python(temp.path(), "bin/python");
    fs::write(temp.path().join("project/helper.py"), "raise SystemExit(3)").unwrap();
    check(temp.path(), HELPER, 3, "", "");
}

/// The end of a script says what Python itself makes of it.
#[test]
fn project_script_exit_text() {
    let temp = fixture();
    project_python(temp.path(), "bin/python");
    for (end, code, stderr) in [
        ("SystemExit('broken')", 1, "broken\n"),
        ("SystemExit(['two', 1])", 1, "['two', 1]\n"),
        ("SystemExit('')", 1, "\n"),
        ("SystemExit", 0, ""),
        ("SystemExit(None)", 0, ""),
        ("SystemExit(0)", 0, ""),
        ("SystemExit(True)", 1, ""),
    ] {
        let text = format!("raise {end}");
        fs::write(temp.path().join("project/helper.py"), text).unwrap();
        check(temp.path(), HELPER, code, "", stderr);
    }
}

#[test]
fn project_script_arguments() {
    let temp = fixture();
    project_python(temp.path(), "bin/python");
    fs::write(
        temp.path().join("project/helper.py"),
        "import sys\nprint(sys.argv[1:])",
    )
    .unwrap();
    let args = [HELPER, &["two words", "--flag"]].concat();
    check(temp.path(), &args, 0, "['two words', '--flag']\n", "");
}

#[test]
fn outside_script_refused() {
    let temp = fixture();
    let dir = temp.path().canonicalize().unwrap();
    project_python(&dir, "bin/python");
    let outside = dir.join("outside.py");
    fs::write(&outside, "print('outside')").unwrap();
    let root = dir.join("project");
    let message = format!(
        "hook helper must be a real file inside {0}: '{1}' is not in the subpath of '{0}'\n",
        root.display(),
        outside.display()
    );
    check(
        &dir,
        &["--project-root", "project", "--", "../outside.py"],
        2,
        "",
        &message,
    );
}

#[test]
fn uv_runs_project_python() {
    let temp = fixture();
    let dir = temp.path();
    fs::write(dir.join("project/pyproject.toml"), "").unwrap();
    fake_uv(dir);
    check(dir, HELPER, 0, "helper\n", "");
    let args = fs::read_to_string(dir.join("uv.args")).unwrap();
    assert!(args.starts_with("run\n--project\nproject\npython\n-c\n"));
}

#[test]
fn uv_requires_pyproject() {
    let temp = fixture();
    fake_uv(temp.path());
    check(temp.path(), HELPER, 127, "", PROJECT_REFUSAL);
    assert!(!temp.path().join("uv.args").exists());
}

#[test]
fn pyproject_requires_uv() {
    let temp = fixture();
    fs::write(temp.path().join("project/pyproject.toml"), "").unwrap();
    check(temp.path(), HELPER, 127, "", PROJECT_REFUSAL);
}

#[test]
fn invalid_or_nonleading_root_keeps_old_refusal() {
    let temp = fixture();
    project_python(temp.path(), "bin/python");
    for args in [
        &["--project-root", "missing"][..],
        &["--project-root", "project/helper.py"],
        &["--project-root"],
        &["--project-root="],
        &["--", "--project-root", "project"],
    ] {
        check(temp.path(), args, 127, "", OLD_REFUSAL);
    }
}

#[test]
fn bound_python_wins() {
    let temp = fixture();
    let dir = temp.path();
    symlink(fixture_python(), dir.join("python")).unwrap();
    fs::create_dir_all(dir.join("project/.venv/bin")).unwrap();
    script(
        &dir.join("project/.venv/bin/python"),
        "#!/bin/sh\necho project\n",
    );
    check(dir, HELPER, 0, "helper\n", "");
}
