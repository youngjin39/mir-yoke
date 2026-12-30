//! The recorded cases of the account installer (`mir capability`) against the native console.
//!
//! `tests/fixtures/capability_port/` holds what the Python program did: a start tree, a command,
//! and its output, program calls and file changes. The rules of the record are in `record.py`.
//! A red case is a fault of the program or of this runner, never a reason to change the record.
//!
//! What a case needs on Windows, and which ones do not run there, is in `support/case_system.rs`.
#[path = "support/case_system.rs"]
mod case_system;
#[allow(dead_code)]
#[path = "../src/digest.rs"]
mod digest;
#[cfg(unix)]
#[path = "support/executable.rs"]
mod executable;
#[path = "support/quiet_git.rs"]
mod quiet_git;
#[cfg(unix)]
#[path = "support/shared_program.rs"]
mod shared_program;

use digest::sha256;
use handoff_packet::{
    mir_core::capabilities::{native::host_target, reader},
    python_json,
};
use regex::Regex;
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::{Mutex, OnceLock},
};

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

use case_system::INTERRUPTED;

type Tree = BTreeMap<String, Value>;

/// The revision that no record has; see `Remote`. A file is called after the first revision that has
/// it, so this name stands behind the recorded ones.
const GUARDED: &str = "with-guard";
/// The same for a revision whose program is the stand-in itself, so that it can run.
#[cfg(windows)]
const PROGRAM: &str = "with-program";
/// And one in which it is the console of the account.
#[cfg(windows)]
const CONSOLE: &str = "with-console";
/// And one of the release of a server, whose program is the real one.
const SERVER: &str = "with-server";
/// The variable that names that program, the build of the crate beside this one.
const SERVER_PROGRAM: &str = "MIR_MCP_NATIVE_BINARY";

/// Cases in which the console differs from the record, each with the outcome that it has instead.
/// - An undo that is not complete names each step that failed.
/// - A disk that refuses is told in one line, and so is a state file that is no text. The Python
///   program ended with a traceback.
/// - The Python program ended with a `KeyError` when the receipt has a package that the
///   configuration does not declare. That is a refusal now, on purpose.
const DIFFERS: [(&str, i64, &str); 8] = [
    ("sync/refused-always", 1, REFUSED),
    ("unenrolled/undeclared-package", 1, UNDECLARED),
    ("enrolled/undeclared-package", 1, UNDECLARED),
    ("applies/stage-folder-that-is-a-file", 1, IN_THE_WAY),
    ("applies/provider-without-a-receipt", 1, UNKNOWN),
    ("status/no-text", 1, NO_TEXT),
    ("check/no-text", 1, NO_TEXT),
    ("finalize/no-text", 1, NO_TEXT),
];
const NO_TEXT: &str = "ERROR: 'utf-8' codec can't decode byte 0xff in position 0: invalid start \
    byte: <root>/cap/consumers.json\n";
const REFUSED: &str = "ERROR: capability apply failed and local rollback was incomplete: runtime \
    plugin registration failed\n- the packages of the runtimes: codex-cli-desktop does not have \
    those of before\n";
const UNKNOWN: &str = "ERROR: capability apply failed and local rollback was incomplete: runtime \
    plugin registration failed\n- the packages of the runtimes: no receipt says what they were\n";
const IN_THE_WAY: &str = "ERROR: [Errno 17] File exists: '<root>/cap/tmp'\n";
const UNDECLARED: &str = "ERROR: the active provider has a package that this configuration does \
    not declare: mir-extra\n";
const NOT_BACK: &str = "- the packages of the runtimes: a configuration of today cannot put back \
    those of 0.8.0\n";
/// Where nothing is written with a configuration of an older release, the form of it, and the way
/// out. The Python program wrote an enrollment without a binding there, which no command updates.
const OF_AN_OLDER_FORM: [(&str, u8, &str); 18] = [
    ("previews/new-package-older-form", 2, UPDATE),
    ("older/first-form", 1, UPDATE),
    ("older/first-form-of-a-peer", 1, "<root>/project"),
    ("older/second-form", 2, UPDATE),
    ("older/first-sync", 1, "<root>/project"),
    ("older/first-sync-apply", 1, "<root>/project"),
    ("older/second-sync", 2, "<root>/project"),
    ("older/second-sync-apply", 2, "<root>/project"),
    ("older/080-sync", 1, UPDATE),
    ("older/080-sync-apply", 1, UPDATE),
    ("older/080-two-sync", 1, "<root>/peer"),
    ("older/080-two-sync-apply", 1, "<root>/peer"),
    ("older/back-sync-apply", 2, UPDATE),
    ("older/nobody-sync-with-form-1", 1, UPDATE),
    ("older/nobody-sync-with-form-2", 2, UPDATE),
    ("older/nobody-update-from-an-older-source", 1, SOURCE),
    ("older/080-update-from-an-older-source", 1, SOURCE),
    ("older/080-preview-from-an-older-source", 1, SOURCE),
];
const UPDATE: &str = "update";
const SOURCE: &str = "source";
fn older_form(form: u8, way: &str) -> String {
    let whose = if way == SOURCE {
        "the source"
    } else {
        "this project"
    };
    let told = "has the form of an older release";
    let told = format!("the configuration of {whose} {told} (schema_version {form})");
    match way {
        SOURCE => told,
        UPDATE => format!("{told}: run `mir capability update --apply`"),
        root => format!(
            "{told}, and no command moves this account on: the enrollment of {root} has no binding"
        ),
    }
}
/// The generation marker names inodes. A case names its recipe, and the runner keeps it unread.
const MARKER: &str = "cap/.capability-generation.json";
/// An interpreter that shows that it was started.
const LOUD: &str = "echo 'Python started' >&2; exit 97\n";
const UNRECORDED: [&str; 5] = ["bin", "source.git", "calls.log", "faults", MARKER];

/// The whole status is native: the interpreter of these cases answers nothing.
#[test]
fn status() {
    let console = Console::with_python(LOUD);
    settle(
        ["status", "unenrolled", "enrolled"].map(|name| compare(name, &recorded(name), &console)),
    );
}
/// So is every preview.
#[test]
fn previews() {
    settle(["check", "sync", "update", "previews"].map(|family| {
        let mut cases = recorded(family);
        cases.retain(|case| strings(&case["argv"]).all(|word| word != "--apply"));
        compare(family, &cases, &Console::with_python(LOUD))
    }));
}
/// So is every apply.
#[test]
fn applies() {
    settle(["sync", "update"].map(|family| {
        let mut cases = recorded(family);
        cases.retain(|case| strings(&case["argv"]).any(|word| word == "--apply"));
        compare(family, &cases, &Console::with_python(LOUD))
    }));
}
/// And every command on an enrollment of 0.8.0 or older, up to the move to the forms of today.
#[test]
fn older_enrollments() {
    let console = Console::with_python(LOUD);
    settle([compare("older", &recorded("older"), &console)]);
}
/// Peers that are gone, names that lead elsewhere, a server that starts by itself. Only a script of
/// the project that is written in Python needs an interpreter, which Windows has not here.
#[test]
fn applies_on_what_is_seldom_there() {
    let (python, cases): (Vec<_>, Vec<_>) = recorded("applies")
        .into_iter()
        .partition(|case| case["name"].as_str().unwrap().contains("python-generator"));
    settle([
        compare("applies", &cases, &Console::with_python(LOUD)),
        #[cfg(unix)]
        compare("applies", &python, &Console::new()),
    ]);
    #[cfg(windows)]
    assert_eq!(python.len(), 2);
}
/// The real server of a release is installed as a program, and no interpreter stands behind it: it
/// names its five tools, and its worker answers a call.
#[test]
#[ignore = "needs the built server, which MIR_MCP_NATIVE_BINARY names"]
fn the_server_of_a_release_needs_no_python() {
    let program = std::env::var_os(SERVER_PROGRAM).expect(SERVER_PROGRAM);
    let release = tempfile::tempdir().unwrap();
    let folder = release.path().join("download/native-aaaaaaaaaaaa");
    fs::create_dir_all(&folder).unwrap();
    fs::copy(program, folder.join("mir-mcp")).unwrap();

    let mut cases = recorded("applies").into_iter();
    let mut case = cases.find(|case| case["name"] == "server-that-starts");
    let case = case.as_mut().unwrap();
    let edit = case["edit"].as_object_mut().unwrap();
    edit.retain(|path, _| !path.starts_with("native/"));
    let copies = "local-source.json";
    let mut copied = remote().states["clean"][copies].clone();
    copied["json"]["copies"]["https://example.invalid/native/"] = json!(release.path());
    edit.insert(copies.into(), copied);

    let package = "user/.claude/plugins/cache/mir-yoke/mir-mcp/1.0.0";
    let start = format!("bin/mir-mcp{}", std::env::consts::EXE_SUFFIX);
    let words = "--reference-python python3 --reference-script";
    let client = json!({"protocolVersion": "2025-06-18", "capabilities": {},
        "clientInfo": {"name": "case", "version": "1"}});
    let call = json!({"name": "ontology_lookup",
        "arguments": {"target_root": "no/absolute/path", "query": "x"}});
    let asked = [
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": client}),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
        json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": call}),
    ];
    let asked = asked.map(|line| format!("'{line}'")).join(" ");
    case["remote"] = json!(SERVER);
    case["then"] = json!([
        format!(
            "answer=\"$PWD/tmp/answer\"; cd {package}; printf '%s\\n' {asked} | \
            PATH= {start} {words} ./mir_mcp.py > \"$answer\""
        ),
        ["status", "--json"]
    ]);
    let outcome = Console::with_python(LOUD).run(case);
    // A program that does not start in time is a warning, and then the declaration names Python.
    assert_eq!(outcome["stderr"], "", "{outcome:#}");
    assert_eq!(outcome["exit"], 0, "{outcome:#}");
    assert_eq!(outcome["afterwards"][0], json!({"exit": 0, "stderr": ""}));
    let left = &outcome["afterwards"][1]["changes"];
    let declared = &left[format!("{package}/.mcp.claude.json")]["json"]["mcpServers"]["mir-mcp"];
    let root = "${CLAUDE_PLUGIN_ROOT}/";
    assert_eq!(declared["command"], format!("{root}{start}"), "{left:#}");
    let args: Vec<_> = strings(&declared["args"]).collect();
    assert_eq!(args.join(" "), format!("{words} {root}mir_mcp.py"));

    let answers = left["tmp/answer"]["text"].as_str().unwrap().lines();
    let answers: Vec<Value> = answers.map(|a| serde_json::from_str(a).unwrap()).collect();
    let [session, tools, called] = &answers[..] else {
        panic!("{answers:#?}");
    };
    assert_eq!(session["result"]["serverInfo"]["name"], "mir-mcp");
    let tools = tools["result"]["tools"].as_array().unwrap();
    let tools: Vec<_> = tools.iter().map(|tool| &tool["name"]).collect();
    let five = [
        "ontology_validate",
        "ontology_lookup",
        "ontology_impact",
        "handoff_pins",
        "relations_query",
    ];
    assert_eq!(tools, five);
    let refused = &called["result"]["structuredContent"]["error"]["code"];
    assert_eq!(*refused, "E_PATH", "{called}");
}
/// A published program comes with `curl`, which reads no settings and follows nothing but HTTPS.
#[cfg(unix)]
#[test]
fn a_program_is_fetched_with_curl() {
    let url = "https://example.invalid/native/tool";
    let words = "--disable --fail --silent --show-error --globoff --location --proto =https \
        --connect-timeout 30 --speed-limit 1 --speed-time 30 --url";
    let program = "cap/active/plugins/mir-core/bin/tool";
    let skipped = |why: &str| {
        format!("Warning: native artifact tool skipped: {why}; native runtime unavailable\n")
    };
    // The account names a place for the source, but none for the program.
    let source = json!({"mode": "644", "json": {"schema_version": 1,
        "copies": {"https://example.invalid/fixture.git": "<root>/source.git"}}});
    let mismatch = "native artifact integrity mismatch: tmp<random>";
    for (answer, told, placed) in [
        ("cat \"$MIR_CASE_ROOT/native/tool\"", String::new(), true),
        ("printf 'other bytes here\\n'", skipped(mismatch), false),
        (
            "cat /dev/zero",
            skipped("native artifact exceeds recorded size"),
            false,
        ),
        (
            "echo 'curl: (22) error: 404' >&2; echo more >&2; exit 22",
            skipped("curl: (22) error: 404"),
            false,
        ),
        ("exit 7", skipped("curl failed"), false),
    ] {
        let script = format!(
            "#!/bin/sh\nprintf 'curl\\t%s\\n' \"$*\" >> \"$MIR_CASE_ROOT/calls.log\"\n{answer}\n"
        );
        let outcome = Console::with_python(LOUD).run(&json!({"name": "", "remote": "native",
            "state": "clean", "argv": ["sync", "--apply"],
            "edit": {"other": "dir 755", "other/curl": {"mode": "755", "text": script},
                "local-source.json": source},
            "env": {"PATH": "<root>/other:<root>/bin:/usr/bin:/bin"}}));
        assert_eq!(outcome["stderr"], told, "{answer}");
        let calls = outcome["calls"].as_array().unwrap();
        let calls: Vec<_> = calls.iter().filter(|call| call[0] == "curl").collect();
        assert_eq!(
            calls,
            [&json!(["curl", format!("{words} {url}")])],
            "{answer}"
        );
        assert_eq!(
            outcome["changes"].get(program).is_some(),
            placed,
            "{answer}"
        );
        assert_eq!(outcome["exit"], 0, "{answer}");
    }
}
/// A failure of the guard is recorded for the release that the receipt names. The console writes the
/// receipt here, so a field that it renames or leaves out ends this test, not the records.
#[cfg(unix)]
#[test]
fn the_receipt_names_the_release_of_a_guard_failure() {
    use handoff_packet::{
        guard_record_release::{Invocation, release_facts_at},
        guard_supply_state::{Cli, Digest, Token},
    };
    let acknowledged = "project/config/capability-acknowledgements.local.json";
    let outcome = Console::with_python(LOUD).run(&json!({"name": "", "remote": GUARDED,
        "state": "clean", "argv": ["sync", "--apply"],
        "env": {"MIR_CAPABILITY_NATIVE_ARTIFACTS": "1"},
        "edit": {
            acknowledged: {"mode": "644", "json": {"active_package_digest_acknowledgements":
                {"mir-lifecycle-hooks": "<digest:hooks>"}}},
            "project/config/capability-sources.json":
                "file 644 hooks:config/capability-sources.json"}}));
    assert_eq!(outcome["exit"], 0, "{outcome}");
    let home = tempfile::tempdir().unwrap();
    let receipt = outcome["changes"]["cap/active.json"]["json"].to_string();
    let receipt = remote().expand(&receipt, home.path());
    fs::write(home.path().join("active.json"), receipt).unwrap();
    let invocation = Invocation {
        cli: Cli::Claude,
        cli_version: Token::new("unmeasured").unwrap(),
        registration: Digest::new(&"0".repeat(64)).unwrap(),
    };
    let facts = release_facts_at(home.path(), &target(), invocation).unwrap();
    let commit = &remote().commits[GUARDED];
    assert_eq!(facts.release_id.as_str(), commit);
    assert_eq!(facts.release_commit.as_str(), commit);
    assert!(facts.expected_package.is_some());
}
/// The first writers: the whole of `attest` and `finalize`.
#[test]
fn attest_and_finalize() {
    let console = Console::with_python(LOUD);
    settle(["attest", "finalize", "writers"].map(|name| compare(name, &recorded(name), &console)));
}
/// A fault is told in one line with its cause, before anything is written. The Python program ended
/// with a traceback, or got along in another way.
#[cfg(unix)]
#[test]
fn a_fault_has_one_line() {
    let console = Console::with_python(LOUD);
    let finalize = ["finalize", "--apply", "--after-restart"];
    let no_text = json!({"mode": "644", "base64": BASE64});
    let script = |text: &str| json!({"mode": "755", "text": format!("#!/bin/sh\n{text}\n")});
    let other = json!({"PATH": "<root>/other:<root>/bin:/usr/bin:/bin"});
    let deep = "yes '[' | head -200000 | tr -d '\\n'";
    for (argv, edit, env, told) in [
        (
            &["check"][..],
            json!({}),
            json!({"TMPDIR": "<root>/none"}),
            "No such file or directory (os error 2) at path \
            \"<root>/none/mir-capability-check-<random>\"",
        ),
        (
            &["sync", "--apply"],
            json!({}),
            json!({"PATH": "<root>/none"}),
            "[Errno 2] No such file or directory: 'git'",
        ),
        (
            &["status"],
            json!({"codex/config.toml": no_text}),
            json!({}),
            "the settings of Codex are no UTF-8 text: <root>/codex/config.toml",
        ),
        (
            &["update", "--apply"],
            json!({"codex/config.toml": no_text}),
            json!({}),
            "the settings of Codex are no UTF-8 text: <root>/codex/config.toml",
        ),
        (
            &finalize,
            json!({"cap/active.json": no_text}),
            json!({}),
            "'utf-8' codec can't decode byte 0xff in position 0: invalid start byte: \
            <root>/cap/active.json",
        ),
        (
            &["status"],
            json!({"other": "dir 755", "other/claude": script(deep)}),
            other.clone(),
            "<root>/other/claude plugin list --json: maximum recursion depth exceeded while \
            decoding a JSON array from a unicode string",
        ),
        (
            &finalize,
            json!({"other": "dir 755", "other/codex": {"mode": "755", "text": "#!/none\n"}}),
            other.clone(),
            "[Errno 2] No such file or directory: '<root>/other/codex'",
        ),
    ] {
        let case = json!({"name": "", "remote": "A", "state": "attested", "argv": argv,
            "edit": edit, "env": env});
        let outcome = console.run(&case);
        assert_eq!(outcome["stderr"], format!("ERROR: {told}\n"), "{argv:?}");
        assert_eq!(
            (&outcome["exit"], &outcome["stdout"]),
            (&json!(1), &json!(""))
        );
        assert_eq!(outcome["changes"], json!({}), "{told}");
    }
}
const MARKED: &str = "ERROR: a capability home with a generation marker is only read: \
    <root>/cap/.capability-generation.json; when no older Mir uses this home, move that file away \
    and run the command again\n";
/// The line without what the console puts around a refusal.
fn marked() -> &'static str {
    MARKED.trim_end().trim_start_matches("ERROR: ")
}
/// A home with a generation marker is only read. A write refuses before it asks a program or makes
/// its guard, whatever the marker says.
#[test]
fn a_marked_home_is_only_read() {
    let console = Console::with_python(LOUD);
    for (phase, argv) in [
        ("stable", "finalize --apply --after-restart"),
        ("interrupted", "attest --runtime claude-code --apply"),
        ("busy", "finalize --apply"),
        ("stable", "sync --apply"),
        ("interrupted", "update --apply"),
    ] {
        let mut case = json!({"name": "", "remote": "A", "state": "attested", "edit": {},
            "argv": argv.split(' ').collect::<Vec<_>>(), "generation": phase});
        let outcome = console.run(&case);
        assert_eq!(
            (&outcome["exit"], &outcome["stderr"]),
            (&json!(1), &json!(MARKED))
        );
        assert_eq!(outcome["calls"], json!([]), "{phase}");
        // The first change would stop it: there is none.
        case["stops"] = json!(["1:fault"]);
        assert_eq!(console.run(&case)["stderr"], MARKED, "{phase}");
    }
    // A preview says the same and is not ready. Without the marker it is.
    let seen = "attest --runtime claude-code --observed-skill mir-core:run --observed-skill \
        mir-core:keep --observed-skill mir-extra:review --json";
    for (argv, ready) in [
        ("check --json", "ready_to_apply"),
        ("sync --json", "ready_to_apply"),
        ("update --json", "ready_to_apply"),
        ("finalize --after-restart --json", "ready_to_finalize"),
        (seen, "ready_to_attest"),
    ] {
        let mut case = json!({"name": "", "remote": "A", "state": "attested", "edit": {},
            "argv": argv.split_whitespace().collect::<Vec<_>>(),
            "env": {"CLAUDE_CODE_SESSION_ID": "another-session"}});
        let mut expected = console.run(&case)["stdout"]["json"].take();
        assert_eq!(expected[ready], true, "{argv}: {expected}");
        expected[ready] = json!(false);
        expected["refusal"] = json!(marked());
        case["generation"] = json!("stable");
        let shown = console.run(&case)["stdout"]["json"].take();
        assert_eq!(shown, expected, "{argv}");
    }
    // An older program finishes just before the guard is made.
    let case = json!({"name": "", "remote": "A", "state": "attested", "edit": {},
        "argv": ["finalize", "--apply", "--after-restart"], "stops": ["1:else"],
        "env": {"MIR_CASE_ELSE": format!("touch {MARKER}")}});
    let outcome = console.run(&case);
    assert_eq!(outcome["stderr"], MARKED, "{outcome}");
    assert_eq!(outcome["changes"], json!({}));
    // What the line says to do works.
    let case = json!({"name": "", "remote": "A", "state": "attested", "edit": {},
        "argv": ["finalize", "--apply", "--after-restart"], "generation": "stable",
        "then": [format!("mv {MARKER} was"), ["finalize", "--apply", "--after-restart"]]});
    let outcome = console.run(&case);
    assert_eq!(
        outcome["afterwards"][0],
        json!({"exit": 0, "stderr": ""}),
        "{outcome}"
    );
}
/// While one program writes, the other one hears so. The stand-in of Claude, which the first one
/// asks under its guard, starts the second one.
#[test]
fn one_writer_at_a_time() {
    let path = |console: &Console| {
        let console = console.folder.path().join("mir");
        console.to_str().unwrap().replace('\\', "/")
    };
    let finalize = "finalize --apply --after-restart --json";
    let native = Console::with_python(LOUD);
    #[cfg(unix)]
    let python = Console::python();
    #[cfg(unix)]
    let pairs = [(&native, &python), (&python, &native), (&native, &native)];
    #[cfg(windows)]
    let pairs = [(&native, &native)];
    for (first, second) in pairs {
        for (remote, work, more) in [
            ("A", finalize, finalize),
            ("A", finalize, "sync --apply --json"),
            ("B", "update --apply --json", finalize),
            ("A", "sync --apply --json", "update --apply --json"),
        ] {
            let script = format!(
                "#!/bin/sh\nheard=\"$MIR_CASE_ROOT/tmp/second\"\nif [ ! -e \"$heard\" ]; then\n  \
                (cd \"$MIR_CASE_ROOT/project\"; '{}' capability {more}) > \"$heard\" 2>&1\n\
                fi\nexec \"$MIR_CASE_ROOT/bin/claude\" \"$@\"\n",
                path(second)
            );
            let case = json!({"name": "", "remote": remote, "state": "attested",
                "argv": work.split(' ').collect::<Vec<_>>(),
                "edit": {"other": "dir 755", "other/claude": {"mode": "755", "text": script}},
                "env": {"PATH": "<root>/other:<root>/bin:/usr/bin:/bin"}});
            let outcome = first.run(&case);
            assert_eq!(outcome["exit"], 0, "{outcome}");
            let heard = &outcome["changes"]["tmp/second"]["text"];
            let active = "ERROR: another capability apply is active: <root>/cap/.apply.lock\n";
            assert_eq!(*heard, active, "{work} / {more}");
            assert!(outcome["changes"].get("cap/.apply.lock").is_none());
        }
    }
}
/// The home leaves its place while a runtime answers: the writer does not follow.
#[test]
fn a_home_that_moves_is_not_written() {
    for (change, message) in [
        ("ln -s moved cap", "capability home is unsafe"),
        ("cp -R moved cap", "capability home identity changed"),
        (":", "capability home is missing"),
    ] {
        let script = format!(
            "#!/bin/sh\ncd \"$MIR_CASE_ROOT\"; [ -d moved ] || {{ mv cap moved; {change}; }}\n\
            exec \"$MIR_CASE_ROOT/bin/claude\" \"$@\"\n"
        );
        let words = "attest --runtime claude-code --observed-skill mir-core:run --observed-skill \
            mir-core:keep --observed-skill mir-extra:review --apply";
        let case = json!({"name": "", "remote": "A", "state": "synced",
            "argv": words.split(' ').collect::<Vec<_>>(),
            "edit": {"other": "dir 755", "other/claude": {"mode": "755", "text": script}},
            "env": {"PATH": "<root>/other:<root>/bin:/usr/bin:/bin", "CLAUDE_SESSION_ID": "new"}});
        let outcome = Console::with_python(LOUD).run(&case);
        assert_eq!(
            outcome["stderr"],
            format!("ERROR: {message}\n"),
            "{outcome}"
        );
        let state = case_system::case(&remote().states["synced"]["cap/active.json"]);
        assert_eq!(outcome["changes"]["moved/active.json"], state, "{message}");
        // The guard stays with the home that it belongs to.
        assert_eq!(
            outcome["changes"]["moved/.apply.lock"], "dir 755",
            "{message}"
        );
    }
}
/// The Python program must not start on what a native writer began, so a disk that refuses is a
/// refusal with the words of the system. The Python program ended with a traceback.
#[cfg(unix)]
#[test]
fn a_disk_that_refuses() {
    let case = json!({"name": "", "remote": "A", "state": "attested",
        "argv": ["finalize", "--apply", "--after-restart"],
        "edit": {"project/.mir": "dir 555"}});
    let outcome = Console::with_python(LOUD).run(&case);
    let told = "ERROR: [Errno 13] Permission denied: '<root>/project/.mir'\n";
    assert_eq!(outcome["stderr"], told, "{outcome}");
    assert_eq!(outcome["changes"], json!({}));
}
/// The bootstrap activates and finalizes with the same commands. What they warn of and refuse is in
/// its result.
#[test]
fn bootstrap() {
    let mut native = Console::with_python(LOUD);
    native.program = BOOTSTRAP;
    let (older, cases): (Vec<_>, Vec<_>) = recorded("bootstrap")
        .into_iter()
        .partition(|case| case["name"] == "an-older-form");
    settle([compare("bootstrap", &cases, &native)]);
    // The Python program wrote an enrollment without a binding here.
    let outcome = native.run(&older[0]);
    let told = format!("ERROR: {}", older_form(1, UPDATE));
    let result = &outcome["stdout"]["json"];
    assert_eq!(*result, json!(["failed", {"reason": told}]), "{outcome}");
    assert_eq!(outcome["changes"], json!({}));
    assert_eq!(outcome["stderr"], "");
}
/// A project with every surface that `mir bootstrap` asks for, and the files of the provider. The
/// command refuses on Windows, because `setup.sh`, which makes its environment, does not run there.
#[cfg(unix)]
fn bootstrapped(console: &Console, more: Value) -> Value {
    let mut edit = Map::new();
    for path in [
        "AGENTS.md",
        ".ai-harness/deny-list.yaml",
        ".claude/agents/main-orchestrator.md",
        ".claude/hooks/test.sh",
        ".codex/agents/fixture-main.toml",
        ".codex/agents/main-orchestrator.toml",
    ] {
        edit.insert(path.into(), json!("text"));
    }
    for path in ["sub-agent-policy", "adopter-boundary", "adopter-payload"] {
        edit.insert(format!("config/{path}.json"), json!("{}"));
    }
    edit.insert(
        ".claude/settings.json".into(),
        json!("{\"hooks\":{\"Test\":[]}}"),
    );
    let edit = edit.into_iter();
    let edit = edit.map(|(path, text)| {
        (
            format!("project/{path}"),
            json!({"mode": "644", "text": text}),
        )
    });
    let mut edit: Map<_, _> = edit.collect();
    let agent = "project/.claude/agents/fixture-main.md";
    edit.insert(agent.into(), remote().states["synced"][agent].clone());
    edit.insert(
        "other/jq".into(),
        json!({"mode": "755", "text": "#!/bin/sh\nexit 1\n"}),
    );
    for path in edit.keys().cloned().collect::<Vec<_>>() {
        let folders = Path::new(&path).ancestors().skip(1);
        let folders = folders.filter_map(|path| path.to_str().filter(|path| !path.is_empty()));
        edit.extend(folders.map(|path| (path.into(), json!("dir 755"))));
    }
    let argv = "--profile code_app --slug sample --purpose Synthetic --stack Rust --json";
    let mut case = json!({"name": "", "remote": "A", "state": "clean", "command": "bootstrap",
        "argv": argv.split(' ').collect::<Vec<_>>(), "edit": edit,
        "env": {"PATH": "<root>/bin:<root>/other:/usr/bin:/bin"}});
    for (key, value) in more.as_object().unwrap() {
        match case[key].as_object_mut() {
            Some(held) => held.extend(value.as_object().unwrap().clone()),
            None => case[key] = value.clone(),
        }
    }
    console.run(&case)
}
/// An interpreter that tells its version, which the receipt names, and nothing else.
#[cfg(unix)]
const VERSION: &str = "[ \"$1\" != -I ] || { printf '\\000[\"3.14.0\", true]\\000'; exit 0; }\n";
/// The whole command, up to its receipt.
#[cfg(unix)]
#[test]
fn a_bootstrap_activates_without_python() {
    let console = Console::with_python(&format!("{VERSION}{LOUD}"));
    let outcome = bootstrapped(&console, json!({}));
    assert_eq!(outcome["stderr"], "");
    assert_eq!(outcome["exit"], 0);
    let receipt = &outcome["stdout"]["json"];
    assert_eq!(receipt["status"], "restart_required", "{receipt}");
    let first = recorded("bootstrap").remove(0);
    let mut expected = first["stdout"]["json"][1].clone();
    expected["status"] = json!("restart_required");
    expected["lock_sha256"] = receipt["capabilities"]["lock_sha256"].clone();
    assert_eq!(receipt["capabilities"], expected);
    let lock = "project/.mir/capability-lock.json";
    assert_eq!(outcome["changes"][lock], first["changes"][lock]);
}
/// An interrupt during that: the undo is done and the guard is gone before the bootstrap ends.
#[cfg(unix)]
#[test]
fn an_interrupted_bootstrap_takes_the_activation_back() {
    let console = Console::with_python(&format!("{VERSION}{LOUD}"));
    let install = "claude plugin install mir-core@mir-yoke --scope user";
    let outcome = bootstrapped(
        &console,
        json!({"faults": [format!("once|{install}|INT|")]}),
    );
    assert_eq!(outcome["exit"], INTERRUPTED, "{outcome}");
    assert_eq!(
        (&outcome["stdout"], &outcome["stderr"]),
        (&json!(""), &json!(""))
    );
    let changes = outcome["changes"].as_object().unwrap();
    let left = |path: &&String| path.starts_with("cap/") || path.contains("capability-lock");
    let left: Vec<_> = changes.keys().filter(left).collect();
    assert_eq!(left, ["cap/tmp"]);
    assert!(!changes.contains_key("project/.mir/bootstrap-receipt.json"));
}
/// What `mir capability` refuses is the reason in the receipt of the bootstrap.
#[cfg(unix)]
#[test]
fn a_bootstrap_tells_why_nothing_was_activated() {
    let console = Console::with_python(&format!("{VERSION}{LOUD}"));
    let gone = "ERROR: No such file or directory (os error 2) at path \
        \"<root>/none/mir-capability-check-<random>\"";
    for (more, reason) in [
        (
            json!({"state": "active", "generation": "stable"}),
            MARKED.trim_end(),
        ),
        (json!({"env": {"TMPDIR": "<root>/none"}}), gone),
    ] {
        let outcome = bootstrapped(&console, more);
        assert_eq!(
            (&outcome["exit"], &outcome["stderr"]),
            (&json!(1), &json!(""))
        );
        let receipt = &outcome["stdout"]["json"];
        assert_eq!(receipt["status"], "incomplete", "{outcome}");
        let capabilities = json!({"status": "failed", "reason": reason});
        assert_eq!(receipt["capabilities"], capabilities);
        let changes = outcome["changes"].as_object().unwrap();
        let written = &changes["project/.mir/bootstrap-receipt.json"];
        assert_eq!(written["json"], *receipt);
        let state = |path: &&String| path.starts_with("cap/") || path.ends_with("memory.db");
        assert_eq!(changes.keys().find(state), None);
    }
}
/// Blocks or takes an interrupt on this thread.
#[cfg(unix)]
fn interrupts(how: std::ffi::c_int) {
    // SAFETY: the set is initialised before it is used, and the old mask is not asked for.
    unsafe {
        let mut set = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        libc::sigaddset(&mut set, libc::SIGINT);
        libc::pthread_sigmask(how, &set, std::ptr::null_mut());
    }
}
/// The harness runs a test beside its main thread, also with one test thread. A signal that the
/// main thread takes can come one step later than the one that it belongs to. So in the program of
/// a case only the thread of the case takes it, as in the console, which has one.
#[cfg(unix)]
extern "C" fn leave_interrupts_to_the_case() {
    if ["MIR_CASE_WORDS", "MIR_CASE_BOOTSTRAP"]
        .iter()
        .any(|name| std::env::var_os(name).is_some())
    {
        interrupts(libc::SIG_BLOCK);
    }
}
// SAFETY: both systems call each function of this section once before `main`.
#[cfg(unix)]
#[used]
#[cfg_attr(target_os = "linux", unsafe(link_section = ".init_array"))]
#[cfg_attr(target_os = "macos", unsafe(link_section = "__DATA,__mod_init_func"))]
static BEFORE_MAIN: extern "C" fn() = leave_interrupts_to_the_case;

/// Not a test of its own: the program of a case of the bootstrap, as `bootstrap.py` for Python.
#[test]
fn bootstraps_where_a_case_says() {
    use handoff_packet::mir_cli::bootstrap as b;
    let Ok(words) = std::env::var("MIR_CASE_BOOTSTRAP") else {
        return;
    };
    #[cfg(unix)]
    interrupts(libc::SIG_UNBLOCK);
    let words: Vec<_> = words.split(' ').skip(1).collect();
    let root = std::env::current_dir().unwrap();
    let mut host = b::ProductionHost::default();
    let (status, evidence) = match words[0] {
        "activate" => b::activate_capabilities(&root, words[1], &mut host),
        _ => b::finalize_capabilities(&root, Some(&json!({"status": words[1]})), &mut host),
    }
    .unwrap();
    let mut evidence = b::scalar_evidence(&evidence).unwrap();
    if let Some(digest) = evidence.get_mut("lock_sha256") {
        let lock = fs::read(root.join(".mir/capability-lock.json")).unwrap();
        *digest = json!(*digest == sha256(&lock));
    }
    let result = python_json::Value::from(&json!([status, evidence]));
    print!("{}", result.json_sorted(false) + "\n");
    std::process::exit(0);
}
/// Not a test of its own: the program of a case with `stops`.
#[test]
fn stops_where_a_case_says() {
    if let Ok(words) = std::env::var("MIR_CASE_WORDS") {
        #[cfg(unix)]
        interrupts(libc::SIG_UNBLOCK);
        stop::run(&words);
    }
}
/// An interrupt between the two files of `finalize`: the lock is active, the receipt is as before,
/// the guard is gone and the program ends by the signal. The records `after-a-stop-between-the-
/// files` hold what the next command says of that.
#[test]
fn a_stop_between_the_two_files() {
    let case = json!({"name": "", "remote": "A", "state": "attested", "edit": {},
        "argv": ["finalize", "--apply", "--after-restart"], "stops": ["3:INT"]});
    let outcome = Console::with_python(LOUD).run(&case);
    assert_eq!(outcome["exit"], INTERRUPTED, "{outcome}");
    let changes = outcome["changes"].as_object().unwrap();
    assert_eq!(
        changes.keys().collect::<Vec<_>>(),
        ["project/.mir/capability-lock.json"]
    );
    let registration = &changes["project/.mir/capability-lock.json"]["json"]["registration"];
    assert_eq!(registration["status"], "active");
}
/// An apply that stops before any of its changes. The Python program made the same changes in the
/// same order; what it left, and what the next commands say of it, is in the records.
#[test]
fn stops() {
    let native = Console::with_python(LOUD);
    let native = compare("stops", &recorded("stops"), &native);
    // The Python program goes on from where the native one stopped, too.
    #[cfg(unix)]
    let python = |family| {
        let mut killed = recorded(family);
        killed.retain(|case| case["then"].is_array() && case.get("stops").is_some());
        assert!(killed.len() > 10, "{family}");
        compare(family, &killed, &Console::python())
    };
    settle([
        native,
        #[cfg(unix)]
        python("stops"),
        #[cfg(unix)]
        python("older"),
    ]);
}
/// An update to a source with one command less, or another case of it, stopped on the way.
fn stopped(more: Value) -> Value {
    let mut case = json!({"name": "", "remote": "retired", "state": "active", "edit": {},
        "argv": ["update", "--apply"]});
    let more = more.as_object().unwrap().clone();
    case.as_object_mut().unwrap().extend(more);
    Console::with_python(LOUD).run(&case)
}
/// The changes of that update to a disk are: 1 guard, 2 stage, 3 old provider aside, 4 new provider,
/// 5 agent, 6 command, 7 retired command, 8 derived files, 9 receipt, 10 registry, 11 ledger, 12
/// lock, 13 old provider removed, 14 stage removed, 15 guard removed. A fault at 12 begins the undo:
/// 13 new provider removed, 14 old provider back, 15 agent, 16 command, 17 retired command, 18
/// derived files, 19 registry, 20 receipt.
const LOCK: &str = "12:fault";
fn full(path: &str) -> String {
    format!("[Errno 28] No space left on device: '<root>/{path}'")
}
/// Bytes, modes and links are as before, and a file that the apply does not manage is not touched.
/// The Python program gave its own mode to each file and made a file out of a foreign link.
#[test]
fn an_undo_gives_back_what_was_there() {
    let state = &remote().states["active"];
    let mut edit = Map::new();
    let with = |path: &str, mode: &str| {
        let mut entry = state[path].clone();
        match entry.as_str() {
            Some(text) => entry = json!(text.replacen("file 600", &format!("file {mode}"), 1)),
            None => entry["mode"] = json!(mode),
        }
        assert_ne!(entry, state[path], "{path}");
        (path.to_owned(), entry)
    };
    edit.extend([
        with("project/.claude/agents/fixture-main.md", "644"),
        with("project/.claude/commands/run.md", "755"),
        with("project/.claude/commands/review.md", "640"),
        with("project/.mir/capability-lock.json", "644"),
        with("cap/active.json", "644"),
        with("cap/consumers.json", "664"),
    ]);
    let local = "project/.claude/agents/fixture-local.md";
    edit.insert(local.into(), json!("link ../../own.md"));
    edit.insert(
        "project/own.md".into(),
        json!({"mode": "644", "text": "own"}),
    );
    let told = "ERROR: capability apply failed and local rollback was complete: ";
    let told = format!("{told}{}\n", full("project/.mir/capability-lock.json"));
    let ends = [(LOCK, 1, &*told), ("12:INT", INTERRUPTED, "")];
    for (stop, exit, told) in ends {
        let outcome = stopped(json!({"stops": [stop], "edit": edit}));
        assert_eq!(outcome["changes"], json!({}), "{stop}");
        assert_eq!(outcome["exit"], exit, "{stop}");
        assert_eq!(outcome["stderr"], told, "{stop}");
    }
}
/// A second fault, inside the undo: each other step is done, and the failed ones are named.
#[test]
fn an_undo_that_fails_goes_on() {
    let whole = stopped(json!({}));
    let documents = ["cap/active.json", "cap/consumers.json"];
    let (agent, command) = (".claude/agents/fixture-main.md", ".claude/commands/run.md");
    let (agent, command) = (format!("project/{agent}"), format!("project/{command}"));
    let retired = "project/.claude/commands/review.md";
    let derive = "project/scripts/generate_codex_derivatives.sh";
    let packages = |cause| format!("the packages of the runtimes: {cause}");
    let mixed = packages("the provider of before does not agree with its documents");
    let unbound = packages("active provider configuration is missing or unbound");
    let back = full("cap/.active.previous' -> '<root>/cap/active");
    let begun = "capability apply failed and local rollback was incomplete";
    let begun = format!(
        "ERROR: {begun}: {}",
        full("project/.mir/capability-lock.json")
    );
    for (number, failed, left) in [
        (13, vec![full("cap/active")], &documents[..]),
        (14, vec![back], &documents[..]),
        (15, vec![full(&agent)], &[&agent]),
        (16, vec![full(&command)], &[&command]),
        (17, vec![full(retired)], &[retired]),
        (18, vec![full(derive)], &[]),
        (19, vec![full(documents[1]), mixed], &documents[1..]),
        (20, vec![full(documents[0]), unbound], &documents[..1]),
    ] {
        let fault = format!("{number}:fault");
        let outcome = stopped(json!({"stops": [LOCK, fault]}));
        assert_eq!(outcome["exit"], 1, "{number}");
        let told = format!("{begun}\n- {}\n", failed.join("\n- "));
        assert_eq!(outcome["stderr"], told, "{number}");
        let changes = outcome["changes"].as_object().unwrap();
        let own = |path: &&String| {
            (path.starts_with("cap/") || path.starts_with("project/"))
                && !path.starts_with("cap/active/")
                && !path.starts_with("cap/.active.previous")
                && *path != "cap/active"
        };
        assert_eq!(
            changes.keys().filter(own).collect::<Vec<_>>(),
            left,
            "{number}"
        );
        for path in left {
            assert_eq!(changes[*path], whole["changes"][*path], "{number} {path}");
        }
        // The packages of the runtimes follow the documents.
        let calls = outcome["calls"].as_array().unwrap();
        let undo = calls
            .iter()
            .skip_while(|call| call[1] != "<root>/project/.mir/capability-lock.json");
        let asked = undo
            .filter(|call| call[0] == "claude" || call[0] == "codex")
            .count();
        assert_eq!(asked > 0, (15..=18).contains(&number), "{number}");
        if number > 14 {
            continue;
        }
        // The provider of before is complete beside its place.
        let kept = "cap/.active.previous/";
        let kept = changes
            .iter()
            .filter_map(|row| Some((row.0.strip_prefix(kept)?, row.1)));
        let held = remote().states["active"].iter();
        let held = held.filter_map(|row| Some((row.0.strip_prefix("cap/active/")?, row.1)));
        assert_eq!(
            kept.collect::<Vec<_>>(),
            held.collect::<Vec<_>>(),
            "{number}"
        );
    }
    // An interrupt does not hide what is left.
    let outcome = stopped(json!({"stops": ["12:INT", "15:fault"]}));
    assert_eq!(outcome["exit"], 1, "{outcome}");
    let told = "ERROR: capability apply failed and local rollback was incomplete: interrupted\n- ";
    assert_eq!(outcome["stderr"], format!("{told}{}\n", full(&agent)));
}
/// The running sessions of the account read the provider: a wrong backup does not cost them the new
/// one. What follows the provider waits; the files of the project go back.
#[test]
fn a_backup_that_is_not_the_provider_of_before() {
    let backup = "cap/.active.previous";
    let words = format!("mv {backup} was; mkdir {backup}; echo own > {backup}/own");
    let outcome = stopped(json!({"stops": ["11:else", LOCK], "env": {"MIR_CASE_ELSE": words}}));
    assert_eq!(outcome["exit"], 1);
    let told = "ERROR: capability apply failed and local rollback was incomplete:";
    let lock = full("project/.mir/capability-lock.json");
    let cause = "<root>/cap/active: <root>/cap/.active.previous is not the provider of before";
    let told = format!("{told} {lock}\n- {cause}\n");
    assert_eq!(outcome["stderr"], told);
    let below = |outcome: &Value, folder: &str| {
        let changes = outcome["changes"].as_object().unwrap().clone().into_iter();
        let changes = changes.filter(|row| row.0.starts_with(folder));
        changes.collect::<Vec<_>>()
    };
    let new = stopped(json!({}));
    assert_eq!(new["exit"], 0);
    assert!(!below(&new, "cap/active").is_empty());
    assert_eq!(below(&outcome, "cap/active"), below(&new, "cap/active"));
    assert_eq!(below(&outcome, "project/"), []);
    let own = json!({"mode": "644", "text": "own\n"});
    let kept = below(&outcome, &format!("{backup}/"));
    assert_eq!(kept, [(format!("{backup}/own"), own)]);
}
/// The documents of before name the bytes of before, so the file that did not go back is a changed
/// target of the next command.
#[test]
fn a_file_that_does_not_go_back_is_a_changed_target() {
    let agent = "project/.claude/agents/fixture-main.md";
    let outcome = stopped(json!({"remote": "B", "stops": ["11:fault", "14:fault"]}));
    let (begun, faults) = outcome["stderr"]
        .as_str()
        .unwrap()
        .split_once('\n')
        .unwrap();
    assert!(begun.contains("rollback was incomplete"), "{begun}");
    assert_eq!(faults, format!("- {}\n", full(agent)));
    let changes = outcome["changes"].as_object().unwrap();
    assert_eq!(changes.keys().collect::<Vec<_>>(), [agent]);
    let next =
        |argv: Value| stopped(json!({"remote": "B", "argv": argv, "edit": outcome["changes"]}));
    let check = &next(json!(["check", "--json"]))["stdout"]["json"];
    let agent = agent.strip_prefix("project/").unwrap();
    assert_eq!(check["agent_changes"][agent], "diverged", "{check:#}");
    assert_eq!(check["ready_to_apply"], false);
    let told = "ERROR: project-local agents diverged from the trusted source or prior lock; refusing \
        overwrite: ";
    let outcome = next(json!(["update", "--apply"]));
    assert_eq!(outcome["stderr"], format!("{told}{agent}\n"));
}
/// The lock is written, so the apply is done. An interrupt waits for the end of the cleanup.
#[test]
fn a_stop_during_the_cleanup() {
    let whole = stopped(json!({}));
    let again = json!([["update", "--apply"]]);
    for number in 13..=15 {
        let stops = [format!("{number}:INT")];
        let outcome = stopped(json!({"stops": stops, "then": again}));
        assert_eq!(
            (&outcome["exit"], &outcome["stderr"]),
            (&json!(INTERRUPTED), &json!("")),
            "{number}"
        );
        assert_eq!(outcome["changes"], whole["changes"], "{number}");
        assert_eq!(
            outcome["afterwards"][0],
            json!({"exit": 0, "stderr": ""}),
            "{number}"
        );
    }
    let (backup, stage) = ("cap/.active.previous", "cap/tmp/apply-<random>");
    let guard = "cap/.apply.lock";
    let moved = format!(
        "{}' -> '<root>/cap/.active.stale-<random>'",
        full(backup).trim_end_matches('\'')
    );
    let blocked = format!(
        "Warning: the new state is active, but the provider of before is left in \
        <root>/{backup}: {moved}; the next apply refuses until somebody removes that folder\n"
    );
    let prior = "ERROR: a prior capability backup exists; inspect it before applying\n";
    let active = format!("ERROR: another capability apply is active: <root>/{guard}\n");
    for (stops, exit, told, left, next) in [
        (
            vec!["13:fault"],
            0,
            String::new(),
            "cap/.active.stale-<random>",
            "",
        ),
        (
            vec!["13:fault", "14:fault"],
            0,
            blocked.clone(),
            backup,
            prior,
        ),
        (
            vec!["14:fault"],
            0,
            format!("Warning: <root>/{stage} is left: {}\n", full(stage)),
            stage,
            "",
        ),
        (
            vec!["15:fault"],
            1,
            format!(
                "ERROR: the work is done, but <root>/{guard} is left: {}\n",
                full(guard)
            ),
            guard,
            &*active,
        ),
        (
            vec!["14:INT", "15:fault"],
            1,
            format!(
                "ERROR: the work is done, but <root>/{guard} is left: {}\n",
                full(guard)
            ),
            guard,
            &*active,
        ),
    ] {
        let outcome = stopped(json!({"stops": stops, "then": again}));
        assert_eq!(
            (&outcome["exit"], &outcome["stderr"]),
            (&json!(exit), &json!(told)),
            "{stops:?}"
        );
        let mut changes = outcome["changes"].as_object().unwrap().clone();
        assert!(changes.contains_key(left), "{stops:?}");
        changes.retain(|path, _| !path.starts_with(left));
        assert_eq!(json!(changes), whole["changes"], "{stops:?}");
        let exit = i32::from(!next.is_empty());
        assert_eq!(
            outcome["afterwards"][0],
            json!({"exit": exit, "stderr": next}),
            "{stops:?}"
        );
    }
    // An old provider that the disk really keeps, and an interrupt on top. Windows has no mode for
    // it; see `a_provider_that_cannot_leave_stays_whole`.
    if cfg!(windows) {
        return;
    }
    let folder = "cap/active/plugins/mir-core/skills";
    let outcome = stopped(json!({"stops": ["13:INT", "14:fault"], "edit": {folder: "dir 555"}}));
    assert_eq!(
        (&outcome["exit"], &outcome["stderr"]),
        (&json!(INTERRUPTED), &json!(blocked))
    );
}
/// Somebody else works in the same folders. A retired file that is not the known one any more is
/// not removed, and a folder that took the place of another one stays as it is.
#[test]
fn somebody_else_changes_something_meanwhile() {
    let retired = ".claude/commands/review.md";
    let failed = "ERROR: capability apply failed and local rollback was";
    let swap = |name| format!("mv {name} was; mkdir {name}; echo own > {name}/own");
    let own = json!({"mode": "644", "text": "own\n"});
    for (stop, words, told, replaced) in [
        (
            "6:else",
            format!("echo own > project/{retired}"),
            format!("{failed} complete: retired file changed: {retired}\n"),
            None,
        ),
        (
            "9:else",
            swap("project"),
            format!(
                "{failed} incomplete: project root identity changed\n- <root>/project: it is \
                another folder now\n"
            ),
            Some("project"),
        ),
        (
            "8:else",
            swap("cap"),
            format!(
                "{failed} incomplete: capability home identity changed\n- <root>/cap/active: \
                capability home identity changed\n"
            ),
            Some("cap"),
        ),
    ] {
        // Windows moves no folder in which a program works.
        if cfg!(windows) && replaced == Some("project") {
            continue;
        }
        let outcome = stopped(json!({"stops": [stop], "env": {"MIR_CASE_ELSE": words}}));
        assert_eq!(outcome["exit"], 1, "{stop}");
        assert_eq!(outcome["stderr"], told, "{stop}");
        let Some(name) = replaced else {
            assert_eq!(outcome["changes"], json!({}), "{stop}");
            continue;
        };
        let changes = outcome["changes"].as_object().unwrap();
        let there = changes.iter().filter(|row| !row.1.is_null());
        let there = there.filter(|row| row.0.starts_with("cap/") || row.0.starts_with("project/"));
        let there: Vec<_> = there.collect();
        assert_eq!(there, [(&format!("{name}/own"), &own)], "{stop}");
    }
}
/// A runtime that waits for the network does not keep the status waiting. The record cannot hold
/// it: the Python program had no limit.
#[test]
fn status_of_a_runtime_that_does_not_answer() {
    let case = json!({"name": "", "remote": "A", "state": "active", "argv": ["status", "--json"],
        "edit": {}, "faults": ["always|codex plugin list --json|HANG|"]});
    let outcome = Console::with_python(LOUD).run(&case);
    assert_eq!(outcome["exit"], 0, "{outcome}");
    let runtimes = &outcome["stdout"]["json"]["activation"]["runtimes"];
    let codex = &runtimes["codex-cli-desktop"];
    assert_eq!(codex["verified"], false, "{outcome}");
    assert_eq!(codex["reason"], "no-answer");
    assert_eq!(runtimes["claude-code"]["verified"], true);
}
/// Codex is asked for the marketplace of this repository only. Without the name it first loads its
/// whole remote catalogue, which can take longer than the limit.
#[test]
fn codex_is_asked_for_its_own_marketplace() {
    let case = json!({"name": "", "remote": "A", "state": "active", "argv": ["status", "--json"],
        "edit": {}, "env": {"MIR_CASE_OWN_LIST": "1"}});
    let outcome = Console::with_python(LOUD).run(&case);
    let runtimes = &outcome["stdout"]["json"]["activation"]["runtimes"];
    assert_eq!(runtimes["codex-cli-desktop"]["verified"], true, "{outcome}");
}
/// The place of the home without a name differs by system, so no record can hold it.
#[test]
fn status_of_the_usual_home() {
    let place = match std::env::consts::OS {
        "macos" => "Library/Caches/mir",
        "windows" => "AppData/Local/Mir",
        _ => ".cache/mir",
    };
    let guard = format!("user/{place}/capabilities/.apply.lock");
    let folders = Path::new(&guard)
        .ancestors()
        .map(|path| path.to_str().unwrap());
    let folders = folders.take_while(|path| *path != "user");
    let edit: Map<_, _> = folders
        .map(|path| (path.into(), json!("dir 755")))
        .collect();
    let case = json!({"name": "", "remote": "A", "state": "clean", "argv": ["status", "--json"],
        "edit": edit, "env": {"MIR_CAPABILITY_HOME": null}});
    let outcome = Console::with_python(LOUD).run(&case);
    assert_eq!(outcome["stdout"]["json"]["reason"], "busy", "{outcome}");
}
/// Nothing can be at such a place, so a record that names it is only described; that is the case
/// `unenrolled/receipt-of-another-place`. A writer gets no file there either.
#[cfg(windows)]
#[test]
fn a_home_that_windows_cannot_name_is_refused() {
    let console = Console::with_python(LOUD);
    for home in ["<root>/a<b", "<root>/a<b/cap", "<root>/a?/cap"] {
        let outcome = console.run(&json!({"name": "", "remote": "A", "state": "clean",
            "argv": ["sync", "--apply"], "edit": {}, "env": {"MIR_CAPABILITY_HOME": home}}));
        assert_eq!(outcome["exit"], 1, "{home}: {outcome:#}");
        assert_eq!(outcome["changes"], json!({}), "{home}: {outcome:#}");
    }
}
/// The home of the account names the console, for the programs that know no capability home.
#[cfg(windows)]
#[test]
fn the_account_is_told_where_its_console_is() {
    let acknowledged = "project/config/capability-acknowledgements.local.json";
    let outcome = Console::with_python(LOUD).run(&json!({"name": "", "remote": CONSOLE,
        "state": "clean", "argv": ["sync", "--apply", "--json"],
        "env": {"MIR_CAPABILITY_NATIVE_ARTIFACTS": "1"},
        "edit": {
            acknowledged: {"mode": "644", "json": {"active_package_digest_acknowledgements":
                {"mir-lifecycle-hooks": "<digest:hooks>"}}},
            "project/config/capability-sources.json":
                "file 644 hooks:config/capability-sources.json"}}));
    let pointer = &outcome["stdout"]["json"]["account_pointer"];
    assert_eq!(*pointer, json!({"status": "published"}), "{outcome:#}");
    let written = &outcome["changes"]["user/.local/state/mir/capability-home"];
    assert_eq!(written["text"], "<root>/cap\n");
}
/// Starts the program of the provider and leaves it running until there is a `tmp/done`.
#[cfg(windows)]
const RUNS: &str = "mkdir -p tmp; end=$PWD/tmp/done; tool=$PWD/cap/active/plugins/mir-core/bin/\
    tool.exe; cd /; \"$tool\" \"$end\" </dev/null >/dev/null 2>&1 & sleep 2";
/// A running program keeps its file on Windows. Its provider leaves its place all the same, and what
/// is left of it goes with a later apply.
#[cfg(windows)]
#[test]
fn a_running_program_does_not_stop_an_apply() {
    let ends = "ls -d cap/.active.stale-*; touch tmp/done; sleep 2";
    let console = Console::with_python(LOUD);
    let native = json!({"MIR_CAPABILITY_NATIVE_ARTIFACTS": "1"});
    let update = json!(["update", "--apply"]);
    let whole = json!({"exit": 0, "stderr": ""});
    let stale = |path: &String| path.contains(".active.stale-");
    // It runs from the provider of before.
    let head = &remote().commits["A"];
    let newer = format!("echo {head} > source.git/refs/heads/main");
    let outcome = console.run(&json!({"name": "", "remote": PROGRAM, "state": "clean",
        "argv": ["sync", "--apply"], "edit": {}, "env": native,
        "then": [RUNS, newer, update, ends, update]}));
    assert_eq!(outcome["stderr"], "", "{outcome:#}");
    assert_eq!(outcome["afterwards"][0], whole, "{outcome:#}");
    assert_eq!(outcome["afterwards"][1], whole, "{outcome:#}");
    let left = &outcome["afterwards"][2]["changes"];
    assert_eq!(left["cap/active.json"]["json"]["commit"], json!(head));
    assert!(!left.as_object().unwrap().keys().any(stale), "{left:#}");
    // It runs from the new provider, and the apply is taken back.
    let outcome = console.run(&json!({"name": "", "remote": PROGRAM, "state": "active",
        "argv": update, "edit": {}, "stops": ["11:else", LOCK], "then": [ends, update],
        "env": {"MIR_CAPABILITY_NATIVE_ARTIFACTS": "1", "MIR_CASE_ELSE": RUNS}}));
    let told = "ERROR: capability apply failed and local rollback was complete: ";
    let told = format!("{told}{}\n", full("project/.mir/capability-lock.json"));
    assert_eq!(outcome["stderr"], told, "{outcome:#}");
    let changes = outcome["changes"].as_object().unwrap();
    assert!(changes.keys().all(stale), "{outcome:#}");
    assert_eq!(outcome["afterwards"][0], whole, "{outcome:#}");
    let left = &outcome["afterwards"][1]["changes"];
    assert!(!left.as_object().unwrap().keys().any(stale), "{left:#}");
}
/// Windows moves no folder in which a program works. Then the state before stays in force, or the
/// new provider stays whole, and the one of before is complete beside it.
#[cfg(windows)]
#[test]
fn a_provider_that_cannot_leave_stays_whole() {
    let works = "cd cap/active/plugins; sleep 25 </dev/null >/dev/null 2>&1 & sleep 1";
    let begun = "ERROR: capability apply failed and local rollback was";
    let outcome = stopped(json!({"stops": ["2:else"], "env": {"MIR_CASE_ELSE": works}}));
    let told = outcome["stderr"].as_str().unwrap();
    assert!(told.starts_with(&format!("{begun} complete: ")), "{told}");
    assert!(told.contains("<root>/cap/active"), "{told}");
    assert_eq!(outcome["changes"], json!({}));

    let below = |outcome: &Value, folder: &str| {
        let changes = outcome["changes"].as_object().unwrap().clone().into_iter();
        let changes =
            changes.filter_map(|row| Some((row.0.strip_prefix(folder)?.to_owned(), row.1)));
        changes.collect::<Tree>()
    };
    let whole = stopped(json!({}));
    let outcome = stopped(json!({"stops": ["11:else", LOCK], "env": {"MIR_CASE_ELSE": works}}));
    let told = outcome["stderr"].as_str().unwrap();
    assert!(told.starts_with(&format!("{begun} incomplete: ")), "{told}");
    assert_eq!(told.matches("\n- ").count(), 1, "{told}");
    assert_eq!(below(&outcome, "cap/active/"), below(&whole, "cap/active/"));
    let mut before = remote().states["active"].clone();
    before.retain(|path, _| path.starts_with("cap/active/"));
    let kept = below(&outcome, "cap/.active.previous/");
    assert_eq!(kept.len(), before.len(), "{outcome:#}");
}
/// Windows has one folder for every way to write its name, and so has the registry one row for it.
#[cfg(windows)]
#[test]
fn a_project_has_one_row_in_every_spelling() {
    let changes = |cwd: &str| {
        let case = json!({"name": "", "remote": "B", "state": "active", "edit": {}, "cwd": cwd,
            "argv": ["update", "--apply"]});
        let outcome = Console::with_python(LOUD).run(&case);
        assert_eq!(outcome["stderr"], "", "{cwd}");
        assert_eq!(outcome["exit"], 0, "{cwd}");
        outcome["changes"].clone()
    };
    let usual = changes("project");
    let rows = usual["cap/consumers.json"]["json"]["consumers"].as_object();
    assert_eq!(rows.unwrap().len(), 1, "{usual:#}");
    assert_eq!(changes("PROJECT"), usual);
}
/// Below `/dev/null` a Git for Windows looks on the disk, where every account may make the folder.
/// With the word that this program gave before, it finds a script there, which its shell then takes
/// for one below the device: the command ends with 1. A program needs no shell. With the word of
/// today neither is found.
#[cfg(windows)]
#[test]
fn a_hook_below_dev_null_does_not_run() {
    struct Planted(PathBuf);
    impl Drop for Planted {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(self.0.join("null"));
            let _ = fs::remove_dir(&self.0);
        }
    }
    let temp = tempfile::tempdir().unwrap();
    let disk = temp.path().ancestors().last().unwrap();
    let planted = Planted(disk.join("dev"));
    let folder = planted.0.join("null");
    assert!(!folder.exists());
    fs::create_dir_all(&folder).unwrap();
    let hook = "#!/bin/sh\necho ran > hook-ran\n";
    fs::write(folder.join("post-checkout"), hook).unwrap();
    let source = temp.path().join("hook.rs");
    fs::write(
        &source,
        "fn main() { std::fs::write(\"hook-ran\", \"\").unwrap() }",
    )
    .unwrap();
    let program = temp.path().join("hook.exe");
    let built = Command::new(std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()))
        .args([source.as_path(), Path::new("-o"), &program])
        .status();
    assert!(built.unwrap().success());

    let ran = temp.path().join("hook-ran");
    let git = |words: &[&str]| {
        let mut git = Command::new(&remote().git);
        git.args(["-c", "user.name=a", "-c", "user.email=a@example.invalid"]);
        git.args(words).current_dir(temp.path());
        let output = git.output().unwrap();
        let told = String::from_utf8_lossy(&output.stderr).into_owned();
        (output.status.code().unwrap(), told)
    };
    assert_eq!(git(&["init", "--quiet"]).0, 0);
    let first = ["commit", "--quiet", "--allow-empty", "-m", "a"];
    assert_eq!(git(&first).0, 0);
    let mut seen = Vec::new();
    for hook in ["script", "program"] {
        if hook == "program" {
            fs::remove_file(folder.join("post-checkout")).unwrap();
            fs::copy(&program, folder.join("post-checkout.exe")).unwrap();
        }
        for nothing in ["/dev/null", handoff_packet::project_path::NOTHING] {
            let _ = fs::remove_file(&ran);
            let hooks = format!("core.hooksPath={nothing}");
            let (code, told) = git(&["-c", &hooks, "checkout", "--quiet", "--detach"]);
            seen.push((hook, nothing, code, ran.exists(), told));
        }
    }
    let short: Vec<_> = seen.iter().map(|row| (row.2, row.3)).collect();
    let expected = [(1, false), (0, false), (0, true), (0, false)];
    assert_eq!(short, expected, "{seen:#?}");
    let case = json!({"name": "", "remote": "A", "state": "clean", "argv": ["check", "--json"],
        "edit": {}});
    let outcome = Console::with_python(LOUD).run(&case);
    assert_eq!(outcome["exit"], 0, "{outcome}");
    assert_eq!(outcome["changes"], json!({}));
}
#[cfg(unix)]
#[test]
fn folders_of_a_cloud_service() {
    let folder = |parts: &[&str]| std::iter::once(&"/").chain(parts).collect::<PathBuf>();
    let shared = Some("macOS CloudStorage");
    for (parts, service) in [
        (["Users", "a", "Library", "CloudStorage", "x"], shared),
        (
            ["users", "a", "library", "Mobile Documents", "x"],
            Some("iCloud Drive"),
        ),
        (["Users", "a", "Library", "Caches", "CloudStorage"], None),
        (["Users", "Library", "CloudStorage", "x", "y"], None),
        (["srv", "a", "Library", "CloudStorage", "x"], None),
    ] {
        assert_eq!(reader::synchronised(&folder(&parts)), service, "{parts:?}");
    }
}

fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}
fn fixture(name: &str) -> String {
    let path = repository().join("tests/fixtures/capability_port");
    fs::read_to_string(path.join(name)).unwrap()
}
fn target() -> String {
    let system = match std::env::consts::OS {
        "macos" => "Darwin",
        "windows" => "Windows",
        _ => "Linux",
    };
    host_target(system, std::env::consts::ARCH).unwrap()
}
/// The commits of the revisions were recorded on this one.
const RECORDED_ON: &str = "aarch64-apple-darwin";
/// `json.dumps(value, indent=2, sort_keys=True)` and a newline.
fn dumped(value: &Value) -> String {
    python_json::Value::from(value).json_sorted(true) + "\n"
}

fn recorded(family: &str) -> Vec<Value> {
    serde_json::from_str(&fixture(&format!("cases/{family}.json"))).unwrap()
}
/// Says what the cases of one family do otherwise than their records, for `settle`.
#[must_use]
fn compare(family: &str, cases: &[Value], console: &Console) -> Vec<String> {
    let next = Mutex::new(cases.iter());
    let failures = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                loop {
                    let Some(case) = next.lock().unwrap().next() else {
                        return;
                    };
                    // A panic is one of the failures and hides no other case.
                    let one = || differences(family, case, console);
                    let one = std::panic::catch_unwind(std::panic::AssertUnwindSafe(one));
                    let name = case["name"].as_str().unwrap();
                    let ended = |_| vec![format!("{family}/{name}: a panic, see above")];
                    failures.lock().unwrap().extend(one.unwrap_or_else(ended));
                }
            });
        }
    });
    let mut failures = failures.into_inner().unwrap();
    if !failures.is_empty() {
        let (red, all) = (failures.len(), cases.len());
        failures.insert(0, format!("{red} differences in {all} cases of {family}"));
    }
    failures
}
/// The one end of a test, so that a red family does not hide the next one.
fn settle(families: impl IntoIterator<Item = Vec<String>>) {
    let failures: Vec<_> = families.into_iter().flatten().collect();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// What the program does otherwise than the record in one case.
fn differences(family: &str, case: &Value, console: &Console) -> Vec<String> {
    let name = format!("{family}/{}", case["name"].as_str().unwrap());
    if let Some(why) = case_system::left_out(&name, case) {
        println!("{name} did not run: {why}");
        return Vec::new();
    }
    let mut expected = case_system::case(case);
    changes_here(case, &mut expected);
    if let Some((_, exit, stderr)) = DIFFERS.iter().find(|row| row.0 == name) {
        assert_ne!(
            (&case["exit"], &case["stderr"]),
            (&json!(exit), &json!(stderr))
        );
        expected["exit"] = json!(exit);
        expected["stderr"] = json!(stderr);
    }
    // What refused to derive the files refuses in the undo as well.
    let told = expected["stderr"].as_str().unwrap().to_owned();
    let cause = told.strip_prefix(
        "ERROR: capability apply failed and local rollback \
        was incomplete: ",
    );
    if let Some(cause) = cause.filter(|cause| cause.contains("deriv")) {
        expected["stderr"] = json!(format!("{told}- the derived files: {cause}"));
    }
    if family == "older" && cause.is_some() {
        expected["stderr"] = json!(format!("{told}{NOT_BACK}"));
    }
    let mut actual = console.run(case);
    if let Some((_, form, way)) = OF_AN_OLDER_FORM.iter().find(|r| r.0 == name) {
        unwritten(&older_form(*form, way), &mut expected, &actual);
    }
    // The recorded program could write a home with a marker.
    if name == "check/marker-drift" {
        unwritten(marked(), &mut expected, &actual);
    }
    // An interrupt ends the program by its signal and without a word.
    if case["stderr"] == "<traceback>\nKeyboardInterrupt\n" {
        assert_eq!(case["exit"], -2, "{name}");
        expected["stderr"] = json!("");
    }
    if told.contains("local rollback was") {
        modes_of_before(case, &mut expected, &actual);
    }
    if case.get("stops").is_some() {
        as_told(&mut expected, &mut actual);
    }
    let mut failures = Vec::new();
    let mut keys = vec!["exit", "stdout", "stderr", "calls", "changes"];
    keys.extend(expected.get("afterwards").map(|_| "afterwards"));
    for key in keys {
        if actual[key] != expected[key] {
            let shown = |value: &Value| format!("{value:#}");
            let (held, now) = (shown(&expected[key]), shown(&actual[key]));
            let differs = |a: &str, b: &str| {
                let lines: BTreeSet<_> = b.lines().collect();
                let lines = a.lines().filter(|line| !lines.contains(line));
                lines.collect::<Vec<_>>().join("\n")
            };
            failures.push(format!(
                "{name}: {key}\n--- only recorded\n{}\n--- only now\n{}",
                differs(&held, &now),
                differs(&now, &held)
            ));
        }
    }
    failures
}

/// The files and folders that a case begins with.
fn start_of(case: &Value) -> Tree {
    let state = &remote().states[case["state"].as_str().unwrap()];
    let mut start = object(&case_system::case(&json!(applied(state, &case["edit"]))));
    // A preview or an apply asks for the digests of 0.8.0; these three know only the ones of today.
    let today = ["status", "attest", "finalize"].contains(&case["argv"][0].as_str().unwrap());
    let receipt = start.get("cap/active.json");
    if !today && receipt.is_some_and(|receipt| receipt["json"]["schema_version"] == 1) {
        start.values_mut().for_each(first_digests);
    }
    start
}
/// Gives a document of 0.8.0 the digests that it had on this system.
fn first_digests(value: &mut Value) {
    match value {
        Value::Object(fields) => fields.values_mut().for_each(first_digests),
        Value::Array(items) => items.iter_mut().for_each(first_digests),
        Value::String(text) => {
            if let Some((_, first)) = remote().first.iter().find(|row| row.0 == *text) {
                text.clone_from(first);
            }
        }
        _ => (),
    }
}
/// Where the system has no such modes, a change of a mode alone is no change.
fn changes_here(case: &Value, expected: &mut Value) {
    let start = start_of(case);
    let real = |changes: &mut Value| {
        let changes = changes.as_object_mut().unwrap();
        changes.retain(|path, now| start.get(path) != Some(now));
    };
    real(&mut expected["changes"]);
    let ends = expected.get_mut("afterwards").and_then(Value::as_array_mut);
    let ends = ends.into_iter().flatten();
    ends.filter_map(|end| end.get_mut("changes")).for_each(real);
}
/// The refusal comes before the first write; a preview says the same and is not ready.
fn unwritten(told: &str, expected: &mut Value, actual: &Value) {
    assert_eq!(expected["exit"], 0);
    if expected["stdout"]["json"]["dry_run"] == true {
        assert_eq!(expected["stdout"]["json"]["ready_to_apply"], true);
        expected["stdout"]["json"]["ready_to_apply"] = json!(false);
        expected["stdout"]["json"]["refusal"] = json!(told);
        return;
    }
    let calls = actual["calls"].as_array().unwrap();
    assert!(calls.iter().all(|call| call[0] == "git"), "{calls:?}");
    let expected = expected.as_object_mut().unwrap();
    expected.remove("afterwards");
    let told = json!({"exit": 1, "stdout": "", "stderr": format!("ERROR: {told}\n"), "calls": calls,
        "changes": {}});
    expected.extend(told.as_object().unwrap().clone());
}
/// An undo of this program gives a file its own mode back; the recorded one gave it another.
fn modes_of_before(case: &Value, expected: &mut Value, actual: &Value) {
    let state = &remote().states[case["state"].as_str().unwrap()];
    let changes = expected["changes"].as_object_mut().unwrap();
    changes.retain(|path, now| {
        let before = case["edit"].get(path).or_else(|| state.get(path));
        // `file <mode> <name>` or an object with the mode.
        let parts = |entry: &Value| match entry.as_str() {
            Some(text) => {
                let (mode, name) = text.strip_prefix("file ")?.split_once(' ')?;
                Some((json!(mode), json!(name)))
            }
            None => {
                let mut content = entry.clone();
                Some((content.as_object_mut()?.remove("mode")?, content))
            }
        };
        let same = |before: &Value| {
            let (Some(before), Some(now)) = (parts(before), parts(now)) else {
                return false;
            };
            before.1 == now.1 && before.0 != "600"
        };
        !(before.is_some_and(same) && actual["changes"].get(path).is_none())
    });
}
/// The Python program ends with a traceback where this one has a line, or nothing after a signal. An
/// undo of this program leaves the files alone that are as before. This program is a test here, so
/// its standard output has more.
fn as_told(expected: &mut Value, actual: &mut Value) {
    let told = expected["stderr"].as_str().unwrap().to_owned();
    let told = match told.strip_prefix("<traceback>\n") {
        Some(fault) => fault.replacen("OSError", "ERROR", 1),
        None => told.to_owned(),
    };
    expected["stderr"] = json!(told);
    actual["stdout"] = expected["stdout"].clone();
    // The checkout of this program is gone before the guard is.
    let checkout = "tmp/mir-capability-check-<random>";
    if actual["changes"].get(checkout).is_none() {
        let ends = expected.get_mut("afterwards").and_then(Value::as_array_mut);
        let ends = ends.into_iter().flatten();
        let ends = ends.filter_map(|end| end.get_mut("changes")?.as_object_mut());
        ends.for_each(|changes| drop(changes.remove(checkout)));
        expected["changes"]
            .as_object_mut()
            .unwrap()
            .remove(checkout);
    }
    let calls = expected["calls"].as_array_mut().unwrap();
    let mut now = actual["calls"].as_array().unwrap().iter().peekable();
    calls.retain(|call| {
        let next = now.next_if(|now| *now == call);
        next.is_some() || call[0] != "write"
    });
}

/// The provider: one bare repository that holds every recorded revision.
struct Remote {
    home: tempfile::TempDir,
    git: PathBuf,
    /// The stand-in for `claude`, `codex` and `git`.
    client: PathBuf,
    commits: BTreeMap<String, String>,
    /// Content to the names that it has in the revisions, as `<revision>:<path>`.
    sources: BTreeMap<String, Vec<String>>,
    /// The values that depend on the host or on the living hook table, and their tokens.
    tokens: Vec<(String, String)>,
    states: BTreeMap<String, Tree>,
    /// The digests that 0.8.0 took otherwise on Windows, behind the recorded ones.
    first: Vec<(String, String)>,
}

fn remote() -> &'static Remote {
    static REMOTE: OnceLock<Remote> = OnceLock::new();
    REMOTE.get_or_init(Remote::build)
}

impl Remote {
    fn build() -> Self {
        let provider: Value = serde_json::from_str(&fixture("cases/provider.json")).unwrap();
        let home = tempfile::tempdir().unwrap();
        let git = case_system::git();
        let run = |cwd: &Path, args: &[&str]| {
            let mut command = Command::new(&git);
            command.args(args).current_dir(cwd).env_clear();
            command.envs(case_system::environment(cwd, "/usr/bin:/bin"));
            command.env("HOME", cwd);
            command.env("GIT_CONFIG_NOSYSTEM", "1");
            command.env("GIT_CONFIG_GLOBAL", "/dev/null");
            for (name, value) in provider["identity"].as_object().unwrap() {
                command.env(name, value.as_str().unwrap());
            }
            let output = command.output().unwrap();
            assert!(output.status.success(), "git {args:?}: {output:?}");
            String::from_utf8(output.stdout).unwrap()
        };
        let client = home.path().join("client");
        let client = client.with_extension(std::env::consts::EXE_EXTENSION);
        let compiled = Command::new(std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()))
            .env("RUSTUP_AUTO_INSTALL", "0")
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .args([
                "--edition=2024",
                "tests/fixtures/capability_clients.rs",
                "-o",
            ])
            .arg(&client)
            .status();
        assert!(compiled.unwrap().success());
        let bare = home.path().join("bare");
        run(
            home.path(),
            &["init", "-q", "--bare", bare.to_str().unwrap()],
        );
        quiet_git::quiet(&bare);
        let target = target();
        let base = provider["revisions"]["A"].as_object().unwrap();
        let (mut commits, mut sources) = (BTreeMap::new(), BTreeMap::<String, Vec<String>>::new());
        let (mut hooks, mut of_this_host) = (String::new(), Vec::new());
        let mut first = Vec::new();
        let revisions = provider["revisions"].as_object().unwrap();
        // The records know no release that has the guard and its program.
        let mut guarded = revisions["hooks"].clone();
        let lock = ".mir/capability-lock.json";
        let pins = revisions["native"][lock].as_str().unwrap();
        let pins = pins
            .replace("\"tool\"", "\"project-hooks\"")
            .replace("bin/tool", "bin/project-hooks")
            .replace("mir-core", "mir-lifecycle-hooks");
        guarded[lock] = json!(pins);
        let server = std::env::var_os(SERVER_PROGRAM).map(|server| {
            let release = with_program(&revisions["released"], "mir-mcp", Path::new(&server));
            (SERVER.to_owned(), release)
        });
        let added = [
            (GUARDED.to_owned(), guarded),
            #[cfg(windows)]
            (
                PROGRAM.to_owned(),
                with_program(&revisions["native"], "tool", &client),
            ),
            #[cfg(windows)]
            (CONSOLE.to_owned(), {
                let mut console = revisions["hooks"].clone();
                let native = with_program(&revisions["native"], "tool", &client);
                let pins = native[lock].as_str().unwrap();
                let pins = pins
                    .replace("\"tool\"", "\"mir\"")
                    .replace("bin/tool", "bin/mir");
                console[lock] = json!(pins.replace("mir-core", "mir-lifecycle-hooks"));
                console
            }),
        ];
        let added = added.iter().chain(&server);
        let added = added.map(|(name, changes)| (name, changes));
        for (name, changes) in revisions.iter().chain(added) {
            let tree = home.path().join(name);
            let mut files = base.clone();
            files.extend(changes.as_object().unwrap().clone());
            for (path, entry) in &files {
                let (mode, text) = match entry {
                    Value::Null => continue,
                    Value::String(text) => ("100644", text.replace("<target>", &target)),
                    // The program accepts only the hook table of its own release.
                    _ if entry["from"].is_string() => {
                        let living = repository().join(entry["from"].as_str().unwrap());
                        ("100644", fs::read_to_string(living).unwrap())
                    }
                    _ => (
                        entry["mode"].as_str().unwrap(),
                        entry["text"].as_str().unwrap().to_owned(),
                    ),
                };
                let file = tree.join(path);
                fs::create_dir_all(file.parent().unwrap()).unwrap();
                if mode == "120000" {
                    case_system::link(&text, &file);
                    continue;
                }
                fs::write(&file, &text).unwrap();
                case_system::set_mode(&file, &mode[3..]);
                sources
                    .entry(text)
                    .or_default()
                    .push(format!("{name}:{path}"));
            }
            // 0.8.0 took the names in the order of the system. On Windows no name is before
            // another one for its capital letters. The records have the digests of macOS.
            for package in fs::read_dir(tree.join("plugins")).into_iter().flatten() {
                let package = package.unwrap().path();
                let (paths, mut names) = (walk(&package), walk(&package));
                let small = |part: &std::ffi::OsStr| part.to_str().unwrap().to_lowercase();
                names.sort_by_cached_key(|path| path.iter().map(small).collect::<Vec<_>>());
                if cfg!(windows) && names != paths {
                    first.push((digest_of(&package, &paths), digest_of(&package, &names)));
                }
            }
            if name == "hooks" {
                hooks = tree_digest(&tree.join("plugins/mir-lifecycle-hooks"));
            }
            run(&tree, &["init", "-q"]);
            run(&tree, &["add", "--all"]);
            // Windows has no such mode on the disk.
            for (path, _) in files.iter().filter(|row| row.1["mode"] == "100755") {
                run(&tree, &["update-index", "--chmod=+x", path]);
            }
            run(&tree, &["commit", "-q", "-m", name]);
            let commit = run(&tree, &["rev-parse", "HEAD"]).trim().to_owned();
            if let Some(recorded) = provider["commits"][name.as_str()].as_str() {
                // Such a tree names the target, so on another one its commit is another one, too.
                if target != RECORDED_ON && changes.to_string().contains("<target>") {
                    of_this_host.push((commit.clone(), recorded.to_owned()));
                } else {
                    assert_eq!(recorded, commit, "{name}");
                }
            }
            let branch = format!("HEAD:refs/heads/{name}");
            run(&bare, &["fetch", "-q", tree.to_str().unwrap(), &branch]);
            commits.insert(name.clone(), commit);
        }
        // Each case copies this folder, so it has few files.
        run(&bare, &["repack", "-q", "-a", "-d"]);
        run(&bare, &["pack-refs", "--all"]);
        let platform = std::env::consts::OS;
        let mut tokens: Vec<_> = [
            (commits["hooks"].clone(), "<commit:hooks>"),
            (commits["native"].clone(), "<commit:native>"),
            (hooks, "<digest:hooks>"),
            (target, "<target>"),
            (
                format!("\"platform\": \"{platform}\""),
                "\"platform\": \"<platform>\"",
            ),
        ]
        .map(|(value, token)| (value, token.to_owned()))
        .into();
        tokens.extend(of_this_host);
        let described: Map<String, Value> =
            serde_json::from_str(&fixture("cases/states.json")).unwrap();
        let mut states = BTreeMap::new();
        while states.len() < described.len() {
            for (name, state) in &described {
                let tree = match state.get("state") {
                    None => object(&state["tree"]),
                    Some(from) => match states.get(from.as_str().unwrap()) {
                        Some(from) => applied(from, &state["changes"]),
                        None => continue,
                    },
                };
                states.insert(name.clone(), tree);
            }
        }
        Self {
            home,
            git,
            client,
            commits,
            sources,
            tokens,
            states,
            first,
        }
    }
    fn expand(&self, text: &str, root: &Path) -> String {
        let mut text = text.to_owned();
        for (value, token) in &self.tokens {
            text = text.replace(token, value);
        }
        case_system::text(&text, root)
    }
}

/// The revision with a native program, which is this one now.
fn with_program(native: &Value, name: &str, program: &Path) -> Value {
    let (mut native, bytes) = (native.clone(), fs::read(program).unwrap());
    let lock = &mut native[".mir/capability-lock.json"];
    let mut pins: Value = serde_json::from_str(lock.as_str().unwrap()).unwrap();
    let pin = &mut pins["native_artifacts"][name]["targets"]["<target>"];
    pin["sha256"] = json!(sha256(&bytes));
    pin["size"] = json!(bytes.len());
    *lock = json!(dumped(&pins));
    native
}
fn object(value: &Value) -> Tree {
    value.as_object().unwrap().clone().into_iter().collect()
}
fn applied(tree: &Tree, changes: &Value) -> Tree {
    let mut tree = tree.clone();
    tree.extend(object(changes));
    tree.retain(|_, entry| !entry.is_null());
    tree
}
/// Every name below the folder, files with their bytes.
fn tree_digest(root: &Path) -> String {
    digest_of(root, &walk(root))
}
fn digest_of(root: &Path, paths: &[PathBuf]) -> String {
    let mut input = Vec::new();
    for path in paths {
        let name = path.strip_prefix(root).unwrap().to_str().unwrap();
        input.extend(name.replace('\\', "/").bytes());
        input.push(0);
        if path.is_file() {
            input.extend(fs::read(path).unwrap());
        }
        input.push(0);
    }
    sha256(&input)
}
/// Every path below the folder in the order of its parts; links are not followed.
fn walk(root: &Path) -> Vec<PathBuf> {
    // The program leaves folders that nobody can read after a failed removal.
    let mut entries: Vec<_> = fs::read_dir(root)
        .into_iter()
        .flatten()
        .map(|entry| entry.unwrap().path())
        .collect();
    entries.sort();
    entries
        .into_iter()
        .flat_map(|path| {
            let below = if path.is_dir() && !path.is_symlink() {
                walk(&path)
            } else {
                Vec::new()
            };
            std::iter::once(path).chain(below)
        })
        .collect()
}
/// A recorded stand-in knows the list of packages by the words of the Python program. The console
/// puts the name of the marketplace behind them.
fn heard(text: &str, now: bool) -> String {
    let words = [
        r#"[ "$*" = "plugin list --json" ]"#,
        r#"[ "$1 $2 $3" = "plugin list --json" ]"#,
    ];
    text.replace(words[usize::from(!now)], words[usize::from(now)])
}

/// Replaces the root, random names, new times and bindings; equal values keep one token.
struct Cleaner {
    root: PathBuf,
    known: String,
    tokens: Vec<(String, String)>,
}
impl Cleaner {
    fn new(root: &Path, known: String) -> Self {
        Self {
            root: root.into(),
            known,
            tokens: remote().tokens.clone(),
        }
    }
    fn learn(&mut self, kind: &str, values: impl IntoIterator<Item = String>) {
        for value in values {
            if self.known.contains(&value) || self.tokens.iter().any(|row| row.0 == value) {
                continue;
            }
            let prefix = format!("<{kind}:");
            let held = self.tokens.iter().filter(|row| row.1.starts_with(&prefix));
            let number = 1 + held.count();
            self.tokens.push((value, format!("{prefix}{number}>")));
        }
    }
    fn times(&mut self, text: &str) {
        static TIME: OnceLock<Regex> = OnceLock::new();
        let time = TIME.get_or_init(|| {
            Regex::new(r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?\+00:00").unwrap()
        });
        self.learn("time", time.find_iter(text).map(|m| m.as_str().to_owned()));
    }
    /// The times and the bindings that the documents have now.
    fn documents(&mut self, root: &Path, project: &Path) {
        for document in [
            project.join(".mir/capability-lock.json"),
            root.join("cap/active.json"),
        ] {
            self.times(&fs::read_to_string(document).unwrap_or_default());
        }
        // A stop between the two leaves a binding only in the second.
        for name in ["cap/consumer-bindings.json", "cap/consumers.json"] {
            let document = fs::read_to_string(root.join(name)).unwrap_or_default();
            let Ok(document) = python_json::parse(&document) else {
                continue;
            };
            let rows = document["consumers"].as_object();
            let rows = rows.into_iter().flat_map(|rows| rows.iter());
            let bindings = rows.filter_map(|(_, row)| {
                let binding = row.as_str().or_else(|| row["binding"].as_str());
                binding.map(str::to_owned)
            });
            self.learn("binding", bindings.filter(|binding| binding.len() == 64));
        }
    }
    fn clean(&self, text: &str) -> String {
        let mut text = case_system::recorded(&heard(text, false), &self.root);
        static RANDOM: OnceLock<[(Regex, &str); 4]> = OnceLock::new();
        let random = RANDOM.get_or_init(|| {
            [
                (
                    r"mir-capability-check-\w{8}",
                    "mir-capability-check-<random>",
                ),
                (r"/apply-\w{8}", "/apply-<random>"),
                (r"\.active\.stale-[0-9a-f]{16}", ".active.stale-<random>"),
                (r"\btmp[a-z0-9_]{8}\b", "tmp<random>"),
            ]
            .map(|(pattern, name)| (Regex::new(pattern).unwrap(), name))
        });
        for (pattern, name) in random {
            text = pattern.replace_all(&text, *name).into_owned();
        }
        for (value, token) in &self.tokens {
            text = text.replace(value, token);
        }
        text
    }
}

fn read(root: &Path, cleaner: &Cleaner) -> Tree {
    let mut tree = Tree::new();
    for path in walk(root) {
        let relative = &case_system::name(path.strip_prefix(root).unwrap());
        let first = relative.split('/').next().unwrap();
        if UNRECORDED.contains(&first) || relative == MARKER || case_system::added(relative) {
            continue;
        }
        let entry = if path.is_symlink() {
            let link = case_system::name(&fs::read_link(&path).unwrap());
            json!(format!("link {}", cleaner.clean(&link)))
        } else if path.is_dir() {
            json!(format!("dir {}", case_system::mode(&path)))
        } else {
            match fs::read(&path) {
                Ok(bytes) => content(relative, &case_system::mode(&path), bytes, cleaner),
                Err(_) => json!({"mode": case_system::mode(&path), "text": null}),
            }
        };
        tree.insert(cleaner.clean(relative), entry);
    }
    tree
}
/// The one content of a case that is no text, as the record has it.
const BYTE: [u8; 1] = [0xff];
const BASE64: &str = "/w==";
fn content(relative: &str, mode: &str, bytes: Vec<u8>, cleaner: &Cleaner) -> Value {
    if bytes == BYTE {
        return json!({"mode": mode, "base64": BASE64});
    }
    let Ok(text) = String::from_utf8(bytes) else {
        return json!({"mode": mode, "text": null});
    };
    if let Some(names) = remote().sources.get(&text) {
        let same = |name: &&String| relative.ends_with(name.split_once(':').unwrap().1);
        let name = names.iter().filter(same).min();
        let name = name.or(names.iter().min()).unwrap();
        return json!(format!("file {mode} {name}"));
    }
    let text = cleaner.clean(&case_system::lines(text));
    match serde_json::from_str::<Value>(&text) {
        Ok(value) if dumped(&value) == text => json!({"mode": mode, "json": value}),
        _ => json!({"mode": mode, "text": text}),
    }
}
fn write(root: &Path, tree: &Tree) {
    let remote = remote();
    let (mut folders, mut links) = (Vec::new(), Vec::new());
    for (relative, entry) in tree {
        let path = case_system::place(root, relative, entry);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let parts: Vec<_> = entry.as_str().unwrap_or("").splitn(3, ' ').collect();
        let (mode, text) = match parts[..] {
            ["link", ..] => {
                let link = &entry.as_str().unwrap()[5..];
                links.push((remote.expand(link, root), path));
                continue;
            }
            ["dir", mode] => {
                fs::create_dir_all(&path).unwrap();
                folders.push((path, mode));
                continue;
            }
            ["file", mode, name] => (
                mode,
                // The content is the key that carries this name.
                remote
                    .sources
                    .iter()
                    .find(|(_, names)| names.iter().any(|held| held == name))
                    .unwrap()
                    .0
                    .clone()
                    .into_bytes(),
            ),
            _ => {
                let text = |text: &str| remote.expand(text, root).into_bytes();
                let body = match entry.get("json") {
                    Some(value) => text(&dumped(&case_system::document(value, root))),
                    None if entry["base64"] == BASE64 => BYTE.to_vec(),
                    None => text(&heard(entry["text"].as_str().unwrap(), true)),
                };
                (entry["mode"].as_str().unwrap(), body)
            }
        };
        fs::write(&path, text).unwrap();
        case_system::set_mode(&path, mode);
        case_system::start(&path);
    }
    // Windows has to know what a link leads to.
    for (to, path) in links {
        case_system::link(&to, &path);
    }
    for (path, mode) in folders.iter().rev() {
        case_system::set_mode(path, mode);
    }
}

/// The generation record of a guarded writer. It names the capability home by its inode. A case may
/// change it: `mode`, a second name (`linked`), and one text in place of another.
fn write_marker(cap: &Path, generation: &Value) {
    let phase = generation["phase"]
        .as_str()
        .or(generation.as_str())
        .unwrap();
    let identity = |path: &Path| match reader::identity(path) {
        Some((device, inode)) => {
            serde_json::from_str(&format!("{{\"device\": {device}, \"inode\": {inode}}}")).unwrap()
        }
        None => Value::Null,
    };
    let digest = |name: &str| fs::read(cap.join(name)).ok().map(|bytes| sha256(&bytes));
    let mut record = json!({"schema_version": 1, "home": identity(cap), "epoch": "a".repeat(32)});
    if phase.starts_with("stable") {
        record["phase"] = json!("stable");
        record["pins"] = json!({
            "active": identity(&cap.join("active")),
            "receipt_sha256": digest("active.json"),
            "registry_sha256": digest("consumers.json"),
            "ledger_sha256": digest("consumer-bindings.json"),
        });
        if phase == "stable-drift" {
            record["pins"]["receipt_sha256"] = json!("0".repeat(64));
        }
    } else {
        record["phase"] = json!(phase);
        record["prior_epoch"] = json!("b".repeat(32));
        record["guard"] = identity(cap);
        record["owner"] = json!({"pid": 1, "instance_id": "c".repeat(32)});
    }
    let marker = cap.join(MARKER.split_once('/').unwrap().1);
    let mut body = record.to_string();
    if let [old, new] = strings(&generation["replace"]).collect::<Vec<_>>()[..] {
        assert_eq!(body.matches(old).count(), 1, "{old}");
        body = body.replace(old, new);
    }
    fs::write(&marker, body).unwrap();
    if generation["linked"] == true {
        fs::hard_link(&marker, cap.with_file_name("bin").join("marker")).unwrap();
    }
    let mode = generation["mode"].as_str().unwrap_or("600");
    case_system::set_mode(&marker, mode);
}

/// The one JSON document of standard output as data, with the form it was printed in.
fn printed(text: &str) -> Value {
    let Ok(value) = serde_json::from_str::<Value>(text) else {
        return json!(text);
    };
    let sorted = python_json::Value::from(&value);
    for (form, pretty) in [("compact", false), ("indented", true)] {
        if sorted.json_sorted(pretty) + "\n" == text {
            return json!({"form": form, "json": value});
        }
    }
    json!(text)
}

/// The console with the interpreter that it starts for the parts that are not native yet.
struct Console {
    folder: tempfile::TempDir,
    program: Program,
}
#[derive(Clone)]
enum Program {
    File(PathBuf),
    /// A test of this binary, which finds its words in a variable.
    Child(&'static str, &'static str),
}
const STOPPING: Program = Program::Child("MIR_CASE_WORDS", "stops_where_a_case_says");
const BOOTSTRAP: Program = Program::Child("MIR_CASE_BOOTSTRAP", "bootstraps_where_a_case_says");
impl Program {
    fn command(&self, words: &[String]) -> Command {
        let (variable, child) = match self {
            Self::File(path) => {
                let mut command = case_system::program(path);
                command.args(words).env_clear();
                return command;
            }
            Self::Child(variable, child) => (variable, child),
        };
        let mut command = case_system::program(&std::env::current_exe().unwrap());
        command.args(["--exact", child, "--quiet", "--nocapture"]);
        command.env_clear().env(variable, words.join(" "));
        command
    }
}
impl Console {
    #[cfg(unix)]
    fn new() -> Self {
        let python = repository().join(".venv/bin/python");
        assert!(
            python.exists(),
            "the recorded cases need the interpreter of this checkout: run `uv sync` ({})",
            python.display()
        );
        Self::with_python(&format!("exec '{}' \"$@\"\n", python.display()))
    }
    /// The Python program in place of the console.
    #[cfg(unix)]
    fn python() -> Self {
        let python = repository().join(".venv/bin/python");
        let entry = repository().join("tests/fixtures/capability_port/python.py");
        let (python, entry) = (python.display(), entry.display());
        Self::with_program(&format!("exec '{python}' '{entry}' \"$@\"\n"))
    }
    #[cfg(unix)]
    fn with_program(script: &str) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let program = folder.path().join("mir");
        executable::write(&program, format!("#!/bin/sh\n{script}")).unwrap();
        fs::set_permissions(program, fs::Permissions::from_mode(0o755)).unwrap();
        Self::in_folder(folder)
    }
    #[cfg(windows)]
    fn with_python(_: &str) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let [program, python] = ["mir.exe", "python.exe"].map(|name| folder.path().join(name));
        fs::copy(env!("CARGO_BIN_EXE_mir"), &program).unwrap();
        // It says that it was started, as `LOUD` does.
        fs::copy(&remote().client, python).unwrap();
        let program = Program::File(program);
        Self { folder, program }
    }
    #[cfg(unix)]
    fn with_python(script: &str) -> Self {
        let folder = tempfile::tempdir().unwrap();
        shared_program::link(env!("CARGO_BIN_EXE_mir"), folder.path().join("mir"));
        let python = folder.path().join("python");
        executable::write(&python, format!("#!/bin/sh\n{script}")).unwrap();
        fs::set_permissions(python, fs::Permissions::from_mode(0o755)).unwrap();
        Self::in_folder(folder)
    }
    #[cfg(unix)]
    fn in_folder(folder: tempfile::TempDir) -> Self {
        let program = Program::File(folder.path().join("mir"));
        Self { folder, program }
    }

    fn run(&self, case: &Value) -> Value {
        let (remote, case) = (remote(), &case_system::case(case));
        let temp = tempfile::tempdir().unwrap();
        let root = &case_system::whole(temp.path());
        let text = |key: &str| case[key].as_str();
        let state = start_of(case);
        write(root, &state);
        fs::create_dir(root.join("bin")).unwrap();
        for name in ["git", "claude", "codex"] {
            if strings(&case["without"]).any(|missing| missing == name) {
                continue;
            }
            case_system::install(&remote.client, &root.join("bin"), name);
        }
        case_system::copy(&remote.home.path().join("bare"), &root.join("source.git"));
        #[cfg(windows)]
        if case["remote"] == PROGRAM || case["remote"] == CONSOLE {
            fs::copy(&remote.client, root.join("native/tool")).unwrap();
        }
        let main = &remote.commits[text("remote").unwrap()];
        fs::write(root.join("source.git/refs/heads/main"), format!("{main}\n")).unwrap();
        fs::write(root.join("calls.log"), "").unwrap();
        let faults = strings(&case["faults"]).map(|fault| remote.expand(fault, root) + "\n");
        let faults: String = faults.collect();
        if !faults.is_empty() {
            fs::write(root.join("faults"), faults).unwrap();
        }
        let marker = case.get("generation").map(|generation| {
            write_marker(&root.join("cap"), generation);
            fs::read(root.join(MARKER)).unwrap()
        });
        let start = read(root, &Cleaner::new(root, String::new()));
        // There a program stands in the place of the script.
        let same = |path: &&String| !(cfg!(windows) && *path == "native/tool");
        let paths = start.keys().chain(state.keys()).filter(same);
        let wrong: BTreeMap<_, _> = paths
            .map(|path| (path, [start.get(path), state.get(path)]))
            .filter(|(_, [made, wanted])| made != wanted)
            .collect();
        assert!(wrong.is_empty(), "start of {}: {wrong:#?}", case["name"]);

        let cwd = root.join(text("cwd").unwrap_or("project"));
        let console = &self.program;
        let run = |program: &Program, argv: &Value, stops: Option<&Value>| {
            let words = strings(argv).map(|word| remote.expand(word, root));
            let first = text("command").unwrap_or("capability").to_owned();
            let words: Vec<_> = std::iter::once(first).chain(words).collect();
            let mut command = program.command(&words);
            command.current_dir(&cwd);
            for (name, value) in environment(root, &case["env"]) {
                command.env(name, value);
            }
            if let Some(stops) = stops {
                let stops: Vec<_> = strings(stops).collect();
                command.env("MIR_CASE_STOPS", stops.join(" "));
            }
            command.output().unwrap()
        };
        let output = match case.get("stops") {
            Some(stops) => run(&STOPPING, &case["argv"], Some(stops)),
            None => run(console, &case["argv"], None),
        };
        let (out, err) = (
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        );
        if let Some(marker) = marker {
            assert_eq!(fs::read(root.join(MARKER)).unwrap(), marker);
        }
        let mut cleaner = Cleaner::new(root, json!(start).to_string());
        cleaner.times(&out);
        cleaner.documents(root, &cwd);
        let log = fs::read_to_string(root.join("calls.log")).unwrap();
        let mut calls: Vec<Vec<String>> = log
            .lines()
            .map(|line| cleaner.clean(line).split('\t').map(str::to_owned).collect())
            .collect();
        if case["polls"] == true {
            let mut seen = BTreeSet::new();
            calls.retain(|call| seen.insert(call.clone()));
        }
        let partly: Vec<_> = match &case["partly"] {
            Value::String(path) => vec![format!("{path}/")],
            paths => strings(paths).map(|path| format!("{path}/")).collect(),
        };
        let changed = |after: Tree| {
            let mut changes = Map::new();
            for path in start.keys().chain(after.keys()) {
                let partly = partly.iter().any(|partly| path.starts_with(partly));
                if start.get(path) != after.get(path) && !partly {
                    let entry = after.get(path).cloned().unwrap_or_default();
                    changes.insert(path.clone(), entry);
                }
            }
            changes
        };
        let changes = changed(read(root, &cleaner));
        // What an operator does by hand after a stop, and the commands that follow.
        let mut afterwards = Vec::new();
        for step in case["then"].as_array().into_iter().flatten() {
            if let Some(hands) = step.as_str() {
                let hands = case_system::shell(&format!("umask 022; {hands}"))
                    .current_dir(root)
                    .status();
                assert!(hands.unwrap().success(), "{}", case["name"]);
                continue;
            }
            let output = run(console, step, None);
            let told = cleaner.clean(std::str::from_utf8(&output.stderr).unwrap());
            afterwards.push(json!({"exit": output.status.code(), "stderr": told}));
        }
        if !afterwards.is_empty() {
            let mut cleaner = Cleaner::new(root, json!(start).to_string());
            cleaner.documents(root, &cwd);
            afterwards.push(json!({"changes": changed(read(root, &cleaner))}));
        }
        for path in walk(root) {
            if path.is_dir() && !path.is_symlink() {
                case_system::set_mode(&path, "755");
            }
        }
        json!({
            "exit": case_system::exit(output.status),
            // A program that is a test here has the first words of the harness in front.
            "stdout": printed(&cleaner.clean(out.trim_start_matches("\nrunning 1 test\n"))),
            "stderr": cleaner.clean(&err),
            "calls": calls,
            "changes": changes,
            "afterwards": afterwards,
        })
    }
}

fn strings(value: &Value) -> impl Iterator<Item = &str> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .map(|item| item.as_str().unwrap())
}

/// Nothing of the caller's environment passes on, and no address reaches the network.
fn environment(root: &Path, extra: &Value) -> BTreeMap<String, String> {
    let below = |name: &str| root.join(name).to_str().unwrap().to_owned();
    let proxy = "http://127.0.0.1:9".to_owned();
    let mut environment: BTreeMap<String, String> = [
        ("HOME", below("user")),
        ("CODEX_HOME", below("codex")),
        ("CLAUDE_CONFIG_DIR", below("user/.claude")),
        ("MIR_CAPABILITY_HOME", below("cap")),
        // The program finds the account record without HOME, so a case always names its own.
        ("MIR_LOCAL_SOURCE", below("local-source.json")),
        ("TMPDIR", below("tmp")),
        ("PATH", "<root>/bin:/usr/bin:/bin".into()),
        ("LANG", "C.UTF-8".into()),
        ("HTTPS_PROXY", proxy.clone()),
        ("HTTP_PROXY", proxy),
        (
            "PYTHONPATH",
            repository().join("src").to_str().unwrap().into(),
        ),
        ("PYTHONDONTWRITEBYTECODE", "1".into()),
        ("MIR_CASE_ROOT", root.to_str().unwrap().into()),
        ("MIR_CASE_GIT", remote().git.to_str().unwrap().into()),
    ]
    .map(|(name, value)| (name.to_owned(), value))
    .into();
    for (name, value) in extra.as_object().into_iter().flatten() {
        match value.as_str() {
            Some(text) => environment.insert(name.clone(), text.into()),
            None => environment.remove(name),
        };
    }
    let path = environment.remove("PATH").unwrap_or_default();
    for value in environment.values_mut() {
        *value = remote().expand(value, root);
    }
    environment.extend(case_system::environment(root, &path));
    environment
}

/// The native console in this process, with a host that notes each change among the program calls,
/// as `stops.py` does for the Python program, and stops where the case says.
mod stop {
    use handoff_packet::mir_cli::{
        bootstrap::{CommandOutput, CommandRequest, Error, Host, ProductionHost},
        capability::{self, Manager},
    };
    use handoff_packet::mir_core::capabilities::{apply, attest, reader::Request};
    use handoff_packet::python_json;
    use serde_json::{Map, Value};
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::process::Stdio;

    pub fn run(words: &str) -> ! {
        let stops = std::env::var("MIR_CASE_STOPS").unwrap();
        let stops = stops.split_whitespace().map(|stop| {
            let (number, how) = stop.split_once(':').unwrap();
            (number.parse().unwrap(), how.to_owned())
        });
        let mut console = Stopping {
            request: Request::default(),
            host: Stopped {
                host: ProductionHost::default(),
                stops: stops.collect(),
                root: std::env::var_os("MIR_CASE_ROOT").unwrap().into(),
                count: 0,
            },
        };
        let words: Vec<_> = words.split_whitespace().skip(1).collect();
        let (code, out, err) = match capability::main(&words, &mut console) {
            Ok(output) => output,
            Err(error) => (
                1,
                vec![],
                format!("{}: {error}\n", error.class).into_bytes(),
            ),
        };
        // The harness of the tests keeps what `print!` says, but not this.
        std::io::stdout().write_all(&out).unwrap();
        std::io::stderr().write_all(&err).unwrap();
        std::process::exit(code)
    }
    struct Stopping {
        request: Request,
        host: Stopped,
    }
    impl Manager for Stopping {
        fn initialize(
            &mut self,
            project: &Path,
            config: Option<&Path>,
            home: Option<&Path>,
        ) -> Result<(), Error> {
            self.request = Request {
                project: project.into(),
                config: config.map(Path::to_owned),
                home: home.map(Path::to_owned),
            };
            Ok(())
        }
        fn call(
            &mut self,
            method: &str,
            args: Vec<Value>,
            _: Map<String, Value>,
        ) -> Result<python_json::Value, Error> {
            let (request, host) = (&self.request, &mut self.host);
            match method {
                "finalize" => attest::finalize(request, true, true, host),
                _ => {
                    let profile = args.first().and_then(Value::as_str);
                    apply::apply(request, method, (profile, None), host)
                }
            }
        }
    }
    struct Stopped {
        host: ProductionHost,
        stops: Vec<(usize, String)>,
        root: PathBuf,
        count: usize,
    }
    impl Host for Stopped {
        fn before_change(
            &mut self,
            verb: &str,
            path: &Path,
            to: Option<&Path>,
        ) -> Result<(), Error> {
            self.count += 1;
            let shown = [Some(path), to].into_iter().flatten();
            let shown: Vec<_> = shown.map(|path| path.display().to_string()).collect();
            let log = std::fs::OpenOptions::new()
                .append(true)
                .open(self.root.join("calls.log"));
            writeln!(log.unwrap(), "{verb}\t{}", shown.join("\t")).unwrap();
            let stop = self.stops.iter().find(|stop| stop.0 == self.count);
            match stop.map(|stop| stop.1.as_str()) {
                None => (),
                Some("fault") => {
                    let shown = shown.join("' -> '");
                    let told = format!("[Errno 28] No space left on device: '{shown}'");
                    return Err(Error::new("CapabilityError", told));
                }
                // Somebody else works at that moment.
                Some("else") => {
                    let words = std::env::var("MIR_CASE_ELSE").unwrap();
                    let mut other = crate::case_system::shell(&words);
                    // What it says is no word of this program.
                    let other = other.current_dir(&self.root).stderr(Stdio::null());
                    assert!(other.status().unwrap().success());
                }
                Some(signal) => crate::case_system::end_itself(signal),
            }
            Ok(())
        }
        fn now_iso(&mut self) -> Result<String, Error> {
            self.host.now_iso()
        }
        fn replace(&mut self, source: &Path, destination: &Path) -> Result<(), Error> {
            self.host.replace(source, destination)
        }
        fn env(&mut self, name: &str) -> Option<String> {
            self.host.env(name)
        }
        fn which(&mut self, name: &str) -> Option<PathBuf> {
            self.host.which(name)
        }
        fn resolve(&mut self, path: &Path) -> Result<PathBuf, Error> {
            self.host.resolve(path)
        }
        fn expanduser(&mut self, path: &Path) -> Result<PathBuf, Error> {
            self.host.expanduser(path)
        }
        fn is_dir(&mut self, path: &Path) -> bool {
            self.host.is_dir(path)
        }
        fn writable(&mut self, path: &Path) -> bool {
            self.host.writable(path)
        }
        fn device(&mut self, path: &Path) -> Result<u64, Error> {
            self.host.device(path)
        }
        fn run(&mut self, request: &CommandRequest) -> Result<CommandOutput, Error> {
            self.host.run(request)
        }
        fn platform_system(&mut self) -> String {
            self.host.platform_system()
        }
    }
}
