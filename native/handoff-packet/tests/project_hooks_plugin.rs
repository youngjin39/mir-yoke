//! Exercise plugin delivery through the native command on isolated project trees.
use handoff_packet::windows_path::shown;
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

#[cfg(unix)]
#[path = "support/executable.rs"]
mod executable;

const JOBS: [&str; 3] = ["pre-compact", "post-compact", "compact-resume"];
const DECLARATION: &str = "harness/project-hooks.json";
const ALL_JOBS: &str = r#"{"schema_version":4,"delivery":"plugin","jobs":"all","except":[]}"#;
const PRE_JOB_ONLY: &str =
    r#"{"schema_version":4,"delivery":"plugin","jobs":["pre-compact"],"except":[]}"#;
const HANDOFF: &str = "tasks/handoffs/session-handoff-LATEST.md";
const TELEMETRY: &str = ".mir/runtime/hook-invocations.jsonl";
const COMPACT_INPUT: &[u8] = br#"{"source":"compact"}"#;

fn prepare_empty_project(root: &Path) {
    fs::create_dir_all(root.join(".git")).unwrap();
}

fn prepare_project(root: &Path) {
    prepare_empty_project(root);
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
    let mut declaration = PRE_JOB_ONLY.to_owned();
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
        Self::with_project(prepare_project)
    }

    fn with_project(prepare: fn(&Path)) -> Self {
        let scratch = tempfile::tempdir().unwrap();
        let sandbox = scratch.path().canonicalize().unwrap().join("run");
        let root = sandbox.join("project");
        let elsewhere = sandbox.join("elsewhere");
        prepare(&root);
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

    fn assert_plugin_refused(&self, event: &str, path: &str, kind: &str) {
        let before = snapshot(&self.sandbox);
        let output = invoke(
            self.command(&self.root, None).args(["plugin", event]),
            COMPACT_INPUT,
        );
        assert_refusal(&output, event, path, kind);
        assert_eq!(snapshot(&self.sandbox), before, "{event}: {path}");
    }

    #[cfg(unix)]
    fn link_outside(&self, path: &str) -> PathBuf {
        let source = self.root.join(path);
        let target = self.elsewhere.join(source.file_name().unwrap());
        fs::rename(&source, &target).unwrap();
        std::os::unix::fs::symlink(&target, &source).unwrap();
        target
    }

    #[cfg(unix)]
    fn link_empty_handoff_directory(&self) -> PathBuf {
        fs::remove_file(self.root.join(HANDOFF)).unwrap();
        self.link_outside("tasks/handoffs")
    }

    fn assert_all_noop(&self, case: &str) {
        for event in JOBS {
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

fn assert_refusal(output: &Output, event: &str, path: &str, kind: &str) {
    let case = format!("{event}: {path}");
    assert_eq!(output.status.code(), Some(0), "{case}: {output:?}");
    assert_eq!(
        output.stderr,
        format!("project-hooks: plugin delivery refused: {path} is not a plain {kind}\n")
            .as_bytes(),
        "{case}"
    );
    assert!(output.stdout.is_empty(), "{case}: {output:?}");
}

fn pre_compact_hook_json(message: &str) -> String {
    format!(
        "{{\"continue\": true, \"systemMessage\": {}}}\n",
        json!(message)
    )
}

fn assert_parity(
    event: &str,
    input: &[u8],
    nested: bool,
    explicit_root: bool,
    prepare: fn(&Path),
    declaration: &str,
) -> (Output, Fixture) {
    let fixture = Fixture::with_project(prepare);
    let root = &fixture.root;
    let nested_cwd = root.join("nested/deeper");
    let setup = || {
        if nested {
            // The synthetic worktree marker must win over the outer .git directory.
            fs::remove_dir(root.join(".git")).unwrap();
            fs::write(root.join(".git"), "gitdir: unavailable\n").unwrap();
            fs::create_dir_all(&nested_cwd).unwrap();
        }
        declare(root, declaration);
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

    // Re-create the prepared project at the same path to compare absolute
    // paths in stdout. Keep the first project in a sibling temp tree.
    fs::rename(root, fixture.sandbox.with_file_name("plugin")).unwrap();
    prepare(root);
    setup();
    assert_eq!(snapshot(&fixture.sandbox), before, "{event}: setup");
    let direct = invoke(fixture.command(root, Some(root)).arg(event), input);

    assert_eq!(plugin.status, direct.status, "{event}");
    if event == "pre-compact" && !direct.stdout.is_empty() {
        let text = std::str::from_utf8(&direct.stdout).unwrap();
        let expected = pre_compact_hook_json(text.strip_suffix('\n').unwrap());
        assert_eq!(String::from_utf8_lossy(&plugin.stdout), expected, "{event}");
    } else {
        assert_eq!(plugin.stdout, direct.stdout, "{event}");
    }
    assert_eq!(plugin.stderr, direct.stderr, "{event}");
    assert_eq!(plugin_effects, stable_effects(&fixture.sandbox), "{event}");
    if !(event == "compact-resume" && input != COMPACT_INPUT) {
        assert!(root.join(TELEMETRY).is_file(), "{event}");
    }
    (plugin, fixture)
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
    assert_declarations_declined(&[
        r#"{"schema_version":3,"delivery":"plugin","events":["PreCompact","PostCompact","SessionStart:compact"]}"#,
        r#"{"schema_version":3,"delivery":"plugin","events":["PreCompact"]}"#,
        r#"{"schema_version":3,"delivery":"plugin","events":["FutureEvent","PreCompact"]}"#,
        r#"{"schema_version":3,"delivery":"plugin","events":["pre-compact"]}"#,
        r#"{"schema_version":3,"delivery":"plugin","events":["PreCompact"],"except":[]}"#,
        r#"{"schema_version":3,"delivery":"plugin","events":["PreCompact"],"jobs":"all"}"#,
        r#"{"schema_version":3,"delivery":"plugin","jobs":"all","except":[]}"#,
        "{",
        r#"[4,"plugin","all",[]]"#,
        r#"{"schema_version":4.0,"delivery":"plugin","jobs":"all","except":[]}"#,
        r#"{"schema_version":"4","delivery":"plugin","jobs":"all","except":[]}"#,
        r#"{"schema_version":true,"delivery":"plugin","jobs":"all","except":[]}"#,
        r#"{"schema_version":5,"delivery":"plugin","jobs":"all","except":[]}"#,
        r#"{"delivery":"plugin","jobs":"all","except":[]}"#,
        r#"{"schema_version":4,"jobs":"all","except":[]}"#,
        r#"{"schema_version":4,"delivery":"native","jobs":"all","except":[]}"#,
        r#"{"schema_version":4,"delivery":"plugin","events":["PreCompact"]}"#,
        r#"{"schema_version":4,"delivery":"plugin","events":["PreCompact"],"jobs":"all","except":[]}"#,
        r#"{"schema_version":4,"delivery":"plugin","except":[]}"#,
        r#"{"schema_version":4,"delivery":"plugin","jobs":"all"}"#,
        r#"{"schema_version":4,"delivery":"plugin","jobs":["pre-compact",1],"except":[]}"#,
        r#"{"schema_version":4,"delivery":"plugin","jobs":["pre-compact","pre-compact"],"except":[]}"#,
        r#"{"schema_version":4,"delivery":"plugin","jobs":"all","except":[],"other":false}"#,
        r#"{"schema_version":4,"delivery":"plugin","jobs":[],"jobs":"all","except":[]}"#,
        r#"{"schema_version":4,"delivery":"plugin","jobs":"all","except":[],"except":[]}"#,
        r#"{"schema_version":3,"schema_version":4,"delivery":"plugin","jobs":"all","except":[]}"#,
    ]);
}

#[test]
fn oversized_declaration_is_a_silent_noop() {
    assert_declarations_declined(&[&padded_declaration(65_537)]);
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
    fs::write(&target, ALL_JOBS).unwrap();
    fs::create_dir(fixture.root.join("harness")).unwrap();
    std::os::unix::fs::symlink(target, fixture.root.join(DECLARATION)).unwrap();
    fixture.assert_all_noop("symlinked declaration");
}

#[test]
#[cfg(unix)]
fn symlinked_harness_is_a_silent_noop() {
    let fixture = Fixture::new();
    declare(&fixture.elsewhere, ALL_JOBS);
    std::os::unix::fs::symlink(
        fixture.elsewhere.join("harness"),
        fixture.root.join("harness"),
    )
    .unwrap();
    fixture.assert_all_noop("symlinked harness");
}

#[test]
#[cfg(unix)]
fn plugin_refuses_each_linked_write_path_for_every_job() {
    for (path, kind) in [
        ("tasks", "directory"),
        ("tasks/handoffs", "directory"),
        (HANDOFF, "file"),
        (".mir", "directory"),
        (".mir/runtime", "directory"),
        (TELEMETRY, "file"),
    ] {
        for event in JOBS {
            let fixture = Fixture::new();
            declare(&fixture.root, ALL_JOBS);
            fs::create_dir_all(fixture.root.join(".mir/runtime")).unwrap();
            fs::write(fixture.root.join(TELEMETRY), b"preserve telemetry\n").unwrap();
            fixture.link_outside(path);
            fixture.assert_plugin_refused(event, path, kind);
        }
    }
}

#[test]
#[cfg(unix)]
fn plugin_pre_compact_leaves_linked_empty_handoff_directory_empty() {
    let fixture = Fixture::new();
    declare(&fixture.root, ALL_JOBS);
    let outside = fixture.link_empty_handoff_directory();
    let output = invoke(
        fixture
            .command(&fixture.root, None)
            .args(["plugin", "pre-compact"]),
        COMPACT_INPUT,
    );
    assert!(
        outside.read_dir().unwrap().next().is_none(),
        "outside directory contains: {:?}",
        snapshot(&outside).keys().collect::<Vec<_>>()
    );
    assert_refusal(&output, "pre-compact", "tasks/handoffs", "directory");
}

#[test]
fn plugin_refuses_wrong_write_path_types() {
    for (path, kind, declaration) in [
        ("tasks", "directory", ALL_JOBS),
        ("tasks", "directory", PRE_JOB_ONLY),
        (TELEMETRY, "file", ALL_JOBS),
        (HANDOFF, "file", ALL_JOBS),
    ] {
        let fixture = Fixture::with_project(prepare_empty_project);
        declare(&fixture.root, declaration);
        if kind == "directory" {
            fs::write(fixture.root.join(path), b"preserve file\n").unwrap();
        } else {
            fs::create_dir_all(fixture.root.join(path)).unwrap();
        }
        fixture.assert_plugin_refused("pre-compact", path, kind);
    }
}

#[test]
#[cfg(unix)]
fn plugin_reports_first_invalid_write_path() {
    let fixture = Fixture::new();
    declare(&fixture.root, ALL_JOBS);
    fs::create_dir(fixture.root.join(".mir")).unwrap();
    fixture.link_outside("tasks");
    fixture.link_outside(".mir");
    fixture.assert_plugin_refused("pre-compact", "tasks", "directory");
}

#[test]
fn opted_in_jobs_match_direct_handlers() {
    let setups: [fn(&Path); 4] = [
        prepare_empty_project,
        prepare_project,
        |root| {
            prepare_project(root);
            fs::create_dir_all(root.join(".mir/runtime")).unwrap();
            fs::write(root.join(TELEMETRY), b"").unwrap();
        },
        |root| {
            prepare_empty_project(root);
            fs::create_dir(root.join(".mir")).unwrap();
        },
    ];
    for prepare in setups {
        for event in JOBS {
            let _ = assert_parity(event, COMPACT_INPUT, false, false, prepare, ALL_JOBS);
        }
    }
}

#[test]
#[cfg(unix)]
fn plugin_accepts_links_outside_the_write_paths() {
    let fixture = Fixture::new();
    declare(&fixture.root, ALL_JOBS);
    let plan = fixture.link_outside("tasks/plan.md");
    for path in ["tasks/handoffs/other.md", "harness/extra"] {
        std::os::unix::fs::symlink(&plan, fixture.root.join(path)).unwrap();
    }
    for event in JOBS {
        let output = invoke(
            fixture.command(&fixture.root, None).args(["plugin", event]),
            COMPACT_INPUT,
        );
        assert_eq!(output.status.code(), Some(0), "{event}: {output:?}");
        assert_eq!(output.stderr, b"", "{event}: {output:?}");
    }
    let names = fs::read_to_string(fixture.root.join(TELEMETRY)).unwrap();
    let names: Vec<Value> = names
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap()["name"].clone())
        .collect();
    assert_eq!(names, JOBS.map(|event| json!(event)));
}

#[test]
#[cfg(unix)]
fn missing_declaration_stays_silent_with_linked_handoff_directory() {
    let fixture = Fixture::new();
    fixture.link_empty_handoff_directory();
    fixture.assert_all_noop("missing declaration with linked handoff directory");
}

#[test]
#[cfg(unix)]
fn direct_pre_compact_follows_linked_handoff_directory() {
    let fixture = Fixture::new();
    declare(&fixture.root, ALL_JOBS);
    let outside = fixture.link_empty_handoff_directory();
    let output = invoke(
        fixture
            .command(&fixture.root, Some(&fixture.root))
            .arg("pre-compact"),
        COMPACT_INPUT,
    );
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(output.stderr, b"");
    assert_eq!(
        output.stdout,
        format!(
            "[PreCompact] Canonical handoff updated: {}\n",
            shown(fixture.root.join(HANDOFF).display())
        )
        .as_bytes()
    );
    let handoff = fs::read_to_string(outside.join("session-handoff-LATEST.md")).unwrap();
    assert!(handoff.contains("- Prove checkpoint refresh"), "{handoff}");
}

#[test]
fn plugin_pre_compact_emits_hook_json_on_checkpoint_error_and_success() {
    let fixture = Fixture::new();
    let root = fixture.root.join("r\u{e9}sum\u{e9}");
    prepare_project(&root);
    declare(&root, PRE_JOB_ONLY);
    let handoff = root.join(HANDOFF);
    for (body, message, stderr) in [
        (
            "<!-- mir:runtime-snapshot:begin -->\n",
            "[PreCompact] ERROR: Failed to refresh canonical handoff.".to_owned(),
            "[PreCompact] runtime snapshot markers are unbalanced\n",
        ),
        (
            "# Handoff\n",
            format!(
                "[PreCompact] Canonical handoff updated: {}",
                shown(handoff.display())
            ),
            "",
        ),
    ] {
        fs::write(&handoff, body).unwrap();
        let output = invoke(
            fixture.command(&root, None).args(["plugin", "pre-compact"]),
            COMPACT_INPUT,
        );
        assert_eq!(output.status.code(), Some(0));
        assert_eq!(output.stderr, stderr.as_bytes());
        let object: Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|_| {
            panic!(
                "invalid hook JSON: {:?}",
                String::from_utf8_lossy(&output.stdout)
            )
        });
        assert!(
            object.as_object().unwrap().keys().all(|key| matches!(
                key.as_str(),
                "continue" | "stopReason" | "suppressOutput" | "systemMessage"
            )),
            "{object}"
        );
        assert_eq!(object["continue"], true);
        assert_eq!(object["systemMessage"], message);
        assert_eq!(output.stdout, pre_compact_hook_json(&message).as_bytes());
    }
}

#[test]
fn declaration_only_enables_listed_jobs() {
    let fixture = Fixture::new();
    let declaration = padded_declaration(65_536);
    declare(&fixture.root, &declaration);
    for job in ["post-compact", "compact-resume"] {
        fixture.assert_noop(job, &fixture.root, None, "unlisted job");
    }
    let (output, fixture) = assert_parity(
        "pre-compact",
        COMPACT_INPUT,
        false,
        false,
        prepare_project,
        &declaration,
    );
    assert!(output.status.success());
    assert_eq!(output.stderr, b"");
    assert_eq!(
        output.stdout,
        pre_compact_hook_json(&format!(
            "[PreCompact] Canonical handoff updated: {}",
            shown(fixture.root.join(HANDOFF).display())
        ))
        .as_bytes()
    );
    assert!(
        fs::read_to_string(fixture.root.join(HANDOFF))
            .unwrap()
            .contains("- Prove checkpoint refresh")
    );
    assert!(fixture.root.join(TELEMETRY).is_file());
}

// A tracked declaration is shared by hosts whose plugin versions differ: job names this
// binary does not know must not switch off the jobs it does know.
#[test]
fn unknown_job_names_do_not_disable_known_jobs() {
    let fixture = Fixture::new();
    let declaration = r#"{"schema_version":4,"delivery":"plugin","jobs":["future-job","pre-compact"],"except":["other-future-job"]}"#;
    declare(&fixture.root, declaration);
    for job in ["post-compact", "compact-resume"] {
        fixture.assert_noop(job, &fixture.root, None, "unlisted job");
    }
    let (output, fixture) = assert_parity(
        "pre-compact",
        COMPACT_INPUT,
        false,
        false,
        prepare_project,
        declaration,
    );
    assert!(output.status.success());
    assert_eq!(output.stderr, b"");
    assert_eq!(
        output.stdout,
        pre_compact_hook_json(&format!(
            "[PreCompact] Canonical handoff updated: {}",
            shown(fixture.root.join(HANDOFF).display())
        ))
        .as_bytes()
    );
    assert!(fixture.root.join(TELEMETRY).is_file());
}

#[test]
fn nested_working_directory_uses_nearest_git_root() {
    for event in JOBS {
        let _ = assert_parity(event, COMPACT_INPUT, true, false, prepare_project, ALL_JOBS);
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
    declare(&fixture.elsewhere, ALL_JOBS);
    for event in JOBS {
        fixture.assert_noop(event, &fixture.elsewhere, None, "no Git ancestor");
    }
}

#[test]
fn explicit_root_wins_over_working_directory() {
    for event in JOBS {
        let _ = assert_parity(event, COMPACT_INPUT, false, true, prepare_project, ALL_JOBS);
    }
    let fixture = Fixture::new();
    declare(&fixture.root, ALL_JOBS);
    for event in JOBS {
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
    let (compact, _) = assert_parity(
        "compact-resume",
        COMPACT_INPUT,
        false,
        false,
        prepare_project,
        ALL_JOBS,
    );
    assert!(
        String::from_utf8(compact.stdout)
            .unwrap()
            .contains("Prior snapshot.")
    );
    let (startup, _) = assert_parity(
        "compact-resume",
        br#"{"source":"startup"}"#,
        false,
        false,
        prepare_project,
        ALL_JOBS,
    );
    assert_silent_success(&startup, "startup input");
}

fn invoke_with_open_stdin(command: &mut Command, case: &str) -> Output {
    let mut child = command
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
            panic!("{case} compact-resume waited for stdin");
        }
        thread::sleep(Duration::from_millis(10));
    }
    let output = child.wait_with_output().unwrap();
    drop(input);
    output
}

#[test]
fn unselected_resume_does_not_wait_for_open_stdin() {
    let fixture = Fixture::new();
    for case in ["missing declaration", "unlisted job"] {
        if case == "unlisted job" {
            declare(&fixture.root, PRE_JOB_ONLY);
        }
        let before = snapshot(&fixture.sandbox);
        let output = invoke_with_open_stdin(
            fixture
                .command(&fixture.root, None)
                .args(["plugin", "compact-resume"]),
            case,
        );
        assert_silent_success(&output, case);
        assert_eq!(snapshot(&fixture.sandbox), before, "{case}");
    }
}

#[test]
fn refused_resume_does_not_wait_for_open_stdin() {
    let fixture = Fixture::with_project(prepare_empty_project);
    declare(&fixture.root, ALL_JOBS);
    fs::write(fixture.root.join("tasks"), b"preserve file\n").unwrap();
    let before = snapshot(&fixture.sandbox);
    let output = invoke_with_open_stdin(
        fixture
            .command(&fixture.root, None)
            .args(["plugin", "compact-resume"]),
        "refused",
    );
    assert_refusal(&output, "compact-resume", "tasks", "directory");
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
    assert_eq!(capabilities.stdout, b"mir-project-hooks-v1\nmir-project-hooks-compact-v1\nmir-project-hooks-tdd-v1\nmir-project-hooks-post-edit-v1\nmir-project-hooks-prompt-v1\nmir-project-hooks-stop-v1\nmir-project-hooks-session-start-v1\nmir-project-hooks-session-start-v2\nmir-project-hooks-post-edit-memory-sync-v1\nmir-project-hooks-pre-commit-v1\nmir-project-hooks-pre-tool-use-v1\nmir-project-hooks-tool-contract-v1\nmir-project-hooks-plugin-v1\nmir-project-hooks-plugin-v2\nmir-project-hooks-plugin-pre-tool-use-v1\n");
    assert_eq!(snapshot(&fixture.sandbox), before);
}

fn assert_job_selection(declaration: &str, selected: &[&str]) {
    let fixture = Fixture::new();
    let root = &fixture.root;
    declare(root, declaration);
    for job in JOBS {
        if selected.contains(&job) {
            let _ = assert_parity(
                job,
                COMPACT_INPUT,
                false,
                false,
                prepare_project,
                declaration,
            );
        } else {
            fixture.assert_noop(job, root, None, declaration);
        }
    }
}

#[test]
fn schema_four_excludes_jobs_from_all() {
    assert_job_selection(
        r#"{"schema_version":4,"delivery":"plugin","jobs":"all","except":["post-compact"]}"#,
        &["pre-compact", "compact-resume"],
    );
}

#[test]
fn schema_four_exclusion_overrides_listed_job() {
    assert_job_selection(
        r#"{"schema_version":4,"delivery":"plugin","jobs":["pre-compact","post-compact"],"except":["pre-compact"]}"#,
        &["post-compact"],
    );
}

#[test]
fn schema_four_empty_jobs_select_nothing() {
    assert_job_selection(
        r#"{"schema_version":4,"delivery":"plugin","jobs":[],"except":[]}"#,
        &[],
    );
}

#[test]
fn schema_four_event_name_does_not_select_job() {
    assert_job_selection(
        r#"{"schema_version":4,"delivery":"plugin","jobs":["PreCompact"],"except":[]}"#,
        &[],
    );
}

#[test]
fn schema_four_accepts_reordered_keys_and_whitespace() {
    assert_job_selection(
        r#"
{
    "except": [],
    "jobs": "all",
    "delivery": "plugin",
    "schema_version": 4
}
"#,
        &JOBS,
    );
}

fn assert_declarations_declined(declarations: &[&str]) {
    let fixture = Fixture::new();
    for declaration in declarations {
        declare(&fixture.root, declaration);
        let before = snapshot(&fixture.sandbox);
        for job in JOBS {
            let output = invoke_with_open_stdin(
                fixture.command(&fixture.root, None).args(["plugin", job]),
                declaration,
            );
            assert_silent_success(&output, declaration);
            assert!(!fixture.root.join(".mir").exists(), "{job}: {declaration}");
            assert_eq!(snapshot(&fixture.sandbox), before, "{job}: {declaration}");
        }
    }
}

#[test]
fn schema_four_declines_jobs_strings_other_than_all() {
    assert_declarations_declined(&[
        r#"{"schema_version":4,"delivery":"plugin","jobs":"ALL","except":[]}"#,
        r#"{"schema_version":4,"delivery":"plugin","jobs":"","except":[]}"#,
        r#"{"schema_version":4,"delivery":"plugin","jobs":"pre-compact","except":[]}"#,
    ]);
}

#[test]
fn schema_four_declines_other_jobs_types() {
    assert_declarations_declined(&[
        r#"{"schema_version":4,"delivery":"plugin","jobs":1,"except":[]}"#,
        r#"{"schema_version":4,"delivery":"plugin","jobs":true,"except":[]}"#,
        r#"{"schema_version":4,"delivery":"plugin","jobs":null,"except":[]}"#,
        r#"{"schema_version":4,"delivery":"plugin","jobs":{},"except":[]}"#,
    ]);
}

#[test]
fn schema_four_declines_invalid_except_lists() {
    assert_declarations_declined(&[
        r#"{"schema_version":4,"delivery":"plugin","jobs":"all","except":"pre-compact"}"#,
        r#"{"schema_version":4,"delivery":"plugin","jobs":"all","except":null}"#,
        r#"{"schema_version":4,"delivery":"plugin","jobs":"all","except":[1]}"#,
        r#"{"schema_version":4,"delivery":"plugin","jobs":"all","except":["pre-compact","pre-compact"]}"#,
    ]);
}

const NEW_JOBS: [&str; 4] = [
    "stop-audit",
    "stop-failure-audit",
    "prompt-submit",
    "session-end",
];
const POLICY: &str = "harness/project-policy.json";

#[test]
fn new_plugin_jobs_are_silent_without_a_serving_declaration() {
    let fixture = Fixture::with_project(prepare_empty_project);
    for declaration in [
        None,
        Some(r#"{"schema_version":4,"delivery":"plugin","jobs":["pre-compact"],"except":[]}"#),
        Some(
            r#"{"schema_version":4,"delivery":"plugin","jobs":"all","except":["stop-audit","stop-failure-audit","prompt-submit","session-end"]}"#,
        ),
    ] {
        if let Some(declaration) = declaration {
            declare(&fixture.root, declaration);
        }
        for job in NEW_JOBS {
            fixture.assert_noop(job, &fixture.root, None, job);
        }
    }
}

#[test]
fn new_plugin_jobs_take_policy_and_writes_from_the_git_root() {
    let fixture = Fixture::new();
    let nested = fixture.root.join("nested");
    fs::create_dir(&nested).unwrap();
    declare(&fixture.root, ALL_JOBS);
    fs::write(
        fixture.root.join(POLICY),
        json!({
            "schema_version": 1,
            "stop_audit": {"stop_directory": "audit/nested", "non_object": "record"},
            "prompt_submit": {"command": "uv run mir"},
            "session_end": {"handoff": "preserve"}
        })
        .to_string(),
    )
    .unwrap();

    let stop = invoke(
        fixture
            .command(&nested, None)
            .args(["plugin", "stop-audit"]),
        b"{}",
    );
    assert_silent_success(&stop, "stop-audit");
    let dir = fixture.root.join("audit/nested");
    assert_eq!(fs::read_dir(dir).unwrap().count(), 1);

    let failure = invoke(
        fixture
            .command(&nested, None)
            .args(["plugin", "stop-failure-audit"]),
        b"[]",
    );
    assert_silent_success(&failure, "stop-failure-audit");
    let mut records = fs::read_dir(fixture.root.join("tasks/sessions")).unwrap();
    let record: Value =
        serde_json::from_slice(&fs::read(records.next().unwrap().unwrap().path()).unwrap())
            .unwrap();
    assert_eq!(record["hook"], "StopFailure");
    assert_eq!(record["parse_error"], "not a JSON object");
    assert!(records.next().is_none());

    let before = snapshot(&fixture.sandbox);
    let prompt = invoke(
        fixture
            .command(&nested, None)
            .args(["plugin", "prompt-submit"]),
        PROMPT_INPUT,
    );
    assert_eq!(prompt.status.code(), Some(0), "{prompt:?}");
    assert!(prompt.stderr.is_empty(), "{prompt:?}");
    assert_eq!(
        prompt_advisory(&prompt.stdout),
        format!(
            "[context-pull] Candidate retrieval: uv run mir context pull \"{PROMPT_REFERENCE}\""
        )
    );
    assert_eq!(snapshot(&fixture.sandbox), before);

    let handoff = fixture.root.join(HANDOFF);
    let before = fs::read(&handoff).unwrap();
    let end = invoke(
        fixture
            .command(&nested, None)
            .args(["plugin", "session-end"]),
        br#"{"hook_event_name":"SessionEnd"}"#,
    );
    assert_eq!(end.status.code(), Some(0), "{end:?}");
    assert!(end.stderr.is_empty(), "{end:?}");
    assert_eq!(
        String::from_utf8(end.stdout).unwrap(),
        format!(
            "[PreCompact] Canonical handoff preserved: {path}\n[SessionEnd] Closeout state: {path}\n",
            path = shown(handoff.display()),
        )
    );
    assert_eq!(fs::read(handoff).unwrap(), before);
    assert!(fixture.root.join(TELEMETRY).is_file());
    assert_eq!(fs::read_dir(nested).unwrap().count(), 0);
}

#[cfg(unix)]
#[test]
fn plugin_stop_jobs_refuse_linked_record_directories_without_a_policy() {
    for (job, prefix) in [
        (
            "stop-audit",
            "mir-stop: warning: could not create audit directory: ",
        ),
        (
            "stop-failure-audit",
            "[mir stop-failure-audit] cannot create dir: ",
        ),
    ] {
        for component in ["tasks", "tasks/sessions"] {
            let fixture = Fixture::with_project(prepare_empty_project);
            declare(&fixture.root, ALL_JOBS);
            fs::create_dir_all(fixture.root.join(component).parent().unwrap()).unwrap();
            std::os::unix::fs::symlink(&fixture.elsewhere, fixture.root.join(component)).unwrap();
            let before = snapshot(&fixture.sandbox);
            let output = invoke(
                fixture.command(&fixture.root, None).args(["plugin", job]),
                b"{}",
            );
            assert_eq!(output.status.code(), Some(0), "{output:?}");
            assert!(output.stdout.is_empty(), "{output:?}");
            let warning = String::from_utf8(output.stderr).unwrap();
            assert!(warning.starts_with(prefix), "{warning}");
            assert_eq!(warning.lines().count(), 1, "{warning}");
            assert_eq!(snapshot(&fixture.sandbox), before, "{job}: {component}");
        }
    }
}

#[cfg(unix)]
#[test]
fn plugin_stop_jobs_never_start_the_review_adapter() {
    use std::os::unix::fs::PermissionsExt;

    for policy in [
        None,
        Some(r#"{"schema_version":1,"stop_audit":{"review":"environment"}}"#),
        Some(r#"{"schema_version":1,"stop_audit":{"review":"off"}}"#),
    ] {
        for job in ["stop-audit", "stop-failure-audit"] {
            let fixture = Fixture::with_project(prepare_empty_project);
            let root = &fixture.root;
            declare(root, ALL_JOBS);
            if let Some(policy) = policy {
                fs::write(root.join(POLICY), policy).unwrap();
            }
            let adapter = fixture.elsewhere.join("adapter");
            executable::write(
                &adapter,
                "#!/bin/sh\n: > review-started\nprintf '%s\\n' started\n",
            )
            .unwrap();
            fs::set_permissions(&adapter, fs::Permissions::from_mode(0o700)).unwrap();
            let output = invoke(
                fixture
                    .command(root, None)
                    .args(["plugin", job])
                    .env("MIR_REVIEW_GATE", "1")
                    .env("MIR_STOP_REVIEW_ADAPTER", adapter),
                b"{}",
            );
            assert!(!root.join("review-started").exists(), "{job}: {policy:?}");
            assert_silent_success(&output, job);
            assert_eq!(
                fs::read_dir(root.join("tasks/sessions")).unwrap().count(),
                1
            );
        }
    }
}

const PROMPT_INPUT: &[u8] =
    br#"{"prompt":"Review the caf\u00e9 migration ledger before the release window closes in tasks/plan.md"}"#;
const PROMPT_TERMS: &str = "review caf\u{e9} migration ledger before release";
/// The plugin asks for what `PROMPT_INPUT` names, not for its words.
const PROMPT_REFERENCE: &str = "tasks/plan.md";

fn prompt_object(stdout: &[u8]) -> Value {
    let stdout = std::str::from_utf8(stdout).unwrap();
    assert!(stdout.ends_with('\n'), "{stdout:?}");
    assert_eq!(stdout.lines().count(), 1, "{stdout:?}");
    let value: Value = serde_json::from_str(stdout).unwrap();
    for key in value.as_object().unwrap().keys() {
        assert!(
            [
                "continue",
                "decision",
                "hookSpecificOutput",
                "reason",
                "stopReason",
                "suppressOutput",
                "systemMessage",
            ]
            .contains(&key.as_str()),
            "unexpected key: {key}"
        );
    }
    value
}

fn prompt_advisory(stdout: &[u8]) -> String {
    let output = &prompt_object(stdout)["hookSpecificOutput"];
    assert_eq!(output.as_object().unwrap().len(), 2);
    assert_eq!(output["hookEventName"], "UserPromptSubmit");
    output["additionalContext"].as_str().unwrap().to_owned()
}

const PLAIN_PROMPT: &str = "Review the café migration ledger before the release window closes";

fn prompt_fixture() -> Fixture {
    let fixture = Fixture::with_project(prepare_empty_project);
    declare(&fixture.root, ALL_JOBS);
    fs::create_dir(fixture.root.join("scripts")).unwrap();
    fs::write(fixture.root.join("scripts/mir.sh"), "").unwrap();
    fixture
}

fn plugin_prompt(fixture: &Fixture, prompt: &str) -> Output {
    invoke(
        fixture
            .command(&fixture.root, None)
            .args(["plugin", "prompt-submit"]),
        json!({"prompt": prompt}).to_string().as_bytes(),
    )
}

#[test]
fn plugin_prompt_requires_a_reference() {
    let fixture = prompt_fixture();
    for reference in [
        "AdR-91",
        "d-085",
        "`src/prompt_submit.RS`",
        "README.md",
        "tasks/plan.md",
        "`config.toml`",
    ] {
        let output = plugin_prompt(&fixture, &format!("{PLAIN_PROMPT} {reference}"));
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        assert!(output.stderr.is_empty(), "{output:?}");
        let query = reference.trim_matches('`');
        assert_eq!(
            prompt_advisory(&output.stdout),
            format!("[context-pull] Candidate retrieval: scripts/mir.sh context pull \"{query}\"")
        );
        assert_silent_success(&plugin_prompt(&fixture, PLAIN_PROMPT), reference);
    }
}

#[test]
fn plugin_prompt_asks_for_the_named_references_only() {
    let fixture = prompt_fixture();
    for (named, query) in [
        ("ADR-86 D-061 tasks/plan.md", "ADR-86 D-061 tasks/plan.md"),
        ("README.md, then ADR-86 and README.md", "README.md ADR-86"),
        (
            "(see docs/decisions/adr-86-x.md)",
            "docs/decisions/adr-86-x.md",
        ),
        ("--config.toml", "config.toml"),
        (
            "a.md b.md c.md d.md e.md f.md g.md",
            "a.md b.md c.md d.md e.md f.md",
        ),
        (
            "\u{c124}\u{ba85}.md \u{d30c}\u{c77c}",
            "\u{c124}\u{ba85}.md",
        ),
    ] {
        let output = plugin_prompt(&fixture, &format!("{PLAIN_PROMPT} {named}"));
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        assert_eq!(
            prompt_advisory(&output.stdout),
            format!("[context-pull] Candidate retrieval: scripts/mir.sh context pull \"{query}\""),
            "{named}"
        );
    }
}

#[test]
fn plugin_prompt_rejects_reference_lookalikes() {
    let fixture = prompt_fixture();
    for token in [
        "0.14.5",
        "e.g.",
        "d-day",
        "adr",
        "D-08",
        "xADR-91",
        "/D-085",
        ".adr-1",
        "-D-123",
        "_ADR-9",
        "ADR-91a",
        "D-085_",
        "file.md2",
        "file.rs\u{d55c}",
        "file.xml",
    ] {
        assert_silent_success(
            &plugin_prompt(&fixture, &format!("{PLAIN_PROMPT} {token}")),
            token,
        );
    }
    // Positive control: the same fixture and prompt advise once a reference is named.
    let named = plugin_prompt(&fixture, &format!("{PLAIN_PROMPT} ADR-91"));
    assert!(
        prompt_advisory(&named.stdout).starts_with("[context-pull] Candidate retrieval:"),
        "{named:?}"
    );
}

#[test]
fn plugin_prompt_reads_the_words_of_a_channel_message() {
    let fixture = prompt_fixture();
    let channel = |tag: &str, words: &str| {
        format!("<channel source=\"chat:7.md\" user=\"D-123\"{tag}>\n{words}\n</channel>")
    };
    for (prompt, query) in [
        (channel("", &format!("{PLAIN_PROMPT} ADR-91")), "ADR-91"),
        // The attributes are no words of the person, also those with a closing sign in them.
        (
            channel(
                " note=\"a > b ADR-5\"",
                &format!("{PLAIN_PROMPT} tasks/plan.md"),
            ),
            "tasks/plan.md",
        ),
    ] {
        let output = plugin_prompt(&fixture, &prompt);
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        assert_eq!(
            prompt_advisory(&output.stdout),
            format!("[context-pull] Candidate retrieval: scripts/mir.sh context pull \"{query}\""),
            "{prompt}"
        );
    }
    for prompt in [
        channel("", PLAIN_PROMPT),
        // As short as a typed prompt that is left alone, and a command of a client.
        channel("", "see ADR-91"),
        // Two messages: the attributes between them are no words.
        channel("", PLAIN_PROMPT) + &channel(" file=\"ADR-91\"", PLAIN_PROMPT),
        channel("", &format!("/review {PLAIN_PROMPT} ADR-91")),
        // Other elements of a client, and a channel that does not end.
        format!("<task-notification>{PLAIN_PROMPT} ADR-91</task-notification>"),
        format!("<channels>{PLAIN_PROMPT} ADR-91</channels>"),
        format!("<channel source=\"chat\" {PLAIN_PROMPT} ADR-91"),
    ] {
        assert_silent_success(&plugin_prompt(&fixture, &prompt), &prompt);
    }
}

#[test]
fn kit_prompt_still_advises_without_a_reference() {
    let fixture = Fixture::with_project(prepare_empty_project);
    let output = invoke(
        fixture
            .command(&fixture.root, Some(&fixture.root))
            .arg("prompt-submit"),
        json!({"prompt": PLAIN_PROMPT}).to_string().as_bytes(),
    );
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    assert_eq!(
        output.stdout,
        format!(
            "[context-pull] Candidate retrieval: scripts/mir.sh context pull \"{PROMPT_TERMS}\"\n"
        )
        .as_bytes()
    );
}

#[test]
fn plugin_prompt_is_silent_without_the_default_script_at_the_git_root() {
    let fixture = Fixture::with_project(prepare_empty_project);
    let nested = fixture.root.join("nested");
    declare(&fixture.root, ALL_JOBS);
    fs::create_dir_all(nested.join("scripts")).unwrap();
    fs::write(nested.join("scripts/mir.sh"), "").unwrap();
    let before = snapshot(&fixture.sandbox);
    for input in [PROMPT_INPUT, &b"!"[..], &b""[..], br#"{"prompt":"short"}"#] {
        let output = invoke(
            fixture
                .command(&nested, None)
                .args(["plugin", "prompt-submit"]),
            input,
        );
        assert_silent_success(&output, "default script missing at the Git root");
    }
    assert_eq!(snapshot(&fixture.sandbox), before);
}

#[cfg(unix)]
#[test]
fn plugin_prompt_accepts_a_dangling_default_script_link() {
    let fixture = Fixture::with_project(prepare_empty_project);
    let root = &fixture.root;
    declare(root, ALL_JOBS);
    fs::create_dir(root.join("scripts")).unwrap();
    std::os::unix::fs::symlink("absent", root.join("scripts/mir.sh")).unwrap();
    let output = invoke(
        fixture
            .command(root, None)
            .args(["plugin", "prompt-submit"]),
        PROMPT_INPUT,
    );
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    assert_eq!(
        prompt_advisory(&output.stdout),
        format!(
            "[context-pull] Candidate retrieval: scripts/mir.sh context pull \"{PROMPT_REFERENCE}\""
        )
    );
}

#[test]
fn plugin_prompt_stdout_uses_only_the_user_prompt_submit_schema() {
    let fixture = Fixture::with_project(prepare_empty_project);
    let root = &fixture.root;
    declare(root, ALL_JOBS);
    fs::create_dir(root.join("scripts")).unwrap();
    fs::write(root.join("scripts/mir.sh"), "").unwrap();
    let before = snapshot(&fixture.sandbox);
    let run = |input| {
        invoke(
            fixture
                .command(root, None)
                .args(["plugin", "prompt-submit"]),
            input,
        )
    };
    let advisory = run(PROMPT_INPUT);
    assert_eq!(advisory.status.code(), Some(0), "{advisory:?}");
    assert!(advisory.stderr.is_empty(), "{advisory:?}");
    let context = prompt_advisory(&advisory.stdout);
    assert_eq!(
        context,
        format!(
            "[context-pull] Candidate retrieval: scripts/mir.sh context pull \"{PROMPT_REFERENCE}\""
        )
    );
    assert_eq!(
        String::from_utf8(advisory.stdout).unwrap(),
        format!(
            "{{\"hookSpecificOutput\": {{\"hookEventName\": \"UserPromptSubmit\", \"additionalContext\": {}}}}}\n",
            Value::String(context),
        )
    );
    assert_silent_success(&run(br#"{"prompt":"short"}"#), "short prompt");
    let invalid = run(b"!");
    let direct = invoke(fixture.command(root, Some(root)).arg("prompt-submit"), b"!");
    assert_eq!(invalid.status.code(), direct.status.code());
    assert!(invalid.stdout.is_empty());
    assert!(!invalid.stderr.is_empty());
    assert_eq!(invalid.stderr, direct.stderr);
    assert_eq!(snapshot(&fixture.sandbox), before);
}

#[test]
fn plugin_prompt_reports_invalid_policy_without_the_default_script() {
    let fixture = Fixture::with_project(prepare_empty_project);
    let root = &fixture.root;
    declare(root, ALL_JOBS);
    fs::write(
        root.join(POLICY),
        r#"{"schema_version":1,"prompt_submit":{"command":"wrong"}}"#,
    )
    .unwrap();
    let invalid = invoke(
        fixture
            .command(root, None)
            .args(["plugin", "prompt-submit"]),
        PROMPT_INPUT,
    );
    let direct = invoke(
        fixture.command(root, Some(root)).arg("prompt-submit"),
        PROMPT_INPUT,
    );
    assert_eq!(invalid.status.code(), Some(0), "{invalid:?}");
    assert_eq!(invalid.stderr, direct.stderr);
    assert_eq!(invalid.stdout, direct.stdout);
    assert_eq!(prompt_object(&invalid.stdout)["continue"], true);
}

#[test]
fn plugin_stop_and_session_end_keep_the_direct_invalid_policy_output() {
    let fixture = Fixture::with_project(prepare_empty_project);
    let root = &fixture.root;
    declare(root, ALL_JOBS);
    fs::write(root.join(POLICY), r#"{"schema_version":2}"#).unwrap();
    let before = snapshot(&fixture.sandbox);
    for job in ["stop-audit", "stop-failure-audit", "session-end"] {
        let direct = invoke(fixture.command(root, Some(root)).arg(job), b"{}");
        let plugin = invoke(fixture.command(root, None).args(["plugin", job]), b"{}");
        assert_eq!(plugin.status.code(), Some(0), "{plugin:?}");
        assert!(!plugin.stdout.is_empty(), "{plugin:?}");
        assert_eq!(plugin.stdout, direct.stdout, "{job}");
        assert_eq!(plugin.stderr, direct.stderr, "{job}");
    }
    assert_eq!(snapshot(&fixture.sandbox), before);
}

#[cfg(unix)]
#[test]
fn plugin_session_end_checks_write_paths() {
    let fixture = Fixture::new();
    declare(&fixture.root, ALL_JOBS);
    fixture.link_outside("tasks/handoffs");
    fixture.assert_plugin_refused("session-end", "tasks/handoffs", "directory");
}

const EDIT_CHECK: &str = "post-edit-check";
const EDIT_SYNC: &str = "post-edit-memory-sync";
const CHECK_INPUT: &[u8] =
    br#"{"hook_event_name":"PostToolUse","tool_name":"Edit","tool_input":{"file_path":"caf\u00e9.py"}}"#;
const SYNC_INPUT: &[u8] =
    br#"{"hook_event_name":"PostToolUse","tool_name":"Edit","tool_input":{"file_path":"docs/entry.md"}}"#;

fn check_fixture(root: &Path, content: &str, policy: &str) {
    fs::create_dir_all(root.join("harness")).unwrap();
    fs::write(root.join("caf\u{e9}.py"), content).unwrap();
    fs::write(root.join(POLICY), policy).unwrap();
}

#[test]
fn plugin_post_edit_check_uses_the_selected_root_and_post_tool_use_schema() {
    let fixture = Fixture::with_project(prepare_empty_project);
    prepare_empty_project(&fixture.elsewhere);
    for root in [&fixture.root, &fixture.elsewhere] {
        declare(root, ALL_JOBS);
    }
    let policy = r#"{"schema_version":1,"stop_audit":{"unknown":true}}"#;
    check_fixture(&fixture.root, "print('one')\nprint('two')\n", policy);
    check_fixture(
        &fixture.elsewhere,
        "# sample\nprint('three')\naws_secret_access_key = 'placeholder'\n",
        policy,
    );
    let cwd = fixture.root.join("nested");
    fs::create_dir(&cwd).unwrap();
    let before = snapshot(&fixture.sandbox);
    for (explicit, selected, lines) in [
        (None, &fixture.root, "1,2"),
        (Some(fixture.elsewhere.as_path()), &fixture.elsewhere, "2"),
    ] {
        let run = |input| {
            invoke(
                fixture.command(&cwd, explicit).args(["plugin", EDIT_CHECK]),
                input,
            )
        };
        let direct = invoke(
            fixture.command(&cwd, Some(selected)).arg(EDIT_CHECK),
            CHECK_INPUT,
        );
        let plugin = run(CHECK_INPUT);
        assert_eq!(plugin.status.code(), direct.status.code());
        assert_eq!(plugin.stderr, direct.stderr);
        let stdout = std::str::from_utf8(&plugin.stdout).unwrap();
        let advisory = std::str::from_utf8(&direct.stdout).unwrap();
        assert!(advisory.starts_with(&format!(
            "[WARNING] print() detected in caf\u{e9}.py at line(s) {lines}\n"
        )));
        if explicit.is_some() {
            assert_eq!(advisory.lines().count(), 2);
        }
        assert!(stdout.ends_with('\n'));
        assert_eq!(stdout.lines().count(), 1);
        let object: Value = serde_json::from_str(stdout).unwrap();
        for key in object.as_object().unwrap().keys() {
            assert!(
                [
                    "continue",
                    "decision",
                    "hookSpecificOutput",
                    "reason",
                    "stopReason",
                    "suppressOutput",
                    "systemMessage",
                ]
                .contains(&key.as_str()),
                "unexpected key: {key}",
            );
        }
        let message = advisory.strip_suffix('\n').unwrap();
        let context = json!({"hookEventName":"PostToolUse","additionalContext":message});
        assert_eq!(
            object,
            json!({"continue":true,"systemMessage":message,"hookSpecificOutput":context})
        );
        for input in [b"!".as_slice(), b"[]", b"", SYNC_INPUT] {
            assert_silent_success(&run(input), "check without a finding");
        }
    }
    assert_eq!(snapshot(&fixture.sandbox), before);
}

#[test]
fn plugin_post_edit_check_is_gated_before_input() {
    let fixture = Fixture::with_project(prepare_empty_project);
    for declaration in [
        None,
        Some(PRE_JOB_ONLY),
        Some(
            r#"{"schema_version":4,"delivery":"plugin","jobs":"all","except":["post-edit-check"]}"#,
        ),
    ] {
        if let Some(declaration) = declaration {
            declare(&fixture.root, declaration);
        }
        check_fixture(&fixture.root, "print('one')\n", "malformed policy");
        let before = snapshot(&fixture.sandbox);
        let mut command = fixture.command(&fixture.root, None);
        command.args(["plugin", EDIT_CHECK]);
        let output = invoke(&mut command, CHECK_INPUT);
        assert_silent_success(&output, "check without a serving declaration");
        let output = invoke_with_open_stdin(&mut command, EDIT_CHECK);
        assert_silent_success(&output, "check gate with open stdin");
        assert_eq!(snapshot(&fixture.sandbox), before);
    }
}

#[cfg(unix)]
fn ready_sync(root: &Path, external: &Path) {
    use std::os::unix::fs::PermissionsExt;

    fs::create_dir_all(root.join(".mir")).unwrap();
    fs::write(root.join("harness_a.toml"), "").unwrap();
    fs::write(root.join(".mir/memory.db"), "synthetic readiness marker").unwrap();
    let cli = external.join("mir-stub");
    executable::write(
        &cli,
        "#!/bin/sh\nprintf '%s\\n' \"$PWD\" \"$@\" >> sync-calls.txt\nprintf 'child stdout\\n'\nprintf 'child stderr\\n' >&2\n",
    )
    .unwrap();
    fs::set_permissions(&cli, fs::Permissions::from_mode(0o755)).unwrap();
    let output = Command::new("shasum")
        .args(["-a", "256"])
        .arg(&cli)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let hash = std::str::from_utf8(&output.stdout)
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap();
    fs::write(
        root.join(".mir/bootstrap-receipt.json"),
        json!({"cli":{"executable":cli,"sha256":hash}}).to_string(),
    )
    .unwrap();
}

#[cfg(unix)]
#[test]
fn plugin_post_edit_sync_calls_the_stub_once_at_the_selected_root() {
    let fixture = Fixture::with_project(prepare_empty_project);
    let other = fixture.sandbox.join("other");
    prepare_empty_project(&other);
    for root in [&fixture.root, &other] {
        declare(root, ALL_JOBS);
        fs::write(
            root.join(POLICY),
            r#"{"schema_version":1,"post_edit_check":{"unknown":true}}"#,
        )
        .unwrap();
        ready_sync(root, &fixture.elsewhere);
    }
    let cwd = fixture.root.join("nested");
    fs::create_dir(&cwd).unwrap();
    for (explicit, selected) in [(None, &fixture.root), (Some(other.as_path()), &other)] {
        let before = snapshot(&fixture.sandbox);
        let output = invoke(
            fixture.command(&cwd, explicit).args(["plugin", EDIT_SYNC]),
            SYNC_INPUT,
        );
        assert_silent_success(&output, "ready plugin sync");
        let marker = selected.join("sync-calls.txt");
        assert_eq!(
            fs::read_to_string(&marker).unwrap(),
            format!(
                "{}\ncontext\nsync\n--db\n{}\n",
                selected.display(),
                selected.join(".mir/memory.db").display(),
            )
        );
        fs::remove_file(marker).unwrap();
        assert_eq!(snapshot(&fixture.sandbox), before);
    }
}

#[cfg(unix)]
#[test]
fn plugin_post_edit_sync_is_gated_before_input_and_child_execution() {
    let fixture = Fixture::with_project(prepare_empty_project);
    ready_sync(&fixture.root, &fixture.elsewhere);
    for declaration in [
        None,
        Some(PRE_JOB_ONLY),
        Some(
            r#"{"schema_version":4,"delivery":"plugin","jobs":"all","except":["post-edit-memory-sync"]}"#,
        ),
    ] {
        if let Some(declaration) = declaration {
            declare(&fixture.root, declaration);
        }
        let before = snapshot(&fixture.sandbox);
        let mut command = fixture.command(&fixture.root, None);
        command.args(["plugin", EDIT_SYNC]);
        let output = invoke(&mut command, SYNC_INPUT);
        assert_silent_success(&output, "sync without a serving declaration");
        assert_eq!(snapshot(&fixture.sandbox), before);
        let output = invoke_with_open_stdin(&mut command, EDIT_SYNC);
        assert_silent_success(&output, "sync gate with open stdin");
        assert_eq!(snapshot(&fixture.sandbox), before);
    }
}

#[test]
fn plugin_post_edit_jobs_are_silent_without_a_project_root() {
    let fixture = Fixture::with_project(prepare_empty_project);
    if fixture
        .elsewhere
        .ancestors()
        .any(|path| path.join(".git").exists())
    {
        return;
    }
    let before = snapshot(&fixture.sandbox);
    for job in [EDIT_CHECK, EDIT_SYNC] {
        let output = invoke_with_open_stdin(
            fixture
                .command(&fixture.elsewhere, None)
                .args(["plugin", job]),
            job,
        );
        assert_silent_success(&output, job);
    }
    assert_eq!(snapshot(&fixture.sandbox), before);
}

#[test]
fn declared_plugin_post_edit_sync_is_silent_without_a_harness_configuration() {
    let fixture = Fixture::with_project(prepare_empty_project);
    declare(&fixture.root, ALL_JOBS);
    let run = |plugin: bool| {
        let mut command = fixture.command(&fixture.root, Some(&fixture.root));
        if plugin {
            command.arg("plugin");
        }
        invoke(command.arg(EDIT_SYNC), SYNC_INPUT)
    };
    let not_ready: &[u8] =
        b"[mir-memory] durable edit was not indexed: bootstrap memory is not ready\n";

    // No harness configuration: the project has no memory, so only the direct form reports.
    let before = snapshot(&fixture.sandbox);
    assert_silent_success(&run(true), "plugin sync without harness_a.toml");
    let direct = run(false);
    assert_eq!(direct.status.code(), Some(1), "{direct:?}");
    assert_eq!(direct.stderr, not_ready);
    assert_eq!(snapshot(&fixture.sandbox), before);

    // A configured project whose memory is not ready is told so by both forms.
    fs::write(fixture.root.join("harness_a.toml"), "").unwrap();
    let before = snapshot(&fixture.sandbox);
    for output in [run(true), run(false)] {
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert!(output.stdout.is_empty(), "{output:?}");
        assert_eq!(output.stderr, not_ready);
    }
    assert_eq!(snapshot(&fixture.sandbox), before);
}
