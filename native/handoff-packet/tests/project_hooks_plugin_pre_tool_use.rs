//! Exercise the unregistered PreToolUse plugin entry in disposable projects.
#![cfg(unix)]
#![forbid(unsafe_code)]

#[path = "support/executable.rs"]
mod executable;

use handoff_packet::plugin_declaration::PluginDeclaration;
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    env,
    fs::{self, File},
    io::{self, Read, Write},
    os::unix::fs::{PermissionsExt, symlink},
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
                    let source = match copy {
                        Source::ShippedDenyList => Path::new(env!("CARGO_MANIFEST_DIR"))
                            .join("../../.ai-harness/deny-list.yaml"),
                        Source::ProjectHooks => NATIVE.into(),
                    };
                    executable::copy(source, &path).unwrap();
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
    let duration = regex::Regex::new(r#""duration_ms":[0-9]+\}$"#).unwrap();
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
                                    r#""duration_ms":"@DURATION_MS@"}"#,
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

fn assert_silent(output: &Output, case: &str) {
    assert_eq!(output.status.code(), Some(0), "{case}: {output:?}");
    assert!(output.stdout.is_empty(), "{case}: {output:?}");
    assert!(output.stderr.is_empty(), "{case}: {output:?}");
}

#[test]
fn plugin_pre_tool_use_is_silent_without_admission() {
    for case in [
        "absent",
        "unreadable",
        "directory",
        "invalid",
        "duplicate",
        "old schema",
        "wrong delivery",
        "linked declaration",
        "linked harness",
        "oversize",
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
            "unreadable" => {
                write(&declaration, ALL);
                mode(&declaration, 0o000);
                assert_eq!(
                    File::open(&declaration).unwrap_err().kind(),
                    io::ErrorKind::PermissionDenied
                );
            }
            "directory" => fs::create_dir_all(&declaration).unwrap(),
            "invalid" => write(&declaration, "{"),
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
            "unselected" => write(&declaration, ONLY.replace(JOB, "pre-compact")),
            "excepted from all" => write(&declaration, ALL.replace("[]", r#"["pre-tool-use"]"#)),
            "excepted from explicit list" => {
                write(&declaration, ONLY.replace("[]", r#"["pre-tool-use"]"#))
            }
            "no root" => write(&declaration, ALL),
            _ => unreachable!(),
        }
        let before = snapshot(&scratch);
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
        assert_eq!(snapshot(&scratch), before, "{case}: direct control");

        let output = invoke_with_blocked_writer(&mut command(&project, None, true), case);
        assert_silent(&output, case);
        assert_eq!(snapshot(&scratch), before, "{case}");
        if case == "unreadable" {
            mode(&declaration, 0o600);
            assert_eq!(fs::read_to_string(declaration).unwrap(), ALL);
        }
    }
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
        b"[PreToolUse BLOCK] deny-list[patch] path: fixture rule\n"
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
        b"[PreToolUse BLOCK] deny-list[event-base] path: synthetic rule\n"
    );

    let direct = invoke(
        &mut command(&nested, Some(&run.project), false),
        &run.scratch,
        BLOCK_EVENT,
    );
    assert_eq!(direct.status.code(), Some(2), "{direct:?}");
    assert_eq!(
        direct.stderr,
        b"[PreToolUse BLOCK] Write to secret/credential file: sample.key\n"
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
        b"[PreToolUse BLOCK] Malformed PreToolUse payload for filter: .tool_name\n"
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
