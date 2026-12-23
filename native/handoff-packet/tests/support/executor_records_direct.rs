//! `execute` without `--dispatch`: one offline provider, the ledger and the job of a background run.
use super::{
    Rows, Scratch, chmod, executable, git, hex, linked_folder, load, mode_text, os, package,
    python, real_git, relative, replay, rows_of, run, selectors, system_path, walk,
};
use regex::Regex;
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const RECORD: &str = include_str!("../../../../tests/fixtures/executor_direct.json");
const SERVER: &str = include_str!("../../../../tests/fixtures/executor_execute_server.py");

const DIRECT: Rows = &[
    ("success", "the provider ends well and the ledger is moved"),
    ("error", "the provider reports a failure"),
    ("timeout", "the provider takes too long"),
    ("async_success", "the waiting client"),
    ("background_success", "a job row is written and finished"),
    ("missing_identity", "without dispatch a change is needed"),
    ("partial_identity", "one half of the identity"),
    ("unknown_change", "a change that the ledger does not have"),
    ("input_limit", "too much input on the command line"),
    ("timeout_range", "a time outside the configured range"),
    ("codex_args_file", "input from a file"),
    ("input_file_limit", "too much input in a file"),
    ("hook_order", "the order of the local hooks"),
    (
        "pre_execute_refusal",
        "a local refusal stops before the provider",
    ),
    ("provider_replacement", "a hook replaces the result"),
    (
        "cancel_before_start",
        "a job that is cancelled before it starts",
    ),
    (
        "ledger_revalidation",
        "the ledger is read again after the provider",
    ),
    ("async-timeout-zero", "no time at all, waiting"),
    (
        "background-timeout-zero",
        "no time at all, in the background",
    ),
    ("help", "help of the command"),
    ("unknown", "an unknown option"),
    ("invalid-timeout", "a time that is no number"),
    ("abbreviation", "a short form with two meanings"),
    ("bad-category", "a category that does not exist"),
    ("no-codex-args", "no input"),
    ("both-codex-args", "two inputs"),
    ("missing-args-file", "an input file that is not there"),
    ("malformed-shell", "input with an open quote"),
    ("empty-codex-args", "empty input"),
    ("nonutf8-argv", "an argument that is no text"),
    ("global-db", "a database named before the command"),
    ("missing-root", "a root that is no repository"),
    (
        "ignored-dispatch-brief",
        "options of dispatch do nothing here",
    ),
    ("timeout-i64-overflow", "a time beyond the clock"),
    ("timeout-float-overflow", "a time beyond a float"),
    (
        "background-timeout-i64-overflow",
        "a time beyond the database",
    ),
    ("ledger-missing", "no ledger"),
    ("ledger-malformed", "a ledger that is no JSON"),
    ("ledger-array", "a ledger that is no object"),
    ("ledger-changes-null", "a ledger without changes"),
    ("ledger-category-null", "a change without categories"),
    ("ledger-NaN", "numbers that only Python writes stay"),
    ("ledger-surrogate", "a text that cannot be written back"),
    ("ledger-permission-denied", "a ledger that may not be read"),
    (
        "background-ledger-array",
        "the identity of the job is printed before the failure",
    ),
    ("db-corrupt", "the database fails before the provider"),
    ("db-parent-file", "a file where a folder must be"),
    (
        "db-readonly-directory",
        "a read-only folder refuses the job",
    ),
    ("db-insert-abort", "the database refuses the job"),
    ("db-insert-ignore", "the database drops the job"),
    ("db-update-ignore", "the database drops the late state"),
    ("db-update-fail", "the database refuses the late state"),
    (
        "db-update-completed-fail",
        "the database refuses only the good end",
    ),
    ("crossroot", "the ledger of another root is used"),
    ("crossroot-help", "admission is asked before help is shown"),
    (
        "missing-interpreter",
        "without hooks no interpreter is needed",
    ),
    ("missing-codex", "the provider is not there"),
    ("permission-denied-codex", "the provider may not run"),
    ("nonutf8-codex", "a provider path that is no text"),
    ("killed-child", "the provider dies in the middle"),
    (
        "main-worktree-refusal",
        "only the named main process may use the main worktree",
    ),
    ("linked-worktree", "a linked worktree is free to use"),
    (
        "codec-ascii-strict",
        "the ledger is moved, the answer cannot be spelled",
    ),
    ("codec-utf-16-strict", "the same on a wide stream"),
    (
        "codec-cp932-strict",
        "an unknown code page is declined without a trace",
    ),
];

pub(super) const LEDGER: &str = r#"{
  "changes": [
    {
      "id": "fixture",
      "preserved": "keep",
      "categories": {
        "unit": {
          "status": "planned",
          "verifier": "preserved-verifier",
          "notes": "initial"
        }
      }
    }
  ]
}
"#;
const EVENTS: &str = "import json
from contextlib import contextmanager
from pathlib import Path
root = Path(__file__).resolve().parents[2]
def record(value):
    with (root / 'hook-events').open('a', encoding='utf-8') as stream:
        stream.write(json.dumps(value, sort_keys=True) + '\\n')
def pre_execute(args, repo_root):
    record('pre_execute')
    REFUSAL
@contextmanager
def writer_scope(repo_root):
    record('writer_enter')
    try:
        yield
    finally:
        record('writer_exit')
def after_provider_call(result, metadata):
    assert metadata.pop('elapsed_seconds') >= 0
    record({'after_provider_call': metadata})
";
/// The project hooks of a row; every other row has a file that must not be imported.
fn hooks(name: &str) -> Option<String> {
    Some(match name {
        "hook_order" => EVENTS.replace("REFUSAL", "pass"),
        "pre_execute_refusal" => {
            EVENTS.replace("REFUSAL", "raise ValueError('offline local refusal')")
        }
        "provider_replacement" => "from tools.mir_executor.executor import SubprocessResult
def after_provider_call(result, metadata):
    assert metadata['attempt'] == 1
    assert metadata['model'] == 'offline-fixture'
    return SubprocessResult(7, 'replacement output', 'budget exceeded', 0.0, ['fixture-replacement'])
"
        .into(),
        "cancel_before_start" => "from tools.mir_executor.jobs import JobRegistry
def on_job_event(event, payload):
    if event == 'job_inserted':
        registry = JobRegistry(payload['jobs_db'])
        registry.cancel(payload['job_id'])
        registry.close()
"
        .into(),
        "ledger_revalidation" => "import json
from pathlib import Path
def after_provider_call(result, metadata):
    path = Path(__file__).resolve().parents[2] / 'tasks/tdd.json'
    ledger = json.loads(path.read_text(encoding='utf-8'))
    ledger['changes'][0]['categories']['unit']['status'] = 'not_applicable'
    path.write_text(json.dumps(ledger, indent=2) + '\\n', encoding='utf-8')
"
        .into(),
        _ => return None,
    })
}
fn seed_root(root: &Path) {
    fs::create_dir_all(root.join("tasks")).unwrap();
    fs::create_dir_all(root.join("config")).unwrap();
    fs::create_dir_all(root.join("tools/mir_executor")).unwrap();
    fs::write(root.join("offline-policy.json"), "{}\n").unwrap();
    fs::write(root.join("tasks/tdd.json"), LEDGER).unwrap();
    fs::write(root.join("server.py"), SERVER).unwrap();
    fs::write(root.join("prompt.txt"), "offline fixture").unwrap();
    provider(root, SERVER);
    fs::write(
        root.join("tools/mir_executor/local.py"),
        "raise AssertionError('disabled local hook imported')\n",
    )
    .unwrap();
}
fn provider(root: &Path, text: &str) {
    let path = root.join("fake-codex");
    executable::write(&path, format!("#!/usr/bin/env python3\n{text}")).unwrap();
    chmod(&path, 0o755);
}
fn seed_ledger(path: &Path, kind: &str) {
    let extended = |value: &str| {
        let open = LEDGER.trim_end().strip_suffix('}').unwrap();
        format!("{open}, \"extension\": {value}}}")
    };
    let text = match kind {
        "missing" => return fs::remove_file(path).unwrap(),
        "permission-denied" => return chmod(path, 0),
        "malformed" => "{broken".into(),
        "array" => "[]".into(),
        "changes-null" => "{\"changes\":null}".into(),
        "category-null" => "{\"changes\":[{\"id\":\"fixture\",\"categories\":null}]}".into(),
        "surrogate" => extended("\"\\ud800\""),
        "NaN" => extended("NaN"),
        other => panic!("unknown ledger {other}"),
    };
    fs::write(path, text).unwrap();
}
fn seed_database(home: &Path, kind: &str, template: &[u8]) {
    let path = home.join("tasks/jobs.db");
    match kind {
        "corrupt" => return fs::write(path, "fixture is not sqlite\n").unwrap(),
        "parent-file" => return fs::write(home.join("blocked"), "blocker").unwrap(),
        _ => fs::write(&path, template).unwrap(),
    }
    let trigger = match kind {
        "insert-abort" => "INSERT ON jobs BEGIN SELECT RAISE(ABORT, 'direct fixture refused')",
        "insert-ignore" => "INSERT ON jobs BEGIN SELECT RAISE(IGNORE)",
        "update-ignore" => "UPDATE OF status ON jobs BEGIN SELECT RAISE(IGNORE)",
        "update-fail" => {
            "UPDATE OF status ON jobs BEGIN SELECT RAISE(FAIL, 'direct late status fault')"
        }
        "update-completed-fail" => {
            "UPDATE OF status ON jobs WHEN NEW.status='completed'
             BEGIN SELECT RAISE(FAIL, 'direct late status fault')"
        }
        "readonly-directory" => return chmod(&home.join("tasks"), 0o500),
        other => panic!("unknown database {other}"),
    };
    Connection::open(path)
        .unwrap()
        .execute_batch(&format!(
            "CREATE TRIGGER direct_fixture BEFORE {trigger}; END"
        ))
        .unwrap();
}
fn seed(home: &Path, case: &Value, template: &[u8]) {
    let name = case["name"].as_str().unwrap();
    if name == "linked-worktree" {
        let origin = home.with_file_name("origin");
        fs::create_dir(&origin).unwrap();
        git(&origin, &["init", "-q"]);
        git(
            &origin,
            &[
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "commit",
                "--allow-empty",
                "-qm",
                "Synthetic worktree fixture",
            ],
        );
        let path = home.to_str().unwrap();
        git(&origin, &["worktree", "add", "-q", "--detach", path]);
    } else {
        fs::create_dir(home).unwrap();
        git(home, &["init", "-q"]);
    }
    seed_root(home);
    let local = hooks(name);
    if let Some(source) = &local {
        package(home);
        fs::write(home.join("tools/mir_executor/local.py"), source).unwrap();
    }
    let mut config = match name {
        "timeout_range" => json!({"timeout_seconds_range": [2, 5]}),
        "input_limit" | "input_file_limit" => json!({"input_limit_bytes": 4}),
        _ => json!({}),
    };
    config["python_local_hooks"] = json!(local.is_some());
    let config = config.to_string();
    fs::write(home.join("config/mir-executor.local.json"), &config).unwrap();
    if let Some(kind) = case["ledger"].as_str() {
        seed_ledger(&home.join("tasks/tdd.json"), kind);
    }
    if let Some(kind) = case["db"].as_str() {
        seed_database(home, kind, template);
    }
    if name.starts_with("crossroot") {
        let target = home.join("target");
        seed_root(&target);
        git(&target, &["init", "-q"]);
        fs::write(target.join("config/mir-executor.local.json"), config).unwrap();
    }
    if name == "crossroot-help" {
        fs::create_dir(home.join("git-path")).unwrap();
        let wrapper = home.join("git-path/git");
        let source = format!(
            "#!/usr/bin/env python3
import json, os, sys
from pathlib import Path
home = Path(os.environ['HOME'])
with (home / 'git-trace.jsonl').open('a') as stream:
    stream.write(json.dumps({{'argv': sys.argv[1:], 'cwd': os.getcwd()}}) + '\\n')
os.execv('{0}', ['git', *sys.argv[1:]])
",
            real_git()
        );
        executable::write(&wrapper, source).unwrap();
        chmod(&wrapper, 0o755);
    }
    if name == "permission-denied-codex" {
        chmod(&home.join("fake-codex"), 0o600);
    }
    if name == "killed-child" {
        let dying = "if mode == 'killed':\n            os._exit(17)\n        if mode == 'timeout':";
        provider(home, &SERVER.replace("if mode == 'timeout':", dying));
    }
    if name.contains("timeout-zero") || name.contains("overflow") || name == "nonutf8-argv" {
        // The client gives up at once. A provider that outlives the first signal still writes
        // down the request that it got.
        let import = "from pathlib import Path\n";
        let patient = "import signal\nsignal.signal(signal.SIGTERM, signal.SIG_IGN)\n";
        provider(home, &SERVER.replace(import, &format!("{import}{patient}")));
    }
}
fn command(home: &Path, linked: &Path, case: &Value) -> Command {
    let name = case["name"].as_str().unwrap();
    let base = case["base"].as_str().unwrap_or("success");
    let mut command = Command::new(env!("CARGO_BIN_EXE_executor-query"));
    command.env_clear();
    selectors(&mut command);
    let mut path = system_path();
    if name == "crossroot-help" {
        let mut first = home.join("git-path").into_os_string();
        first.push(":");
        first.push(path);
        path = first;
    }
    command
        .arg("--home-root")
        .arg(home)
        .current_dir(home)
        .env("PATH", path)
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("PYTHONPATH", home)
        .env("PYTHONUTF8", "1")
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8:strict")
        .env("TMPDIR", linked)
        .env("COLUMNS", "80")
        .env("MIR_EXECUTOR_ARGPARSE_PROG", "-c")
        .env(
            "MIR_EXECUTOR_PYTHON",
            if name == "missing-interpreter" {
                home.join("missing-python")
            } else {
                python().into()
            },
        )
        .env("MIR_SUB_AGENT_POLICY", home.join("offline-policy.json"))
        .env("MIR_CODEX_MAIN", "1")
        .env(
            "CODEX_BIN",
            home.join(match name {
                "missing-codex" => os("missing-codex"),
                "nonutf8-codex" => os("bad-\u{f7ff}"),
                _ => os("fake-codex"),
            }),
        )
        .env("EXECUTE_FIXTURE_ROOT", home)
        .env(
            "EXECUTE_FIXTURE_MODE",
            match (name, base) {
                ("killed-child", _) => "killed",
                (_, "error" | "timeout") => base,
                _ => "success",
            },
        );
    if ["main-worktree-refusal", "linked-worktree"].contains(&name) {
        command.env_remove("MIR_CODEX_MAIN");
    }
    for (key, value) in case["env"].as_object().into_iter().flatten() {
        command.env(key, value.as_str().unwrap());
    }
    let full = [
        "execute",
        "--change-id",
        "fixture",
        "--category",
        "unit",
        "--codex-args",
        "exec 'offline fixture'",
    ];
    let argv: Vec<String> = match (case["argv"].as_array(), base) {
        (Some(argv), _) => argv.iter().map(|a| a.as_str().unwrap().into()).collect(),
        (None, "missing_identity") => vec!["execute".into(), full[5].into(), full[6].into()],
        (None, "partial_identity") => [0, 1, 2, 5, 6].map(|i| full[i].into()).into(),
        (None, "unknown_change") => {
            let mut argv = full.map(String::from).to_vec();
            argv[2] = "missing".into();
            argv
        }
        (None, base) => {
            let mut argv = full.map(String::from).to_vec();
            match base {
                "codex_args_file" | "input_file_limit" => {
                    argv[5] = "--codex-args-file".into();
                    argv[6] = "prompt.txt".into();
                }
                "timeout" | "timeout_range" => argv.extend(["--timeout".into(), "1".into()]),
                "async_success" => argv.push("--async".into()),
                "background_success" | "cancel_before_start" => argv.push("--background".into()),
                _ => (),
            }
            argv
        }
    };
    let path = home.to_str().unwrap();
    command.args(argv.iter().map(|arg| os(&arg.replace("<HOME>", path))));
    if name.starts_with("crossroot") {
        command.arg("--repo-root").arg(home.join("target"));
    }
    if name == "crossroot-help" {
        command.arg("--help");
    }
    if case["db"] == "parent-file" {
        command.arg("--jobs-db=blocked/jobs.db");
    }
    command
}
fn normal(text: &str, home: &Path) -> String {
    let text = text
        .replace(home.join("fake-codex").to_str().unwrap(), "<codex>")
        .replace(home.to_str().unwrap(), "<root>")
        .replace(python(), "<python>");
    let text = Regex::new(r"duration=\d+\.\d+s")
        .unwrap()
        .replace_all(&text, "duration=<duration>s")
        .into_owned();
    Regex::new(r"\b[0-9a-f]{32}\b")
        .unwrap()
        .replace_all(&text, "<job-id>")
        .into_owned()
}
fn normal_value(value: Value, home: &Path) -> Value {
    match value {
        Value::String(text) => json!(normal(&text, home)),
        Value::Array(items) => items.into_iter().map(|v| normal_value(v, home)).collect(),
        Value::Object(items) => items
            .into_iter()
            .map(|(key, item)| (key, normal_value(item, home)))
            .collect::<serde_json::Map<_, _>>()
            .into(),
        other => other,
    }
}
fn stream(bytes: &[u8], home: &Path, wide: bool) -> String {
    if wide {
        // The record was written through a wide stream, so an empty one has a mark there, too.
        let bytes = if bytes.is_empty() {
            &[0xff, 0xfe]
        } else {
            bytes
        };
        assert_eq!(
            bytes[..2],
            [0xff, 0xfe],
            "a wide stream starts with its mark"
        );
        let units: Vec<_> = bytes[2..]
            .chunks(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        let text = normal(&String::from_utf16(&units).unwrap(), home);
        let units = std::iter::once(0xfeff).chain(text.encode_utf16());
        return hex(&units.flat_map(u16::to_le_bytes).collect::<Vec<_>>());
    }
    match std::str::from_utf8(bytes) {
        Ok(text) => hex(normal(text, home).as_bytes()),
        Err(_) => hex(bytes),
    }
}
fn snapshot(home: &Path) -> Value {
    let mut result = json!({});
    for path in walk(home) {
        let name = relative(&path, home);
        let mut parts = name.split('/');
        if parts.clone().any(|part| {
            [".git", "tools", ".mir", "__pycache__", "config", "git-path"].contains(&part)
        }) || [
            "offline-policy.json",
            "fake-codex",
            "server.py",
            "prompt.txt",
        ]
        .contains(&parts.next().unwrap())
        {
            continue;
        }
        let mode = fs::metadata(&path).unwrap().permissions().mode();
        if path.is_dir() {
            result[name] = json!({"kind": "directory", "mode": mode_text(mode)});
            continue;
        }
        let closed = mode & 0o400 == 0;
        if closed {
            chmod(&path, mode | 0o400);
        }
        let mut raw = fs::read(&path).unwrap();
        if closed {
            chmod(&path, mode);
        }
        let mut item = json!({"kind": "file", "mode": mode_text(mode)});
        if name.ends_with(".db") && raw.starts_with(b"SQLite format 3\0") {
            let (tables, volatile) = tables(&path);
            item["tables"] = tables;
            if !volatile {
                // Identities and times change a file; without them its bytes are compared, up to
                // the version of the library.
                raw[96..100].fill(0);
                item["bytes"] = json!(hex(&raw));
            }
        } else {
            item["bytes"] = json!(match std::str::from_utf8(&raw) {
                Ok(text) => hex(normal(text, home).as_bytes()),
                Err(_) => hex(&raw),
            });
        }
        result[name] = item;
    }
    normal_value(result, home)
}
fn tables(path: &Path) -> (Value, bool) {
    let db = Connection::open(path).unwrap();
    let (mut tables, mut volatile) = (json!({}), false);
    for row in rows_of(&db, "sqlite_master").unwrap().1 {
        if row[0] != "table" {
            continue;
        }
        let name = row[1].as_str().unwrap();
        let (columns, rows) = rows_of(&db, &format!("\"{name}\"")).unwrap();
        tables[name] = rows
            .into_iter()
            .map(|row| {
                let mut row: Value = columns.iter().cloned().zip(row).collect();
                for key in ["job_id", "started_at", "completed_at", "duration_seconds"] {
                    if row.get(key).is_some_and(|v| !v.is_null()) {
                        row[key] = json!(format!("<{key}>"));
                        volatile = true;
                    }
                }
                row
            })
            .collect();
    }
    (tables, volatile)
}
/// Python counts the position of a character in a text that holds the path of the provider.
fn moved_position(case: &Value, home: &Path) -> Value {
    let mut expected = case["expected"].clone();
    let Some(width) = case["encoding_error_path"]["width"].as_i64() else {
        return expected;
    };
    let path = if case["encoding_error_path"]["kind"] == "codex" {
        home.join("fake-codex")
    } else {
        home.to_owned()
    };
    let moved = path.to_str().unwrap().chars().count() as i64 - width;
    let error = super::unhex(expected["stderr_hex"].as_str().unwrap());
    let error = String::from_utf8(error).unwrap();
    let position = Regex::new(r" in position (\d+)").unwrap();
    assert_eq!(position.find_iter(&error).count(), 1);
    let error = position.replace(&error, |found: &regex::Captures| {
        format!(" in position {}", found[1].parse::<i64>().unwrap() + moved)
    });
    expected["stderr_hex"] = json!(hex(error.as_bytes()));
    expected
}

#[test]
fn direct_records() {
    let record = load(RECORD, 1);
    let template = super::unhex(record["template_hex"].as_str().unwrap());
    replay("execute", &record, DIRECT, |case, scratch| {
        let home = scratch.join("synthetic home");
        seed(&home, case, &template);
        let before = snapshot(&home);
        let ran = run(&mut command(&home, &linked_folder(scratch), case));
        let wide = case["env"]["PYTHONIOENCODING"] == "utf-16:strict";
        let actual = json!({
            "exit": ran.code,
            "stdout_hex": stream(&ran.stdout, &home, wide),
            "stderr_hex": stream(&ran.stderr, &home, wide),
            "storage": snapshot(&home),
        });
        let expected = if case["name"] == "codec-cp932-strict" {
            json!({"exit": 64, "stdout_hex": "", "stderr_hex": "", "storage": before})
        } else {
            moved_position(case, &home)
        };
        (expected, actual)
    });
}
/// The caller of a background run learns the identity of the job while the provider still works,
/// and a late refusal of the database does not take it back.
#[test]
fn the_background_identity_is_printed_before_the_provider_ends() {
    let record = load(RECORD, 1);
    let template = super::unhex(record["template_hex"].as_str().unwrap());
    let cases = record["cases"].as_array().unwrap();
    let case = cases
        .iter()
        .find(|c| c["name"] == "db-update-fail")
        .unwrap();
    let scratch = Scratch::new();
    let home = scratch.0.join("synthetic home");
    seed(&home, case, &template);
    let (output, errors) = (scratch.0.join("output"), scratch.0.join("errors"));
    let mut child = command(&home, &linked_folder(&scratch.0), case)
        .env("EXECUTE_FIXTURE_GATE", "1")
        .stdin(Stdio::null())
        .stdout(fs::File::create(&output).unwrap())
        .stderr(fs::File::create(&errors).unwrap())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    let wait = |done: &mut dyn FnMut() -> bool| {
        while !done() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    wait(&mut || home.join("provider-started").exists());
    let started = home.join("provider-started").exists() && child.try_wait().unwrap().is_none();
    let row = Connection::open(home.join("tasks/jobs.db"))
        .map(|db| rows_of(&db, "jobs").unwrap())
        .unwrap();
    let live = fs::read_to_string(&output).unwrap();
    fs::write(home.join("provider-release"), "").unwrap();
    let mut status = None;
    wait(&mut || {
        status = child.try_wait().unwrap();
        status.is_some()
    });
    let _ = child.kill();
    let _ = child.wait();
    assert!(started, "the provider waits at its gate");
    let identity = row.0.iter().position(|column| column == "job_id").unwrap();
    let line = format!(
        "[BACKGROUND] job_id={}\n",
        row.1[0][identity].as_str().unwrap()
    );
    assert_eq!(live, line);
    assert_eq!(status.unwrap().code(), Some(1));
    assert_eq!(fs::read_to_string(&output).unwrap(), line);
    assert_eq!(
        fs::read_to_string(&errors).unwrap(),
        "sqlite3.IntegrityError: direct late status fault\n"
    );
}
