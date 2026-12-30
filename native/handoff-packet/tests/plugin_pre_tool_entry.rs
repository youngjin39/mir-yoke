//! Compare the starting and current executables in freshly recreated projects.
#![cfg(unix)]
#![forbid(unsafe_code)]

#[path = "support/account_home.rs"]
mod account_home;
#[path = "support/executable.rs"]
mod executable;
#[path = "support/shared_program.rs"]
mod shared_program;

use account_home::{AccountHome, STALE_LOCK};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    env,
    fs::{self, File},
    io::{self, BufRead, BufReader, Seek, Write},
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::{LazyLock, mpsc},
    time::Duration,
};

const CURRENT: &str = env!("CARGO_BIN_EXE_project-hooks");
const SUPERVISOR: &str = env!("CARGO_BIN_EXE_guard-launcher");
const BASELINE: &str = "plugin-pre-tool-entry-baseline";
const PLUGIN: &str = "pre-tool-use";
const DECLARATION: &str = "harness/project-hooks.json";
const LOCK: &str = "config/model-routing.lock.json";
const POLICY: &str = "harness/project-policy.json";
const INVOCATIONS: &str = ".mir/runtime/hook-invocations.jsonl";
const BYPASS: &str = "tasks/audit/suggest_bypass.jsonl";
const ALLOW: &[u8] = br#"{"tool_name":"Read","tool_input":{}}"#;

#[derive(Deserialize)]
struct Cases<T> {
    cases: Vec<T>,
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

impl Input {
    fn expand(&self, scratch: &Path) -> String {
        match self {
            Self::Text(text) => expand(text, scratch),
            Self::Repeat {
                prefix,
                unit,
                count,
                suffix,
            } => expand(&format!("{prefix}{}{suffix}", unit.repeat(*count)), scratch),
        }
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Setup {
    Text { text: String, mode: u32 },
    Link { link: String },
    Directory { directory: bool, mode: u32 },
    Copy { copy: String, mode: u32 },
}

#[derive(Deserialize)]
struct Protocol {
    argv: [String; 2],
    handshake: String,
    admitted_setup: BTreeMap<PathBuf, String>,
    cases: Vec<WorkerCase>,
}

#[derive(Deserialize)]
struct WorkerCase {
    id: String,
    admitted: bool,
    stdin: String,
}

fn expand(text: &str, scratch: &Path) -> String {
    text.replace("@TMP@", scratch.to_str().unwrap())
}

fn write(path: &Path, bytes: impl AsRef<[u8]>) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    executable::write(path, bytes).unwrap();
}

fn prepare_case(case: &FrozenCase, scratch: &Path, binary: &Path) -> Vec<PathBuf> {
    for path in ["project/.claude/hooks/_lib", "home", "tmp", "tools"] {
        fs::create_dir_all(scratch.join(path)).unwrap();
    }
    let search_path = env::var_os("PATH").unwrap();
    for (target, name) in [
        ("bash", "bash"),
        ("cat", "cat"),
        ("dirname", "dirname"),
        ("jq", "jq"),
        ("grep", "grep"),
        ("awk", "awk"),
        ("sed", "sed"),
        ("basename", "basename"),
        ("sort", "sort"),
        ("tr", "tr"),
        ("mkdir", "mkdir"),
        ("mktemp", "mktemp"),
        ("rm", "rm"),
        ("shasum", "shasum"),
        ("sha256sum", "sha256sum"),
        ("date", "date"),
        ("python3", "python3"),
        ("system-grep", "grep"),
        ("system-awk", "awk"),
    ] {
        if case.omit.iter().any(|entry| entry == target) {
            continue;
        }
        if let Some(path) = env::split_paths(&search_path)
            .map(|path| path.join(name))
            .find(|path| {
                fs::metadata(path)
                    .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
            })
        {
            symlink(
                path.canonicalize().unwrap(),
                scratch.join("tools").join(target),
            )
            .unwrap();
        }
    }
    let mut binary_copies = Vec::new();
    for (relative, entry) in &case.setup {
        let path = scratch.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mode = match entry {
            Setup::Text { text, mode } => {
                if path.is_symlink() || path.is_file() {
                    fs::remove_file(&path).unwrap();
                }
                write(&path, expand(text, scratch));
                mode
            }
            Setup::Link { link } => {
                symlink(expand(link, scratch), path).unwrap();
                continue;
            }
            Setup::Directory { directory, mode } => {
                assert!(*directory);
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
                    "project_hooks" => {
                        shared_program::link(binary, &path);
                        binary_copies.push(relative.clone());
                    }
                    _ => panic!("unknown fixture source {copy:?}"),
                }
                mode
            }
        };
        fs::set_permissions(path, fs::Permissions::from_mode(*mode)).unwrap();
    }
    binary_copies
}

#[derive(Debug, PartialEq, Eq)]
enum Entry {
    Directory,
    Link(PathBuf),
    File(Vec<u8>),
    Unreadable,
    FixtureExecutable,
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
                Err(error) if error.kind() == io::ErrorKind::PermissionDenied => Entry::Unreadable,
                Err(error) => panic!("{path:?}: {error}"),
            }
        };
        tree.insert(
            path.strip_prefix(root).unwrap().into(),
            (meta.permissions().mode() & 0o7777, entry),
        );
    }
    let mut tree = Tree::new();
    visit(root, root, &mut tree);
    tree
}

fn normalize(project: &Path, binary_copies: &[PathBuf], before: &Tree, after: &mut Tree) {
    static TIMESTAMP: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r#"^\{"ts":"[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}(\.[0-9]+)?(Z|\+00:00)""#).unwrap()
    });
    static DURATION: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r#""duration_ms":[0-9]+"#).unwrap());
    for log in [INVOCATIONS, BYPASS] {
        let path = project.join(log);
        let Some((_, Entry::File(bytes))) = after.get_mut(&path) else {
            continue;
        };
        let prior = match before.get(&path) {
            Some((_, Entry::File(bytes))) => bytes.as_slice(),
            _ => &[],
        };
        let appended = bytes.strip_prefix(prior).expect("prior log bytes changed");
        let mut normalized = prior.to_vec();
        for row in std::str::from_utf8(appended).unwrap().split_inclusive('\n') {
            assert!(row.ends_with('\n') && TIMESTAMP.is_match(row), "{row:?}");
            let row = TIMESTAMP.replace(row.trim_end_matches('\n'), r#"{"ts":"@UTC@""#);
            if log == INVOCATIONS {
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
    for path in binary_copies {
        // Each run must retain its own exact fixture executable.
        assert!(
            after.get(path) == before.get(path),
            "fixture executable changed at {path:?}"
        );
        after.get_mut(path).unwrap().1 = Entry::FixtureExecutable;
    }
}

/// The tree after one call, whose log line names a time that no two calls share.
fn after_call(root: &Path, project: &str) -> Tree {
    let mut after = snapshot(root);
    normalize(Path::new(project), &[], &Tree::new(), &mut after);
    after
}

fn command(binary: &Path, scratch: &Path, cwd: &Path, job: &str) -> Command {
    let mut child = Command::new(binary);
    child
        .current_dir(cwd)
        .env_clear()
        .env("HOME", scratch.join("home"))
        .env("MIR_CAPABILITY_HOME", scratch.join("capabilities"))
        .env("PWD", cwd)
        .env("PATH", "")
        .env("LC_ALL", "C")
        .env("TZ", "UTC");
    if binary == Path::new(SUPERVISOR) {
        assert_eq!(job, PLUGIN);
    } else if job == "capabilities" {
        child.arg(job);
    } else {
        child.args(["plugin", job]);
    }
    child
}

fn invoke(child: &mut Command, input: &[u8]) -> Output {
    let mut stdin = tempfile::tempfile().unwrap();
    stdin.write_all(input).unwrap();
    stdin.rewind().unwrap();
    child.stdin(stdin).output().unwrap()
}

fn live_handshake(child: &mut Command, marker: &str) -> Output {
    let mut child = child
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let (send, receive) = mpsc::channel();
    let reader = std::thread::spawn(move || {
        let mut line = Vec::new();
        stdout.read_until(b'\n', &mut line).unwrap();
        send.send(line).unwrap();
        stdout
    });
    let handshake = receive.recv_timeout(Duration::from_secs(5));
    if handshake.is_err() {
        child.kill().unwrap();
        child.wait().unwrap();
    }
    let handshake = handshake.expect("worker did not flush its marker with stdin held open");
    assert_eq!(handshake, marker.as_bytes());
    drop(child.stdin.take());
    let mut output = child.wait_with_output().unwrap();
    output.stdout = handshake;
    io::copy(&mut reader.join().unwrap(), &mut output.stdout).unwrap();
    output
}

struct Compare {
    temp: tempfile::TempDir,
    binaries: [PathBuf; 2],
    count: usize,
}

impl Compare {
    fn replay(&mut self, label: &str, mut run: impl FnMut(&Path, &Path) -> (Output, Tree)) {
        // The same absolute project path keeps path-bearing output byte comparable.
        let root = self
            .temp
            .path()
            .canonicalize()
            .unwrap()
            .join("project-replay");
        fs::create_dir(&root).unwrap();
        let (old, old_tree) = run(&self.binaries[0], &root);
        fs::remove_dir_all(&root).unwrap();
        fs::create_dir(&root).unwrap();
        let (new, new_tree) = run(&self.binaries[1], &root);
        fs::remove_dir_all(&root).unwrap();
        assert_eq!(new.status, old.status, "{label}: status");
        assert_eq!(new.stdout, old.stdout, "{label}: stdout");
        assert_eq!(new.stderr, old.stderr, "{label}: stderr");
        assert_eq!(
            new_tree.keys().collect::<Vec<_>>(),
            old_tree.keys().collect::<Vec<_>>(),
            "{label}: file set"
        );
        for (path, entry) in &old_tree {
            assert!(
                new_tree[path] == *entry,
                "{label}: project effect at {path:?}"
            );
        }
        println!("{label}: equal");
        self.count += 1;
    }
}

fn admit(protocol: &Protocol, root: &Path) {
    for (path, content) in &protocol.admitted_setup {
        write(&root.join(path), content);
    }
}

/// An admitted project without a mode of its own, whose old lock must decide nothing.
fn admit_without_mode(protocol: &Protocol, root: &Path) {
    admit(protocol, root);
    fs::remove_file(root.join(POLICY)).unwrap();
    write(&root.join(LOCK), STALE_LOCK);
}

fn check_admission_and_read(compare: &mut Compare, protocol: &Protocol, job: &str) {
    let valid = &protocol.admitted_setup[Path::new(DECLARATION)];
    for (name, declaration) in [
        ("absent", None),
        ("unreadable", Some(valid.clone())),
        ("directory", None),
        ("invalid", Some("{".into())),
        ("duplicate", Some(valid.replace("[]", "[],\"except\":[]"))),
        (
            "old schema",
            Some(valid.replace("\"schema_version\":4", "\"schema_version\":3")),
        ),
        (
            "wrong delivery",
            Some(valid.replace("\"plugin\"", "\"native\"")),
        ),
        ("linked declaration", None),
        ("linked harness", None),
        ("oversize", Some(format!("{valid}{}", " ".repeat(65_537)))),
        (
            "unselected",
            Some(valid.replace("\"all\"", "[\"pre-compact\"]")),
        ),
        (
            "excepted from all",
            Some(
                valid
                    .replace("[\"pre-tool-use\"]", "\"all\"")
                    .replace("[]", "[\"pre-tool-use\"]"),
            ),
        ),
        (
            "excepted from explicit list",
            Some(valid.replace("[]", "[\"pre-tool-use\"]")),
        ),
        ("no Git root", Some(valid.clone())),
    ] {
        compare.replay(&format!("{job}/admission/{name}"), |binary, root| {
            let project = root.join("project");
            fs::create_dir(&project).unwrap();
            if name != "no Git root" {
                fs::create_dir(project.join(".git")).unwrap();
            }
            let path = project.join(DECLARATION);
            if let Some(text) = &declaration {
                write(&path, text);
            }
            match name {
                "unreadable" => {
                    fs::set_permissions(path, fs::Permissions::from_mode(0o000)).unwrap()
                }
                "directory" => fs::create_dir_all(path).unwrap(),
                "linked declaration" => {
                    let source = root.join("declaration.json");
                    write(&source, valid);
                    fs::create_dir_all(path.parent().unwrap()).unwrap();
                    symlink(source, path).unwrap();
                }
                "linked harness" => {
                    let outside = root.join("outside");
                    write(&outside.join(DECLARATION), valid);
                    symlink(outside.join("harness"), project.join("harness")).unwrap();
                }
                _ => {}
            }
            let output = invoke(&mut command(binary, root, &project, job), ALLOW);
            (output, after_call(root, "project"))
        });
    }

    let mut payload = ALLOW.to_vec();
    payload.resize(16 * 1024 * 1024 + 1, b' ');
    for name in [
        "exact limit",
        "empty stdin",
        "overlong stdin",
        "unreadable stdin",
    ] {
        compare.replay(&format!("{job}/read/{name}"), |binary, root| {
            admit(protocol, root);
            let mut child = command(binary, root, root, job);
            child.env("CLAUDE_PROJECT_DIR", root);
            let output = match name {
                "exact limit" => invoke(&mut child, &payload[..payload.len() - 1]),
                "empty stdin" => child.stdin(Stdio::null()).output().unwrap(),
                "overlong stdin" => invoke(&mut child, &payload),
                "unreadable stdin" => child.stdin(File::open(root).unwrap()).output().unwrap(),
                _ => unreachable!(),
            };
            (output, snapshot(root))
        });
    }
}

fn check_delegation(compare: &mut Compare, protocol: &Protocol, job: &str) {
    let (_, table) = include_str!("delegation_gate.rs")
        .split_once("const SHARED_VECTORS: &str = r###\"")
        .unwrap();
    let (table, _) = table.split_once("\"###;").unwrap();
    let table: Value = serde_json::from_str(table).unwrap();
    for case in table["cases"].as_array().unwrap() {
        let (name, payload, policy, escape, status, _): (
            String,
            String,
            Option<String>,
            bool,
            i32,
            usize,
        ) = serde_json::from_value(case.clone()).unwrap();
        let account = AccountHome::new();
        account.set(policy.as_deref());
        compare.replay(
            &format!("{job}/shared delegation/{name}"),
            |binary, root| {
                admit_without_mode(protocol, root);
                if status != 0 && name != "malformed event" {
                    fs::remove_file(root.join(".mir/runtime")).unwrap();
                }
                let mut child = command(binary, root, root, job);
                child.env("CLAUDE_PROJECT_DIR", root);
                if escape {
                    child.env("MIR_R3_FALLBACK", "1");
                }
                let output = invoke(account.apply(&mut child), payload.as_bytes());
                (output, after_call(root, ""))
            },
        );
    }

    let cases: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/delegation-gate.json")).unwrap();
    for case in cases {
        let name = case["name"].as_str().unwrap();
        let account = AccountHome::new();
        let mode = &case["mode"];
        if let Some(raw) = case["raw_policy"].as_str() {
            account.set(Some(raw));
        } else if !mode.is_null() && case["no_policy"] != true && case["broken_policy"] != true {
            let data = if case["source"] == "flat" {
                json!({"mode":mode})
            } else {
                json!({"delegation":{"mode":mode}})
            };
            account.set(Some(&data.to_string()));
        }
        if case["directory_policy"] == true {
            account.set(None);
            fs::create_dir(account.file()).unwrap();
        }
        compare.replay(
            &format!("{job}/delegation fixture/{name}"),
            |binary, root| {
                admit_without_mode(protocol, root);
                let local = root.join("config/sub-agent-policy.json");
                let overlay = root.join("overlay.json");
                if let Some(local_mode) = case.get("local_mode") {
                    write(&local, json!({"mode":local_mode}).to_string());
                }
                if let Some(data) = case.get("overlay") {
                    write(&overlay, data.to_string());
                }
                if let Some(raw) = case["raw_overlay"].as_str() {
                    write(&overlay, raw);
                }
                let mut child = command(binary, root, root, job);
                child
                    .env("CLAUDE_PROJECT_DIR", root)
                    .env("MIR_SUB_AGENT_POLICY", overlay)
                    .env("MIR_R3_FALLBACK", case["r3"].as_str().unwrap_or("0"))
                    .env(
                        "MIR_CODEX_MAIN",
                        if case["main"] == true { "1" } else { "0" },
                    );
                let input = case["raw"]
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| case["payload"].to_string());
                let output = invoke(account.apply(&mut child), input.as_bytes());
                (output, snapshot(root))
            },
        );
    }
}

fn check_streams(compare: &mut Compare, protocol: &Protocol, job: &str) {
    let account = AccountHome::new();
    account.set(Some(
        r#"{"delegation":{"mode":"select","claude_sub_agent_codex_launch":"forbidden"}}"#,
    ));
    for subagent in ["codex:codex-rescue", "reviewer"] {
        for tool in ["Agent", "Task", "Bash"] {
            let object = |name| {
                format!(
                    r#"{{"tool_name":"{name}","tool_input":{{"subagent_type":"{subagent}","command":"printf ok"}}}}"#
                )
            };
            let event = object(tool);
            for (case, input) in [
                ("scalar before", format!("1 {event}").into_bytes()),
                ("scalar after", format!("{event} 1").into_bytes()),
                ("array before", format!("[]{event}").into_bytes()),
                ("array after", format!("{event}[]").into_bytes()),
                (
                    "joined names",
                    format!("{event}{}", object(r"\n")).into_bytes(),
                ),
                ("empty name", format!("{event}{}", object("")).into_bytes()),
                ("trailing garbage", format!("{event}xyz").into_bytes()),
                ("undecodable suffix", [event.as_bytes(), b"\xff"].concat()),
                (
                    "NUL framing",
                    format!(
                        "{}{}",
                        event.replacen("tool_name", "tool_\0name", 1),
                        object("")
                    )
                    .into_bytes(),
                ),
                ("object inside array", format!("[{event}]").into_bytes()),
            ] {
                compare.replay(
                    &format!("{job}/streams/{tool}/{subagent}/{case}"),
                    |binary, root| {
                        admit_without_mode(protocol, root);
                        fs::remove_file(root.join(".mir/runtime")).unwrap();
                        let before = snapshot(root);
                        let mut child = command(binary, root, root, job);
                        account.apply(child.env("CLAUDE_PROJECT_DIR", root));
                        let output = invoke(&mut child, &input);
                        let mut after = snapshot(root);
                        normalize(Path::new(""), &[], &before, &mut after);
                        (output, after)
                    },
                );
            }
        }
    }
}

#[test]
fn admission_and_read_are_available_in_process() {
    use handoff_packet::plugin_pre_tool_entry::{admit_project, read_event};
    use std::ffi::OsStr;

    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path().canonicalize().unwrap();
    let cwd = root.join("project/nested");
    fs::create_dir_all(&cwd).unwrap();
    let project = root.join("project");
    fs::create_dir(project.join(".git")).unwrap();
    assert_eq!(admit_project(None, &cwd), None);
    write(
        &project.join(DECLARATION),
        r#"{"schema_version":4,"delivery":"plugin","jobs":"all","except":[]}"#,
    );
    for project_dir in [None, Some(OsStr::new("")), Some(OsStr::new(".."))] {
        assert_eq!(
            admit_project(project_dir, &cwd).as_deref(),
            Some(project.as_path())
        );
    }
    assert_eq!(admit_project(Some(OsStr::new("missing")), &cwd), None);
    assert_eq!(read_event(ALLOW).unwrap(), ALLOW);
    assert_eq!(
        read_event(File::open(&root).unwrap()),
        Err((
            2,
            "[PreToolUse BLOCK] PreToolUse payload unreadable or exceeds 16777216 bytes\n"
        ))
    );
}

fn compare_event_cases(
    compare: &mut Compare,
    protocol: &Protocol,
    frozen: &Cases<FrozenCase>,
    job: &str,
) {
    for case in &protocol.cases {
        compare.replay(&format!("{job}/protocol/{}", case.id), |binary, root| {
            if case.admitted {
                admit(protocol, root);
            }
            let output = invoke(
                command(binary, root, root, job).env("CLAUDE_PROJECT_DIR", root),
                case.stdin.as_bytes(),
            );
            (output, snapshot(root))
        });
    }
    check_admission_and_read(compare, protocol, job);
    for case in &frozen.cases {
        compare.replay(&format!("{job}/guard/{}", case.id), |binary, scratch| {
            let hooks = if binary == Path::new(SUPERVISOR) {
                Path::new(CURRENT)
            } else {
                binary
            };
            let copies = prepare_case(case, scratch, hooks);
            let cwd = PathBuf::from(expand(&case.cwd, scratch));
            let root = PathBuf::from(expand(&case.root, scratch));
            let project = cwd.join(&root).canonicalize().unwrap();
            let relative = project.strip_prefix(scratch).unwrap();
            write(
                &project.join(DECLARATION),
                &protocol.admitted_setup[Path::new(DECLARATION)],
            );
            let before = snapshot(scratch);
            let mut child = command(binary, scratch, &cwd, job);
            child
                .env("CLAUDE_PROJECT_DIR", root)
                .env("PATH", scratch.join("tools"))
                .env("TMPDIR", scratch.join("tmp"))
                .envs(
                    case.env
                        .iter()
                        .map(|(key, value)| (key, expand(value, scratch))),
                );
            let output = invoke(&mut child, case.stdin.expand(scratch).as_bytes());
            let mut after = snapshot(scratch);
            normalize(relative, &copies, &before, &mut after);
            (output, after)
        });
    }
    check_delegation(compare, protocol, job);
    check_streams(compare, protocol, job);
}

#[test]
fn supervisor_matches_baseline_comparator_inputs() {
    let mut compare = Compare {
        temp: tempfile::tempdir().unwrap(),
        binaries: [CURRENT.into(), SUPERVISOR.into()],
        count: 0,
    };
    let protocol = serde_json::from_str(include_str!("fixtures/guard-worker/cases.json")).unwrap();
    let frozen =
        serde_json::from_str(include_str!("fixtures/pre-tool-use-live/cases.json")).unwrap();
    compare_event_cases(&mut compare, &protocol, &frozen, PLUGIN);
    println!(
        "{} direct/supervisor comparisons, 0 differences",
        compare.count
    );
}

// One-time proof of the move: it needs the executable built from the commit before it,
// placed beside the test's executable under the name in BASELINE. Run with --ignored.
#[test]
#[ignore = "needs the executable built from the commit before the move"]
fn plugin_entry_move_keeps_every_byte() {
    let baseline = Path::new(CURRENT).with_file_name(BASELINE);
    assert!(
        baseline.is_file(),
        "link the starting commit's project-hooks executable at {baseline:?}"
    );
    let mut compare = Compare {
        temp: tempfile::tempdir().unwrap(),
        binaries: [baseline, CURRENT.into()],
        count: 0,
    };
    let protocol: Protocol =
        serde_json::from_str(include_str!("fixtures/guard-worker/cases.json")).unwrap();
    assert_eq!(protocol.argv[0], "plugin");
    let worker = &protocol.argv[1];
    let frozen: Cases<FrozenCase> =
        serde_json::from_str(include_str!("fixtures/pre-tool-use-live/cases.json")).unwrap();

    for job in [PLUGIN, worker.as_str()] {
        compare_event_cases(&mut compare, &protocol, &frozen, job);
    }

    for admitted in [true, false] {
        compare.replay(
            &format!("{worker}/live handshake/admitted={admitted}"),
            |binary, root| {
                if admitted {
                    admit(&protocol, root);
                }
                let output = live_handshake(
                    command(binary, root, root, worker).env("CLAUDE_PROJECT_DIR", root),
                    &protocol.handshake,
                );
                (output, snapshot(root))
            },
        );
    }
    compare.replay("capabilities", |binary, root| {
        (
            command(binary, root, root, "capabilities")
                .output()
                .unwrap(),
            snapshot(root),
        )
    });
    println!("{} old/new comparisons, 0 differences", compare.count);
}
