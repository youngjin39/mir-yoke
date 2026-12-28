//! Exercise the versioned guard worker in disposable projects.
#![cfg(unix)]
#![forbid(unsafe_code)]

#[path = "support/account_home.rs"]
mod account_home;
#[path = "support/executable.rs"]
mod executable;
#[path = "support/guard_answer.rs"]
mod guard_answer;
#[path = "support/refusal_text.rs"]
mod refusal_text;
#[path = "support/shared_program.rs"]
mod shared_program;

use account_home::{AccountHome, STALE_LOCK};

use handoff_packet::user_runtime_install::sha256_bytes;
use regex::Regex;
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    env, fs,
    io::{BufRead, BufReader, Write},
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::{LazyLock, mpsc},
    thread,
    time::{Duration, Instant},
};

const BINARY: &str = env!("CARGO_BIN_EXE_project-hooks");
const FIXTURE: &str = include_str!("fixtures/guard-worker/cases.json");
const WAIT: Duration = Duration::from_secs(5);
const PLUGIN: [&str; 2] = ["plugin", "pre-tool-use"];
const DECLARATION: &str = "harness/project-hooks.json";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Protocol {
    schema_version: u8,
    argv: [String; 2],
    handshake: String,
    verdict_statuses: BTreeMap<i32, String>,
    old_worker: Verdict,
    admitted_setup: BTreeMap<PathBuf, String>,
    cases: Vec<ProtocolCase>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProtocolCase {
    id: String,
    admitted: bool,
    stdin: String,
    verdict: Verdict,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Verdict {
    status: i32,
    stdout: String,
    stderr: String,
}

impl Verdict {
    fn check(&self, output: &Output, stdout_prefix: &str, label: &str) {
        assert_eq!(output.status.code(), Some(self.status), "{label}");
        assert_eq!(
            output.stdout,
            [stdout_prefix.as_bytes(), self.stdout.as_bytes()].concat(),
            "{label}: stdout"
        );
        // The frozen verdict is older than the last line of a refusal.
        let stderr = std::str::from_utf8(&output.stderr).unwrap();
        assert_eq!(
            guard_answer::without_hint(stderr),
            self.stderr,
            "{label}: stderr"
        );
    }
}

fn protocol() -> Protocol {
    serde_json::from_str(&refusal_text::current(FIXTURE)).unwrap()
}

fn write(path: &Path, bytes: impl AsRef<[u8]>) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    executable::write(path, bytes).unwrap();
}

fn admitted(protocol: &Protocol, project: &Path) {
    for (path, text) in &protocol.admitted_setup {
        write(&project.join(path), text);
    }
}

fn command(binary: impl AsRef<Path>, cwd: &Path, root: &Path, home: &Path) -> Command {
    let mut command = Command::new(binary.as_ref());
    command
        .current_dir(cwd)
        .env_clear()
        .env("CLAUDE_PROJECT_DIR", root)
        .env("HOME", home)
        .env("MIR_CAPABILITY_HOME", home.join("capabilities"))
        .env("PWD", cwd)
        .env("PATH", "")
        .env("LC_ALL", "C")
        .env("TZ", "UTC");
    command
}

fn held_stdin(command: &mut Command) -> std::process::Child {
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

#[test]
fn plugin_guard_marker_matches_worker_protocol() {
    let protocol = protocol();
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path();
    assert_eq!(protocol.old_worker.status, 64);
    assert!(protocol.old_worker.stdout.is_empty());
    assert_eq!(
        protocol.old_worker.stderr,
        "project-hooks: unknown subcommand\n"
    );
    if let Some(baseline) = env::var_os("MIR_GUARD_WORKER_BASELINE") {
        let mut child =
            held_stdin(command(baseline, project, project, project).args(&protocol.argv));
        let deadline = Instant::now() + WAIT;
        while child.try_wait().unwrap().is_none() {
            if Instant::now() >= deadline {
                child.kill().unwrap();
                child.wait().unwrap();
                panic!("baseline did not exit with stdin held open");
            }
            thread::sleep(Duration::from_millis(10));
        }
        protocol
            .old_worker
            .check(&child.wait_with_output().unwrap(), "", "baseline");
    }
    for is_admitted in [true, false] {
        let scratch = tempfile::tempdir().unwrap();
        let project = scratch.path();
        if is_admitted {
            admitted(&protocol, project);
        }
        let mut child = held_stdin(command(BINARY, project, project, project).args(&protocol.argv));
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        let (send, receive) = mpsc::channel();
        let reader = thread::spawn(move || {
            let mut line = Vec::new();
            let result = stdout.read_until(b'\n', &mut line).map(|_| line);
            let _ = send.send(result);
        });
        let handshake = receive.recv_timeout(WAIT);
        if handshake.is_err() {
            let _ = child.kill();
        }
        child.wait_with_output().unwrap();
        reader.join().unwrap();
        assert_eq!(
            handshake
                .expect("no handshake within 5 s with stdin held open")
                .unwrap(),
            protocol.handshake.as_bytes(),
            "handshake for admitted={is_admitted}"
        );
    }
    let capabilities = command(BINARY, project, project, project)
        .arg("capabilities")
        .output()
        .unwrap();
    assert_eq!(capabilities.status.code(), Some(0));
    assert!(capabilities.stderr.is_empty());
    assert!(
        capabilities.stdout.ends_with(protocol.handshake.as_bytes()),
        "capabilities must end with the handshake marker"
    );
}

fn invoke(command: &mut Command, input: &[u8]) -> Output {
    let mut file = tempfile::tempfile().unwrap();
    file.write_all(input).unwrap();
    std::io::Seek::rewind(&mut file).unwrap();
    command.stdin(file).output().unwrap()
}

#[derive(PartialEq, Eq)]
enum Entry {
    Directory,
    Link(PathBuf),
    File(Vec<u8>),
    Unreadable,
}

type Tree = BTreeMap<PathBuf, (u32, Entry)>;

fn snapshot(root: &Path) -> Tree {
    fn visit(root: &Path, path: &Path, tree: &mut Tree) {
        let meta = fs::symlink_metadata(path).unwrap();
        let entry = if meta.is_symlink() {
            Entry::Link(fs::read_link(path).unwrap())
        } else if meta.is_dir() {
            for child in fs::read_dir(path).unwrap() {
                visit(root, &child.unwrap().path(), tree);
            }
            Entry::Directory
        } else {
            match fs::read(path) {
                Ok(bytes) => Entry::File(bytes),
                Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
                    Entry::Unreadable
                }
                Err(error) => panic!("{path:?}: {error}"),
            }
        };
        tree.insert(
            path.strip_prefix(root).unwrap().into(),
            (meta.permissions().mode() & 0o7777, entry),
        );
    }
    let mut tree = BTreeMap::new();
    visit(root, root, &mut tree);
    tree
}

fn normalize_logs(project: &Path, before: &Tree, after: &mut Tree) {
    static TIMESTAMP: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"^\{"ts":"[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}(\.[0-9]+)?(Z|\+00:00)""#).unwrap()
    });
    static DURATION: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#""duration_ms":[0-9]+"#).unwrap());
    for (log, invocation) in [
        (".mir/runtime/hook-invocations.jsonl", true),
        ("tasks/audit/suggest_bypass.jsonl", false),
    ] {
        let path = project.join(log);
        let Some((_, Entry::File(bytes))) = after.get_mut(&path) else {
            continue;
        };
        let prior = match before.get(&path) {
            Some((_, Entry::File(prior))) => prior.as_slice(),
            _ => &[],
        };
        let added = bytes.strip_prefix(prior).expect("prior log bytes changed");
        let mut normalized = prior.to_vec();
        for row in std::str::from_utf8(added).unwrap().split_inclusive('\n') {
            assert!(row.ends_with('\n') && TIMESTAMP.is_match(row), "{row:?}");
            let row = TIMESTAMP.replace(row.trim_end_matches('\n'), r#"{"ts":"@UTC@""#);
            if invocation {
                assert!(DURATION.is_match(&row), "{row:?}");
                normalized.extend(
                    DURATION
                        .replace(&row, r#""duration_ms":"@DURATION_MS@""#)
                        .bytes(),
                );
            } else {
                normalized.extend(row.bytes());
            }
            normalized.push(b'\n');
        }
        *bytes = normalized;
    }
}

fn compare_trees(actual: &Tree, expected: &Tree, label: &str) {
    assert_eq!(
        actual.keys().collect::<Vec<_>>(),
        expected.keys().collect::<Vec<_>>(),
        "{label}"
    );
    for (path, entry) in expected {
        assert!(
            actual[path] == *entry,
            "{label}: project effect differs at {path:?}"
        );
    }
}

#[test]
fn guard_worker_fixtures_are_consumed() {
    assert_eq!(
        sha256_bytes(FIXTURE.as_bytes()),
        "59951a0107256f2fd8e41278d1a17e58dd728b58c7af5049af0757523ec31e5f"
    );
    let protocol = protocol();
    assert_eq!(protocol.schema_version, 1);
    assert_eq!(
        protocol
            .verdict_statuses
            .keys()
            .copied()
            .collect::<Vec<_>>(),
        [0, 2]
    );
    for case in &protocol.cases {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        if case.admitted {
            admitted(&protocol, root);
        }
        let before = snapshot(root);
        let output = invoke(
            command(BINARY, root, root, root).args(&protocol.argv),
            case.stdin.as_bytes(),
        );
        case.verdict.check(&output, &protocol.handshake, &case.id);
        compare_trees(&snapshot(root), &before, &case.id);
    }
}

#[derive(Deserialize)]
struct FrozenCases {
    cases: Vec<FrozenCase>,
}

#[derive(Deserialize)]
struct FrozenCase {
    id: String,
    stdin: Input,
    root: String,
    cwd: String,
    env: BTreeMap<String, String>,
    setup: BTreeMap<PathBuf, Setup>,
    omit: Vec<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Input {
    Text(String),
    Repeat {
        prefix: String,
        unit: String,
        count: usize,
        suffix: String,
    },
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Setup {
    Text { text: String, mode: u32 },
    Link { link: String },
    Directory { directory: bool, mode: u32 },
    Copy { copy: String, mode: u32 },
}

fn expand(text: &str, scratch: &Path) -> String {
    text.replace("@TMP@", scratch.to_str().unwrap())
}

fn prepare(case: &FrozenCase, scratch: &Path) {
    for path in ["project/.claude/hooks/_lib", "home", "tmp", "tools"] {
        fs::create_dir_all(scratch.join(path)).unwrap();
    }
    let search_path = env::var_os("PATH").unwrap();
    let link_tool = |name: &str, target: &str| {
        if let Some(source) = env::split_paths(&search_path)
            .map(|path| path.join(name))
            .find(|path| {
                fs::metadata(path)
                    .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
            })
        {
            symlink(
                source.canonicalize().unwrap(),
                scratch.join("tools").join(target),
            )
            .unwrap();
        }
    };
    for name in [
        "bash",
        "cat",
        "dirname",
        "jq",
        "grep",
        "awk",
        "sed",
        "basename",
        "sort",
        "tr",
        "mkdir",
        "mktemp",
        "rm",
        "shasum",
        "sha256sum",
        "date",
        "python3",
    ] {
        if !case.omit.iter().any(|entry| entry == name) {
            link_tool(name, name);
        }
    }
    link_tool("grep", "system-grep");
    link_tool("awk", "system-awk");
    for (relative, entry) in &case.setup {
        let path = scratch.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mode = match entry {
            Setup::Text { text, mode } => {
                if path.is_symlink() || path.is_file() {
                    fs::remove_file(&path).unwrap();
                }
                executable::write(&path, expand(text, scratch)).unwrap();
                mode
            }
            Setup::Link { link } => {
                symlink(expand(link, scratch), &path).unwrap();
                continue;
            }
            Setup::Directory { directory, mode } => {
                assert!(directory);
                fs::create_dir_all(&path).unwrap();
                mode
            }
            Setup::Copy { copy, mode } => {
                match copy.as_str() {
                    "shipped_deny_list" => executable::copy(
                        Path::new(env!("CARGO_MANIFEST_DIR"))
                            .join("../../.ai-harness/deny-list.yaml"),
                        &path,
                    )
                    .unwrap(),
                    "project_hooks" => shared_program::link(BINARY, &path),
                    _ => panic!("unknown fixture source {copy:?}"),
                }
                mode
            }
        };
        fs::set_permissions(path, fs::Permissions::from_mode(*mode)).unwrap();
    }
}

fn check_pair(protocol: &Protocol, label: &str, mut replay: impl FnMut(&[&str]) -> (Output, Tree)) {
    let (direct, direct_tree) = replay(&PLUGIN);
    let worker_args = protocol.argv.each_ref().map(String::as_str);
    let (worker, worker_tree) = replay(&worker_args);
    assert_eq!(
        worker.status.code(),
        direct.status.code(),
        "{label}: status"
    );
    assert_eq!(
        worker.stdout,
        [protocol.handshake.as_bytes(), &direct.stdout].concat(),
        "{label}: stdout"
    );
    assert_eq!(worker.stderr, direct.stderr, "{label}: stderr");
    compare_trees(&worker_tree, &direct_tree, label);
}

#[test]
fn completed_guard_refusal_stays_strict() {
    let protocol = protocol();
    for case in &protocol.cases {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        if case.admitted {
            admitted(&protocol, root);
        }
        let before = snapshot(root);
        check_pair(&protocol, &case.id, |args| {
            let output = invoke(
                command(BINARY, root, root, root).args(args),
                case.stdin.as_bytes(),
            );
            case.verdict.check(
                &output,
                if args == PLUGIN {
                    ""
                } else {
                    &protocol.handshake
                },
                &case.id,
            );
            let after = snapshot(root);
            compare_trees(&after, &before, &case.id);
            (output, after)
        });
    }

    let frozen: FrozenCases =
        serde_json::from_str(include_str!("fixtures/pre-tool-use-live/cases.json")).unwrap();
    for case in frozen.cases {
        let temp = tempfile::tempdir().unwrap();
        // Recreate the same absolute paths so streams can be compared byte for byte.
        let scratch = temp.path().canonicalize().unwrap().join("replay");
        let cwd = PathBuf::from(expand(&case.cwd, &scratch));
        let root = PathBuf::from(expand(&case.root, &scratch));
        let project = cwd.join(&root);
        let input = match &case.stdin {
            Input::Text(text) => text.clone(),
            Input::Repeat {
                prefix,
                unit,
                count,
                suffix,
            } => {
                format!("{prefix}{}{suffix}", unit.repeat(*count))
            }
        };
        let input = expand(&input, &scratch);
        check_pair(&protocol, &case.id, |args| {
            prepare(&case, &scratch);
            let relative = project
                .canonicalize()
                .unwrap()
                .strip_prefix(&scratch)
                .unwrap()
                .to_owned();
            write(
                &project.join(DECLARATION),
                &protocol.admitted_setup[Path::new(DECLARATION)],
            );
            let before = snapshot(&scratch);
            let mut child = command(BINARY, &cwd, &root, &scratch.join("home"));
            child
                .args(args)
                .env("PATH", scratch.join("tools"))
                .env("TMPDIR", scratch.join("tmp"))
                .envs(
                    case.env
                        .iter()
                        .map(|(name, value)| (name, expand(value, &scratch))),
                );
            let output = invoke(&mut child, input.as_bytes());
            let mut after = snapshot(&scratch);
            normalize_logs(&relative, &before, &mut after);
            fs::remove_dir_all(&scratch).unwrap();
            (output, after)
        });
    }

    let (_, vectors) = include_str!("delegation_gate.rs")
        .split_once("const SHARED_VECTORS: &str = r###\"")
        .unwrap();
    let (vectors, _) = vectors.split_once("\"###;").unwrap();
    let vectors: serde_json::Value = serde_json::from_str(vectors).unwrap();
    for case in vectors["cases"].as_array().unwrap() {
        let (name, payload, policy, escape, status, stderr): (
            String,
            String,
            Option<String>,
            bool,
            i32,
            usize,
        ) = serde_json::from_value(case.clone()).unwrap();
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        admitted(&protocol, root);
        // The table sets the mode in the account file, so the project keeps none of its own.
        fs::remove_file(root.join("harness/project-policy.json")).unwrap();
        write(&root.join("config/model-routing.lock.json"), STALE_LOCK);
        let account = AccountHome::new();
        account.set(policy.as_deref());
        let expected = vectors["stderr"][stderr].as_str().unwrap();
        let expected = expected.replace("{ACCOUNT}", account.file().to_str().unwrap());
        if status != 0 && name != "malformed event" {
            fs::remove_file(root.join(".mir/runtime")).unwrap();
        }
        let before = snapshot(root);
        check_pair(&protocol, &name, |args| {
            let mut child = command(BINARY, root, root, root);
            child.args(args);
            if escape {
                child.env("MIR_R3_FALLBACK", "1");
            }
            let output = invoke(account.apply(&mut child), payload.as_bytes());
            let after = snapshot(root);
            compare_trees(&after, &before, &name);
            let verdict = Verdict {
                status,
                stdout: String::new(),
                stderr: expected.clone(),
            };
            verdict.check(
                &output,
                if args == PLUGIN {
                    ""
                } else {
                    &protocol.handshake
                },
                &name,
            );
            (output, after)
        });
    }
}
