//! Run the private record writer of a disposable `guard-launcher`.
#![cfg(unix)]

#[path = "support/shared_program.rs"]
mod shared_program;

use handoff_packet::guard_supply_state::{self, Facts, FailureClass, Snapshot, Token};
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Seek, Write},
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::PathBuf,
    process::{Command, Output},
    thread,
    time::{Duration, Instant},
};

const LAUNCHER: &str = env!("CARGO_BIN_EXE_guard-launcher");
const WATCHDOG: Duration = Duration::from_secs(12);
const CAP: usize = 65_536;
// The writer's exit codes, restated so a drift is a test failure.
const RECORDED: i32 = 0;
const REQUEST: i32 = 80;
const MEMBER: i32 = 81;
const DEADLINE: i32 = 82;
const WRITER: i32 = 83;

struct Scratch {
    _temp: tempfile::TempDir,
    home: PathBuf,
    bin: PathBuf,
    stubs: PathBuf,
    state: PathBuf,
}

impl Scratch {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let [home, bin, stubs, state] =
            ["home", "bin", "stubs", "state"].map(|name| root.join(name));
        for dir in [&home, &bin, &stubs, &state] {
            fs::create_dir(dir).unwrap();
        }
        shared_program::link(LAUNCHER, bin.join("guard-launcher"));
        for name in ["codex", "claude"] {
            let path = stubs.join(name);
            fs::write(&path, "#!/bin/sh\n: > \"$HOME/provider-ran\"\nexit 97\n").unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
        }
        Self {
            _temp: temp,
            home,
            bin,
            stubs,
            state,
        }
    }

    fn request(&self) -> Value {
        let digest = |c: &str| c.repeat(64);
        json!({
            "state_root": self.state,
            "account_uid": fs::metadata(&self.state).unwrap().uid(),
            "host_id": "host-a",
            "account_id": "account-a",
            "lock_wait_ms": 2000,
            "key": {"cli": "codex", "entry_class": "clean-settings", "release_id": "release-a"},
            "pins": {
                "target": "fixture-target",
                "cli_version": "1.2.3",
                "release_commit": "1".repeat(40),
                "expected_package": digest("2"),
                "expected_native": digest("3"),
                "registration": digest("4"),
                "marker_version": "v1"
            },
            "observation": {
                "failure": {"source": "launcher", "reason": "failed_launch"},
                "utc_ms": 1_700_000_000_000_u64,
                "timing_ms": 8,
                "stage": "worker_exit",
                "os_error": 2,
                "observed_package": digest("2"),
                "observed_native": digest("3"),
                "observed_registration": digest("4"),
                "observed_marker_version": "v1"
            },
            "budget_ms": 5000
        })
    }

    fn run(&self, args: &[&str], input: &[u8]) -> Output {
        let mut payload = tempfile::tempfile().unwrap();
        payload.write_all(input).unwrap();
        payload.rewind().unwrap();
        let mut stdout = tempfile::tempfile().unwrap();
        let mut stderr = tempfile::tempfile().unwrap();
        let mut child = Command::new(self.bin.join("guard-launcher"))
            .args(args)
            .env_clear()
            .env("HOME", &self.home)
            .env("TMPDIR", &self.home)
            .env("CLAUDE_PROJECT_DIR", &self.home)
            .env("LC_ALL", "C")
            .env("PATH", &self.stubs)
            .current_dir(&self.home)
            .stdin(payload)
            .stdout(stdout.try_clone().unwrap())
            .stderr(stderr.try_clone().unwrap())
            .spawn()
            .unwrap();
        let began = Instant::now();
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if began.elapsed() >= WATCHDOG {
                child.kill().unwrap();
                child.wait().unwrap();
                panic!("guard-launcher outlived the watchdog");
            }
            thread::sleep(Duration::from_millis(2));
        };
        let mut output = Output {
            status,
            stdout: Vec::new(),
            stderr: Vec::new(),
        };
        for (file, sink) in [
            (&mut stdout, &mut output.stdout),
            (&mut stderr, &mut output.stderr),
        ] {
            file.rewind().unwrap();
            file.read_to_end(sink).unwrap();
        }
        assert!(!self.home.join("provider-ran").exists(), "provider ran");
        output
    }

    fn write(&self, request: &Value) -> Output {
        self.run(
            &["--mir-record-failure"],
            &serde_json::to_vec(request).unwrap(),
        )
    }

    fn created_nothing(&self) -> bool {
        fs::read_dir(&self.state).unwrap().next().is_none()
    }

    fn snapshot(&self) -> Snapshot {
        guard_supply_state::read(&Facts {
            state_root: &self.state,
            account_uid: fs::metadata(&self.state).unwrap().uid(),
            host_id: Token::new("host-a").unwrap(),
            account_id: Token::new("account-a").unwrap(),
            lock_wait: Duration::from_secs(2),
        })
        .unwrap()
    }
}

fn silent(output: &Output) -> (Option<i32>, &[u8], &[u8]) {
    (output.status.code(), &output.stdout, &output.stderr)
}

fn padded(request: &Value, len: usize) -> Vec<u8> {
    let mut bytes = serde_json::to_vec(request).unwrap();
    bytes.resize(len, b' ');
    bytes
}

// Every member path of the request, nested objects included.
fn member_paths(value: &Value, prefix: &[String], paths: &mut Vec<Vec<String>>) {
    if let Some(object) = value.as_object() {
        for (name, member) in object {
            let mut path = prefix.to_vec();
            path.push(name.clone());
            paths.push(path.clone());
            member_paths(member, &path, paths);
        }
    }
}

fn without(request: &Value, path: &[String]) -> Value {
    let mut request = request.clone();
    let (last, parents) = path.split_last().unwrap();
    let mut object = &mut request;
    for name in parents {
        object = object.get_mut(name).unwrap();
    }
    object.as_object_mut().unwrap().remove(last).unwrap();
    request
}

#[test]
fn guard_writer_records_out_of_process() {
    let scratch = Scratch::new();
    let output = scratch.write(&scratch.request());
    assert_eq!(silent(&output), (Some(RECORDED), &[][..], &[][..]));
    let snapshot = scratch.snapshot();
    assert_eq!(snapshot.scopes.len(), 1);
    let scope = &snapshot.scopes[0];
    assert_eq!(scope.key.release_id.as_str(), "release-a");
    assert_eq!(scope.rows.len(), 1);
    assert_eq!(
        (scope.rows[0].class, scope.rows[0].count, scope.rows[0].open),
        (FailureClass::FailedLaunch, 1, true)
    );
}

#[test]
fn guard_writer_output_is_private() {
    let probe = Scratch::new();
    let request = probe.request();
    let mut wrong_owner = request.clone();
    wrong_owner["account_uid"] = json!(request["account_uid"].as_u64().unwrap() + 1);
    let mut zero = request.clone();
    zero["budget_ms"] = json!(0);
    let cases: [(&str, Vec<u8>, i32); 7] = [
        ("recorded", serde_json::to_vec(&request).unwrap(), RECORDED),
        ("oversized", padded(&request, CAP + 1), REQUEST),
        ("unreadable", b"{not json".to_vec(), REQUEST),
        (
            "missing",
            serde_json::to_vec(&without(&request, &["host_id".into()])).unwrap(),
            MEMBER,
        ),
        ("deadline", serde_json::to_vec(&zero).unwrap(), DEADLINE),
        ("writer", serde_json::to_vec(&wrong_owner).unwrap(), WRITER),
        ("empty", Vec::new(), REQUEST),
    ];
    for (name, input, code) in cases {
        let scratch = Scratch::new();
        // Each case carries its own scratch root.
        let input = String::from_utf8(input).unwrap().replace(
            probe.state.to_str().unwrap(),
            scratch.state.to_str().unwrap(),
        );
        let output = scratch.run(&["--mir-record-failure"], input.as_bytes());
        assert_eq!(silent(&output), (Some(code), &[][..], &[][..]), "{name}");
    }
}

#[test]
fn guard_writer_rejects_oversized_request() {
    let scratch = Scratch::new();
    let output = scratch.run(
        &["--mir-record-failure"],
        &padded(&scratch.request(), CAP + 1),
    );
    assert_eq!(silent(&output), (Some(REQUEST), &[][..], &[][..]));
    assert!(scratch.created_nothing());
    // Exactly the cap is still a request.
    let output = scratch.run(&["--mir-record-failure"], &padded(&scratch.request(), CAP));
    assert_eq!(silent(&output), (Some(RECORDED), &[][..], &[][..]));
    assert_eq!(scratch.snapshot().scopes.len(), 1);
}

#[test]
fn guard_writer_refuses_missing_member() {
    let scratch = Scratch::new();
    let request = scratch.request();
    let mut paths = Vec::new();
    member_paths(&request, &[], &mut paths);
    assert_eq!(paths.len(), 30);
    for path in &paths {
        let output = scratch.write(&without(&request, path));
        assert_eq!(
            silent(&output),
            (Some(MEMBER), &[][..], &[][..]),
            "{}",
            path.join(".")
        );
        assert!(scratch.created_nothing(), "{}", path.join("."));
    }
    let invalid: [(&str, Value); 6] = [
        ("host_id", json!("host a")),
        ("budget_ms", json!(-1)),
        ("budget_ms", json!(1.5)),
        ("budget_ms", Value::Null),
        ("state_root", json!(7)),
        ("extra", json!(1)),
    ];
    for (name, value) in invalid {
        let mut changed = request.clone();
        changed[name] = value.clone();
        let output = scratch.write(&changed);
        assert_eq!(
            silent(&output),
            (Some(MEMBER), &[][..], &[][..]),
            "{name}={value}"
        );
        assert!(scratch.created_nothing(), "{name}={value}");
    }
}

#[test]
fn guard_writer_zero_budget_creates_nothing() {
    let scratch = Scratch::new();
    let mut request = scratch.request();
    request["budget_ms"] = json!(0);
    let output = scratch.write(&request);
    assert_eq!(silent(&output), (Some(DEADLINE), &[][..], &[][..]));
    assert!(scratch.created_nothing());
}

#[test]
fn guard_writer_other_arguments_unchanged() {
    let scratch = Scratch::new();
    let input = serde_json::to_vec(&scratch.request()).unwrap();
    let output = scratch.run(&["--mir-warmup"], &input);
    assert_eq!(silent(&output), (Some(0), &[][..], &[][..]));
    for args in [
        &["--mir-record-failure-x"][..],
        &["--mir-record-failure", "extra"],
        &["extra", "--mir-record-failure"],
        &["--mir-record-failure", "--mir-record-failure"],
    ] {
        scratch.run(args, &input);
        assert!(scratch.created_nothing(), "{args:?}");
    }
}
