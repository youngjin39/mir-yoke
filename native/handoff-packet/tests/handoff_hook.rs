//! The handoff hook and the session line against frozen calls, one row per rule.
#[path = "support/hook_rows.rs"]
mod hook_rows;

use hook_rows::{Cases, Kind, PYTHON, crlf, expand, program, run};
use serde_json::{Value, json};
use std::{
    fs,
    process::Command,
    thread,
    time::{Duration, Instant},
};

const LIFECYCLE: &str = include_str!("fixtures/g6/lifecycle.json");
/// A row that nobody reads is no test: change this number together with the file.
const LIFECYCLE_ROWS: usize = 102;

fn built(name: &str) -> &'static str {
    match name {
        "handoff-packet" => env!("CARGO_BIN_EXE_handoff-packet"),
        "runtime-continuity" => env!("CARGO_BIN_EXE_runtime-continuity"),
        other => panic!("no hook program {other}"),
    }
}

#[test]
fn frozen_calls_answer_the_same() {
    let cases = Cases::read(LIFECYCLE);
    let mut wrong = Vec::new();
    let mut read = 0;
    for row in &cases.rows {
        let result = cases.replay(row, |_| program(built(cases.program(row))));
        wrong.extend(result.err());
        read += 1;
    }
    assert!(
        wrong.is_empty(),
        "{} rows:\n{}",
        wrong.len(),
        wrong.join("\n\n")
    );
    assert_eq!(read, LIFECYCLE_ROWS);
}

/// Runs the hook and gives its status and its streams, with the line ends of the captures.
fn answer(
    event: &Value,
    folder: &std::path::Path,
    argument: Option<&str>,
) -> (i32, String, String) {
    let mut hook = program(env!("CARGO_BIN_EXE_handoff-packet"));
    hook.env("HOME", folder)
        .env("MIR_HANDOFF_PYTHON", PYTHON.as_str())
        .current_dir(folder)
        .args(argument);
    let output = run(&mut hook, event.to_string().as_bytes());
    let text = |bytes| String::from_utf8(bytes).unwrap().replace("\r\n", "\n");
    let status = output.status.code().unwrap();
    (status, text(output.stdout), text(output.stderr))
}

/// The arguments once named the Python handler to start; the program answers by itself.
#[test]
fn an_event_without_fields_is_answered_and_an_argument_is_not_executed() {
    let folder = tempfile::tempdir().unwrap();
    let handler = "retired handler.py";
    fs::write(folder.path().join(handler), "open('executed', 'w')\n").unwrap();
    for event in ["UserPromptSubmit", "PreToolUse", "Stop", "unknown"] {
        let event = json!({ "hook_event_name": event });
        let warning = "Mir handoff WARNING: hook unavailable; allowing turn to continue. Check \
                       native payload, explicit transcript tail and repository runner; \
                       pins/check unavailable.";
        let want = match event["hook_event_name"] == "Stop" {
            true => (
                0,
                format!("{{\"systemMessage\": \"{warning}\"}}\n"),
                format!("{warning}\n"),
            ),
            false => (0, String::new(), String::new()),
        };
        for argument in [None, Some(handler)] {
            assert_eq!(
                answer(&event, folder.path(), argument),
                want,
                "{event} {argument:?}"
            );
        }
        assert!(!folder.path().join("executed").exists(), "{event}");
    }
}

/// The bans hold for tools by their names; a tool that is missing here runs.
#[test]
fn a_ban_denies_each_tool_that_runs_commands_or_writes_files() {
    let folder = tempfile::tempdir().unwrap();
    let prompt = "Write a handoff for another agent.\nMay not: run commands; edit files";
    let denied = |tools: &[&str], reason: &str| {
        for tool in tools {
            let event = json!({
                "hook_event_name": "PreToolUse", "prompt": prompt, "tool_name": tool,
            });
            let (status, _, stderr) = answer(&event, folder.path(), None);
            assert_eq!((status, stderr.trim_end()), (2, reason), "{tool}");
        }
    };
    denied(
        &[
            "Bash",
            "shell",
            "shell_command",
            "exec_command",
            "js",
            "js_reset",
            "node_repl",
            "python",
            "python_repl",
            "js_repl",
            "javascript_repl",
            "functions.mcp__node_repl__js",
        ],
        "Owner forbids commands in this handoff turn; shell/interpreter tool denied.",
    );
    denied(
        &[
            "Write",
            "Edit",
            "MultiEdit",
            "NotebookEdit",
            "functions.apply_patch",
        ],
        "Owner forbids file changes in this handoff turn; file-writing tool denied.",
    );
}

/// A turn ends with the next request: neither its ban nor its two repair blocks count any more.
#[test]
fn only_the_last_request_and_its_turn_count() {
    let folder = tempfile::tempdir().unwrap();
    repository(folder.path(), "");
    let transcript = folder.path().join("turns.jsonl");
    let tool = json!({
        "hook_event_name": "PreToolUse",
        "tool_name": "Bash",
        "transcript_path": transcript,
    });
    let stop = json!({
        "hook_event_name": "Stop",
        "cwd": folder.path(),
        "transcript_path": transcript,
        "stop_hook_active": false,
        "last_assistant_message": "Qualified target: example:review\nHEAD: abcdef1",
    });
    let request = |text: &str| json!({ "type": "user", "message": { "content": text } });
    let ban = request("Write a handoff for another agent.\nMay not: run commands");
    let other = request("Fix this bug.");
    let block = json!({
        "type": "system",
        "subtype": "hook_response",
        "hookName": "Stop",
        "stdout": "Repair handoff once: missing Prompt SHA256.",
    });
    for (event, turns, status, words) in [
        (&tool, vec![&other, &ban], 2, "\"deny\""),
        (&tool, vec![&ban, &other], 0, ""),
        (
            &stop,
            vec![&ban, &block, &block],
            0,
            "repair already requested",
        ),
        (
            &stop,
            vec![&ban, &block, &block, &ban],
            0,
            "\"decision\": \"block\"",
        ),
    ] {
        let rows: Vec<String> = turns.iter().map(|row| row.to_string()).collect();
        fs::write(&transcript, rows.join("\n")).unwrap();
        let (code, stdout, _) = answer(event, folder.path(), None);
        assert!(
            code == status && stdout.contains(words),
            "{words}: {code} {stdout}"
        );
        assert_eq!(stdout.is_empty(), words.is_empty(), "{stdout}");
    }
}

/// The runner answers here, so its pins would show that it got the source.
#[test]
fn a_protected_source_is_not_given_to_the_runner() {
    let folder = tempfile::tempdir().unwrap();
    repository(folder.path(), "print('handoff pins:\\n{}')\n");
    for (source, refused) in [
        ("src/example.py", false),
        ("../outside.py", true),
        (".env.local", true),
        ("secrets/key", true),
        (".mir/memory.db", true),
    ] {
        let event = json!({
            "hook_event_name": "UserPromptSubmit",
            "cwd": folder.path(),
            "prompt": format!("Write a handoff for another agent.\nSources: {source}"),
        });
        let (status, stdout, _) = answer(&event, folder.path(), None);
        let pins = (
            stdout.contains("handoff pins:"),
            stdout.contains("unavailable pins:"),
        );
        assert_eq!(
            (status, pins),
            (0, (!refused, refused)),
            "{source}: {stdout}"
        );
    }
}

/// A repository with its pin runner.
fn repository(folder: &std::path::Path, runner: &str) {
    fs::create_dir(folder.join(".git")).unwrap();
    fs::create_dir(folder.join("scripts")).unwrap();
    fs::write(folder.join("scripts/mir_ontology.py"), runner).unwrap();
}

/// The registered command gives the hook eight seconds and no second chance.
#[test]
fn a_runner_that_hangs_is_stopped_with_its_children() {
    let folder = tempfile::tempdir().unwrap();
    let runner = r#"
import subprocess, sys, time
beat = "import time\nfor _ in range(400): open('beats', 'a').write('.'); time.sleep(0.05)"
subprocess.Popen([sys.executable, "-c", beat])
time.sleep(20)
"#;
    repository(folder.path(), runner);
    let event = json!({
        "hook_event_name": "UserPromptSubmit",
        "cwd": folder.path(),
        "prompt": "Write a handoff for another agent.",
    });
    let start = Instant::now();
    let (status, stdout, stderr) = answer(&event, folder.path(), None);
    let took = start.elapsed();
    assert_eq!(status, 0);
    assert!(
        stdout.contains("unavailable pins: repository_root; head; "),
        "{stdout}"
    );
    assert!(
        stderr.contains("hook unavailable; allowing turn to continue"),
        "{stderr}"
    );
    assert!(took < Duration::from_secs(8), "{took:?}");
    let beats = || {
        fs::read(folder.path().join("beats"))
            .unwrap_or_default()
            .len()
    };
    let stopped = beats();
    assert!(stopped > 0, "the child never ran");
    thread::sleep(Duration::from_secs(1));
    assert_eq!(beats(), stopped, "the child outlives the hook");
}

/// Shows on every system what the runner of these rows writes on Windows.
#[test]
fn a_windows_folder_fits_into_every_kind_of_file() {
    let root = r"C:\Users\runner\x";
    let text = |text: &str, kind| {
        let bytes = expand(text.as_bytes().to_vec(), kind, root);
        String::from_utf8(bytes).unwrap()
    };
    let nested = json!({ "payload": json!({ "root": "@TMP@" }).to_string() }).to_string();
    let nested: Value = serde_json::from_str(&text(&nested, Kind::Json)).unwrap();
    let nested: Value = serde_json::from_str(nested["payload"].as_str().unwrap()).unwrap();
    assert_eq!(nested["root"], root);
    let code = text(r#"code = "path = '@TMP@/file'""#, Kind::Python);
    assert_eq!(code, r#"code = "path = 'C:\\\\Users\\\\runner\\\\x/file'""#);
    assert_eq!(text("@TMP@/file", Kind::Plain), r"C:\Users\runner\x/file");
    assert_eq!(
        text(r#"{"@TMP@", bad}"#, Kind::Json),
        r#"{"C:\\Users\\runner\\x", bad}"#
    );

    let answer = "{\"context\":\"one\\ntwo\"}\n";
    assert_eq!(crlf(answer.as_bytes()), b"{\"context\":\"one\\ntwo\"}\r\n");

    // A runner of the rows prints a JSON text with the folder in it: two literals, one in the other.
    let cases = Cases::read(LIFECYCLE);
    let name = "test_native_stop_preserves_warning_before_exception#0";
    let row = cases.row(&format!(
        "tests/test_handoff_packet_native_parity.py::{name}"
    ));
    let runner = &row.call["setup"]["scripts/mir_ontology.py"];
    let runner = cases.expand(runner, Kind::Python, root);
    let output = run(Command::new(PYTHON.as_str()).arg("-"), &runner);
    let pins = String::from_utf8(output.stdout).unwrap();
    let (_, pins) = pins.split_once("handoff pins:").unwrap();
    let pins: Value = serde_json::from_str(pins).unwrap();
    assert_eq!(pins["repository_root"], root);
    assert_eq!(pins["sources"][0]["path"], format!("src{root}.py"));

    for row in &cases.rows {
        let setup = row.call["setup"].as_object().unwrap().iter();
        let files = setup.filter(|(name, _)| name.ends_with(".json") || name.ends_with(".jsonl"));
        for blob in files.map(|(_, blob)| blob).chain([&row.call["input"]]) {
            let before = cases.bytes(blob);
            let after = cases.expand(blob, Kind::Json, root);
            let valid = |line: &[u8]| serde_json::from_slice::<Value>(line).is_ok();
            for (before, after) in before.split(is_eol).zip(after.split(is_eol)) {
                assert_eq!(valid(before), valid(after), "{}", row.id);
            }
        }
    }
}

fn is_eol(byte: &u8) -> bool {
    *byte == b'\n'
}
