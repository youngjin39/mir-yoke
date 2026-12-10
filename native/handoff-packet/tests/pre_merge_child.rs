// Bounded child runner of the merge gate, tested through `/bin/sh` scripts in a temp dir.
#![cfg(unix)]

#[path = "../src/pre_merge_child.rs"]
mod pre_merge_child;

use pre_merge_child::{ChildRun, run_child};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const MARGIN: Duration = Duration::from_millis(1500);

/// A scratch dir with a disposable HOME and recording `codex` and `claude` stand-ins first on PATH.
fn scratch() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("stand-ins");
    fs::create_dir_all(&bin).unwrap();
    fs::create_dir_all(dir.path().join("home")).unwrap();
    let marker = dir.path().join("provider-marker");
    for name in ["codex", "claude"] {
        let path = bin.join(name);
        let body = format!("#!/bin/sh\necho ran > '{}'\nexit 97\n", marker.display());
        fs::write(&path, body).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    dir
}

fn sh(dir: &Path, script: &str) -> Command {
    let path = dir.join("child.sh");
    fs::write(&path, script).unwrap();
    let mut command = Command::new("/bin/sh");
    command
        .arg(&path)
        .current_dir(dir)
        .env("HOME", dir.join("home"))
        .env(
            "PATH",
            format!("{}:/bin:/usr/bin", dir.join("stand-ins").display()),
        );
    command
}

fn no_provider_ran(dir: &Path) {
    assert!(!dir.join("provider-marker").exists());
}

fn pid_in(path: &Path) -> String {
    fs::read_to_string(path).unwrap().trim().to_string()
}

/// True while the PID names any process, a zombie included.
fn pid_exists(pid: &str) -> bool {
    Command::new("/bin/sh")
        .args(["-c", "kill -0 \"$1\" 2>/dev/null", "sh", pid])
        .status()
        .unwrap()
        .success()
}

#[test]
fn timeout_kills_and_reaps() {
    let dir = scratch();
    let ceiling = Duration::from_millis(500);
    let start = Instant::now();
    let run = run_child(
        &mut sh(dir.path(), "echo $$ > pid\nexec sleep 5\n"),
        Some(64),
        ceiling,
    );
    let elapsed = start.elapsed();
    let pid = pid_in(&dir.path().join("pid"));
    assert!(matches!(run, ChildRun::TimedOut), "{run:?}");
    assert!(elapsed >= ceiling, "{elapsed:?}");
    assert!(elapsed < ceiling + MARGIN, "{elapsed:?}");
    assert!(
        !pid_exists(&pid),
        "child {pid} still exists (running or zombie)"
    );
    no_provider_ran(dir.path());
}

#[test]
fn partial_stdout_kept_on_nonzero_exit() {
    let dir = scratch();
    let run = run_child(
        &mut sh(dir.path(), "printf 'part'\nexit 3\n"),
        Some(1024),
        Duration::from_secs(5),
    );
    match run {
        ChildRun::Exited { status, stdout } => {
            assert_eq!(status.code(), Some(3));
            assert_eq!(stdout, b"part");
        }
        other => panic!("{other:?}"),
    }
    no_provider_ran(dir.path());
}

#[test]
fn stdout_capped() {
    let dir = scratch();
    let ceiling = Duration::from_secs(5);
    let start = Instant::now();
    let run = run_child(
        &mut sh(dir.path(), "exec head -c 4000000 /dev/zero\n"),
        Some(1000),
        ceiling,
    );
    let elapsed = start.elapsed();
    match run {
        ChildRun::Exited { status, stdout } => {
            assert!(status.success(), "{status:?}");
            assert_eq!(stdout.len(), 1000);
        }
        other => panic!("{other:?}"),
    }
    assert!(elapsed < ceiling, "{elapsed:?}");
    no_provider_ran(dir.path());
}

#[test]
fn spawn_failure_distinct() {
    let dir = scratch();
    let mut command = Command::new(dir.path().join("missing-program"));
    command.current_dir(dir.path());
    let start = Instant::now();
    let run = run_child(&mut command, Some(16), Duration::from_secs(5));
    assert!(matches!(run, ChildRun::SpawnFailed), "{run:?}");
    assert!(start.elapsed() < Duration::from_secs(1));
    no_provider_ran(dir.path());
}

#[test]
fn discarded_streams_do_not_hang() {
    let dir = scratch();
    let ceiling = Duration::from_secs(5);
    let start = Instant::now();
    let run = run_child(
        &mut sh(
            dir.path(),
            "head -c 4000000 /dev/zero || exit 7\nhead -c 4000000 /dev/zero >&2 || exit 8\n",
        ),
        None,
        ceiling,
    );
    let elapsed = start.elapsed();
    match run {
        ChildRun::Exited { status, stdout } => {
            assert!(status.success(), "{status:?}");
            assert!(stdout.is_empty());
        }
        other => panic!("{other:?}"),
    }
    assert!(elapsed < Duration::from_secs(2), "{elapsed:?}");
    no_provider_ran(dir.path());
}

#[test]
fn stdin_is_null_even_when_caller_set_a_pipe() {
    let dir = scratch();
    let mut command = sh(dir.path(), "cat\nprintf 'after'\n");
    command.stdin(Stdio::piped());
    let start = Instant::now();
    let run = run_child(&mut command, Some(64), Duration::from_secs(3));
    match run {
        ChildRun::Exited { status, stdout } => {
            assert!(status.success(), "{status:?}");
            assert_eq!(stdout, b"after");
        }
        other => panic!("{other:?}"),
    }
    assert!(start.elapsed() < Duration::from_secs(2));
    no_provider_ran(dir.path());
}

#[test]
fn grandchild_holding_stdout_returns_by_ceiling() {
    let dir = scratch();
    let ceiling = Duration::from_millis(500);
    let start = Instant::now();
    let run = run_child(
        &mut sh(
            dir.path(),
            "(exec sleep 5) &\necho $! > grandchild\nprintf 'early'\nexit 0\n",
        ),
        Some(1024),
        ceiling,
    );
    let elapsed = start.elapsed();
    let grandchild = pid_in(&dir.path().join("grandchild"));
    let _ = Command::new("/bin/sh")
        .args(["-c", "kill \"$1\" 2>/dev/null", "sh", &grandchild])
        .status();
    assert!(elapsed < ceiling + MARGIN, "{elapsed:?}");
    match run {
        ChildRun::Exited { status, stdout } => {
            assert!(status.success(), "{status:?}");
            assert_eq!(stdout, b"early");
        }
        other => panic!("{other:?}"),
    }
    no_provider_ran(dir.path());
}
