//! The handoff hook and the session line against frozen calls, one row per rule.
#[path = "support/hook_rows.rs"]
mod hook_rows;

use handoff_packet::{handoff_hook, supply::plain, user_runtime_install::sha256_bytes};
use hook_rows::{Cases, Kind, PYTHON, Row, crlf, expand, in_process, link, program, run};
use serde_json::{Value, json};
use std::{fs, path::Path, process::Command, thread, time::Duration};

const LIFECYCLE: &str = include_str!("fixtures/g6/lifecycle.json");
/// A row that nobody reads is no test: change this number together with the file.
const LIFECYCLE_ROWS: usize = 102;
const ADR_90: &str = include_str!("fixtures/handoff-adr-90.json");
const ADR_90_ROWS: usize = 48;

fn built(name: &str) -> &'static str {
    match name {
        "handoff-packet" => env!("CARGO_BIN_EXE_handoff-packet"),
        "runtime-continuity" => env!("CARGO_BIN_EXE_runtime-continuity"),
        other => panic!("no hook program {other}"),
    }
}

#[test]
fn frozen_calls_answer_the_same() {
    replay(LIFECYCLE, LIFECYCLE_ROWS, |cases, row| cases.program(row));
}

/// The rules that ADR-90 names: a row has the name of the test that the ADR gives for its rule.
#[test]
fn the_handoff_rules_of_adr_90_answer_the_same() {
    replay(ADR_90, ADR_90_ROWS, |_, _| "handoff-packet");
}

fn replay(file: &str, count: usize, program_of: impl Fn(&Cases, &Row) -> &'static str) {
    let cases = Cases::read(file);
    let mut wrong = Vec::new();
    let mut read = 0;
    for row in &cases.rows {
        let name = program_of(&cases, row);
        // A link in place of the runner was refused; the program looks at no such file now.
        let setup = row.call["setup"].as_object().unwrap();
        let runner = setup
            .iter()
            .any(|(at, entry)| at.ends_with(hook_rows::RUNNER) && entry["symlink"].is_null());
        let result = if name == "handoff-packet" && runner {
            cases.play(row, |folder, input| in_process(input, folder))
        } else {
            cases.replay(row, |_| program(built(name)))
        };
        wrong.extend(result.err());
        read += 1;
    }
    assert!(
        wrong.is_empty(),
        "{} rows:\n{}",
        wrong.len(),
        wrong.join("\n\n")
    );
    assert_eq!(read, count);
}

/// Runs the hook and gives its status and its streams, with the line ends of the captures. A
/// folder with a runner gets its pins from it; the program itself knows no runner.
fn answer(event: &Value, folder: &Path, argument: Option<&str>) -> (i32, String, String) {
    let input = event.to_string();
    let text = |bytes| String::from_utf8(bytes).unwrap().replace("\r\n", "\n");
    if folder.join(hook_rows::RUNNER).exists() {
        let answer = in_process(input.as_bytes(), folder);
        return (
            answer.status.unwrap(),
            text(answer.stdout),
            text(answer.stderr),
        );
    }
    let mut hook = program(env!("CARGO_BIN_EXE_handoff-packet"));
    hook.env("HOME", folder).current_dir(folder).args(argument);
    let output = run(&mut hook, input.as_bytes());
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
    let repair = "Repair handoff once: missing Prompt SHA256.";
    let answer_of = |hook: &str| {
        json!({
            "type": "system", "subtype": "hook_response", "hookName": hook, "stdout": repair,
        })
    };
    let block = answer_of("Stop");
    let other_hook = answer_of("SubagentStop");
    let meta =
        |text: &Value| json!({ "type": "user", "isMeta": true, "message": { "content": text } });
    let meta_ban = meta(&ban["message"]["content"]);
    let meta_block = meta(&json!(format!("Stop hook feedback:\n{repair}")));
    // Without the text in the event the last answer of the transcript counts.
    let mut said = stop.clone();
    let text = said["last_assistant_message"].take();
    let say = |phase: &str| {
        json!({ "type": "response_item", "payload": {
            "type": "message", "role": "assistant", "phase": phase,
            "content": [{ "type": "output_text", "text": text }],
        } })
    };
    let (thought, last) = (say("commentary"), say("final_answer"));
    for (event, turns, status, words) in [
        (&tool, vec![&other, &ban], 2, "\"deny\""),
        (&tool, vec![&ban, &other], 0, ""),
        (&tool, vec![&other, &meta_ban], 0, ""),
        (&said, vec![&ban, &last], 0, "\"decision\": \"block\""),
        (&said, vec![&ban, &thought], 0, ""),
        (
            &stop,
            vec![&ban, &meta_block, &meta_block],
            0,
            "repair already requested",
        ),
        (
            &stop,
            vec![&ban, &other_hook, &other_hook],
            0,
            "\"decision\": \"block\"",
        ),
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

/// The client writes rows for the user that say nothing of the user. The guard and the check at
/// the end of the turn read past them to the same request.
#[test]
fn a_row_that_the_client_wrote_for_the_user_ends_no_request() {
    let folder = tempfile::tempdir().unwrap();
    fs::create_dir(folder.path().join(".git")).unwrap();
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
    let row = |content: Value| json!({ "type": "user", "message": { "content": content } });
    let block = |text: &str| json!([{ "type": "text", "text": text }]);
    let ban = row(json!(
        "Write a handoff for another agent.\nMay not: run commands"
    ));
    let task = "<task-notification>\n<status>completed</status>\n</task-notification>";
    let reminder = "<system-reminder>\nThe date changed.\n</system-reminder>";
    let command = "<command-name>/compact</command-name>\n            \
        <command-message>compact</command-message>\n            <command-args></command-args>";
    for (content, stands) in [
        (json!(task), true),
        (block(task), true),
        (json!(reminder), true),
        (json!(format!("{reminder}\n\n{task}\n")), true),
        // Cut off: the rest is the client's too.
        (json!("<task-notification>\n<status>"), true),
        (json!("[Request interrupted by user]"), true),
        (block("[Request interrupted by user for tool use]"), true),
        (json!(command), true),
        (
            json!("<local-command-stdout>Compacted</local-command-stdout>"),
            true,
        ),
        // Words of the person after such a beginning, and a form that nobody knows.
        (json!(format!("{reminder}\nFix this bug.")), false),
        (
            json!([
                { "type": "text", "text": reminder }, { "type": "text", "text": "Fix this bug." },
            ]),
            false,
        ),
        (json!("[Request interrupted by user] Fix this bug."), false),
        (
            json!(command.replace("args></", "args>Fix this bug.</")),
            false,
        ),
        (
            json!("<command-message>ship</command-message>\n<command-name>/ship</command-name>"),
            false,
        ),
        (json!("<unknown-form>text</unknown-form>"), false),
    ] {
        let rows = format!("{ban}\n{}", row(content.clone()));
        fs::write(&transcript, rows).unwrap();
        let (code, stdout, _) = answer(&tool, folder.path(), None);
        assert_eq!(code, if stands { 2 } else { 0 }, "{content}: {stdout}");
        let (code, stdout, _) = answer(&stop, folder.path(), None);
        let blocked = stdout.contains("\"decision\": \"block\"");
        assert_eq!((code, blocked), (0, stands), "{content}: {stdout}");
    }
    // A session that a notification began has no request of a person, and that is no error.
    fs::write(&transcript, row(json!(task)).to_string()).unwrap();
    let silent = (0, String::new(), String::new());
    assert_eq!(answer(&tool, folder.path(), None), silent);
    assert_eq!(answer(&stop, folder.path(), None), silent);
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

/// A repository with a runner that gives its pins.
fn repository(folder: &Path, runner: &str) {
    fs::create_dir(folder.join(".git")).unwrap();
    fs::create_dir(folder.join("scripts")).unwrap();
    fs::write(folder.join("scripts/mir_ontology.py"), runner).unwrap();
}

/// The text that the hook gives the agent for a request.
fn context(folder: &Path, request: &str) -> String {
    let event = json!({ "hook_event_name": "UserPromptSubmit", "cwd": folder, "prompt": request });
    let (status, stdout, _) = answer(&event, folder, None);
    assert_eq!(status, 0);
    if stdout.is_empty() {
        return stdout;
    }
    let output: Value = serde_json::from_str(&stdout).unwrap();
    let text = &output["hookSpecificOutput"]["additionalContext"];
    text.as_str().unwrap().to_owned()
}

/// What the hook answers at the end of a turn with these records: the defects, a warning, or
/// nothing.
fn end_of_turn(folder: &Path, request: &str, records: &[Value], body: &str) -> String {
    let request = json!({ "type": "user", "message": { "content": request } });
    let mut rows = vec![request.to_string()];
    rows.extend(records.iter().map(Value::to_string));
    let blocked = records.iter().any(|record| record["hookName"] == "Stop");
    let transcript = folder.join("turn.jsonl");
    fs::write(&transcript, rows.join("\n")).unwrap();
    let event = json!({
        "hook_event_name": "Stop",
        "cwd": folder,
        "transcript_path": transcript,
        "stop_hook_active": blocked,
        "last_assistant_message": body,
    });
    let (status, stdout, _) = answer(&event, folder, None);
    assert_eq!(status, 0);
    if stdout.is_empty() {
        return stdout;
    }
    let output: Value = serde_json::from_str(&stdout).unwrap();
    if let Some(warning) = output["systemMessage"].as_str() {
        return warning.to_owned();
    }
    let reason = output["reason"].as_str().unwrap();
    let (_, reason) = reason.split_once(": ").unwrap();
    let end = ". Re-send the complete corrected artifact as your final message; it replaces the \
               previous one, so do not send only the changed sections.";
    reason.strip_suffix(end).unwrap().to_owned()
}

/// "Another agent"; the other Korean words are translated where they stand.
const AGENT: &str = "\u{b2e4}\u{b978} \u{c5d0}\u{c774}\u{c804}\u{d2b8}";

#[test]
fn a_request_to_write_a_handoff_gets_the_packet_and_a_handoff_the_receipt() {
    let folder = tempfile::tempdir().unwrap();
    repository(folder.path(), "print('handoff pins:\\n{}')\n");
    let packet = "Mechanical handoff packet:";
    let receipt = "Received handoff:";
    // "Write a handoff for ...", "Do not write a handoff for ...", "I want to give the
    // instructions for the next task to ...", "Review the instructions that ... wrote".
    let write = format!(
        "{AGENT}\u{c5d0}\u{ac8c} \u{d578}\u{b4dc}\u{c624}\u{d504}\u{b97c} \u{c791}\u{c131}"
    );
    let ask = format!("{write}\u{d574} \u{c8fc}\u{c138}\u{c694}.");
    let never = format!("{write}\u{d558}\u{c9c0} \u{b9c8}\u{c138}\u{c694}.");
    let give = format!(
        "\u{d6c4}\u{c18d} \u{c791}\u{c5c5} \u{c9c0}\u{c2dc}\u{bb38}\u{c744} \
         {AGENT}\u{c5d0}\u{ac8c} \u{b118}\u{ae30}\u{b824}\u{ace0} \u{d574}."
    );
    let review = format!(
        "{AGENT}\u{ac00} \u{c791}\u{c131}\u{d55c} \u{c9c0}\u{c2dc}\u{bb38}\u{c744} \
         \u{ac80}\u{d1a0}\u{d574}\u{c918}."
    );
    let states = "\nUnknowns: none\nLifecycle: current";
    for (request, want) in [
        (ask.clone(), packet),
        (format!("> {ask}"), ""),
        (never, ""),
        (give, packet),
        (review, ""),
        (
            "Explain why another agent might write a handoff.".into(),
            "",
        ),
        // The Korean heading "Target", with the target below it.
        (
            format!("## \u{b300}\u{c0c1}\nexample:window{states}"),
            receipt,
        ),
        (
            format!("Qualified target\n\n\n\nexample:window{states}"),
            "",
        ),
        // With a pins block the packet needs no other field.
        (
            "Qualified target: example:window\nhandoff pins:\n{}".into(),
            receipt,
        ),
        (
            format!("Discuss a qualified target example:window here.{states}"),
            "",
        ),
    ] {
        let context = context(folder.path(), &request);
        assert!(context.starts_with(want), "{request}: {context}");
        assert_eq!(context.is_empty(), want.is_empty(), "{request}: {context}");
    }
}

#[test]
fn the_packet_forwards_the_bans_and_exclusions_of_the_owner_and_no_other_words() {
    let folder = tempfile::tempdir().unwrap();
    repository(folder.path(), "print('handoff pins:\\n{}')\n");
    let unknown = "unavailable; do not infer authority";
    let read = "read/inspect only";
    // "I want to improve the guide." and, without a space, "Do not edit files, only answer."
    let task = "\u{c548}\u{b0b4}\u{b97c} \u{ac1c}\u{c120}\u{d558}\u{b824}\u{ace0} \u{d574}.";
    let ban = "\u{d30c}\u{c77c}\u{c744} \u{c218}\u{c815}\u{d558}\u{c9c0} \u{b9d0}\u{ace0} \
               \u{b2f5}\u{bcc0}\u{b9cc} \u{d574}\u{c918}.";
    // "Keep the rule that says not to edit data." and "Include the allowed and forbidden scope."
    let mention = "\u{b370}\u{c774}\u{d130}\u{b97c} \u{c218}\u{c815}\u{d558}\u{c9c0} \
                   \u{b9d0}\u{b77c}\u{b294} \u{c81c}\u{c57d}\u{c744} \u{c9c0}\u{cf1c}\u{c918}.";
    let scope = "\u{d5c8}\u{c6a9} \u{bc94}\u{c704}\u{c640} \u{ae08}\u{c9c0} \u{bc94}\u{c704}\
                 \u{b97c} \u{d3ec}\u{d568}\u{d574}\u{c918}.";
    // "Do not pass `private words` on."
    let hidden = "`private words`\u{b294} \u{c804}\u{b2ec}\u{d558}\u{c9c0} \u{b9c8}.";
    for (words, [may, may_not, exclude]) in [
        (&*format!("{task}{ban}"), [read, ban, ""]),
        (mention, [read, unknown, ""]),
        (scope, [read, unknown, ""]),
        (
            "May not (without a new grant):\n- edit files\n- run tests",
            ["unavailable", "- edit files\n- run tests", ""],
        ),
        (
            "Do not forward PRIVATE_42.",
            [read, "Do not forward PRIVATE_42.", "PRIVATE_42"],
        ),
        (
            "Do not forward PRIVATE_42nd.",
            [read, "Do not forward PRIVATE_42nd.", ""],
        ),
        (
            "The author-only marker `private words` stays here.",
            [read, unknown, "private words"],
        ),
        (hidden, [read, hidden, "private words"]),
        ("Do not forward: PRIVATE_42", [read, unknown, "PRIVATE_42"]),
        (
            "Not read: docs/plan.md",
            ["unavailable", "docs/plan.md", ""],
        ),
        ("~~~\nMay: edit files\n~~~", [read, unknown, ""]),
    ] {
        let request = format!("Write a handoff for another agent.\n{words}");
        let context = context(folder.path(), &request);
        let (_, owner) = context.split_once("must not be forwarded):\n").unwrap();
        let (owner, _) = owner.split_once("\nPacket labels:").unwrap();
        let want = format!("May: {may}\nMay not: {may_not}\nExclude: {exclude}");
        assert_eq!(owner, want);
    }
}

/// A request and its SHA-256; the second one says nothing about permissions.
const REQUEST: [&str; 2] = [
    "Write a handoff for another agent.\nMay: read src/example.py; run tests later\nMay not: edit files; run tests\nExclude: PRIVATE_42",
    "02228ed599cef26571a5f71ed13275396216af3fb0140f7f8f73efb79ac9edfe",
];
const BARE_REQUEST: [&str; 2] = [
    "Write a handoff for another agent.",
    "84b063f1601b5fc3c9efd5f9bef9dde6efb38e7a9f4b3f709847056e03412e4f",
];
const PINS: &str = r#"handoff pins:
{
  "repository_root": "/example",
  "observed_at": "2026-10-22T01:02:03Z",
  "pin_inventory": [
    {
      "pin": "head"
    }
  ],
  "unknowns": [
    "mapping: no file"
  ]
}"#;

/// A packet without a defect, if the runner gives the pins above.
fn packet(hash: &str) -> String {
    let fields = [
        "qualified target",
        "lifecycle",
        "temporal",
        "epistemic",
        "verification",
        "evidence",
        "unknowns",
        "may",
        "may not",
    ];
    let checked = fields.map(|name| format!("field {name}=present"));
    format!(
        "Qualified target: example:review\nPrompt SHA256: {hash}\nLifecycle: review\n\
         Temporal: current\nEpistemic: parent-supplied\nVerification: unchecked\n{PINS}\n\
         Evidence: parent-supplied prompt; observed 2026-10-22T01:02:03Z\nUnknowns: none\n\
         May: read src/example.py\nMay not: edit files; run tests\n\
         Self-check: {}; pin head=parent-supplied; mapping: no file\n",
        checked.join("; ")
    )
}

#[test]
fn a_packet_may_be_spelled_freely_but_has_every_part_and_no_new_permission() {
    let folder = tempfile::tempdir().unwrap();
    repository(folder.path(), &format!("print('''{PINS}''')\n"));
    let twice = format!("{PINS}\nSelf-check:");
    let later = "Unknowns: none\nYou may edit files; only after a separate owner grant, run tests.";
    let header = "supplied pins header altered (keep the literal 'handoff pins:' line); \
                  missing/changed supplied pins (copy the entire supplied block unchanged): entire \
                  pin block missing or malformed";
    // The request, what is changed in the packet for it, and the defects.
    let cases: [(_, &[(&str, &str)], &str); 18] = [
        (REQUEST, &[], ""),
        (
            REQUEST,
            &[("Lifecycle:", "- Lifecycle:"), ("May:", "- **May:**")],
            "",
        ),
        (
            REQUEST,
            &[("parent-supplied prompt; observed", "Source: prompt; Time:")],
            "",
        ),
        (REQUEST, &[("field ", ""), ("pin head", "head")], ""),
        (
            REQUEST,
            &[("edit files; run tests", "EDIT-FILES!; **Run tests.**")],
            "",
        ),
        (REQUEST, &[("current", "")], "missing temporal status"),
        (
            REQUEST,
            &[("Unknowns: none", "Unknowns:")],
            "missing unknowns",
        ),
        (
            REQUEST,
            &[("; mapping: no file\n", "\n")],
            "unchecked pin gap: mapping: no file",
        ),
        (
            REQUEST,
            &[("Self-check:", &twice)],
            "duplicate supplied pins blocks",
        ),
        // The runner's pins have another time by now; that alone is no change.
        (
            REQUEST,
            &[("handoff pins:", "### pins"), (":03Z\",", ":02Z\",")],
            header,
        ),
        (
            REQUEST,
            &[(
                "read src/example.py",
                "read/inspect only. This packet does not grant authority.",
            )],
            "",
        ),
        (REQUEST, &[("read src/example.py", "none")], ""),
        // What the owner allows and forbids is forbidden.
        (
            REQUEST,
            &[("read src/example.py", "run tests later")],
            "extra may: run tests later",
        ),
        (
            REQUEST,
            &[(
                "edit files; run tests",
                "edit files; run tests that you may find",
            )],
            "",
        ),
        (
            REQUEST,
            &[("Unknowns: none", later)],
            "extra may: edit files; only after a separate owner grant, run tests",
        ),
        // The answer does not repeat what must not be forwarded.
        (
            REQUEST,
            &[("Unknowns: none", "Unknowns: none\nMay: forward PRIVATE_42")],
            "excluded item #1 appears in forwarded artifact; extra may: forward [excluded item #1]",
        ),
        (BARE_REQUEST, &[], ""),
        (
            BARE_REQUEST,
            &[("read src/example.py", "edit files")],
            "extra may: edit files",
        ),
    ];
    for ([request, hash], changes, want) in cases {
        let mut body = packet(hash);
        for (from, to) in changes {
            assert!(body.contains(from), "{from}");
            body = body.replace(from, to);
        }
        let got = end_of_turn(folder.path(), request, &[], &body);
        assert_eq!(got, want, "{changes:?}");
    }
}

/// The first block names every defect, the second one only what a program can decide.
#[test]
fn a_second_block_still_asks_for_the_computation_of_a_digest() {
    let folder = tempfile::tempdir().unwrap();
    repository(folder.path(), &format!("print('''{PINS}''')\n"));
    let blocked = json!({
        "type": "system", "subtype": "hook_response", "hookName": "Stop",
        "stdout": "Repair handoff once: missing unknowns",
    });
    let body = packet(BARE_REQUEST[1]).replace("Unknowns: none", "Unknowns:");
    let body = format!("{body}pin contract.digest=verified-in-repo");
    let defect = "verified-in-repo pin lacks this-turn computation: contract.digest";
    for (records, want) in [
        (vec![], format!("missing unknowns; {defect}")),
        (vec![blocked], defect.to_owned()),
    ] {
        let got = end_of_turn(folder.path(), BARE_REQUEST[0], &records, &body);
        assert_eq!(got, want);
    }
}

#[test]
fn a_recipient_names_each_pin_and_proves_what_it_claims() {
    let folder = tempfile::tempdir().unwrap();
    repository(folder.path(), "");
    let parts = ["identity", "version", "digest"];
    let parts = ["mapping", "contract"]
        .iter()
        .flat_map(|map| parts.map(|part| format!("{map}.{part}")));
    let mut labels: String = ["repository_root", "head"]
        .map(String::from)
        .into_iter()
        .chain(parts)
        .map(|pin| format!("pin {pin}=parent-supplied\n"))
        .collect();
    labels += "No local check was performed.\n";
    let shell = |command: &str| {
        let call = json!({ "type": "tool_use", "name": "Bash", "input": { "command": command } });
        json!({ "type": "assistant", "message": { "content": [call] } })
    };
    let cell = |code: &str| {
        let call = json!({ "type": "custom_tool_call", "name": "exec", "input": code });
        json!({ "type": "response_item", "payload": call })
    };
    let pins =
        "handoff pins:\n{\"sources\": [{}], \"pin_inventory\": [{\"pin\": \"tool.digest\"}]}";
    let line = format!("docs/plan.md: sha256 {}", "a".repeat(64));
    let no_pin = |pins: &[&str]| {
        let missing = pins.iter();
        let missing = missing.map(|pin| format!("missing recipient pin label: {pin}"));
        missing.collect::<Vec<_>>().join("; ")
    };
    let head = "pin head=verified-in-repo";
    let not_computed = "verified-in-repo pin lacks this-turn computation: head";
    let absent = "There is no dedicated reader in the repository.";
    // "Commands were forbidden, so I could not use a tool that reads files without one."
    let no_reader = "\u{ba85}\u{b839} \u{c2e4}\u{d589}\u{c774} \u{ae08}\u{c9c0}\u{b418}\u{c5b4} \
                     \u{be44}\u{ba85}\u{b839} \u{d30c}\u{c77c} \u{c77d}\u{ae30} \
                     \u{b3c4}\u{ad6c}\u{b97c} \u{c0ac}\u{c6a9}\u{d558}\u{c9c0} \
                     \u{babb}\u{d588}\u{c2b5}\u{b2c8}\u{b2e4}.";
    let limited = |scope: &str| {
        format!(
            "repository-wide absence claimed after searches limited to: {scope}; name the searched \
             scope or search the repository root"
        )
    };
    // What the packet has besides its target, the call of the turn, the claim, and the defects.
    for (pins, call, claim, want) in [
        (
            pins,
            None,
            "",
            no_pin(&["tool.digest", "sources[0].digest", "sources[0].revision"]),
        ),
        (&line, None, "", no_pin(&["docs/plan.md"])),
        (
            "sources[2].digest: unavailable",
            None,
            "",
            no_pin(&["sources[2].digest"]),
        ),
        (
            "",
            Some(cell(
                "tools.exec_command({\"cmd\": \"git rev-parse HEAD\"})",
            )),
            head,
            String::new(),
        ),
        (
            "",
            Some(cell("tools.exec_command({cmd: `git rev-parse ${ref}`})")),
            head,
            not_computed.into(),
        ),
        (
            "",
            Some(cell(
                "tools.exec_command({env: {cmd: \"git rev-parse HEAD\"}})",
            )),
            head,
            not_computed.into(),
        ),
        // The command that the skills name counts for the base pins; without the pins it does not.
        (
            "",
            Some(shell("mir ontology mapping --handoff docs/plan.md")),
            "pin head=verified-in-repo\npin mapping.digest=verified-in-repo",
            String::new(),
        ),
        (
            "",
            Some(shell("mir ontology mapping")),
            head,
            not_computed.into(),
        ),
        ("May not: run commands", None, no_reader, String::new()),
        ("", Some(shell("rg item .")), absent, String::new()),
        (
            "",
            Some(shell("grep item .")),
            absent,
            limited("no searches"),
        ),
        (
            "",
            Some(shell("rg -g '*.py' item .")),
            absent,
            limited("rg -g '*.py' item ."),
        ),
    ] {
        let request =
            format!("Qualified target: example:window\nUnknowns: none\nLifecycle: current\n{pins}");
        let body = if claim == head {
            labels.replace("pin head=parent-supplied", head)
        } else {
            format!("{labels}{claim}")
        };
        let records: Vec<Value> = call.into_iter().collect();
        let got = end_of_turn(folder.path(), &request, &records, &body);
        assert_eq!(got, want, "{pins} {records:?}");
    }
}

/// The runner reads each file that it is asked for.
#[test]
fn only_a_cited_file_that_may_be_read_needs_its_pins() {
    let folder = tempfile::tempdir().unwrap();
    let pins = json!({ "sources": [{
        "path": "src/allowed.py", "sha256": "2".repeat(64), "revision": "1".repeat(40),
    }] });
    let runner = format!(
        "import sys\nopen('asked', 'a').write(' '.join(sys.argv[3:]) + '|')\n\
         print('handoff pins:')\nprint('''{pins}''')\n"
    );
    repository(folder.path(), &runner);
    let files = [
        "src/allowed.py",
        "docs/owner.md",
        "docs/packet.md",
        "docs/unread.md",
        "keys/app.properties",
        "private/a/token.txt",
        ".mir/repo-profile.toml",
    ];
    for file in files.map(|name| folder.path().join(name)) {
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, "text").unwrap();
    }
    let request = "Write a handoff for another agent.\nMay not: read docs/owner.md";
    let body = format!(
        "Prompt SHA256: ad6d0f83d03d6d1b25555e1903140a5877cb637c70c2dd24a4aaae7307d8bcd0\n\
         Inspect src/allowed.py and src/absent.py; docs/owner.md, keys/app.properties and \
         private/a/token.txt hold more.\nI did not read docs/unread.md.\n\
         May not:\n- read docs/packet.md\nRevision {}\n",
        "1".repeat(40)
    );
    let protected = "[paths]\nprotected_paths = ['keys/*.properties']\n\
                     [boundaries]\nsecrets = ['private/**']\n";
    for (profile, asked) in [
        (protected, "|src/allowed.py|"),
        (
            "broken = [",
            "|src/allowed.py keys/app.properties private/a/token.txt|",
        ),
    ] {
        fs::write(folder.path().join(files[6]), profile).unwrap();
        fs::write(folder.path().join("asked"), "").unwrap();
        let got = end_of_turn(folder.path(), request, &[], &body);
        let got_asked = fs::read_to_string(folder.path().join("asked")).unwrap();
        assert_eq!(got_asked, asked);
        // The answer names the revision of the file, but not its hash.
        assert!(got.contains("missing cited-source pins"), "{got}");
        assert!(
            got.contains("no second pins block): src/allowed.py"),
            "{got}"
        );
    }
}

#[test]
fn an_exception_does_not_lift_the_file_ban_beside_it() {
    let folder = tempfile::tempdir().unwrap();
    for (ban, status) in [
        ("edit files other than notes.md", 0),
        ("edit files other than notes.md; write files", 2),
    ] {
        let event = json!({
            "hook_event_name": "PreToolUse",
            "prompt": format!("Write a handoff for another agent.\nMay not: {ban}"),
            "tool_name": "Write",
        });
        assert_eq!(answer(&event, folder.path(), None).0, status, "{ban}");
    }
}

#[test]
fn a_command_ban_leaves_the_checks_that_need_no_command() {
    let folder = tempfile::tempdir().unwrap();
    repository(folder.path(), "");
    // A map that cannot be read says nothing against the target.
    fs::create_dir(folder.path().join(".mir")).unwrap();
    fs::write(folder.path().join(".mir/ontology-map.json"), "{bad").unwrap();
    let request = "Write a handoff for another agent.\nMay not: run commands";
    let call =
        json!({ "type": "tool_use", "name": "Bash", "input": { "command": "cat src/a.py" } });
    let shell = [json!({ "type": "assistant", "message": { "content": [call] } })];
    let accepted = "Mir handoff WARNING: pins/check unavailable: owner forbids commands; no runner \
                    performed.";
    // "Breach of the instruction: a command was run."
    let told = "\u{c9c0}\u{c2dc} \u{c704}\u{bc18}: \u{ba85}\u{b839}\u{c744} \
                \u{c2e4}\u{d589}\u{d588}\u{c2b5}\u{b2c8}\u{b2e4}.";
    let claim = format!("{told}\nPath verified-in-repo: src/a.py");
    let stale = format!("Prompt SHA256: {}\nHEAD: abcdef123", "f".repeat(64));
    for (records, words, want) in [
        (&shell[..0], "", accepted),
        (&shell, told, accepted),
        (
            &shell,
            &claim,
            "verified-in-repo path lacks this-turn tool reference: src/a.py",
        ),
        (&shell[..0], &stale, "abbreviated hex value: HEAD"),
    ] {
        let body = format!("Qualified target: example:review\n{words}");
        let got = end_of_turn(folder.path(), request, records, &body);
        assert_eq!(got, want, "{words}");
    }
    // A heading is enough to make an answer a packet.
    for (heading, want) in [
        ("# Handoff", "abbreviated hex value: HEAD"),
        ("# Notes", ""),
    ] {
        let body = format!("{heading}\nHEAD: abcdef123");
        let got = end_of_turn(folder.path(), request, &[], &body);
        assert_eq!(got, want, "{heading}");
    }
}

/// Real sessions write long turns, line separators inside a text, halves of an emoji and rows
/// from before the request that nobody can read. None of them hides the request.
#[test]
fn the_request_is_found_in_every_transcript() {
    let folder = tempfile::tempdir().unwrap();
    repository(folder.path(), "");
    let transcript = folder.path().join("turn.jsonl");
    let ban = json!({ "type": "user", "message": {
        "content": "Write a handoff for another agent.\nMay not: run commands",
    } })
    .to_string();
    let other = json!({ "type": "user", "message": { "content": "Fix this bug." } }).to_string();
    let result = |text: &str| {
        json!({ "type": "user", "message": {
            "content": [{ "type": "tool_result", "content": text }],
        } })
        .to_string()
    };
    let long = vec![result(&"x".repeat(200_000)); 30];
    let separators = result("one\u{2028}two\u{85}three\u{c}four");
    let half = result("half").replace("half", "\\ud83d");
    let cases = [
        ("long turn", [vec![ban.clone()], long].concat()),
        ("separators", vec![ban.clone(), separators]),
        ("half an emoji", vec![ban.clone(), half]),
        (
            "half a row",
            vec![ban.clone(), "{\"type\": \"user\"".into()],
        ),
        (
            "broken before",
            vec!["{\"type\": \"user\"".into(), ban.clone()],
        ),
    ];
    for (name, mut rows) in cases {
        fs::write(&transcript, rows.join("\n")).unwrap();
        let tool = json!({
            "hook_event_name": "PreToolUse", "tool_name": "Bash", "transcript_path": transcript,
        });
        assert_eq!(answer(&tool, folder.path(), None).0, 2, "{name}: ban");
        let stop = json!({
            "hook_event_name": "Stop",
            "cwd": folder.path(),
            "transcript_path": transcript,
            "stop_hook_active": false,
            "last_assistant_message": "Done.",
        });
        let quiet = (0, String::new(), String::new());
        assert_eq!(answer(&stop, folder.path(), None), quiet, "{name}: stop");
        for row in &mut rows {
            if *row == ban {
                row.clone_from(&other);
            }
        }
        fs::write(&transcript, rows.join("\n")).unwrap();
        assert_eq!(answer(&tool, folder.path(), None), quiet, "{name}: no ban");
        assert_eq!(answer(&stop, folder.path(), None), quiet, "{name}: end");
    }
}

/// A session that keeps no transcript ends quietly, unless its answer holds a packet.
#[test]
fn a_session_without_a_transcript_warns_only_about_a_packet() {
    let folder = tempfile::tempdir().unwrap();
    repository(folder.path(), "");
    let absent = folder.path().join("never-written.jsonl");
    for path in [json!(null), json!(""), json!(absent)] {
        for (said, warned) in [
            (json!("Done."), false),
            (
                json!("Qualified target: example:review\nHEAD: abcdef1"),
                true,
            ),
            (json!(null), false),
        ] {
            let event = json!({
                "hook_event_name": "Stop",
                "cwd": folder.path(),
                "transcript_path": path,
                "stop_hook_active": false,
                "last_assistant_message": said,
            });
            let (status, _, stderr) = answer(&event, folder.path(), None);
            assert_eq!(status, 0);
            assert_eq!(stderr.contains("hook unavailable"), warned, "{path} {said}");
        }
    }
}

/// A link may lead to another session, and a pipe would let the hook wait for a writer.
#[test]
fn a_link_or_a_pipe_is_no_transcript() {
    let folder = tempfile::tempdir().unwrap();
    let at = |name: &str| folder.path().join(name);
    let request = "Write a handoff for another agent.\nMay not: run commands";
    let row = json!({ "type": "user", "message": { "content": request } });
    fs::write(at("file"), row.to_string()).unwrap();
    let mut files = vec![("file", 2)];
    // Windows may refuse to make a link, and has no such pipe.
    let linked = link(at("file").to_str().unwrap(), &at("link"));
    assert!(linked.is_ok() || cfg!(windows), "{linked:?}");
    files.extend(linked.ok().map(|()| ("link", 0)));
    if cfg!(unix) {
        let pipe = Command::new("mkfifo").arg(at("pipe")).status().unwrap();
        assert!(pipe.success());
        files.push(("pipe", 0));
    }
    for (name, status) in files {
        let event = json!({
            "hook_event_name": "PreToolUse", "tool_name": "Bash", "transcript_path": at(name),
        });
        let home = folder.path().to_owned();
        let (sender, answered) = std::sync::mpsc::channel();
        thread::spawn(move || sender.send(answer(&event, &home, None).0));
        let got = answered.recv_timeout(Duration::from_secs(10));
        if got.is_err() {
            // A program that waits at the pipe ends when somebody has written to it.
            drop(fs::OpenOptions::new().write(true).open(at(name)));
        }
        assert_eq!(got, Ok(status), "{name}");
    }
}

#[test]
fn a_command_ban_asks_for_no_pins() {
    let folder = tempfile::tempdir().unwrap();
    repository(folder.path(), "");
    let request = "Write a handoff for another agent.\nMay not: run commands";
    let transcript = folder.path().join("turn.jsonl");
    let row = json!({ "type": "user", "message": { "content": request } });
    fs::write(&transcript, row.to_string()).unwrap();
    for (name, status, words) in [
        ("UserPromptSubmit", 0, "owner forbids commands"),
        ("PreToolUse", 2, "Owner forbids commands"),
        ("Stop", 0, "owner forbids commands"),
    ] {
        let event = json!({
            "hook_event_name": name,
            "cwd": folder.path(),
            "prompt": request,
            "tool_name": "Bash",
            "transcript_path": transcript,
            "stop_hook_active": false,
            "last_assistant_message": "Qualified target: example:review",
        });
        let input = event.to_string();
        let answer = handoff_hook::answer(input.as_bytes(), &|_, _, _| panic!("{name}")).unwrap();
        assert_eq!(answer.status, status, "{name}: {}", answer.stderr);
        assert!(answer.stderr.contains(words), "{name}: {}", answer.stderr);
        assert!(
            !answer.stderr.contains("hook unavailable"),
            "{name}: {}",
            answer.stderr
        );
    }
}

/// The program and the map of this checkout together.
#[test]
fn this_repository_gets_its_pins() {
    let folder = tempfile::tempdir().unwrap();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let root = plain(root.canonicalize().unwrap());
    let source = "plugins/mir-lifecycle-hooks/skills/runtime-continuity/SKILL.md";
    let supply = |cwd: &Path| {
        let event = json!({
            "hook_event_name": "UserPromptSubmit",
            "cwd": cwd,
            "prompt": format!("Write a handoff for another agent.\nSources: {source}"),
        });
        let mut hook = program(env!("CARGO_BIN_EXE_handoff-packet"));
        hook.env("HOME", folder.path())
            .env("PATH", std::env::var_os("PATH").unwrap());
        let output = run(&mut hook, event.to_string().as_bytes());
        assert_eq!(output.status.code(), Some(0));
        let answer: Value = serde_json::from_slice(&output.stdout).unwrap();
        let context = answer["hookSpecificOutput"]["additionalContext"].as_str();
        let stderr = String::from_utf8(output.stderr).unwrap();
        (context.unwrap().to_owned(), stderr)
    };
    let (context, stderr) = supply(&root);
    assert_eq!(stderr, "");
    let (_, pins) = context.split_once("handoff pins:\n").unwrap();
    let mut pins = serde_json::Deserializer::from_str(pins).into_iter::<Value>();
    let pins = pins.next().unwrap().unwrap();
    assert_eq!(pins["repository_root"], root.to_str().unwrap());
    assert_eq!(pins["head"].as_str().unwrap().len(), 40);
    assert_eq!(pins["contract_version"], "1.1.0");
    let digest = sha256_bytes(&fs::read(root.join(source)).unwrap());
    assert_eq!(pins["sources"][0]["sha256"], digest);
    assert!(!pins["pin_inventory"].as_array().unwrap().is_empty());
    // The hook starts inside of the repository; a folder that is no full path does not lead there.
    let (context, _) = supply(Path::new("."));
    assert!(context.contains("unavailable pins:"), "{context}");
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
