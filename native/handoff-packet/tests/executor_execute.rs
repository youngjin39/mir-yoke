//! `execute` through the program: a real bridge, a provider that answers from this machine, and
//! the registry and the ledger that stay behind.
use regex::Regex;
use serde_json::{Value, json};
use std::{fs, process::Output};

#[path = "support/executor_home.rs"]
mod executor_home;
use executor_home::{Home, PYTHON, answer, wait};

const EXECUTE: [&str; 7] = [
    "execute",
    "--change-id",
    "fixture",
    "--category",
    "unit",
    "--codex-args",
    "exec 'offline fixture'",
];
/// Hooks that write their order down. One of them says when the module was imported.
const HOOKS: &str = "import json
from contextlib import contextmanager
from pathlib import Path
root = Path(__file__).resolve().parents[2]
(root / 'hook-imported').touch()
def record(value):
    with (root / 'hook-events').open('a', encoding='utf-8') as stream:
        stream.write(json.dumps(value, sort_keys=True) + '\\n')
def pre_execute(args, repo_root):
    record('pre_execute')
@contextmanager
def writer_scope(repo_root):
    record('writer_enter')
    try:
        yield
    finally:
        record('writer_exit')
";
const AFTER_CALL: &str = "def after_provider_call(result, metadata):
    assert metadata.pop('elapsed_seconds') >= 0
    record({'after_provider_call': metadata})
";

/// What one run left, with its paths, ids, times and durations replaced.
fn snapshot(home: &Home, output: &Output) -> Value {
    let clean = |text: &str| {
        let mut text = text.to_owned();
        for (path, token) in [(&home.launcher, "<codex>"), (&home.root, "<root>")] {
            let path = path.to_str().unwrap();
            text = text
                .replace(&path.replace('\\', "\\\\"), token)
                .replace(path, token);
        }
        let text = Regex::new(r"duration=\d+\.\d+s")
            .unwrap()
            .replace_all(&text, "duration=<duration>s");
        Regex::new(r"\[BACKGROUND\] job_id=[0-9a-f]{32}")
            .unwrap()
            .replace_all(&text, "[BACKGROUND] job_id=<job-id>")
            .into_owned()
    };
    let mut jobs = home.jobs();
    for job in &mut jobs {
        for (key, token) in [
            ("job_id", "<job-id>"),
            ("started_at", "<timestamp>"),
            ("completed_at", "<timestamp>"),
            ("duration_seconds", "<duration>"),
            ("repo_root", "<root>"),
        ] {
            if !job[key].is_null() {
                job[key] = json!(token);
            }
        }
    }
    let lines = |name: &str| -> Vec<String> {
        let text = if home.has(name) {
            home.read(name)
        } else {
            String::new()
        };
        text.lines().map(str::to_owned).collect()
    };
    let (stdout, stderr, code) = answer(output);
    json!({
        "stdout": clean(&stdout),
        "stderr": clean(&stderr),
        "code": code,
        "ledger": clean(&home.read("tasks/tdd.json").replace("\r\n", "\n")),
        "jobs": jobs,
        "provider_methods": lines("provider-methods"),
        "hook_events": lines("hook-events").iter()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect::<Vec<Value>>(),
    })
}

/// The names of the hooks that ran.
fn events(home: &Home) -> String {
    home.read("hook-events").replace(['"', '\n', '\r'], " ")
}

fn recorded() -> Value {
    serde_json::from_str(include_str!(
        "../../../tests/fixtures/executor_execute.json"
    ))
    .unwrap()
}

/// The arguments of a recorded case, after its home has the hooks and settings of that case.
fn prepare(home: &Home, case: &str) -> Vec<&'static str> {
    match case {
        "hook_order" => home.local(&format!("{HOOKS}{AFTER_CALL}")),
        "pre_execute_refusal" => home.local(&format!("{HOOKS}{AFTER_CALL}").replace(
            "    record('pre_execute')\n",
            "    record('pre_execute')\n    raise ValueError('offline local refusal')\n",
        )),
        "ledger_revalidation" => home.local(
            "from pathlib import Path
def after_provider_call(result, metadata):
    path = Path(__file__).resolve().parents[2] / 'tasks/tdd.json'
    text = path.read_text(encoding='utf-8')
    path.write_text(text.replace('planned', 'not_applicable'), encoding='utf-8')
",
        ),
        "validate_brief_raises" => {
            home.local("def validate_brief(*args):\n    raise ValueError('unexpected')\n");
        }
        "provider_replacement" => home.local(
            "from tools.mir_executor.executor import SubprocessResult
def after_provider_call(result, metadata):
    assert (metadata['attempt'], metadata['model']) == (1, 'offline-fixture')
    return SubprocessResult(7, 'replacement output', 'budget exceeded', 0.0,
                            ['fixture-replacement'])
",
        ),
        "cancel_before_start" => home.local(
            "from tools.mir_executor.jobs import JobRegistry
def on_job_event(event, payload):
    if event == 'job_inserted':
        registry = JobRegistry(payload['jobs_db'])
        registry.cancel(payload['job_id'])
        registry.close()
",
        ),
        "input_limit" | "input_file_limit" => home.configure(json!({"input_limit_bytes": 4})),
        "timeout_range" => home.configure(json!({"timeout_seconds_range": [2, 5]})),
        _ => (),
    }
    let mut args = EXECUTE.to_vec();
    match case {
        "missing_identity" => drop(args.drain(1..5)),
        "partial_identity" => drop(args.drain(3..5)),
        "unknown_change" => args[2] = "missing",
        "codex_args_file" | "input_file_limit" => {
            args[5..].copy_from_slice(&["--codex-args-file", "prompt.txt"]);
        }
        "timeout" | "timeout_range" => args.extend(["--timeout", "1"]),
        "async_success" => args.push("--async"),
        "background_success" | "cancel_before_start" => args.push("--background"),
        _ => (),
    }
    args
}

#[test]
fn every_recorded_execution_is_repeated() {
    let record = recorded();
    let cases = record.as_object().unwrap();
    assert_eq!(cases.len(), 18);
    for (case, expected) in cases {
        let home = Home::new();
        let args = prepare(&home, case);
        let mode = if matches!(case.as_str(), "error" | "timeout") {
            case
        } else {
            "success"
        };
        let output = home
            .program(&args)
            .env("EXECUTE_FIXTURE_MODE", mode)
            .output()
            .unwrap();
        assert_eq!(&snapshot(&home, &output), expected, "{case}");
    }
}

#[test]
fn a_background_run_gives_its_id_before_the_provider_ends() {
    let home = Home::new();
    let args = prepare(&home, "background_success");
    let stdout = home.root.join("stdout");
    let mut process = home
        .program(&args)
        .env("EXECUTE_FIXTURE_GATE", "1")
        .stdout(fs::File::create(&stdout).unwrap())
        .spawn()
        .unwrap();
    wait("the provider", || home.has("provider-started"));
    let line = fs::read_to_string(&stdout).unwrap();
    let id = line.trim().strip_prefix("[BACKGROUND] job_id=");
    let [job] = &home.jobs()[..] else {
        panic!("one job")
    };
    assert_eq!(
        (id, &job["status"]),
        (job["job_id"].as_str(), &json!("running"))
    );
    home.write("provider-release", "");
    let output = Output {
        status: process.wait().unwrap(),
        stdout: fs::read(&stdout).unwrap(),
        stderr: Vec::new(),
    };
    assert_eq!(snapshot(&home, &output), recorded()["background_success"]);
}

/// A repository with one commit and the arguments of a delegated run that may change `code.txt`.
fn delegate(home: &Home) -> Vec<&'static str> {
    home.configure(json!({"verifiers": {"offline": [&*PYTHON, "-c", "pass"]}}));
    home.write("brief.json", r#"{"expanded_goal":"offline fixture"}"#);
    home.write(".gitignore", "*\n!code.txt\n!.gitignore\n");
    home.write("code.txt", "initial\n");
    home.git(&["config", "user.name", "Fixture"]);
    home.git(&["config", "user.email", "fixture@example.invalid"]);
    home.git(&["add", "code.txt", ".gitignore"]);
    home.git(&["commit", "-qm", "offline fixture"]);
    vec![
        "execute",
        "--dispatch",
        "--dispatch-brief",
        "brief.json",
        "--model",
        "offline-fixture",
        "--reasoning-effort",
        "medium",
        "--allow-path",
        "code.txt",
        "--verify-cmd",
        "offline",
        "--artifacts-dir",
        "artifacts",
    ]
}

/// No hook module was imported, no job was stored and no provider was started.
fn untouched(home: &Home) -> bool {
    [
        "hook-imported",
        "hook-events",
        "provider-started",
        "tasks/jobs.db",
    ]
    .iter()
    .all(|name| !home.has(name))
}

#[test]
fn a_run_is_claimed_before_its_first_effect() {
    let home = Home::new();
    home.local(
        "from pathlib import Path\nimport os
Path(__file__).with_name('claimed').write_text(
    Path(os.environ['MIR_EXECUTOR_OWNED_RECEIPT']).read_text())\n",
    );
    let receipt = home.root.join("receipt");
    let mut command = home.program(&EXECUTE);
    let output = command
        .env("MIR_EXECUTOR_OWNED_RECEIPT", &receipt)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(home.read("tools/mir_executor/claimed"), "owned");
    // Without a claim the caller may still choose another executor, so nothing may have happened.
    for delegated in [false, true] {
        let home = Home::new();
        home.local(HOOKS);
        let args = if delegated {
            delegate(&home)
        } else {
            EXECUTE.to_vec()
        };
        let mut command = home.program(&args);
        let output = command
            .env("MIR_EXECUTOR_OWNED_RECEIPT", &home.root)
            .output()
            .unwrap();
        assert_eq!(
            answer(&output),
            (String::new(), String::new(), 64),
            "{args:?}"
        );
        assert!(untouched(&home), "{args:?}");
    }
}

#[test]
fn a_wrong_argument_imports_no_hook() {
    let home = Home::new();
    home.local(HOOKS);
    let (stdout, stderr, code) = answer(&home.program(&["execute", "--unknown"]).output().unwrap());
    assert_eq!((stdout.as_str(), code), ("", 2));
    assert!(
        stderr.contains("error: unrecognized arguments:"),
        "{stderr}"
    );
    assert!(untouched(&home));
}

#[test]
fn a_failure_of_the_hooks_ends_the_run() {
    let head = "from pathlib import Path
root = Path(__file__).resolve().parents[2]
def effect():
    with (root / 'effects').open('a') as stream:
        stream.write('once')
";
    let hook = "def pre_execute(args, repo_root):\n    effect()\n";
    for (source, reason) in [
        (
            "effect()\nraise RuntimeError('offline import refusal')\n".to_owned(),
            "local bridge protocol: unexpected end of frame",
        ),
        (
            "effect()\nglobals()['register_' + 'execute_options'] = lambda parser: None\n".into(),
            "local import dynamically registered execute options; native ownership is final, \
             invoke Python explicitly",
        ),
        (
            format!("{hook}    args.dispatch = True\n"),
            "pre_execute selected an unsupported native execution path",
        ),
        (
            format!("{hook}    args.repo_root = root / 'other'\n"),
            "pre_execute redirected the native execution root; refusing after admission",
        ),
    ] {
        let home = Home::new();
        home.local(&format!("{head}{source}"));
        let ledger = home.read("tasks/tdd.json");
        let (stdout, stderr, code) = answer(&home.program(&EXECUTE).output().unwrap());
        assert_eq!((stdout.as_str(), code), ("", 1), "{source}");
        assert_eq!(
            stderr.lines().last(),
            Some(&*format!("[mir_executor] {reason}"))
        );
        assert_eq!(home.read("effects"), "once", "{source}");
        assert_eq!(home.read("tasks/tdd.json"), ledger, "{source}");
        assert!(untouched(&home), "{source}");
    }
}

#[test]
fn a_missing_agent_is_refused_between_the_writer_hooks() {
    // The brief names the agent, or the project's own check of the brief does.
    for by_hook in [false, true] {
        let home = Home::new();
        let args = delegate(&home);
        if by_hook {
            home.local(&format!(
                "{HOOKS}def validate_brief(*args):\n    return {{'target_agent': 'offline-agent'}}\n"
            ));
        } else {
            home.local(HOOKS);
            home.write(
                "brief.json",
                r#"{"expanded_goal":"offline fixture","target_agent":"offline-agent"}"#,
            );
        }
        let output = home.program(&args).output().unwrap();
        let refusal = "[mir_executor] DispatchBrief error: no definition for target agent \
                       'offline-agent'\n";
        assert_eq!(
            answer(&output),
            (String::new(), refusal.into(), 1),
            "{by_hook}"
        );
        assert_eq!(events(&home), " writer_enter   pre_execute   writer_exit  ");
        assert!(!home.has("provider-started") && !home.has("tasks/jobs.db"));
    }
}

/// A home whose configuration declares a native policy, without a word about its hooks.
fn declared() -> Home {
    let home = Home::new();
    home.configure(json!({"native_policy": {"version": 1, "agent_route": {
        "source": "codex", "criteria": "declared", "backend": "policy",
        "sandbox": "read_only", "invalid_lock": "empty"}}}));
    home
}

#[test]
fn a_declared_policy_leaves_the_other_hooks_and_every_failure_final() {
    let home = declared();
    home.local(HOOKS);
    let output = home.program(&EXECUTE).output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(events(&home), " writer_enter   pre_execute   writer_exit  ");
    let refused = |home: &Home, interpreter: &std::path::Path, reason: &str| {
        let mut command = home.program(&EXECUTE);
        let output = command
            .env("MIR_EXECUTOR_PYTHON", interpreter)
            .output()
            .unwrap();
        let (stdout, stderr, code) = answer(&output);
        assert_eq!((stdout.as_str(), code), ("", 1));
        assert!(
            stderr.starts_with(&format!("[mir_executor] {reason}")),
            "{stderr}"
        );
        assert!(untouched(home), "{reason}");
    };
    let home = declared();
    fs::create_dir(home.root.join("tools/mir_executor/local.py")).unwrap();
    refused(&home, &PYTHON, "native local policy configuration error: ");
    let home = declared();
    home.local(HOOKS);
    refused(&home, &home.root.join("no-python"), "local bridge I/O: ");
    #[cfg(unix)]
    {
        let silent = home.root.join("silent");
        executor_home::script(&silent, "#!/bin/sh\nexit 0\n");
        refused(
            &home,
            &silent,
            "local bridge protocol: unexpected end of frame\n",
        );
    }
}

#[test]
fn a_resume_without_an_interpreter_or_with_unreadable_hooks_is_declined() {
    for (reason, unreadable) in [
        ("resume Python interpreter lookup", false),
        ("resume local source read", true),
    ] {
        let home = declared();
        let registry = handoff_packet::executor_registry::JobRegistry::open(
            &home.root.join("tasks").join("jobs.db"),
        )
        .unwrap();
        home.write("brief.json", r#"{"expanded_goal":"offline fixture"}"#);
        registry
            .insert(&json!({"job_id": "saved", "repo_root": home.root,
            "change_id": "fixture", "category": "unit", "codex_args": ["exec", "fixture"],
            "dispatch_brief_path": home.root.join("brief.json"), "execution_backend": "codex",
            "timeout_seconds": 600, "status": "failed", "started_at": "fixture",
            "allow_harness_self_modify": false, "resume_count": 0, "cancel_requested": false}))
            .unwrap();
        drop(registry);
        if unreadable {
            fs::create_dir(home.root.join("tools/mir_executor/local.py")).unwrap();
        } else {
            home.local(HOOKS);
        }
        let trace = home.root.join("trace");
        let mut command = home.program(&["resume", "--job-id", "saved"]);
        let output = command
            .env("MIR_EXECUTOR_PYTHON", home.root.join("no-python"))
            .env("MIR_EXECUTOR_DECLINE_TRACE", &trace)
            .output()
            .unwrap();
        assert_eq!(
            answer(&output),
            (String::new(), String::new(), 64),
            "{reason}"
        );
        let trace = fs::read_to_string(trace).unwrap();
        assert!(
            trace.trim_end().ends_with(&format!(": {reason}")),
            "{trace}"
        );
        assert_eq!(home.jobs()[0]["resume_count"], 0);
        assert!(!home.has("hook-imported"));
    }
}

#[cfg(unix)]
mod interrupted {
    use super::*;
    use std::os::unix::process::CommandExt;

    /// Ends everything that the program started, also when an assertion fails.
    struct Group(i32);
    impl Drop for Group {
        fn drop(&mut self) {
            // SAFETY: the group was made for this child and is not used by any other test.
            unsafe { libc::killpg(self.0, libc::SIGKILL) };
        }
    }

    #[test]
    fn a_signal_ends_the_run_and_leaves_its_job_open() {
        for number in [libc::SIGINT, libc::SIGTERM] {
            let home = Home::new();
            let args = prepare(&home, "background_success");
            let mut command = home.program(&args);
            command.env("EXECUTE_FIXTURE_GATE", "1").process_group(0);
            let mut process = command.spawn().unwrap();
            let _group = Group(process.id() as i32);
            wait("the provider", || home.has("provider-started"));
            // SAFETY: the child is not reaped yet, so the number is still its own.
            assert_eq!(unsafe { libc::kill(process.id() as i32, number) }, 0);
            let mut code = None;
            wait("the end of the run", || {
                code = process.try_wait().unwrap().map(|status| status.code());
                code.is_some()
            });
            assert_eq!(code, Some(Some(128 + number)));
            let [job] = &home.jobs()[..] else {
                panic!("one job")
            };
            assert_eq!(
                (&job["status"], &job["exit_code"]),
                (&json!("running"), &Value::Null)
            );
            assert!(
                home.read("tasks/tdd.json")
                    .contains(r#""status": "planned""#)
            );
        }
    }

    /// Answers as a delegated provider, after the test allowed it.
    const DELEGATE: &str = "import json, os, sys, time
from pathlib import Path
root = Path(os.environ['EXECUTE_FIXTURE_ROOT'])
(root / 'provider-started').touch()
while not (root / 'provider-release').exists(): time.sleep(0.02)
for line in sys.stdin:
    request = json.loads(line)
    method = request.get('method')
    result = {'initialize': {'userAgent': 'offline-dispatch/1'},
              'thread/start': {'thread': {'id': 'fixture-thread'}, 'model': 'offline-fixture'},
              'turn/start': {'turn': {'id': 'fixture-turn'}}}.get(method)
    if method == 'thread/start':
        cwd = Path(request['params']['cwd'])
    if result is not None:
        print(json.dumps({'id': request['id'], 'result': result}), flush=True)
    if method == 'turn/start':
        (cwd / 'code.txt').write_text('delegated change\\n')
        print(json.dumps({'method': 'turn/completed', 'params': {
            'threadId': 'fixture-thread', 'turn': {
                'id': 'fixture-turn', 'status': 'completed', 'items': [
                    {'id': 'fixture-item', 'type': 'agentMessage', 'text': 'done'}]}}}), flush=True)
";

    #[test]
    fn a_killed_delegation_of_another_repository_is_swept_and_resumed() {
        let owner = Home::new();
        owner.configure(json!({"native_policy": {"version": 1, "target_admission": {
            "authorize_target": true, "family": {"mode": "reject", "failure": {
                "kind": "ValueError", "message": "family denied {family}"}}}}}));
        let target = Home::new();
        let args = delegate(&target);
        target.provider(DELEGATE);
        // The program of one home works in the repository of the other.
        let program = |args: &[&str]| {
            let mut command = target.program(args);
            let environment: Vec<_> = command
                .get_envs()
                .map(|(name, value)| (name.to_owned(), value.map(|value| value.to_owned())))
                .collect();
            command = std::process::Command::new(env!("CARGO_BIN_EXE_executor-query"));
            command
                .arg("--home-root")
                .arg(&owner.root)
                .args(args)
                .current_dir(&target.root);
            for (name, value) in environment {
                match value {
                    Some(value) => command.env(name, value),
                    None => command.env_remove(name),
                };
            }
            command.env("TMPDIR", &target.root);
            command
        };
        let mut process = program(&args).process_group(0).spawn().unwrap();
        let group = Group(process.id() as i32);
        wait("the provider", || target.has("provider-started"));
        drop(group);
        process.wait().unwrap();
        target.write("provider-release", "");
        let state = || {
            let [job] = &target.jobs()[..] else {
                panic!("one job")
            };
            (
                job["job_id"].clone(),
                job["status"].clone(),
                job["resume_count"].clone(),
            )
        };
        let (id, status, count) = state();
        assert_eq!((status, count), (json!("running"), json!(0)));
        // Its time is up without waiting for the clock.
        rusqlite::Connection::open(target.root.join("tasks/jobs.db"))
            .unwrap()
            .execute("UPDATE jobs SET started_at='2000-01-01T00:00:00+00:00'", [])
            .unwrap();
        let sweep = [
            "sweep",
            "--repo-root",
            ".",
            "--grace-seconds",
            "0",
            "--apply",
        ];
        let (stdout, stderr, code) = answer(&program(&sweep).output().unwrap());
        assert_eq!(code, 0, "{stderr}");
        let report: Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(report["stale_jobs"], json!([id]));
        let resume = [
            "resume",
            "--repo-root",
            ".",
            "--job-id",
            id.as_str().unwrap(),
        ];
        let output = program(&resume).output().unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(state(), (id, json!("completed"), json!(1)));
        assert_eq!(target.read("code.txt"), "delegated change\n");
    }
}
