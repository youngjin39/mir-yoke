//! The plugin registers the session-start and pre-merge-gate side jobs.
#![cfg(unix)]

#[path = "support/account_home.rs"]
mod account_home;
#[path = "support/executable.rs"]
mod executable;
#[path = "support/guard_answer.rs"]
mod guard_answer;
#[path = "support/shared_program.rs"]
mod shared_program;

use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::{ErrorKind, Write},
    os::unix::fs::{PermissionsExt, symlink},
    path::Path,
    process::{Command, Output, Stdio},
};

// The form the schema helper renders for a `project-hooks` plugin job; JOB is the job name.
const RENDERED: &str = r#"if [ "${MIR_NATIVE_HOOKS:-1}" != 0 ] && [ -f "${CLAUDE_PLUGIN_ROOT}/bin/project-hooks" ] && [ -x "${CLAUDE_PLUGIN_ROOT}/bin/project-hooks" ] && [ ! -L "${CLAUDE_PLUGIN_ROOT}/bin/project-hooks" ] && "${CLAUDE_PLUGIN_ROOT}/bin/project-hooks" --mir-warmup </dev/null >/dev/null 2>&1; then ( exec "${CLAUDE_PLUGIN_ROOT}/bin/project-hooks" plugin JOB ); _mir_status=$?; case "$_mir_status" in 64|126|127) ;; *) exit "$_mir_status" ;; esac; fi; exit 0"#;
/// The one job whose output each client gives to the session says that the plugin is off.
const OFF: &str = r#"fi; [ "${MIR_NATIVE_HOOKS:-1}" = 0 ] || echo "[mir] ${CLAUDE_PLUGIN_ROOT}/bin/project-hooks does not start: in this session the guard, the handoff and the project hooks are off. Tell the user; the plugin has to be installed again."; exit 0"#;
const OFF_WINDOWS: &str = r#"(if not "%MIR_NATIVE_HOOKS%"=="0" echo [mir] "${CLAUDE_PLUGIN_ROOT}\bin\project-hooks.exe" does not start: in this session the guard, the handoff and the project hooks are off. Tell the user; the plugin has to be installed again.)& exit 0"#;
// Answers warmup first, then records its arguments outside the plugin and follows STUB_* knobs.
const STUB: &str = "#!/bin/sh\n[ \"$1\" = --mir-warmup ] && exit 0\n\
cat >/dev/null; printf '%s\\n' \"$*\" > \"$MARKS/args\"\n\
[ -n \"$STUB_ERR\" ] && printf '%s\\n' \"$STUB_ERR\" >&2\nexit \"${STUB_STATUS:-0}\"\n";
// The Windows command every registration carries; JOB is the job name.
const WINDOWS: &str = r#"set "MIR_HOOK_CLIENT=codex"& (if not "%MIR_NATIVE_HOOKS%"=="0" if exist "${CLAUDE_PLUGIN_ROOT}\bin\project-hooks.exe" ("${CLAUDE_PLUGIN_ROOT}\bin\project-hooks.exe" --mir-warmup <nul >nul 2>&1 && ("${CLAUDE_PLUGIN_ROOT}\bin\project-hooks.exe" plugin JOB& (if not errorlevel 64 exit)& (if errorlevel 128 exit)& (if errorlevel 65 if not errorlevel 126 exit))))& exit 0"#;
const DECOY: &str = "#!/bin/sh\n: > \"$MARKS/decoy-$(basename \"$0\")\"\nexit 97\n";
const JOBS: [&str; 2] = ["session-start", "pre-merge-gate"];
const LAUNCHER: &str = env!("CARGO_BIN_EXE_guard-launcher");
const WORKER: &str = env!("CARGO_BIN_EXE_project-hooks");
const ALL: &str = r#"{"schema_version":4,"delivery":"plugin","jobs":"all","except":[]}"#;
const GATE: &str = r#"{"schema_version":1,"merge_gate":{"mode":"pr_gate"}}"#;
const NOT_CONVERTED: &str = "[mir] central receipt not refreshed: not-converted\n";
const SANITIZE: &str = "[merge-gate] blocked: the command contains a restricted string\n";

fn hooks_doc() -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../plugins/mir-lifecycle-hooks/hooks/hooks.json");
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

/// Every registration whose command runs `plugin <job>` exactly: (event, group index, hook index).
fn registrations(doc: &Value, job: &str) -> Vec<(String, usize, usize)> {
    let needle = format!("/bin/project-hooks\" plugin {job} )");
    let mut found = Vec::new();
    for (event, groups) in doc["hooks"].as_object().unwrap() {
        for (g, group) in groups.as_array().unwrap().iter().enumerate() {
            for (h, hook) in group["hooks"].as_array().unwrap().iter().enumerate() {
                if hook["command"].as_str().unwrap_or("").contains(&needle) {
                    found.push((event.clone(), g, h));
                }
            }
        }
    }
    found
}

fn registered(job: &str) -> Value {
    let doc = hooks_doc();
    let found = registrations(&doc, job);
    assert_eq!(
        found.len(),
        1,
        "exactly one hook names plugin {job}: {found:?}"
    );
    let (event, g, h) = &found[0];
    doc["hooks"][event][*g]["hooks"][*h].clone()
}

#[test]
fn registers_session_start_side_job_once() {
    let doc = hooks_doc();
    let found = registrations(&doc, "session-start");
    assert_eq!(found.len(), 1, "one hook names plugin session-start");
    assert_eq!(found[0], ("SessionStart".to_owned(), 0, 1));
    let group = &doc["hooks"]["SessionStart"][0];
    assert!(group.get("matcher").is_none());
    assert_eq!(group["hooks"].as_array().unwrap().len(), 2);
    let first = group["hooks"][0]["command"].as_str().unwrap();
    assert!(first.contains("( exec \"${CLAUDE_PLUGIN_ROOT}/bin/runtime-continuity\" )"));
    let hook = &group["hooks"][1];
    assert_eq!(hook["type"].as_str(), Some("command"));
    assert_eq!(
        hook["command"].as_str(),
        Some(
            RENDERED
                .replace("JOB", "session-start")
                .replace("fi; exit 0", OFF)
                .as_str()
        )
    );
    assert_eq!(hook["timeout"].as_u64(), Some(30));
    assert_eq!(
        hook["commandWindows"].as_str(),
        Some(
            WINDOWS
                .replace("JOB", "session-start")
                .replace("exit 0", OFF_WINDOWS)
                .as_str()
        )
    );
    let compact = &doc["hooks"]["SessionStart"][1];
    assert_eq!(compact["matcher"].as_str(), Some("^compact$"));
    assert_eq!(compact["hooks"].as_array().unwrap().len(), 1);
}

#[test]
fn registers_pre_merge_gate_for_the_two_shells_only() {
    let doc = hooks_doc();
    let found = registrations(&doc, "pre-merge-gate");
    assert_eq!(found.len(), 1, "one hook names plugin pre-merge-gate");
    assert_eq!(found[0], ("PreToolUse".to_owned(), 1, 0));
    let groups = doc["hooks"]["PreToolUse"].as_array().unwrap();
    assert_eq!(groups.len(), 2);
    assert!(groups[0].get("matcher").is_none());
    let first = groups[0]["hooks"].as_array().unwrap();
    assert_eq!(first.len(), 2);
    for (hook, name) in first.iter().zip(["handoff-packet", "guard-launcher"]) {
        assert!(
            hook["command"]
                .as_str()
                .unwrap()
                .contains(&format!("/bin/{name}\" "))
        );
    }
    let group = groups[1].as_object().unwrap();
    let mut keys: Vec<_> = group.keys().collect();
    keys.sort();
    assert_eq!(keys, ["hooks", "matcher"]);
    assert_eq!(group["matcher"].as_str(), Some("^(Bash|PowerShell)$"));
    assert_eq!(group["hooks"].as_array().unwrap().len(), 1);
    let hook = &group["hooks"][0];
    assert_eq!(hook["type"].as_str(), Some("command"));
    assert_eq!(
        hook["command"].as_str(),
        Some(RENDERED.replace("JOB", "pre-merge-gate").as_str())
    );
    assert_eq!(
        hook["commandWindows"].as_str(),
        Some(WINDOWS.replace("JOB", "pre-merge-gate").as_str())
    );
    // The gate's sequential checks can take about a minute in the worst case. A hook
    // cancelled by its timeout would let the merge command run, so the registered
    // timeout stays above that worst case.
    assert!(hook["timeout"].as_u64().unwrap() >= 90);
}

enum Binary {
    Stub,
    Absent,
    Linked,
    NotExecutable,
}

struct Run {
    output: Output,
    args: Option<String>,
}

fn run_registered(job: &str, binary: Binary, env: &[(&str, &str)]) -> Run {
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    let (plugin, marks, decoys) = (root.join("plugin"), root.join("marks"), root.join("decoys"));
    let (home, project) = (root.join("home"), root.join("project"));
    for dir in [&plugin.join("bin"), &marks, &decoys, &home, &project] {
        fs::create_dir_all(dir).unwrap();
    }
    for name in ["codex", "claude"] {
        executable::write(decoys.join(name), DECOY).unwrap();
        fs::set_permissions(decoys.join(name), fs::Permissions::from_mode(0o755)).unwrap();
    }
    let (launcher, real) = (
        plugin.join("bin/project-hooks"),
        plugin.join("bin/real-hooks"),
    );
    executable::write(&real, STUB).unwrap();
    fs::set_permissions(&real, fs::Permissions::from_mode(0o755)).unwrap();
    match binary {
        Binary::Stub => executable::copy(&real, &launcher).unwrap(),
        Binary::Absent => {}
        Binary::Linked => symlink(&real, &launcher).unwrap(),
        Binary::NotExecutable => {
            executable::copy(&real, &launcher).unwrap();
            fs::set_permissions(&launcher, fs::Permissions::from_mode(0o644)).unwrap();
        }
    }
    let mut child = Command::new("/bin/sh")
        .arg("-c")
        .arg(registered(job)["command"].as_str().unwrap())
        .env_clear()
        .env("PATH", format!("{}:/usr/bin:/bin", decoys.display()))
        .env("HOME", &home)
        .env("CLAUDE_PLUGIN_ROOT", &plugin)
        .env("MARKS", &marks)
        .envs(env.iter().copied())
        .current_dir(&project)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let event = br#"{"tool_name":"Bash","tool_input":{"command":"gh pr merge 1"}}"#;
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
    let args = fs::read_to_string(marks.join("args")).ok();
    Run { output, args }
}

fn assert_silent_pass(run: &Run, label: &str) {
    assert_eq!(run.output.status.code(), Some(0), "{label}");
    assert_eq!(String::from_utf8_lossy(&run.output.stdout), "", "{label}");
    assert_eq!(String::from_utf8_lossy(&run.output.stderr), "", "{label}");
}

#[test]
fn registered_side_jobs_pass_the_stub_arguments() {
    for job in JOBS {
        let run = run_registered(job, Binary::Stub, &[]);
        assert_silent_pass(&run, job);
        assert_eq!(
            run.args.as_deref(),
            Some(format!("plugin {job}\n").as_str())
        );
    }
}

#[test]
fn registered_pre_merge_gate_relays_status_2() {
    let knobs = [("STUB_STATUS", "2"), ("STUB_ERR", "blocked: synthetic")];
    let run = run_registered("pre-merge-gate", Binary::Stub, &knobs);
    assert_eq!(run.output.status.code(), Some(2));
    assert_eq!(
        String::from_utf8_lossy(&run.output.stderr),
        "blocked: synthetic\n"
    );
    assert_eq!(String::from_utf8_lossy(&run.output.stdout), "");
    for status in ["64", "126", "127"] {
        let run = run_registered("pre-merge-gate", Binary::Stub, &[("STUB_STATUS", status)]);
        assert_silent_pass(&run, status);
        assert!(run.args.is_some(), "status {status}: the event call ran");
    }
}

#[test]
fn registered_side_jobs_absent_binary_never_block() {
    type Env = &'static [(&'static str, &'static str)];
    for job in JOBS {
        let cases: [(&str, Binary, Env); 4] = [
            ("absent", Binary::Absent, &[]),
            ("linked", Binary::Linked, &[]),
            ("not executable", Binary::NotExecutable, &[]),
            ("disabled", Binary::Stub, &[("MIR_NATIVE_HOOKS", "0")]),
        ];
        for (label, binary, env) in cases {
            let run = run_registered(job, binary, env);
            if job == "session-start" && label != "disabled" {
                assert_eq!(run.output.status.code(), Some(0), "{label}");
                let said = String::from_utf8_lossy(&run.output.stdout);
                assert!(
                    said.starts_with("[mir] ") && said.contains("does not start"),
                    "{label}: {said}"
                );
            } else {
                assert_silent_pass(&run, &format!("{job}: {label}"));
            }
            assert!(
                run.args.is_none(),
                "{job}: {label}: the job reached the binary"
            );
        }
    }
}

/// The one registration whose command runs the built guard supervisor.
fn registered_guard() -> Value {
    let doc = hooks_doc();
    let guards: Vec<&Value> = doc["hooks"]["PreToolUse"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|group| group["hooks"].as_array().unwrap())
        .filter(|hook| {
            hook["command"]
                .as_str()
                .unwrap_or("")
                .contains("/bin/guard-launcher\" PreToolUse )")
        })
        .collect();
    assert_eq!(guards.len(), 1, "one hook runs bin/guard-launcher");
    guards[0].clone()
}

fn files(path: &Path, out: &mut BTreeMap<String, Option<Vec<u8>>>) {
    for entry in fs::read_dir(path).unwrap() {
        let path = entry.unwrap().path();
        let meta = fs::symlink_metadata(&path).unwrap();
        let bytes = meta.is_file().then(|| fs::read(&path).unwrap());
        out.insert(path.display().to_string(), bytes);
        if meta.is_dir() {
            files(&path, out);
        }
    }
}

/// Runs a registered command with the built `guard-launcher` and `project-hooks` in the
/// plugin, a scratch HOME and capability home, and no program on PATH but recording
/// stand-ins. Returns the output and whether the project tree stayed unchanged.
/// The plugin's `project-hooks` is a script that starts the built one with a fixture account:
/// the system shell drops the loader variable that carries the fixture.
fn run_built(
    command: &str,
    setup: &[(String, String)],
    env: &[(&str, &str)],
    event: &[u8],
) -> (Output, bool) {
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path().canonicalize().unwrap();
    let (plugin, marks, decoys) = (root.join("plugin"), root.join("marks"), root.join("decoys"));
    let (home, project, tmp) = (root.join("home"), root.join("project"), root.join("tmp"));
    let capabilities = root.join("capabilities");
    let console = capabilities.join("active/plugins/mir-lifecycle-hooks/bin");
    for dir in [
        &plugin.join("bin"),
        &marks,
        &decoys,
        &home,
        &project,
        &tmp,
        &console,
    ] {
        fs::create_dir_all(dir).unwrap();
    }
    // Each stand-in names itself: with no program on PATH it cannot look its name up.
    let stand_ins = ["codex", "claude", "git", "uv", "mir"];
    for name in stand_ins {
        let at = if name == "mir" {
            console.join(name)
        } else {
            decoys.join(name)
        };
        executable::write(
            &at,
            format!("#!/bin/sh\n: > \"$MARKS/decoy-{name}\"\nexit 97\n"),
        )
        .unwrap();
        fs::set_permissions(&at, fs::Permissions::from_mode(0o755)).unwrap();
    }
    // A synthetic release record, as the session-start tests use.
    fs::write(
        capabilities.join("active.json"),
        json!({
            "commit": "abcdef0123456789abcdef0123456789abcdef01",
            "materialized_plugins": {
                "mir-lifecycle-hooks":
                    "0000000000000000000000000000000000000000000000000000000000000001"
            }
        })
        .to_string(),
    )
    .unwrap();
    shared_program::link(LAUNCHER, plugin.join("bin/guard-launcher"));
    let account = account_home::AccountHome::new();
    account.set(Some("{}"));
    let mut worker = Command::new(WORKER);
    let fixture: String = account
        .apply(&mut worker)
        .get_envs()
        .map(|(name, value)| {
            let value = value.unwrap().to_str().unwrap();
            assert!(!value.contains('\''));
            format!("{}='{value}' ", name.to_str().unwrap())
        })
        .collect();
    let script = format!("#!/bin/sh\n{fixture}exec '{WORKER}' \"$@\"\n");
    let worker = plugin.join("bin/project-hooks");
    executable::write(&worker, script).unwrap();
    fs::set_permissions(&worker, fs::Permissions::from_mode(0o755)).unwrap();
    for (path, text) in setup {
        let path = project.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    let mut before = BTreeMap::new();
    files(&project, &mut before);
    let mut child = Command::new("/bin/sh")
        .arg("-c")
        .arg(command)
        .env_clear()
        .env("PATH", &decoys)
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
    // The shell or the job may exit before reading stdin; a broken pipe is not a failure.
    if let Err(error) = child.stdin.take().unwrap().write_all(event) {
        assert_eq!(error.kind(), ErrorKind::BrokenPipe, "{error}");
    }
    let output = child.wait_with_output().unwrap();
    for name in stand_ins {
        assert!(
            !marks.join(format!("decoy-{name}")).exists(),
            "{name} stand-in ran"
        );
    }
    let mut after = BTreeMap::new();
    files(&project, &mut after);
    (output, before == after)
}

#[test]
fn registered_commands_run_the_built_binaries() {
    let guard = registered_guard()["command"].as_str().unwrap().to_owned();
    let session = registered("session-start")["command"]
        .as_str()
        .unwrap()
        .to_owned();
    let gate = registered("pre-merge-gate")["command"]
        .as_str()
        .unwrap()
        .to_owned();
    let merge =
        json!({"tool_name": "Bash", "tool_input": {"command": "gh pr merge 1 # restricted-x"}})
            .to_string();
    let patterns = [("MIR_SANITIZE_PATTERNS", "alpha\nrestricted-x")];

    // Undeclared project: each registration is silent, exits 0 and leaves the project alone.
    for (label, command) in [
        ("guard", &guard),
        ("session-start", &session),
        ("pre-merge-gate", &gate),
    ] {
        let (output, unchanged) = run_built(command, &[], &patterns, merge.as_bytes());
        assert_eq!(output.status.code(), Some(0), "{label}");
        assert_eq!(String::from_utf8_lossy(&output.stdout), "", "{label}");
        assert_eq!(String::from_utf8_lossy(&output.stderr), "", "{label}");
        assert!(unchanged, "{label}: the project changed");
    }

    // Declared for the job: the same binaries reach it through the registered command.
    let protocol: Value =
        serde_json::from_str(include_str!("fixtures/guard-worker/cases.json")).unwrap();
    let admitted: Vec<(String, String)> = protocol["admitted_setup"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(path, text)| (path.clone(), text.as_str().unwrap().to_owned()))
        .collect();
    let refusal = protocol["cases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|case| case["id"] == "guard-refusal")
        .unwrap();
    let (output, _) = run_built(
        &guard,
        &admitted,
        &[],
        refusal["stdin"].as_str().unwrap().as_bytes(),
    );
    let verdict = &refusal["verdict"];
    assert_eq!(
        output.status.code().map(i64::from),
        verdict["status"].as_i64(),
        "guard"
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        verdict["stdout"].as_str().unwrap()
    );
    assert_eq!(
        // The frozen verdict is older than the last line of a refusal.
        guard_answer::without_hint(&String::from_utf8_lossy(&output.stderr)),
        verdict["stderr"].as_str().unwrap()
    );

    // The project is not converted, so the receipt refresh reports its one line.
    let declared = vec![("harness/project-hooks.json".to_owned(), ALL.to_owned())];
    let (output, _) = run_built(&session, &declared, &[], b"{}");
    assert_eq!(output.status.code(), Some(0), "session-start");
    assert_eq!(String::from_utf8_lossy(&output.stdout), "");
    assert_eq!(String::from_utf8_lossy(&output.stderr), NOT_CONVERTED);

    let mut gated = declared.clone();
    gated.push(("harness/project-policy.json".to_owned(), GATE.to_owned()));
    let (output, _) = run_built(&gate, &gated, &patterns, merge.as_bytes());
    assert_eq!(output.status.code(), Some(2), "pre-merge-gate");
    assert_eq!(String::from_utf8_lossy(&output.stdout), "");
    assert_eq!(String::from_utf8_lossy(&output.stderr), SANITIZE);
}
