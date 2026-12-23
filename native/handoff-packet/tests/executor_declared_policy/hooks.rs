//! The writer hook and the event hook in a program that the project declares: when they are
//! called, what a failure of one leaves, and which repository's declaration counts.
use super::{
    admission::{EVENTS, computed, cross},
    executor_home::{Home, PYTHON, script},
    run::{HEAD, Run, declare, lines},
};
use handoff_packet::user_runtime_install::sha256_bytes;
use serde_json::{Value, json};
use std::fs;

/// Serves the hooks of its argument. The action that `failure.json` names fails, with the message
/// that stands there. It holds the lease that every other part of a run looks for.
const HOST: &str = r#"import json, sys
from pathlib import Path
root = Path(__file__).resolve().parent
(root / 'started').touch()
failure = json.loads((root / 'failure.json').read_text())
def append(name, line):
    with (root / name).open('a', encoding='utf-8') as stream:
        stream.write(line + '\n')
def say(**reply):
    print(json.dumps({'version': 'mir-executor.hooks@1', **reply}), flush=True)
say(hooks=sys.argv[1].split(','))
for line in sys.stdin:
    request = json.loads(line)
    action = request['params'].get('event') or request['hook']
    append('wire', line.strip())
    append('events', json.dumps('host ' + action))
    if action == failure['action']:
        say(id=request['id'], ok=False,
            error={'type': 'RuntimeError', 'message': failure['message']})
        continue
    if action == 'writer_enter':
        (root / 'lease').touch()
    if action == 'writer_exit':
        (root / 'lease').unlink()
    say(id=request['id'], ok=True,
        result={'token': 'opaque'} if action == 'writer_enter' else None)
"#;
/// The other hooks of the project. They say so when the host does not hold the lease.
const OTHERS: &str = "def leased(name):
    record(name if (ROOT / 'lease').exists() else name + ' without a lease')
def pre_execute(args, root):
    leased('pre_execute')
def after_provider_call(result, metadata):
    leased('after_provider_call')
def after_run(worktree, attempt, result):
    leased('after_run')
";

/// Put the host into a home and declare it for these hooks. The message is a JSON text.
fn host(home: &Home, hooks: &[&str], failure: &str, message: &str) -> Value {
    let name = if cfg!(windows) { "host.cmd" } else { "host" };
    let file = home.root.join(name);
    if cfg!(windows) {
        home.write("host.py", HOST);
        let line = format!(
            "@\"{}\" \"{}\" %*\n",
            PYTHON.display(),
            home.root.join("host.py").display()
        );
        fs::write(&file, line).unwrap();
    } else {
        script(&file, &format!("#!/usr/bin/env python3\n{HOST}"));
    }
    let failure = format!(r#"{{"action": "{failure}", "message": {message}}}"#);
    home.write("failure.json", &failure);
    let section = json!({"hooks": {"executable": name, "argv": [hooks.join(",")],
        "sha256": sha256_bytes(&fs::read(file).unwrap()), "hooks": hooks}});
    declare(home, section.clone());
    section
}

const BOTH: [&str; 2] = ["writer_scope", "on_job_event"];
const REFUSAL: &str = "\"offline hook refusal\"";

/// The calls of a run that goes on to its end.
const DIRECT: &str = "host writer_enter, pre_execute, host job_inserted, after_provider_call, \
                      host writer_exit";
const DELEGATED: &str = "host writer_enter, pre_execute, host job_inserted, host dispatch_state, \
                         host dispatch_state, after_provider_call, after_run, \
                         host dispatch_state, host dispatch_finalized, host writer_exit";

#[test]
fn a_failure_of_a_declared_hook_is_final() {
    let resumed = DELEGATED.replace("job_inserted", "job_resumed");
    let refused = "RuntimeError: offline hook refusal\n";
    let named = &*format!("[mir_executor] {refused}");
    let late = &*format!("[mir_executor] on_job_event dispatch_state: {refused}").repeat(3);
    let direct = "[mir_executor] background insert failed: offline hook refusal\n";
    let dispatch = "[mir_executor] dispatch failed: offline hook refusal\n";
    let inserted = "host writer_enter, pre_execute, host job_inserted, host writer_exit";
    let failed = "host writer_enter, pre_execute, host job_inserted, host dispatch_failed, \
                  host writer_exit";
    let again = &*failed.replace("job_inserted", "job_resumed");
    let enter = "host writer_enter";
    for (flow, failure, line, calls, job) in [
        ("direct", "", "", DIRECT, "completed"),
        ("direct", "writer_enter", named, enter, ""),
        ("direct", "job_inserted", direct, inserted, "failed"),
        ("direct", "writer_exit", named, DIRECT, "completed"),
        ("delegated", "", "", DELEGATED, "completed"),
        ("delegated", "writer_enter", named, enter, ""),
        ("delegated", "job_inserted", dispatch, failed, "failed"),
        ("delegated", "dispatch_state", late, DELEGATED, "completed"),
        ("delegated", "writer_exit", named, DELEGATED, "completed"),
        ("resumed", "", "", &resumed, "completed"),
        ("resumed", "writer_enter", refused, enter, "failed"),
        ("resumed", "job_resumed", dispatch, again, "failed"),
        ("resumed", "dispatch_state", late, &resumed, "completed"),
        ("resumed", "writer_exit", refused, &resumed, "completed"),
    ] {
        let name = format!("{flow}, {failure}");
        let mut run = match flow {
            "direct" => Run::direct(),
            "delegated" => Run::delegated(),
            _ => Run::delegated().resumed(|_, _| ()),
        };
        host(&run.home, &BOTH, failure, REFUSAL);
        run.hooks(OTHERS);
        let receipt = run.home.root.join("receipt");
        run.env
            .push(("MIR_EXECUTOR_OWNED_RECEIPT", receipt.clone().into()));
        let left = run.start();
        // Only a failed event of a run that goes on leaves the run as good as it is.
        let code = i32::from(!matches!(failure, "" | "dispatch_state"));
        assert_eq!((left.code, &*left.stderr), (code, line), "{name}");
        assert_eq!(
            left.events,
            calls.split(", ").map(Value::from).collect::<Vec<_>>(),
            "{name}"
        );
        let done = calls.contains("after_provider_call");
        assert_eq!(left.asked.len(), usize::from(done), "{name}");
        assert!(left.asked.iter().all(|asked| asked["lease"] == true));
        assert_eq!(left.jobs.len(), usize::from(!job.is_empty()), "{name}");
        for row in &left.jobs {
            assert_eq!(row["status"], job, "{name}");
            let resumes = usize::from(flow == "resumed" && done);
            assert_eq!(row["resume_count"], resumes, "{name}");
            let kept = row["stderr"].as_str().unwrap_or("");
            assert_eq!(
                kept.matches("offline hook refusal").count(),
                match failure {
                    "job_inserted" | "job_resumed" => 1,
                    "dispatch_state" => 3,
                    _ => 0,
                },
                "{name}: {kept}"
            );
        }
        // The caller may not try again with another executor.
        assert_eq!(fs::read(&receipt).unwrap(), b"owned", "{name}");
        assert_eq!(run.home.has("lease"), failure == "writer_exit", "{name}");
    }
}

#[test]
fn every_request_names_its_run() {
    for (failure, outcome) in [("", "clean"), ("job_inserted", "unclean")] {
        let run = Run::delegated();
        host(&run.home, &BOTH, failure, REFUSAL);
        let left = run.start();
        let id = &left.jobs[0]["job_id"];
        let wire = lines(&run.home, "wire");
        for request in &wire {
            let params = &request["params"];
            for key in ["repo_root", "cwd"] {
                assert_eq!(params[key], json!(run.home.root), "{request}");
            }
            assert_eq!(
                params["invocation_id"], wire[0]["params"]["invocation_id"],
                "{request}"
            );
            let event = request["hook"] == "on_job_event";
            assert_eq!(&params["job_id"], if event { id } else { &Value::Null });
            assert_eq!(params["attempt_id"], params["payload"]["dispatch_id"]);
        }
        assert!(!wire[0]["params"]["invocation_id"].is_null());
        let last = &wire.last().unwrap()["params"];
        assert_eq!(
            [&last["token"], &last["outcome"]],
            [&json!("opaque"), &json!(outcome)]
        );
    }
}

#[test]
fn a_host_needs_no_interpreter_but_the_declared_digest() {
    let run = Run::direct();
    let mut section = host(&run.home, &BOTH, "", REFUSAL);
    let left = run.start();
    let (asked, _) = left.completed("no interpreter");
    assert_eq!(asked["lease"], true);
    assert_eq!(
        left.events,
        ["host writer_enter", "host job_inserted", "host writer_exit"]
    );
    let run = Run::direct();
    host(&run.home, &BOTH, "", REFUSAL);
    section["hooks"]["sha256"] = json!("0".repeat(64));
    run.declare(section);
    run.start()
        .refused("digest", "native hook executable SHA-256 mismatch");
    assert!(!run.home.has("started"));
}

#[test]
fn one_declared_hook_leaves_the_other_to_the_project() {
    let writer = "@contextmanager\ndef writer_scope(root):\n    record('writer_enter')\n    \
                  yield\n    record('writer_exit')\n";
    let own_events = DELEGATED
        .replace("host job", "job")
        .replace("host dispatch", "dispatch");
    let own_writer = DELEGATED
        .replace("host writer", "writer")
        .replace("pre_execute", "pre_execute without a lease")
        .replace("after_run", "after_run without a lease")
        .replace("_call", "_call without a lease");
    for (declared, own, calls) in [
        ("writer_scope", EVENTS, own_events),
        ("on_job_event", writer, own_writer),
    ] {
        let run = Run::delegated();
        host(&run.home, &[declared], "", REFUSAL);
        run.hooks(&format!("{own}{OTHERS}"));
        let left = run.start();
        left.completed(declared);
        assert_eq!(
            left.events,
            calls.split(", ").map(Value::from).collect::<Vec<_>>(),
            "{declared}"
        );
    }
}

#[test]
fn the_host_of_the_selected_repository_serves_it() {
    for hook in BOTH {
        for own in ["none", "literal", "computed"] {
            let name = format!("{hook}, {own}");
            let (run, target) = cross(json!({}));
            // The first home has the same hook. It is not asked.
            run.hooks(&format!("def {hook}(*args):\n    record('first home')\n"));
            host(&target, &[hook], "", REFUSAL);
            let source = format!("def {hook}(*args):\n    record('twice')\n");
            target.local(&match own {
                "none" => HEAD.to_owned(),
                "literal" => format!("{HEAD}{source}"),
                _ => format!("{HEAD}{}", computed(&source, hook)),
            });
            let left = run.start();
            assert!(left.events.is_empty() && left.jobs.is_empty(), "{name}");
            if own == "none" {
                assert_eq!((left.code, left.asked.len()), (0, 1), "{name}: {left:?}");
                assert_eq!(target.jobs().len(), 1, "{name}");
                let wire = lines(&target, "wire");
                assert!(!wire.is_empty(), "{name}");
                for request in wire {
                    assert_eq!(request["params"]["repo_root"], json!(target.root), "{name}");
                    assert_eq!(request["params"]["cwd"], json!(run.home.root), "{name}");
                }
            } else {
                let line = format!(
                    "native local policy configuration error: {hook} is also present in local.py"
                );
                left.refused(&name, &line);
                assert!(target.jobs().is_empty() && !target.has("events"), "{name}");
                assert!(!target.has("started"), "{name}");
            }
        }
    }
}

#[test]
fn a_text_that_the_registry_cannot_hold_leaves_the_job_running() {
    let record: Value = serde_json::from_str(include_str!(
        "../fixtures/executor_hook_numeric_responses_reference.json"
    ))
    .unwrap();
    let expected = &record["background_stage"];
    let run = Run::direct();
    host(&run.home, &["on_job_event"], "job_inserted", r#""\ud800""#);
    let left = run.start();
    let hex = |text: &str| -> String { text.bytes().map(|byte| format!("{byte:02x}")).collect() };
    assert_eq!(json!(left.code), expected["exit"]);
    assert_eq!(json!(hex(&left.stdout)), expected["stdout_hex"]);
    assert_eq!(json!(hex(&left.stderr)), expected["stderr_hex"]);
    let row = |job: &Value| {
        json!([
            job["status"],
            job["exit_code"],
            job["stderr"],
            job["completed_at"]
        ])
    };
    assert_eq!(
        json!(left.jobs.iter().map(row).collect::<Vec<_>>()),
        expected["job_rows"]
    );
    assert_eq!(json!(left.events.len()), expected["hook_calls"]);
    assert_eq!(json!(!left.asked.is_empty()), expected["provider_started"]);
}
