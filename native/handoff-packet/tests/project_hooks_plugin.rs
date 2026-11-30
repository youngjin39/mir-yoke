//! Exercise plugin delivery through the native command on isolated project trees.
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    thread,
    time::{Duration, Instant},
};

const EVENTS: [&str; 3] = ["pre-compact", "post-compact", "compact-resume"];
const DECLARATION: &str = "harness/project-hooks.json";
const ALL_EVENTS: &str = r#"{"schema_version":3,"delivery":"plugin","events":["PreCompact","PostCompact","SessionStart:compact"]}"#;
const PRE_ONLY: &str = r#"{"schema_version":3,"delivery":"plugin","events":["PreCompact"]}"#;
const HANDOFF: &str = "tasks/handoffs/session-handoff-LATEST.md";
const TELEMETRY: &str = ".mir/runtime/hook-invocations.jsonl";
const COMPACT_INPUT: &[u8] = br#"{"source":"compact"}"#;

fn prepare_project(root: &Path) {
    fs::create_dir_all(root.join(".git")).unwrap();
    fs::create_dir_all(root.join("tasks/handoffs")).unwrap();
    fs::write(
        root.join("tasks/plan.md"),
        "- [ ] Prove checkpoint refresh\n",
    )
    .unwrap();
    fs::write(
        root.join(HANDOFF),
        "# Handoff\n\n<!-- mir:runtime-snapshot:begin -->\nPrior snapshot.\n<!-- mir:runtime-snapshot:end -->\n",
    )
    .unwrap();
}

fn declare(root: &Path, declaration: &str) {
    fs::create_dir_all(root.join("harness")).unwrap();
    fs::write(root.join(DECLARATION), declaration).unwrap();
}

fn padded_declaration(length: usize) -> String {
    let mut declaration = PRE_ONLY.to_owned();
    declaration.extend(std::iter::repeat_n(' ', length - declaration.len()));
    declaration
}

struct Fixture {
    _scratch: tempfile::TempDir,
    sandbox: PathBuf,
    root: PathBuf,
    elsewhere: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let scratch = tempfile::tempdir().unwrap();
        let sandbox = scratch.path().canonicalize().unwrap().join("run");
        let root = sandbox.join("project");
        let elsewhere = sandbox.join("elsewhere");
        prepare_project(&root);
        fs::create_dir(&elsewhere).unwrap();
        Self {
            _scratch: scratch,
            sandbox,
            root,
            elsewhere,
        }
    }

    fn command(&self, cwd: &Path, project: Option<&Path>) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_project-hooks"));
        command
            .current_dir(cwd)
            .env_clear()
            .env("PATH", &self.elsewhere)
            .env("HOME", &self.elsewhere)
            .env("TMPDIR", &self.elsewhere)
            .env("TMP", &self.elsewhere)
            .env("TEMP", &self.elsewhere);
        if let Some(project) = project {
            command.env("CLAUDE_PROJECT_DIR", project);
        }
        command
    }

    fn assert_noop(&self, event: &str, cwd: &Path, project: Option<&Path>, case: &str) {
        let before = snapshot(&self.sandbox);
        let output = invoke(
            self.command(cwd, project).args(["plugin", event]),
            COMPACT_INPUT,
        );
        let after = snapshot(&self.sandbox);
        assert_silent_success(&output, case);
        assert!(!self.root.join(".mir").exists(), "{case}: {event}");
        assert_eq!(after, before, "{case}: {event}");
    }

    fn assert_all_noop(&self, case: &str) {
        for event in EVENTS {
            self.assert_noop(event, &self.root, None, case);
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Entry {
    Directory,
    File(Vec<u8>),
    Link(PathBuf),
}

type Tree = BTreeMap<PathBuf, (u32, Entry)>;

fn snapshot(root: &Path) -> Tree {
    fn visit(root: &Path, path: &Path, tree: &mut Tree) {
        let meta = fs::symlink_metadata(path).unwrap();
        #[cfg(unix)]
        let mode = std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o7777;
        #[cfg(not(unix))]
        let mode = 0;
        let entry = if meta.is_symlink() {
            Entry::Link(fs::read_link(path).unwrap())
        } else if meta.is_dir() {
            for item in fs::read_dir(path).unwrap() {
                visit(root, &item.unwrap().path(), tree);
            }
            Entry::Directory
        } else {
            Entry::File(fs::read(path).unwrap())
        };
        tree.insert(path.strip_prefix(root).unwrap().to_owned(), (mode, entry));
    }
    let mut tree = Tree::new();
    visit(root, root, &mut tree);
    tree
}

fn stable_effects(sandbox: &Path) -> Tree {
    let mut tree = snapshot(sandbox);
    if let Some((_, Entry::File(bytes))) = tree.get_mut(&Path::new("project").join(TELEMETRY)) {
        let timestamp = regex::Regex::new(r"^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ$").unwrap();
        let mut stable = Vec::new();
        for line in std::str::from_utf8(bytes).unwrap().lines() {
            let mut row: Value = serde_json::from_str(line).unwrap();
            assert_eq!(row.as_object().unwrap().len(), 5);
            assert!(timestamp.is_match(row["ts"].as_str().unwrap()));
            assert!(row["duration_ms"].as_u64().is_some());
            row["ts"] = json!("@UTC@");
            row["duration_ms"] = json!("@DURATION_MS@");
            serde_json::to_writer(&mut stable, &row).unwrap();
            stable.push(b'\n');
        }
        *bytes = stable;
    }
    tree
}

fn invoke(command: &mut Command, input: &[u8]) -> Output {
    let (reader, mut writer) = io::pipe().unwrap();
    writer.write_all(input).unwrap();
    drop(writer);
    command.stdin(reader).output().unwrap()
}

fn assert_silent_success(output: &Output, case: &str) {
    assert_eq!(output.status.code(), Some(0), "{case}: {output:?}");
    assert!(output.stdout.is_empty(), "{case}: {output:?}");
    assert!(output.stderr.is_empty(), "{case}: {output:?}");
}

fn assert_parity(event: &str, input: &[u8], nested: bool, explicit_root: bool) -> Output {
    let fixture = Fixture::new();
    let root = &fixture.root;
    let nested_cwd = root.join("nested/deeper");
    let setup = || {
        if nested {
            // The synthetic worktree marker must win over the outer .git directory.
            fs::remove_dir(root.join(".git")).unwrap();
            fs::write(root.join(".git"), "gitdir: unavailable\n").unwrap();
            fs::create_dir_all(&nested_cwd).unwrap();
        }
        declare(root, ALL_EVENTS);
    };
    if nested {
        fs::create_dir(fixture.sandbox.join(".git")).unwrap();
    }
    setup();
    let cwd = if nested {
        &nested_cwd
    } else if explicit_root {
        &fixture.elsewhere
    } else {
        root
    };
    let before = snapshot(&fixture.sandbox);
    let plugin = invoke(
        fixture
            .command(cwd, explicit_root.then_some(root.as_path()))
            .args(["plugin", event]),
        input,
    );
    let plugin_effects = stable_effects(&fixture.sandbox);

    // Re-create the prepared project at the same path so absolute stdout bytes
    // can be compared unchanged. Keep the first project in a sibling temp tree.
    fs::rename(root, fixture.sandbox.with_file_name("plugin")).unwrap();
    prepare_project(root);
    setup();
    assert_eq!(snapshot(&fixture.sandbox), before, "{event}: setup");
    let direct = invoke(fixture.command(root, Some(root)).arg(event), input);

    assert_eq!(plugin.status, direct.status, "{event}");
    assert_eq!(plugin.stdout, direct.stdout, "{event}");
    assert_eq!(plugin.stderr, direct.stderr, "{event}");
    assert_eq!(plugin_effects, stable_effects(&fixture.sandbox), "{event}");
    if !(event == "compact-resume" && input != COMPACT_INPUT) {
        assert!(root.join(TELEMETRY).is_file(), "{event}");
    }
    plugin
}

#[test]
fn missing_declaration_is_a_silent_noop() {
    Fixture::new().assert_all_noop("missing declaration");
}

#[test]
fn shipped_schema_one_is_a_silent_noop() {
    let fixture = Fixture::new();
    declare(
        &fixture.root,
        include_str!("../../../templates/common-harness/harness/project-hooks.json"),
    );
    fixture.assert_all_noop("shipped schema 1");
}

#[test]
fn schema_two_native_entries_are_a_silent_noop() {
    let fixture = Fixture::new();
    declare(
        &fixture.root,
        r#"{"schema_version":2,"events":{"PreCompact":[{"runtimes":["claude","codex"],"hooks":[{"native":"pre-compact","timeout":60}]}]}}"#,
    );
    fixture.assert_all_noop("schema 2 native entries");
}

#[test]
fn malformed_declarations_are_silent_noops() {
    let fixture = Fixture::new();
    for (case, declaration) in [
        ("invalid JSON", "{"),
        ("array", r#"[3,"plugin",["PreCompact"]]"#),
        (
            "float version",
            r#"{"schema_version":3.0,"delivery":"plugin","events":["PreCompact"]}"#,
        ),
        (
            "string version",
            r#"{"schema_version":"3","delivery":"plugin","events":["PreCompact"]}"#,
        ),
        (
            "boolean version",
            r#"{"schema_version":true,"delivery":"plugin","events":["PreCompact"]}"#,
        ),
        (
            "unknown version",
            r#"{"schema_version":4,"delivery":"plugin","events":["PreCompact"]}"#,
        ),
        (
            "missing version",
            r#"{"delivery":"plugin","events":["PreCompact"]}"#,
        ),
        (
            "missing delivery",
            r#"{"schema_version":3,"events":["PreCompact"]}"#,
        ),
        (
            "other delivery",
            r#"{"schema_version":3,"delivery":"native","events":["PreCompact"]}"#,
        ),
        (
            "missing events",
            r#"{"schema_version":3,"delivery":"plugin"}"#,
        ),
        (
            "non-array events",
            r#"{"schema_version":3,"delivery":"plugin","events":"PreCompact"}"#,
        ),
        (
            "non-string event",
            r#"{"schema_version":3,"delivery":"plugin","events":["PreCompact",1]}"#,
        ),
        (
            "duplicate event",
            r#"{"schema_version":3,"delivery":"plugin","events":["PreCompact","PreCompact"]}"#,
        ),
        (
            "extra key",
            r#"{"schema_version":3,"delivery":"plugin","events":["PreCompact"],"other":false}"#,
        ),
        (
            "repeated key",
            r#"{"schema_version":3,"delivery":"plugin","events":[],"events":["PreCompact"]}"#,
        ),
    ] {
        declare(&fixture.root, declaration);
        fixture.assert_all_noop(case);
    }
}

#[test]
fn oversized_declaration_is_a_silent_noop() {
    let fixture = Fixture::new();
    declare(&fixture.root, &padded_declaration(65_537));
    fixture.assert_all_noop("65,537 bytes");
}

#[test]
fn directory_at_declaration_path_is_a_silent_noop() {
    let fixture = Fixture::new();
    fs::create_dir_all(fixture.root.join(DECLARATION)).unwrap();
    fixture.assert_all_noop("directory at declaration path");
}

#[test]
#[cfg(unix)]
fn symlinked_declaration_is_a_silent_noop() {
    let fixture = Fixture::new();
    let target = fixture.elsewhere.join("declaration.json");
    fs::write(&target, ALL_EVENTS).unwrap();
    fs::create_dir(fixture.root.join("harness")).unwrap();
    std::os::unix::fs::symlink(target, fixture.root.join(DECLARATION)).unwrap();
    fixture.assert_all_noop("symlinked declaration");
}

#[test]
#[cfg(unix)]
fn symlinked_harness_is_a_silent_noop() {
    let fixture = Fixture::new();
    declare(&fixture.elsewhere, ALL_EVENTS);
    std::os::unix::fs::symlink(
        fixture.elsewhere.join("harness"),
        fixture.root.join("harness"),
    )
    .unwrap();
    fixture.assert_all_noop("symlinked harness");
}

#[test]
fn opted_in_events_match_direct_handlers() {
    for event in EVENTS {
        let _ = assert_parity(event, COMPACT_INPUT, false, false);
    }
}

#[test]
fn declaration_only_enables_listed_events() {
    let fixture = Fixture::new();
    declare(&fixture.root, &padded_declaration(65_536));
    for event in ["post-compact", "compact-resume"] {
        fixture.assert_noop(event, &fixture.root, None, "unlisted event");
    }
    let output = invoke(
        fixture
            .command(&fixture.root, None)
            .args(["plugin", "pre-compact"]),
        COMPACT_INPUT,
    );
    assert!(output.status.success());
    assert_eq!(output.stderr, b"");
    assert!(
        String::from_utf8(output.stdout)
            .unwrap()
            .contains("Canonical handoff updated")
    );
    assert!(
        fs::read_to_string(fixture.root.join(HANDOFF))
            .unwrap()
            .contains("- Prove checkpoint refresh")
    );
    assert!(fixture.root.join(TELEMETRY).is_file());
}

// A tracked declaration is shared by hosts whose plugin versions differ: an event name this
// binary does not know must not switch off the events it does know.
#[test]
fn unknown_event_name_does_not_disable_known_events() {
    let fixture = Fixture::new();
    declare(
        &fixture.root,
        r#"{"schema_version":3,"delivery":"plugin","events":["FutureEvent","PreCompact"]}"#,
    );
    for event in ["post-compact", "compact-resume"] {
        fixture.assert_noop(event, &fixture.root, None, "unlisted event");
    }
    let output = invoke(
        fixture
            .command(&fixture.root, None)
            .args(["plugin", "pre-compact"]),
        COMPACT_INPUT,
    );
    assert!(output.status.success());
    assert_eq!(output.stderr, b"");
    assert!(
        String::from_utf8(output.stdout)
            .unwrap()
            .contains("Canonical handoff updated")
    );
    assert!(fixture.root.join(TELEMETRY).is_file());
}

#[test]
fn nested_working_directory_uses_nearest_git_root() {
    for event in EVENTS {
        let _ = assert_parity(event, COMPACT_INPUT, true, false);
    }
}

#[test]
fn no_git_ancestor_is_a_silent_noop() {
    let fixture = Fixture::new();
    if fixture
        .elsewhere
        .ancestors()
        .any(|path| path.join(".git").exists())
    {
        // Repo-local scratch cannot exercise a rootless cwd. The binary unit
        // test plugin_git_root_stops_at_filesystem_root checks that case here.
        eprintln!("repo-local scratch: rootless cwd covered by the binary unit test");
        return;
    }
    prepare_project(&fixture.elsewhere);
    fs::remove_dir(fixture.elsewhere.join(".git")).unwrap();
    declare(&fixture.elsewhere, ALL_EVENTS);
    for event in EVENTS {
        fixture.assert_noop(event, &fixture.elsewhere, None, "no Git ancestor");
    }
}

#[test]
fn explicit_root_wins_over_working_directory() {
    for event in EVENTS {
        let _ = assert_parity(event, COMPACT_INPUT, false, true);
    }
    let fixture = Fixture::new();
    declare(&fixture.root, ALL_EVENTS);
    for event in EVENTS {
        fixture.assert_noop(
            event,
            &fixture.root,
            Some(&fixture.elsewhere),
            "explicit root has no declaration",
        );
    }
}

#[test]
fn compact_resume_uses_stdin() {
    let compact = assert_parity("compact-resume", COMPACT_INPUT, false, false);
    assert!(
        String::from_utf8(compact.stdout)
            .unwrap()
            .contains("Prior snapshot.")
    );
    let startup = assert_parity("compact-resume", br#"{"source":"startup"}"#, false, false);
    assert_silent_success(&startup, "startup input");
}

#[test]
fn unselected_resume_does_not_wait_for_open_stdin() {
    let fixture = Fixture::new();
    let before = snapshot(&fixture.sandbox);
    let mut child = fixture
        .command(&fixture.root, None)
        .args(["plugin", "compact-resume"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let input = child.stdin.take().unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() >= deadline {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("unselected compact-resume waited for stdin");
        }
        thread::sleep(Duration::from_millis(10));
    }
    let output = child.wait_with_output().unwrap();
    drop(input);
    assert_silent_success(&output, "open stdin");
    assert_eq!(snapshot(&fixture.sandbox), before);
}

#[test]
fn invalid_plugin_arguments_and_capability_bytes() {
    let fixture = Fixture::new();
    let before = snapshot(&fixture.sandbox);
    for args in [
        &["plugin"][..],
        &["plugin", "nonsense"],
        &["plugin", "pre-compact", "extra"],
    ] {
        let output = invoke(fixture.command(&fixture.root, None).args(args), b"");
        assert_eq!(output.status.code(), Some(64), "{args:?}");
        assert_eq!(output.stdout, b"", "{args:?}");
        assert_eq!(
            output.stderr, b"project-hooks: unknown subcommand\n",
            "{args:?}"
        );
    }
    let warmup = invoke(
        fixture
            .command(&fixture.root, None)
            .args(["plugin", "pre-compact", "--mir-warmup"]),
        b"",
    );
    assert_silent_success(&warmup, "plugin warmup");
    let capabilities = invoke(
        fixture.command(&fixture.root, None).arg("capabilities"),
        b"",
    );
    assert_eq!(capabilities.status.code(), Some(0));
    assert_eq!(capabilities.stderr, b"");
    assert_eq!(capabilities.stdout, b"mir-project-hooks-v1\nmir-project-hooks-compact-v1\nmir-project-hooks-tdd-v1\nmir-project-hooks-post-edit-v1\nmir-project-hooks-prompt-v1\nmir-project-hooks-stop-v1\nmir-project-hooks-session-start-v1\nmir-project-hooks-session-start-v2\nmir-project-hooks-post-edit-memory-sync-v1\nmir-project-hooks-pre-commit-v1\nmir-project-hooks-pre-tool-use-v1\nmir-project-hooks-tool-contract-v1\n");
    assert_eq!(snapshot(&fixture.sandbox), before);
}
