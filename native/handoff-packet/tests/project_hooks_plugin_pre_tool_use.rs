//! Exercise the unregistered PreToolUse plugin entry in disposable projects.
#![cfg(unix)]
#![forbid(unsafe_code)]

#[path = "support/account_home.rs"]
mod account_home;
#[path = "support/executable.rs"]
mod executable;
#[path = "support/guard_answer.rs"]
mod guard_answer;
#[path = "support/shared_program.rs"]
mod shared_program;

use account_home::{AccountHome, STALE_LOCK};
use handoff_packet::plugin_declaration::PluginDeclaration;
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    env,
    fs::{self, File},
    io::{self, Read, Write},
    os::unix::fs::{FileTypeExt, PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    thread,
    time::{Duration, Instant},
};

const NATIVE: &str = env!("CARGO_BIN_EXE_project-hooks");
const DECLARATION: &str = "harness/project-hooks.json";
const ALL: &str = r#"{"schema_version":4,"delivery":"plugin","jobs":"all","except":[]}"#;
const ONLY: &str =
    r#"{"schema_version":4,"delivery":"plugin","jobs":["pre-tool-use"],"except":[]}"#;
const JOB: &str = "pre-tool-use";
const BLOCK_EVENT: &[u8] = br#"{"tool_name":"Write","tool_input":{"file_path":"sample.key"}}"#;
const ALLOW_EVENT: &[u8] = br#"{"tool_name":"Read","tool_input":{}}"#;
const INVOCATION: &str = ".mir/runtime/hook-invocations.jsonl";
const BYPASS: &str = "tasks/audit/suggest_bypass.jsonl";
const CAP: usize = 16 * 1024 * 1024;

#[derive(Deserialize)]
struct Fixtures {
    cases: Vec<Case>,
}

#[derive(Deserialize)]
struct Case {
    id: String,
    stdin: Input,
    root: String,
    cwd: String,
    env: BTreeMap<String, String>,
    setup: BTreeMap<String, Setup>,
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
    Copy { copy: Source, mode: u32 },
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Source {
    ShippedDenyList,
    ProjectHooks,
}

fn cases() -> Vec<Case> {
    serde_json::from_str::<Fixtures>(include_str!("fixtures/pre-tool-use-live/cases.json"))
        .unwrap()
        .cases
}

fn write(path: &Path, bytes: impl AsRef<[u8]>) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

fn mode(path: &Path, value: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(value)).unwrap();
}

fn expand(text: &str, scratch: &Path) -> String {
    text.replace("@TMP@", scratch.to_str().unwrap())
}

fn normalize(text: &str, scratch: &Path) -> String {
    text.replace(scratch.to_str().unwrap(), "@TMP@")
}

fn tool(name: &str) -> Option<PathBuf> {
    env::split_paths(&env::var_os("PATH")?)
        .map(|path| path.join(name))
        .find(|path| {
            fs::metadata(path)
                .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        })
        .map(|path| path.canonicalize().unwrap())
}

fn command(cwd: &Path, root: Option<&Path>, plugin: bool) -> Command {
    let mut command = Command::new(NATIVE);
    command
        .current_dir(cwd)
        .env_clear()
        .env("LC_ALL", "C")
        .env("TZ", "UTC")
        .env("PWD", cwd)
        .env("HOME", cwd)
        .env("MIR_CAPABILITY_HOME", cwd.join("capabilities"))
        .env("PATH", "");
    if let Some(root) = root {
        command.env("CLAUDE_PROJECT_DIR", root);
    }
    if plugin {
        command.arg("plugin");
    }
    command.arg(JOB);
    command
}

struct Replay {
    _temp: tempfile::TempDir,
    scratch: PathBuf,
    project: PathBuf,
    cwd: PathBuf,
}

impl Replay {
    fn new(case: &Case) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let scratch = temp.path().canonicalize().unwrap();
        for path in ["project/.claude/hooks/_lib", "home", "tmp", "tools"] {
            fs::create_dir_all(scratch.join(path)).unwrap();
        }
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
            if !case.omit.iter().any(|entry| entry == name)
                && let Some(path) = tool(name)
            {
                symlink(path, scratch.join("tools").join(name)).unwrap();
            }
        }
        for name in ["grep", "awk"] {
            if let Some(path) = tool(name) {
                symlink(path, scratch.join("tools").join(format!("system-{name}"))).unwrap();
            }
        }
        for (relative, entry) in &case.setup {
            let path = scratch.join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            match entry {
                Setup::Text { text, mode: value } => {
                    if path.is_symlink() || path.is_file() {
                        fs::remove_file(&path).unwrap();
                    }
                    executable::write(&path, expand(text, &scratch)).unwrap();
                    mode(&path, *value);
                }
                Setup::Link { link } => symlink(expand(link, &scratch), path).unwrap(),
                Setup::Directory {
                    directory,
                    mode: value,
                } => {
                    assert!(*directory);
                    fs::create_dir_all(&path).unwrap();
                    mode(&path, *value);
                }
                Setup::Copy { copy, mode: value } => {
                    match copy {
                        Source::ShippedDenyList => executable::copy(
                            Path::new(env!("CARGO_MANIFEST_DIR"))
                                .join("../../.ai-harness/deny-list.yaml"),
                            &path,
                        )
                        .unwrap(),
                        Source::ProjectHooks => shared_program::link(NATIVE, &path),
                    }
                    mode(&path, *value);
                }
            }
        }
        let cwd = PathBuf::from(expand(&case.cwd, &scratch));
        let project = cwd.join(expand(&case.root, &scratch));
        Self {
            _temp: temp,
            scratch,
            project,
            cwd,
        }
    }

    fn command(&self, case: &Case, cwd: &Path, root: Option<&Path>, plugin: bool) -> Command {
        let mut command = command(cwd, root, plugin);
        command
            .env("PATH", self.scratch.join("tools"))
            .env("HOME", self.scratch.join("home"))
            .env("TMPDIR", self.scratch.join("tmp"));
        for (name, value) in &case.env {
            command.env(name, expand(value, &self.scratch));
        }
        command
    }

    fn input(&self, case: &Case) -> String {
        let text = match &case.stdin {
            Input::Text(text) => text.clone(),
            Input::Repeat {
                prefix,
                unit,
                count,
                suffix,
            } => format!("{prefix}{}{suffix}", unit.repeat(*count)),
        };
        expand(&text, &self.scratch)
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Entry {
    Directory,
    Link(PathBuf),
    File(Vec<u8>),
    Unreadable,
}

type Tree = BTreeMap<PathBuf, (u32, Entry)>;

fn snapshot(root: &Path) -> Tree {
    fn visit(root: &Path, path: &Path, tree: &mut Tree) {
        let metadata = fs::symlink_metadata(path).unwrap();
        let entry = if metadata.is_symlink() {
            Entry::Link(fs::read_link(path).unwrap())
        } else if metadata.is_dir() {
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
            (metadata.permissions().mode() & 0o7777, entry),
        );
    }
    let mut tree = Tree::new();
    visit(root, root, &mut tree);
    tree
}

fn stable_tree(run: &Replay, before: &Tree, mut after: Tree) -> Tree {
    let timestamp = regex::Regex::new(
        r#"^\{"ts":"[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}(\.[0-9]+)?(Z|\+00:00)""#,
    )
    .unwrap();
    let duration = regex::Regex::new(r#""duration_ms":[0-9]+"#).unwrap();
    let project = run.project.canonicalize().unwrap();
    let project = project.strip_prefix(&run.scratch).unwrap();
    for (path, (_, entry)) in &mut after {
        match entry {
            Entry::Link(target) => {
                *target = normalize(target.to_str().unwrap(), &run.scratch).into();
            }
            Entry::File(bytes) => {
                if let Ok(text) = std::str::from_utf8(bytes) {
                    let mut text = normalize(text, &run.scratch);
                    if path == &project.join(INVOCATION) || path == &project.join(BYPASS) {
                        let prior = match before.get(path) {
                            Some((_, Entry::File(prior))) => {
                                normalize(std::str::from_utf8(prior).unwrap(), &run.scratch)
                            }
                            _ => String::new(),
                        };
                        let rows = text.strip_prefix(&prior).expect("prior log bytes changed");
                        let mut stable = prior.clone();
                        for row in rows.split_inclusive('\n') {
                            assert!(row.ends_with('\n') && timestamp.is_match(row), "{row:?}");
                            let row = timestamp.replace(row, r#"{"ts":"@UTC@""#);
                            if path == &project.join(INVOCATION) {
                                assert!(duration.is_match(row.trim_end_matches('\n')), "{row:?}");
                                let row = duration.replace(
                                    row.trim_end_matches('\n'),
                                    r#""duration_ms":"@DURATION_MS@""#,
                                );
                                stable.push_str(&row);
                                stable.push('\n');
                            } else {
                                stable.push_str(&row);
                            }
                        }
                        text = stable;
                    }
                    *bytes = text.into_bytes();
                }
            }
            Entry::Directory | Entry::Unreadable => {}
        }
    }
    after
}

fn invoke(command: &mut Command, scratch: &Path, input: &[u8]) -> Output {
    let mut file = tempfile::NamedTempFile::new_in(scratch).unwrap();
    file.write_all(input).unwrap();
    command.stdin(file.reopen().unwrap()).output().unwrap()
}

fn invoke_with_blocked_writer(command: &mut Command, case: &str) -> Output {
    let (reader, mut writer) = io::pipe().unwrap();
    let mut retained = reader.try_clone().unwrap();
    writer.write_all(BLOCK_EVENT).unwrap();
    let mut overflow = writer.try_clone().unwrap();
    let mut child = command
        .stdin(reader)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    command.stdin(Stdio::null());
    let writing =
        thread::spawn(move || io::copy(&mut io::repeat(b' ').take(2 * 1024 * 1024), &mut overflow));
    let deadline = Instant::now() + Duration::from_secs(3);
    let timed_out = loop {
        if child.try_wait().unwrap().is_some() {
            break false;
        }
        if Instant::now() >= deadline {
            child.kill().unwrap();
            break true;
        }
        thread::sleep(Duration::from_millis(10));
    };
    let output = child.wait_with_output().unwrap();
    drop(writer);
    let mut pending = vec![0; BLOCK_EVENT.len()];
    if !timed_out {
        retained.read_exact(&mut pending).unwrap();
    }
    drop(retained);
    let write_result = writing.join().unwrap();
    assert!(!timed_out, "{case}: plugin waited for open stdin");
    assert_eq!(pending, BLOCK_EVENT, "{case}: plugin consumed stdin");
    assert_eq!(write_result.unwrap_err().kind(), io::ErrorKind::BrokenPipe);
    output
}

/// The stderr of a refusal of the policy.
fn refusal(message: &str) -> Vec<u8> {
    format!("[PreToolUse BLOCK] {message}\n{}", guard_answer::HINT).into_bytes()
}

/// A gate refusal of a project that serves the guard adds one line to its log and nothing else.
fn assert_gate_line(project: &Path, before: Tree, label: &str) {
    let mut after = snapshot(project);
    let row = |tree: &mut Tree| match tree.remove(Path::new(INVOCATION)) {
        Some((_, Entry::File(bytes))) => String::from_utf8(bytes).unwrap(),
        _ => String::new(),
    };
    let mut before = before;
    let prior = row(&mut before);
    let log = row(&mut after);
    let added = log.strip_prefix(&prior).expect("prior log bytes changed");
    assert_eq!(added.lines().count(), 1, "{label}: {added}");
    assert!(
        added.ends_with(",\"reason\":\"bootstrap-gate\"}\n"),
        "{label}: {added}"
    );
    for folder in [".mir", ".mir/runtime"] {
        after.remove(Path::new(folder));
        before.remove(Path::new(folder));
    }
    assert_eq!(after, before, "{label}");
}

fn assert_silent(output: &Output, case: &str) {
    assert_eq!(output.status.code(), Some(0), "{case}: {output:?}");
    assert!(output.stdout.is_empty(), "{case}: {output:?}");
    assert!(output.stderr.is_empty(), "{case}: {output:?}");
}

#[test]
fn plugin_pre_tool_use_is_silent_without_admission() {
    for case in [
        "absent",
        "legacy definition",
        "unselected",
        "excepted from all",
        "excepted from explicit list",
        "no root",
    ] {
        let temp = tempfile::tempdir().unwrap();
        let scratch = temp.path().canonicalize().unwrap();
        let project = scratch.join("project");
        fs::create_dir(&project).unwrap();
        if case != "no root" {
            fs::create_dir(project.join(".git")).unwrap();
        } else {
            assert!(project.ancestors().all(|path| !path.join(".git").exists()));
        }
        let declaration = project.join(DECLARATION);
        match case {
            "absent" => {}
            "legacy definition" => write(&declaration, r#"{"hooks":{}}"#),
            "unselected" => write(&declaration, ONLY.replace(JOB, "pre-compact")),
            "excepted from all" => write(&declaration, ALL.replace("[]", r#"["pre-tool-use"]"#)),
            "excepted from explicit list" => {
                write(&declaration, ONLY.replace("[]", r#"["pre-tool-use"]"#))
            }
            "no root" => {
                write(&declaration, ALL);
                // A manifest keeps the direct control away from the receipt writer, so it
                // never resolves an account console, and the gate still blocks it.
                write(&project.join("config/bootstrap-adoption.json"), "{}");
            }
            _ => unreachable!(),
        }
        let before = snapshot(&scratch);
        let project_before = snapshot(&project);
        let direct = invoke(
            &mut command(&project, Some(&project), false),
            &scratch,
            BLOCK_EVENT,
        );
        assert_eq!(direct.status.code(), Some(2), "{case}: {direct:?}");
        assert!(
            direct.stderr.starts_with(b"[BootstrapGate BLOCK]"),
            "{case}: {direct:?}"
        );
        // Of these projects only the one without a Git root serves the guard.
        let before = if case == "no root" {
            assert_gate_line(&project, project_before, case);
            snapshot(&scratch)
        } else {
            assert_eq!(snapshot(&scratch), before, "{case}: direct control");
            before
        };

        let output = invoke_with_blocked_writer(&mut command(&project, None, true), case);
        assert_silent(&output, case);
        assert_eq!(snapshot(&scratch), before, "{case}");
    }
}

/// Each form of a declaration that is there and cannot be used.
const UNUSABLE: [&str; 9] = [
    "unreadable",
    "directory",
    "truncated",
    "duplicate",
    "old schema",
    "wrong delivery",
    "linked declaration",
    "linked harness",
    "oversize",
];
const UNUSABLE_LINE: &str = "[mir] harness/project-hooks.json cannot be used. ";

/// A project below `scratch` whose declaration has this form.
fn undeclared(scratch: &Path, form: &str) -> PathBuf {
    let project = scratch.join("project");
    fs::create_dir_all(project.join(".git")).unwrap();
    let declaration = project.join(DECLARATION);
    match form {
        "unreadable" => {
            write(&declaration, ALL);
            mode(&declaration, 0o000);
        }
        "directory" => fs::create_dir_all(&declaration).unwrap(),
        "truncated" => write(&declaration, "{"),
        "duplicate" => write(
            &declaration,
            r#"{"schema_version":4,"delivery":"plugin","jobs":"all","except":[],"except":[]}"#,
        ),
        "old schema" => write(
            &declaration,
            ALL.replace("\"schema_version\":4", "\"schema_version\":3"),
        ),
        "wrong delivery" => write(&declaration, ALL.replace("\"plugin\"", "\"native\"")),
        "linked declaration" => {
            let target = scratch.join("declaration.json");
            write(&target, ALL);
            fs::create_dir(project.join("harness")).unwrap();
            symlink(target, &declaration).unwrap();
        }
        "linked harness" => {
            let outside = scratch.join("outside");
            write(&outside.join(DECLARATION), ALL);
            symlink(outside.join("harness"), project.join("harness")).unwrap();
        }
        "oversize" => write(
            &declaration,
            format!("{ALL}{}", " ".repeat(65_537 - ALL.len())),
        ),
        _ => unreachable!("{form}"),
    }
    project
}

fn event(session: Option<&str>, tool: &str, input: serde_json::Value) -> Vec<u8> {
    let mut event = serde_json::json!({"tool_name": tool, "tool_input": input});
    if let Some(session) = session {
        event["session_id"] = session.into();
    }
    event.to_string().into_bytes()
}

/// The text that an allowed call gives to the model.
fn context_of(output: &Output, label: &str) -> String {
    assert_eq!(output.status.code(), Some(0), "{label}: {output:?}");
    if output.stdout.is_empty() {
        return String::new();
    }
    let answer: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    answer["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[test]
fn an_unusable_declaration_leaves_the_rules_that_need_none() {
    for form in UNUSABLE {
        let temp = tempfile::tempdir().unwrap();
        let scratch = temp.path().canonicalize().unwrap();
        let project = undeclared(&scratch, form);
        let run = |event: &[u8]| {
            let mut command = command(&project, None, true);
            invoke(&mut command, &scratch, event)
        };
        let force = concat!("git pu", "sh --force origin main");
        for (tool, input) in [
            ("Write", serde_json::json!({"file_path": "sample.key"})),
            ("Bash", serde_json::json!({"command": force})),
        ] {
            let output = run(&event(Some("one"), tool, input));
            assert_eq!(output.status.code(), Some(2), "{form} {tool}: {output:?}");
            let stderr = String::from_utf8(output.stderr).unwrap();
            assert!(
                stderr.starts_with("[PreToolUse BLOCK] "),
                "{form}: {stderr}"
            );
            assert!(output.stdout.is_empty(), "{form}");
        }
        // The bootstrap gate, which would refuse every write here, does not keep the repair away.
        // A link that leaves the project stays closed for the file tools.
        if !form.starts_with("linked") {
            let repair =
                serde_json::json!({"file_path": project.join(DECLARATION), "content": ALL});
            assert_silent(&run(&event(Some("one"), "Write", repair)), form);
        }
        let restore = serde_json::json!({"command": "git restore harness/project-hooks.json"});
        assert_silent(&run(&event(Some("one"), "Bash", restore)), form);
        if form == "unreadable" {
            mode(&project.join(DECLARATION), 0o600);
        }
    }
}

#[test]
fn a_session_hears_once_of_an_unusable_declaration() {
    let temp = tempfile::tempdir().unwrap();
    let scratch = temp.path().canonicalize().unwrap();
    let project = undeclared(&scratch, "truncated");
    let read = |session| {
        let event = event(session, "Read", serde_json::json!({}));
        let mut command = command(&project, Some(&project), true);
        context_of(&invoke(&mut command, &scratch, &event), "read")
    };
    let says = |text: &str| {
        assert!(text.starts_with(UNUSABLE_LINE), "{text}");
        assert!(
            text.contains("git restore harness/project-hooks.json"),
            "{text}"
        );
    };
    says(&read(Some("one")));
    assert_eq!(read(Some("one")), "");
    says(&read(Some("two")));
    // Two sessions side by side do not remind each other.
    assert_eq!(read(Some("one")), "");
    assert_eq!(read(Some("two")), "");
    // A call that names no session, or one with a line break, is told each time.
    for session in [None, None, Some("a\nb"), Some("a\nb")] {
        says(&read(session));
    }
    // A refused call shows its stderr to the model, so the line comes there.
    let refused = invoke(
        &mut command(&project, Some(&project), true),
        &scratch,
        &event(
            Some("three"),
            "Write",
            serde_json::json!({"file_path": "sample.key"}),
        ),
    );
    let stderr = String::from_utf8(refused.stderr).unwrap();
    assert_eq!(refused.status.code(), Some(2), "{stderr}");
    assert!(
        stderr.lines().last().unwrap().starts_with(UNUSABLE_LINE),
        "{stderr}"
    );
    // The repaired file ends it: the whole guard is back, with the bootstrap gate first.
    write(&project.join(DECLARATION), ALL);
    let event = event(Some("four"), "Read", serde_json::json!({}));
    let mut command = command(&project, Some(&project), true);
    let stderr = String::from_utf8(invoke(&mut command, &scratch, &event).stderr).unwrap();
    assert!(stderr.starts_with("[BootstrapGate BLOCK]"), "{stderr}");
    assert!(!stderr.contains(UNUSABLE_LINE), "{stderr}");
}

#[test]
fn a_place_that_cannot_hold_the_sessions_silences_nothing() {
    let temp = tempfile::tempdir().unwrap();
    let scratch = temp.path().canonicalize().unwrap();
    let project = undeclared(&scratch, "truncated");
    fs::create_dir(scratch.join("elsewhere")).unwrap();
    symlink(scratch.join("elsewhere"), project.join(".mir")).unwrap();
    for _ in 0..2 {
        let event = event(Some("one"), "Read", serde_json::json!({}));
        let mut command = command(&project, Some(&project), true);
        let text = context_of(&invoke(&mut command, &scratch, &event), "linked");
        assert!(text.starts_with(UNUSABLE_LINE), "{text}");
    }
    assert!(
        !scratch
            .join("elsewhere/runtime/unusable-declaration-sessions")
            .exists()
    );
}

#[test]
fn plugin_pre_tool_use_matches_the_direct_entry() {
    // Each exclusion needs an exact fixture ID and a reason derived from its setup.
    const EXCLUDED: &[(&str, &str)] = &[];
    let mut excluded = Vec::new();
    for case in cases() {
        let direct = Replay::new(&case);
        let plugin = Replay::new(&case);
        if !plugin.project.is_dir() {
            excluded.push((case.id, "project root is not a directory"));
            continue;
        }
        for run in [&direct, &plugin] {
            assert!(
                run.project
                    .canonicalize()
                    .unwrap()
                    .starts_with(&run.scratch)
            );
            assert!(!run.project.join(DECLARATION).exists(), "{}", case.id);
            write(&run.project.join(DECLARATION), ALL);
        }
        let run = |replay: &Replay, plugin: bool| {
            let root = PathBuf::from(expand(&case.root, &replay.scratch));
            let before = snapshot(&replay.scratch);
            let output = invoke(
                &mut replay.command(&case, &replay.cwd, Some(&root), plugin),
                &replay.scratch,
                replay.input(&case).as_bytes(),
            );
            let after = snapshot(&replay.scratch);
            (
                output.status.code(),
                normalize(
                    std::str::from_utf8(&output.stdout).unwrap(),
                    &replay.scratch,
                ),
                normalize(
                    std::str::from_utf8(&output.stderr).unwrap(),
                    &replay.scratch,
                ),
                stable_tree(replay, &before, after),
            )
        };
        let direct = run(&direct, false);
        let plugin = run(&plugin, true);
        assert_eq!(
            (plugin.0, &plugin.1, &plugin.2),
            (direct.0, &direct.1, &direct.2),
            "{}",
            case.id,
        );
        assert_eq!(
            plugin.3.keys().collect::<Vec<_>>(),
            direct.3.keys().collect::<Vec<_>>(),
            "{}",
            case.id
        );
        for (path, entry) in &direct.3 {
            assert!(
                plugin.3[path] == *entry,
                "{}: project effect differs at {path:?}",
                case.id,
            );
        }
    }
    assert_eq!(
        excluded
            .iter()
            .map(|(id, reason)| (id.as_str(), *reason))
            .collect::<Vec<_>>(),
        EXCLUDED,
    );
}

#[test]
fn plugin_entry_starts_no_grep() {
    let case = cases()
        .into_iter()
        .find(|case| case.id == "deny-patch-raw")
        .unwrap();
    let run = Replay::new(&case);
    write(&run.project.join(DECLARATION), ONLY);
    let marker = run.scratch.join("grep-started");
    let path = run.scratch.join("marker-tools");
    let grep = path.join("grep");
    write(&grep, "#!/bin/sh\n: > \"$GREP_MARKER\"\nexit 2\n");
    mode(&grep, 0o755);
    let output = invoke(
        run.command(&case, &run.project, Some(&run.project), true)
            .env("PATH", path)
            .env("GREP_MARKER", &marker),
        &run.scratch,
        run.input(&case).as_bytes(),
    );
    assert!(!marker.exists(), "{}: grep marker appeared", case.id);
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    assert_eq!(
        output.stderr,
        refusal("deny-list[patch] path: fixture rule")
    );
}

#[test]
fn plugin_pre_tool_use_uses_the_admitted_root() {
    let case = cases()
        .into_iter()
        .find(|case| case.id == "commit-test-bypass")
        .unwrap();
    let run = Replay::new(&case);
    let other = run.scratch.join("other");
    fs::create_dir_all(other.join(".git")).unwrap();
    write(&other.join(DECLARATION), ALL);
    let nested = run.project.join("nested/deeper");
    fs::create_dir_all(&nested).unwrap();
    fs::create_dir(run.project.join(".git")).unwrap();
    fs::create_dir(run.scratch.join(".git")).unwrap();
    write(&run.project.join(DECLARATION), ONLY);
    let alias = run.scratch.join("alias");
    symlink(&run.project, &alias).unwrap();
    let invalid_file = run.scratch.join("file");
    write(&invalid_file, "file");

    for (cwd, root) in [
        (nested.as_path(), None),
        (other.as_path(), Some(alias.as_path())),
    ] {
        // Event cwd is a different project. Commit checks must also use the
        // selected project, even when the caller CWD is nested.
        let mut event: serde_json::Value = serde_json::from_str(&run.input(&case)).unwrap();
        event["cwd"] = serde_json::json!(other);
        let output = invoke(
            run.command(&case, cwd, root, true)
                .env("MIR_PRE_COMMIT_LINT", "printf '%s\\n' \"$PWD\""),
            &run.scratch,
            &serde_json::to_vec(&event).unwrap(),
        );
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            format!("{}\ntypecheck\nbuild\n", run.project.display()),
        );
        assert!(run.project.join(INVOCATION).is_file());
        assert!(run.project.join(BYPASS).is_file());
        assert!(!other.join(".mir").exists());
        assert!(!nested.join(".mir").exists());
    }

    write(
        &run.project.join(".ai-harness/deny-list.yaml"),
        "- id: event-base\n  pattern: '^docs/sample[.]txt$'\n  severity: block\n  reason: synthetic rule\n",
    );
    let output = invoke(
        &mut run.command(&case, &nested, Some(Path::new("")), true),
        &run.scratch,
        br#"{"tool_name":"Write","cwd":"docs","tool_input":{"file_path":"sample.txt"}}"#,
    );
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert_eq!(
        output.stderr,
        refusal("deny-list[event-base] path: synthetic rule")
    );

    let direct = invoke(
        &mut command(&nested, Some(&run.project), false),
        &run.scratch,
        BLOCK_EVENT,
    );
    assert_eq!(direct.status.code(), Some(2), "{direct:?}");
    assert_eq!(
        direct.stderr,
        refusal("Write to secret/credential file: sample.key")
    );

    for invalid in [run.scratch.join("missing"), invalid_file] {
        let before = snapshot(&run.scratch);
        let output = invoke_with_blocked_writer(
            &mut command(&nested, Some(&invalid), true),
            "invalid explicit root",
        );
        assert_silent(&output, "invalid explicit root");
        assert_eq!(snapshot(&run.scratch), before);
    }

    fs::remove_dir(run.project.join(".git")).unwrap();
    write(&run.project.join(".git"), "gitdir: elsewhere\n");
    let before = fs::read(run.project.join(INVOCATION)).unwrap();
    let output = invoke(&mut command(&nested, None, true), &run.scratch, ALLOW_EVENT);
    assert_silent(&output, "nearest worktree .git file");
    let after = fs::read(run.project.join(INVOCATION)).unwrap();
    let appended = after.strip_prefix(before.as_slice()).unwrap();
    let row: serde_json::Value = serde_json::from_slice(appended).unwrap();
    assert_eq!(row["exit_code"], 0);
    assert_eq!(row["name"], JOB);
}

#[test]
fn plugin_pre_tool_use_bounds_stdin() {
    let case = cases()
        .into_iter()
        .find(|case| case.id == "log-allow")
        .unwrap();
    let run = Replay::new(&case);
    write(&run.project.join(DECLARATION), ALL);
    let command = || command(&run.project, Some(&run.project), true);
    let mut payload = ALLOW_EVENT.to_vec();
    payload.resize(CAP, b' ');
    let output = invoke(&mut command(), &run.scratch, &payload);
    assert_silent(&output, "exactly 16 MiB");
    assert!(run.project.join(INVOCATION).is_file());

    let output = command().stdin(Stdio::null()).output().unwrap();
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(output.stdout.is_empty());
    assert_eq!(
        output.stderr,
        refusal("Malformed PreToolUse payload for filter: .tool_name")
    );

    write(
        &run.project.join(".mir/bootstrap-receipt.json"),
        r#"{"status":"pending"}"#,
    );
    let before = snapshot(&run.scratch);
    payload.push(b' ');
    for output in [
        invoke(&mut command(), &run.scratch, &payload),
        command()
            .stdin(File::open(&run.scratch).unwrap())
            .output()
            .unwrap(),
    ] {
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        assert!(output.stdout.is_empty());
        assert_eq!(
            output.stderr,
            b"[PreToolUse BLOCK] PreToolUse payload unreadable or exceeds 16777216 bytes\n",
        );
    }
    assert_eq!(snapshot(&run.scratch), before);
}

#[test]
fn planner_projection_is_unchanged() {
    // Serialized from the nine-job projection at 382b29a0.
    const BEFORE: &str = "{\"jobs\":[{\"job\":\"pre-compact\",\"served\":true},{\"job\":\"post-compact\",\"served\":true},{\"job\":\"compact-resume\",\"served\":true},{\"job\":\"stop-audit\",\"served\":true},{\"job\":\"stop-failure-audit\",\"served\":true},{\"job\":\"prompt-submit\",\"served\":true},{\"job\":\"session-end\",\"served\":true},{\"job\":\"post-edit-check\",\"served\":true},{\"job\":\"post-edit-memory-sync\",\"served\":true}],\"unknown\":[]}";
    assert_eq!(
        serde_json::to_string(&PluginDeclaration::parse(ALL.as_bytes()).unwrap()).unwrap(),
        BEFORE
    );
}

const ROUTING_LOCK: &str = "config/model-routing.lock.json";
const LOCAL_POLICY: &str = "config/sub-agent-policy.json";
const LAUNCH_EVENT: &[u8] =
    br#"{"tool_name":"Agent","tool_input":{"subagent_type":"codex:codex-rescue"}}"#;
const ALLOWED: &str =
    r#"{"delegation":{"mode":"select","claude_sub_agent_codex_launch":"allowed"}}"#;
const FORBIDDEN: &str =
    r#"{"delegation":{"mode":"select","claude_sub_agent_codex_launch":"forbidden"}}"#;
const LAUNCHER_DENIAL: &str = "[mir BLOCKED] delegation.claude_sub_agent_codex_launch=forbidden: Codex work is never started through a Claude sub-agent (agent codex:codex-rescue, command /codex:rescue). Start Codex directly from the shell tool: node <Claude home>/plugins/cache/openai-codex/codex/<version>/scripts/codex-companion.mjs task --background ...\n";

fn delegation_ready_project() -> Replay {
    let case = cases()
        .into_iter()
        .find(|case| case.id == "log-allow")
        .unwrap();
    let run = Replay::new(&case);
    write(&run.project.join(DECLARATION), ALL);
    write(&run.project.join(ROUTING_LOCK), STALE_LOCK);
    run
}

fn standalone_delegation(project: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_delegation-gate"));
    command
        .current_dir(project)
        .env_clear()
        .env("HOME", project);
    command
}

/// One line for an account file that was skipped, as the client shows it on a pass.
fn assert_passes_with_line(output: &Output, line: &str, case: &str) {
    assert_eq!(output.status.code(), Some(0), "{case}: {output:?}");
    assert!(output.stderr.is_empty(), "{case}: {output:?}");
    let expected = format!(
        "{{\"continue\": true, \"systemMessage\": {}}}\n",
        serde_json::Value::from(line)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), expected, "{case}");
}

fn assert_launcher_denial(output: &Output, case: &str) {
    assert_eq!(output.status.code(), Some(2), "{case}: {output:?}");
    assert!(output.stdout.is_empty(), "{case}: {output:?}");
    assert_eq!(output.stderr, LAUNCHER_DENIAL.as_bytes(), "{case}");
    assert_eq!(
        output.stderr.iter().filter(|&&byte| byte == b'\n').count(),
        1
    );
}

#[test]
fn plugin_delegation_matches_the_shared_decision() {
    // Both tests use the byte-for-byte oracle captured by the standalone test.
    let (_, table) = include_str!("delegation_gate.rs")
        .split_once("const SHARED_VECTORS: &str = r###\"")
        .unwrap();
    let (table, _) = table.split_once("\"###;").unwrap();
    let vectors: serde_json::Value = serde_json::from_str(table).unwrap();
    let run = delegation_ready_project();
    let account = AccountHome::new();
    let runtime = run.project.join(".mir/runtime");
    for case in vectors["cases"].as_array().unwrap() {
        let (name, payload, policy, escape, code, stderr): (
            String,
            String,
            Option<String>,
            bool,
            i32,
            usize,
        ) = serde_json::from_value(case.clone()).unwrap();
        account.set(policy.as_deref());
        let expected = vectors["stderr"][stderr].as_str().unwrap();
        let expected = expected.replace("{ACCOUNT}", account.file().to_str().unwrap());
        // The slice 2a guard writes telemetry when reached on a ready project.
        // Prevent telemetry writes for vectors that deliberately reach the guard.
        // Denial cases leave the telemetry path writable to detect any guard run.
        let reaches_guard = code == 0 || name == "malformed event";
        if reaches_guard {
            write(&runtime, "synthetic telemetry blocker");
        }
        let before = snapshot(&run.project);
        let mut child = command(&run.project, Some(&run.project), true);
        if escape {
            child.env("MIR_R3_FALLBACK", "1");
        }
        let output = invoke(account.apply(&mut child), &run.scratch, payload.as_bytes());
        assert_eq!(output.status.code(), Some(code), "{name}: {output:?}");
        assert!(output.stdout.is_empty(), "{name}: {output:?}");
        // The shared vector of the malformed event has no last line of the guard's policy.
        let stderr = String::from_utf8(output.stderr).unwrap();
        let stderr = guard_answer::without_hint(&stderr);
        assert_eq!(stderr, expected, "{name}");
        assert_eq!(
            stderr.matches('\n').count(),
            // A denial is one line; the skipped account file adds its own before it.
            usize::from(!expected.is_empty()) + usize::from(name.contains("/malformed/")),
            "{name}"
        );
        assert_eq!(snapshot(&run.project), before, "{name}");
        if reaches_guard {
            fs::remove_file(&runtime).unwrap();
        }
    }
}

#[test]
fn plugin_delegation_ignores_local_grants() {
    for source in ["local", "overlay"] {
        let run = delegation_ready_project();
        let project = &run.project;
        let account = AccountHome::new();
        let overlay = run.scratch.join("overlay.json");
        if source == "local" {
            write(&project.join(LOCAL_POLICY), ALLOWED);
        } else {
            write(&project.join(LOCAL_POLICY), r#"{"mode":"force_codex"}"#);
            write(&overlay, ALLOWED);
        }
        let direct = || {
            let mut child = standalone_delegation(project);
            account.apply(child.env("MIR_SUB_AGENT_POLICY", &overlay));
            invoke(&mut child, &run.scratch, LAUNCH_EVENT)
        };
        let plugin = || {
            let mut child = command(project, Some(project), true);
            account.apply(child.env("MIR_SUB_AGENT_POLICY", &overlay));
            invoke(&mut child, &run.scratch, LAUNCH_EVENT)
        };
        // The direct gate takes the named file in the account file's place, the plugin does not,
        // and neither reads the project's own file.
        for account_text in [None, Some(FORBIDDEN)] {
            account.set(account_text);
            let before = snapshot(&run.scratch);
            if source == "local" {
                assert_launcher_denial(&direct(), source);
            } else {
                assert_silent(&direct(), source);
            }
            assert_launcher_denial(&plugin(), source);
            assert_eq!(snapshot(&run.scratch), before, "{source}");
        }

        account.set(Some(ALLOWED));
        write(&project.join(LOCAL_POLICY), r#"{"mode":"force_codex"}"#);
        write(&overlay, r#"{"mode":"force_codex"}"#);
        assert_launcher_denial(&direct(), source);
        assert_silent(&plugin(), source);
        assert!(project.join(INVOCATION).is_file(), "{source}");
    }
}

const ORDINARY_EVENT: &[u8] = br#"{"tool_name":"Agent","tool_input":{"subagent_type":"reviewer"}}"#;

// Agent sessions run with another HOME, so a file below it must never decide.
#[test]
fn home_in_the_environment_changes_nothing() {
    let run = delegation_ready_project();
    let project = &run.project;
    let (account, decoy) = (AccountHome::new(), AccountHome::new());
    let blocks = r#"{"delegation":{"mode":"force_codex"}}"#;
    for (real, other, launch, ordinary) in [
        (ALLOWED, blocks, Some(0), Some(0)),
        (blocks, ALLOWED, Some(2), Some(2)),
        (FORBIDDEN, ALLOWED, Some(2), Some(0)),
    ] {
        account.set(Some(real));
        decoy.set(Some(other));
        for (event, expected) in [(LAUNCH_EVENT, launch), (ORDINARY_EVENT, ordinary)] {
            for mut child in [
                standalone_delegation(project),
                command(project, Some(project), true),
            ] {
                account.apply(child.env("HOME", decoy.path()));
                let output = invoke(&mut child, &run.scratch, event);
                assert_eq!(output.status.code(), expected, "{real}: {output:?}");
                if expected == Some(2) && event == ORDINARY_EVENT {
                    let stderr = String::from_utf8(output.stderr).unwrap();
                    assert!(
                        stderr.contains(account.file().to_str().unwrap()),
                        "{stderr}"
                    );
                }
            }
        }
    }
}

#[test]
fn plugin_delegation_skips_bad_account_files() {
    let run = delegation_ready_project();
    let account = AccountHome::new();
    account.set(None);
    let file = account.file();

    let plugin = |case: &str, event: &[u8], escape| {
        let mut command = command(&run.project, Some(&run.project), true);
        if escape {
            command.env("MIR_R3_FALLBACK", "1");
        }
        account.apply(&mut command);
        let mut input = tempfile::NamedTempFile::new_in(&run.scratch).unwrap();
        input.write_all(event).unwrap();
        let mut child = command
            .stdin(input.reopen().unwrap())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while child.try_wait().unwrap().is_none() {
            if Instant::now() >= deadline {
                let _ = child.kill();
                child.wait().unwrap();
                panic!("{case}: plugin blocked while reading the account file");
            }
            thread::sleep(Duration::from_millis(10));
        }
        child.wait_with_output().unwrap()
    };
    // The launcher stays forbidden, an ordinary agent passes, and each answer names the file.
    let check = |case: &str, reason: Option<&str>| {
        let line = reason.map(|reason| format!("{} (delegation): {reason}", file.display()));
        let before = snapshot(&run.project);
        let denied = plugin(case, LAUNCH_EVENT, true);
        let expected = line.as_deref().map(|line| format!("{line}\n"));
        let expected = expected.unwrap_or_default() + LAUNCHER_DENIAL;
        assert_eq!(denied.status.code(), Some(2), "{case}: {denied:?}");
        assert!(denied.stdout.is_empty(), "{case}: {denied:?}");
        assert_eq!(String::from_utf8_lossy(&denied.stderr), expected, "{case}");
        // A denial never reaches the guard, which would write its telemetry.
        assert_eq!(snapshot(&run.project), before, "{case}");
        let passed = plugin(case, ORDINARY_EVENT, false);
        match &line {
            Some(line) => assert_passes_with_line(&passed, line, case),
            None => assert_silent(&passed, case),
        }
    };
    check("absent", None);
    for (case, payload, reason) in [
        (
            "duplicate permission",
            r#"{"delegation":{"mode":"select","claude_sub_agent_codex_launch":"forbidden","claude_sub_agent_codex_launch":"allowed"}}"#,
            Some("duplicate key"),
        ),
        (
            "duplicate table",
            r#"{"delegation":{},"delegation":{"mode":"select","claude_sub_agent_codex_launch":"allowed"}}"#,
            Some("duplicate key"),
        ),
        (
            "duplicate policy",
            r#"{"policy":{},"policy":{},"delegation":{"mode":"select","claude_sub_agent_codex_launch":"allowed"}}"#,
            Some("duplicate key"),
        ),
        (
            "duplicate unrelated key",
            r#"{"extra":[{"x":1,"x":2}],"delegation":{"mode":"select","claude_sub_agent_codex_launch":"allowed"}}"#,
            Some("duplicate key"),
        ),
        (
            "escaped duplicate permission",
            r#"{"delegation":{"mode":"select","claude_sub_agent_codex_launch":"allowed","claude_sub_agent_codex_la\u0075nch":"allowed"}}"#,
            Some("duplicate key"),
        ),
        (
            "missing table",
            r#"{"mode":"select","claude_sub_agent_codex_launch":"allowed"}"#,
            None,
        ),
        (
            "lock-shaped document",
            r#"{"policy":{"delegation":{"mode":"force_codex","claude_sub_agent_codex_launch":"allowed"}}}"#,
            None,
        ),
        (
            "malformed",
            r#"{"delegation":{"mode":"select","claude_sub_agent_codex_launch":"allowed"}}{"#,
            Some("invalid JSON object"),
        ),
        (
            "multiple documents",
            r#"{"delegation":{"mode":"select","claude_sub_agent_codex_launch":"allowed"}}{}"#,
            Some("invalid JSON object"),
        ),
        // A structurally valid file still supplies an ordinary agent's mode.
        ("missing key", r#"{"delegation":{"mode":"select"}}"#, None),
        (
            "non-string",
            r#"{"delegation":{"mode":"select","claude_sub_agent_codex_launch":true}}"#,
            None,
        ),
        (
            "unknown value",
            r#"{"delegation":{"mode":"select","claude_sub_agent_codex_launch":"allow"}}"#,
            None,
        ),
    ] {
        account.set(Some(payload));
        check(case, reason);
    }

    let padded = format!("{ALLOWED}{}", " ".repeat(65_536 - ALLOWED.len()));
    account.set(Some(&padded));
    assert_silent(
        &plugin("exactly 65,536 bytes", LAUNCH_EVENT, true),
        "exactly 65,536 bytes",
    );
    account.set(Some(&format!("{padded} ")));
    check("65,537 bytes", Some("file exceeds 65536 bytes"));

    account.set(Some(ALLOWED));
    mode(&file, 0o000);
    assert_eq!(
        File::open(&file).unwrap_err().kind(),
        io::ErrorKind::PermissionDenied
    );
    check("unreadable", Some("cannot open file"));
    mode(&file, 0o600);
    let special = Some("file is not a regular file");
    fs::remove_file(&file).unwrap();
    fs::create_dir(&file).unwrap();
    check("directory", special);
    fs::remove_dir(&file).unwrap();

    assert!(
        Command::new("mkfifo")
            .arg(&file)
            .status()
            .unwrap()
            .success()
    );
    check("FIFO", special);
    assert!(fs::symlink_metadata(&file).unwrap().file_type().is_fifo());
    fs::remove_file(&file).unwrap();

    let target = run.scratch.join("other/sub-agent-policy.json");
    write(&target, ALLOWED);
    symlink(&target, &file).unwrap();
    check("linked account file", special);
    fs::remove_file(&file).unwrap();
    // Only the file itself must not be a link: an account may keep its folders elsewhere.
    fs::remove_dir(file.parent().unwrap()).unwrap();
    symlink(target.parent().unwrap(), file.parent().unwrap()).unwrap();
    assert_silent(
        &plugin("linked account directory", LAUNCH_EVENT, true),
        "linked account directory",
    );
}

/// Two JSON objects on one stdout would be a parse failure in the client, which drops both texts.
#[test]
fn plugin_joins_an_account_line_and_a_guard_notice_in_one_answer() {
    let run = delegation_ready_project();
    write(
        &run.project.join("config/repos/sample.json"),
        r#"{"enabled_phases":[{"phase":1}]}"#,
    );
    let account = AccountHome::new();
    let notice =
        "[PreToolUse WARN] phase 2 is not in enabled_phases for family sample (advisory only)";
    let answer = |phase: &str| {
        let mut command = command(&run.project, Some(&run.project), true);
        command
            .env("MIR_ENABLED_PHASES_CHECK", "1")
            .env("MIR_FAMILY_SLUG", "sample")
            .env("MIR_ACTIVE_PHASE", phase);
        let output = invoke(account.apply(&mut command), &run.scratch, ORDINARY_EVENT);
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        let stderr = String::from_utf8(output.stderr).unwrap();
        (String::from_utf8(output.stdout).unwrap(), stderr)
    };
    let context = serde_json::json!({"hookEventName": "PreToolUse", "additionalContext": notice});

    account.set(None);
    assert_eq!(answer("1"), (String::new(), String::new()));
    let (stdout, stderr) = answer("2");
    assert_eq!(stderr, format!("{notice}\n"));
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&stdout).unwrap(),
        serde_json::json!({"hookSpecificOutput": context})
    );

    account.set(Some("[]"));
    let (stdout, stderr) = answer("2");
    assert_eq!(stderr, format!("{notice}\n"));
    let joined: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(joined["continue"], true);
    let line = joined["systemMessage"].as_str().unwrap();
    assert!(line.contains(account.file().to_str().unwrap()), "{line}");
    assert_eq!(joined["hookSpecificOutput"], context);
    assert_eq!(joined.as_object().unwrap().len(), 3);
    assert_eq!(stdout.lines().count(), 1);
}

#[test]
fn plugin_delegation_precedes_bootstrap() {
    let run = delegation_ready_project();
    let project = &run.project;
    let account = AccountHome::new();
    fs::remove_file(project.join(".mir/bootstrap-receipt.json")).unwrap();
    let invoke_job = |plugin, escape| {
        let mut child = command(project, Some(project), plugin);
        if escape {
            child.env("MIR_R3_FALLBACK", "1");
        }
        invoke(account.apply(&mut child), &run.scratch, LAUNCH_EVENT)
    };
    let direct = invoke_job(false, false);
    assert_eq!(direct.status.code(), Some(2));
    assert!(direct.stderr.starts_with(b"[BootstrapGate BLOCK]"));

    account.set(Some(FORBIDDEN));
    let before = snapshot(project);
    assert_launcher_denial(&invoke_job(true, true), "missing receipt");
    assert_eq!(snapshot(project), before);

    let mut framed = LAUNCH_EVENT.to_vec();
    framed.insert(2, 0);
    assert_launcher_denial(
        &invoke(
            account.apply(&mut command(project, Some(project), true)),
            &run.scratch,
            &framed,
        ),
        "NUL framing",
    );
    assert_eq!(snapshot(project), before);

    account.set(Some(ALLOWED));
    let before = snapshot(project);
    let allowed = invoke_job(true, false);
    assert_eq!(allowed.status, direct.status);
    assert_eq!(allowed.stdout, direct.stdout);
    assert_eq!(allowed.stderr, direct.stderr);
    assert_gate_line(project, before, "allowed launch");

    account.set(Some(&ALLOWED.replace("select", "force_codex")));
    let before = snapshot(project);
    let advisory = invoke_job(true, true);
    assert_eq!(advisory.status, direct.status);
    assert_eq!(advisory.stdout, direct.stdout);
    assert_eq!(
        advisory.stderr,
        [
            b"[mir ADVISORY] force_codex Agent/Task escape via MIR_R3_FALLBACK=1\n",
            direct.stderr.as_slice(),
        ]
        .concat(),
    );
    assert_gate_line(project, before, "advisory");
}

#[test]
fn plugin_delegation_is_silent_without_admission() {
    let run = delegation_ready_project();
    let project = &run.project;
    let account = AccountHome::new();
    account.set(Some(FORBIDDEN));
    fs::remove_file(project.join(DECLARATION)).unwrap();
    let before = snapshot(project);
    assert_launcher_denial(
        &invoke(
            account.apply(&mut standalone_delegation(project)),
            &run.scratch,
            LAUNCH_EVENT,
        ),
        "standalone would block",
    );
    let output = invoke(
        account.apply(&mut command(project, Some(project), true)),
        &run.scratch,
        LAUNCH_EVENT,
    );
    assert_silent(&output, "unadmitted delegation");
    assert_eq!(snapshot(project), before);
}

#[test]
fn plugin_delegation_refuses_ambiguous_streams() {
    const MALFORMED: &[u8] =
        b"[PreToolUse BLOCK] Malformed PreToolUse payload for filter: .tool_name\n";

    let run = delegation_ready_project();
    let project = &run.project;
    let account = AccountHome::new();
    account.set(Some(FORBIDDEN));
    let invoke_job = |plugin, input: &[u8]| {
        invoke(
            account.apply(&mut command(project, Some(project), plugin)),
            &run.scratch,
            input,
        )
    };

    for subagent in ["codex:codex-rescue", "reviewer"] {
        let streams = |tool| {
            let object = |name| {
                format!(
                    r#"{{"tool_name":"{name}","tool_input":{{"subagent_type":"{subagent}","command":"printf ok"}}}}"#
                )
            };
            let event = object(tool);
            [
                (
                    "scalar before object",
                    format!("1 {event}").into_bytes(),
                    false,
                ),
                (
                    "scalar after object",
                    format!("{event} 1").into_bytes(),
                    false,
                ),
                (
                    "array before object",
                    format!("[]{event}").into_bytes(),
                    false,
                ),
                (
                    "array after object",
                    format!("{event}[]").into_bytes(),
                    false,
                ),
                (
                    "joined names",
                    format!("{event}{}", object(r"\n")).into_bytes(),
                    false,
                ),
                (
                    "empty-name object",
                    format!("{event}{}", object("")).into_bytes(),
                    false,
                ),
                (
                    "trailing garbage",
                    format!("{event}xyz").into_bytes(),
                    false,
                ),
                (
                    "undecodable suffix",
                    [event.as_bytes(), b"\xff"].concat(),
                    false,
                ),
                (
                    "guard extraction after NUL framing",
                    format!(
                        "{}{}",
                        event.replacen("tool_name", "tool_\0name", 1),
                        object("")
                    )
                    .into_bytes(),
                    false,
                ),
                // The generic guard cannot extract .tool_name from a top-level
                // array. It emits its malformed block and writes telemetry.
                (
                    "array containing object",
                    format!("[{event}]").into_bytes(),
                    true,
                ),
            ]
        };

        for tool in ["Agent", "Task"] {
            for (case, input, reaches_guard) in streams(tool) {
                let before = snapshot(project);
                let output = invoke_job(true, &input);
                let label = format!("{tool}/{subagent}/{case}");
                assert_eq!(output.status.code(), Some(2), "{label}: {output:?}");
                assert!(output.stdout.is_empty(), "{label}: {output:?}");
                // Only a refusal of the guard's policy says how to report it.
                let stderr = if reaches_guard {
                    [MALFORMED, guard_answer::HINT.as_bytes()].concat()
                } else {
                    MALFORMED.to_vec()
                };
                assert_eq!(output.stderr, stderr, "{label}");
                assert_eq!(
                    snapshot(project) != before,
                    reaches_guard,
                    "{label}: guard telemetry"
                );
            }
        }
        for (case, input, _) in streams("Bash") {
            let before = fs::read(project.join(INVOCATION)).unwrap();
            let direct = invoke_job(false, &input);
            let after_direct = fs::read(project.join(INVOCATION)).unwrap();
            assert!(after_direct.starts_with(&before) && after_direct.len() > before.len());
            let plugin = invoke_job(true, &input);
            let after_plugin = fs::read(project.join(INVOCATION)).unwrap();
            assert!(
                after_plugin.starts_with(&after_direct) && after_plugin.len() > after_direct.len(),
                "Bash/{subagent}/{case}: guard telemetry"
            );
            assert_eq!(plugin.status, direct.status, "Bash/{subagent}/{case}");
            assert_eq!(plugin.stdout, direct.stdout, "Bash/{subagent}/{case}");
            assert_eq!(plugin.stderr, direct.stderr, "Bash/{subagent}/{case}");
        }
    }
}
