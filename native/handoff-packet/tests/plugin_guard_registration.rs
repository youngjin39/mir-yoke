//! The plugin registers the guard supervisor as one silent PreToolUse command.
#![cfg(unix)]

#[path = "support/executable.rs"]
mod executable;
#[path = "support/guard_answer.rs"]
mod guard_answer;
#[path = "support/shared_program.rs"]
mod shared_program;

use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs,
    io::{ErrorKind, Write},
    os::unix::fs::{PermissionsExt, symlink},
    path::Path,
    process::{Command, Output, Stdio},
};

const GUARD: &str = r#"if [ "${MIR_NATIVE_HOOKS:-1}" != 0 ] && [ -f "${CLAUDE_PLUGIN_ROOT}/bin/guard-launcher" ] && [ -x "${CLAUDE_PLUGIN_ROOT}/bin/guard-launcher" ] && [ ! -L "${CLAUDE_PLUGIN_ROOT}/bin/guard-launcher" ] && "${CLAUDE_PLUGIN_ROOT}/bin/guard-launcher" --mir-warmup </dev/null >/dev/null 2>&1; then ( exec "${CLAUDE_PLUGIN_ROOT}/bin/guard-launcher" PreToolUse ); _mir_status=$?; case "$_mir_status" in 64|126|127) ;; *) exit "$_mir_status" ;; esac; fi; exit 0"#;
const WINDOWS: &str = r#"set "MIR_HOOK_CLIENT=codex"& (if not "%MIR_NATIVE_HOOKS%"=="0" if exist "${CLAUDE_PLUGIN_ROOT}\bin\guard-launcher.exe" ("${CLAUDE_PLUGIN_ROOT}\bin\guard-launcher.exe" --mir-warmup <nul >nul 2>&1 && ("${CLAUDE_PLUGIN_ROOT}\bin\guard-launcher.exe" PreToolUse& (if not errorlevel 64 exit)& (if errorlevel 128 exit)& (if errorlevel 65 if not errorlevel 126 exit))))& exit 0"#;
// Answers warmup, records each event call outside the observed tree, then follows STUB_* knobs.
const STUB: &str = "#!/bin/sh\n[ \"$1\" = --mir-warmup ] && exit \"${STUB_WARMUP:-0}\"\n\
cat >/dev/null; : > \"$MARKS/event-$1\"\n\
[ -n \"$STUB_ERR\" ] && printf '%s\\n' \"$STUB_ERR\" >&2\nexit \"${STUB_STATUS:-0}\"\n";
const LAUNCHER: &str = env!("CARGO_BIN_EXE_guard-launcher");
const WORKER: &str = env!("CARGO_BIN_EXE_project-hooks");

/// A stand-in that records its own name without any program from PATH, then fails.
fn decoy(name: &str) -> String {
    format!("#!/bin/sh\n: > \"$MARKS/decoy-{name}\"\nexit 97\n")
}

fn pre_tool_hooks() -> Vec<Value> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../plugins/mir-lifecycle-hooks/hooks/hooks.json");
    let doc: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    let groups = doc["hooks"]["PreToolUse"].as_array().unwrap();
    groups
        .iter()
        .flat_map(|group| group["hooks"].as_array().unwrap().clone())
        .collect()
}

fn registered_guard() -> Value {
    let guards: Vec<Value> = pre_tool_hooks()
        .into_iter()
        .filter(|hook| {
            hook["command"]
                .as_str()
                .unwrap_or("")
                .contains("bin/guard-launcher")
        })
        .collect();
    assert_eq!(
        guards.len(),
        1,
        "exactly one PreToolUse hook names bin/guard-launcher"
    );
    guards.into_iter().next().unwrap()
}

#[test]
fn registers_one_silent_guard_command() {
    let hooks = pre_tool_hooks();
    assert!(
        hooks[0]["command"]
            .as_str()
            .unwrap()
            .contains("/bin/handoff-packet\"")
    );
    let guard = registered_guard();
    let command = guard["command"].as_str().unwrap();
    assert_eq!(command, GUARD);
    assert!(!command.contains("printf"));
    assert_eq!(guard["commandWindows"].as_str(), Some(WINDOWS));
    assert!(guard["timeout"].as_u64().unwrap() >= 8);
    assert_eq!(guard["type"].as_str(), Some("command"));
    // Codex runs a tool call when it refuses to start a hook, for example in a session that was
    // open while the plugin changed. This setting makes Codex refuse the call instead.
    assert_eq!(guard["onFailure"].as_str(), Some("block"));
    let others = hooks.iter().filter(|hook| hook["onFailure"].is_null());
    assert_eq!(
        others.count(),
        hooks.len() - 1,
        "only the guard stops a call"
    );
}

enum Binary {
    Stub,
    /// The built launcher beside the built worker, run with no program on PATH.
    Built,
    Absent,
    Linked,
    NotExecutable,
}

struct Run {
    output: Output,
    event_marked: bool,
    tree_unchanged: bool,
}

fn snapshot(root: &Path, into: &mut BTreeMap<String, (u32, Vec<u8>)>) {
    for entry in fs::read_dir(root).unwrap() {
        let path = entry.unwrap().path();
        let meta = fs::symlink_metadata(&path).unwrap();
        if meta.is_dir() {
            snapshot(&path, into);
        }
        let bytes = if meta.is_file() {
            fs::read(&path).unwrap()
        } else {
            Vec::new()
        };
        into.insert(
            path.display().to_string(),
            (meta.permissions().mode(), bytes),
        );
    }
}

fn run_registered(binary: Binary, env: &[(&str, &str)]) -> Run {
    run_in(binary, env, &[], br#"{"hook_event_name":"PreToolUse"}"#)
}

/// Runs the registered command in a scratch tree; `setup` writes project files first.
fn run_in(binary: Binary, env: &[(&str, &str)], setup: &[(String, String)], event: &[u8]) -> Run {
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path().canonicalize().unwrap();
    let (tree, marks, decoys, tmp) = (
        root.join("tree"),
        root.join("marks"),
        root.join("decoys"),
        root.join("tmp"),
    );
    let (plugin, home, project, capabilities) = (
        tree.join("plugin"),
        tree.join("home"),
        tree.join("project"),
        tree.join("capabilities"),
    );
    for dir in [
        &plugin.join("bin"),
        &home,
        &project,
        &capabilities,
        &marks,
        &decoys,
        &tmp,
    ] {
        fs::create_dir_all(dir).unwrap();
    }
    for name in ["codex", "claude"] {
        executable::write(decoys.join(name), decoy(name)).unwrap();
        fs::set_permissions(decoys.join(name), fs::Permissions::from_mode(0o755)).unwrap();
    }
    let launcher = plugin.join("bin/guard-launcher");
    let real = plugin.join("bin/real-guard");
    executable::write(&real, STUB).unwrap();
    fs::set_permissions(&real, fs::Permissions::from_mode(0o755)).unwrap();
    // The stub reads its event with cat; the built binaries get no program on PATH.
    let path = match binary {
        Binary::Built => decoys.display().to_string(),
        _ => format!("{}:/usr/bin:/bin", decoys.display()),
    };
    match binary {
        Binary::Stub => executable::copy(&real, &launcher).unwrap(),
        Binary::Built => {
            shared_program::link(LAUNCHER, &launcher);
            shared_program::link(WORKER, plugin.join("bin/project-hooks"));
        }
        Binary::Absent => {}
        Binary::Linked => symlink(&real, &launcher).unwrap(),
        Binary::NotExecutable => {
            executable::copy(&real, &launcher).unwrap();
            fs::set_permissions(&launcher, fs::Permissions::from_mode(0o644)).unwrap();
        }
    }
    for (path, text) in setup {
        let path = project.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    let mut before = BTreeMap::new();
    snapshot(&tree, &mut before);
    let mut child = Command::new("/bin/sh")
        .arg("-c")
        .arg(registered_guard()["command"].as_str().unwrap())
        .env_clear()
        .env("PATH", path)
        .env("HOME", &home)
        .env("TMPDIR", &tmp)
        .env("LC_ALL", "C")
        .env("CLAUDE_PLUGIN_ROOT", &plugin)
        .env("CLAUDE_PROJECT_DIR", &project)
        .env("MIR_CAPABILITY_HOME", &capabilities)
        .env("MARKS", &marks)
        .envs(env.iter().copied())
        .current_dir(&project)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // The shell may exit before reading stdin; a broken pipe here is not a failure.
    if let Err(error) = child.stdin.take().unwrap().write_all(event) {
        assert_eq!(error.kind(), ErrorKind::BrokenPipe, "{error}");
    }
    let output = child.wait_with_output().unwrap();
    for name in ["codex", "claude"] {
        assert!(
            !marks.join(format!("decoy-{name}")).exists(),
            "{name} decoy ran"
        );
    }
    let mut after = BTreeMap::new();
    snapshot(&tree, &mut after);
    let event_marked = marks.join("event-PreToolUse").exists();
    Run {
        output,
        event_marked,
        tree_unchanged: before == after,
    }
}

fn assert_silent_pass(run: &Run) {
    assert_eq!(run.output.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&run.output.stdout), "");
    assert_eq!(String::from_utf8_lossy(&run.output.stderr), "");
    assert!(run.tree_unchanged);
}

#[test]
fn registered_guard_undeclared_is_silent() {
    // The built launcher in a project without a declaration: not admitted, so silent.
    let run = run_registered(Binary::Built, &[]);
    assert_silent_pass(&run);
    // Positive control with the same binaries: a project whose declaration serves the guard
    // reaches the guard rules through the registered command and gets the worker's verdict.
    let protocol: Value =
        serde_json::from_str(include_str!("fixtures/guard-worker/cases.json")).unwrap();
    let setup: Vec<(String, String)> = protocol["admitted_setup"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(path, text)| (path.clone(), text.as_str().unwrap().to_owned()))
        .collect();
    let case = protocol["cases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|case| case["id"] == "guard-refusal")
        .unwrap();
    let run = run_in(
        Binary::Built,
        &[],
        &setup,
        case["stdin"].as_str().unwrap().as_bytes(),
    );
    let verdict = &case["verdict"];
    assert_eq!(
        run.output.status.code().map(i64::from),
        verdict["status"].as_i64()
    );
    assert_eq!(
        String::from_utf8_lossy(&run.output.stdout),
        verdict["stdout"].as_str().unwrap()
    );
    assert_eq!(
        // The frozen verdict is older than the last line of a refusal.
        guard_answer::without_hint(&String::from_utf8_lossy(&run.output.stderr)),
        verdict["stderr"].as_str().unwrap()
    );
    assert!(!run.event_marked);
}

#[test]
fn registered_guard_absent_linked_disabled_pass() {
    type Env = &'static [(&'static str, &'static str)];
    let cases: [(&str, Binary, Env); 5] = [
        ("absent", Binary::Absent, &[]),
        ("linked", Binary::Linked, &[]),
        ("not executable", Binary::NotExecutable, &[]),
        ("disabled", Binary::Stub, &[("MIR_NATIVE_HOOKS", "0")]),
        ("warmup fails", Binary::Stub, &[("STUB_WARMUP", "1")]),
    ];
    for (label, binary, env) in cases {
        let run = run_registered(binary, env);
        assert_silent_pass(&run);
        assert!(!run.event_marked, "{label}: the event reached the binary");
    }
}

#[test]
fn registered_guard_relays_status_2() {
    let run = run_registered(
        Binary::Stub,
        &[("STUB_STATUS", "2"), ("STUB_ERR", "denied: synthetic")],
    );
    assert_eq!(run.output.status.code(), Some(2));
    assert_eq!(
        String::from_utf8_lossy(&run.output.stderr),
        "denied: synthetic\n"
    );
    assert_eq!(String::from_utf8_lossy(&run.output.stdout), "");
    for status in ["64", "126", "127"] {
        let run = run_registered(Binary::Stub, &[("STUB_STATUS", status)]);
        assert_silent_pass(&run);
        assert!(run.event_marked, "status {status}: the event call ran");
    }
}
