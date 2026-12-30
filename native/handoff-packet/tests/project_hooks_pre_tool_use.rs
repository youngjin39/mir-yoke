//! Compare both direct entries to the shipped shell's frozen POSIX outcomes.
#![cfg(unix)]
#![deny(unsafe_code)]

#[path = "../src/digest.rs"]
mod digest;
#[path = "support/executable.rs"]
mod executable;
#[path = "support/guard_answer.rs"]
mod guard_answer;
#[path = "support/login_shell.rs"]
mod login_shell;
#[path = "support/shared_program.rs"]
mod shared_program;
#[path = "support/umask.rs"]
mod umask;

use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

const CASES: &str = include_str!("fixtures/pre-tool-use-live/cases.json");
const INVENTORY: &str = include_str!("fixtures/pre-tool-use-live/README.md");
const HOOK: &str = ".claude/hooks/pre-tool-use.sh";
const DENY_LIST: &str = ".ai-harness/deny-list.yaml";
const NATIVE: &str = env!("CARGO_BIN_EXE_project-hooks");
const INVOCATION: &str = ".mir/runtime/hook-invocations.jsonl";
const BYPASS: &str = "tasks/audit/suggest_bypass.jsonl";

const FAMILIES: &[&str] = &[
    "bootstrap",
    "invocation log",
    "payload extraction",
    "delegated cursor",
    "Bash input and matcher failure",
    "destructive removal",
    "protected force push",
    "hook and signing flags",
    "shared history rewrite",
    "piped remote install",
    "sudo",
    "Bash token screening",
    "pre-commit worker",
    "file path screening",
    "patch screening",
    "deny list",
    "bluebrick advisory",
    "enabled phases",
    "tool contract",
];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Fixture {
    cases: Vec<Case>,
    sources: BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Case {
    id: String,
    family: String,
    stdin: Input,
    root: String,
    cwd: String,
    env: BTreeMap<String, String>,
    setup: BTreeMap<String, Entry>,
    omit: Vec<String>,
    shell: Expected,
    native: Option<NativeDifference>,
    native_differs: Option<String>,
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
enum Entry {
    File { text: String, mode: u32 },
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

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct Expected {
    exit: i32,
    stdout: String,
    stderr: String,
    delta: BTreeMap<String, Value>,
    deleted: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NativeDifference {
    exit: Option<i32>,
    stderr: Option<String>,
    stdout: Option<String>,
    delta: Option<BTreeMap<String, Value>>,
}

impl Case {
    fn expected(&self, shell: bool) -> Expected {
        let mut expected = self.shell.clone();
        if !shell && let Some(native) = &self.native {
            if let Some(exit) = native.exit {
                expected.exit = exit;
            }
            if let Some(stderr) = &native.stderr {
                expected.stderr.clone_from(stderr);
            }
            if let Some(stdout) = &native.stdout {
                expected.stdout.clone_from(stdout);
            }
            if let Some(delta) = &native.delta {
                expected.delta.clone_from(delta);
            }
        }
        expected
    }
}

fn fixture() -> Fixture {
    serde_json::from_str(CASES).unwrap()
}

fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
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

fn mode(path: &Path, value: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(value)).unwrap();
}

fn expand(text: &str, scratch: &Path) -> String {
    text.replace("@TMP@", scratch.to_str().unwrap())
}

fn normalize(text: &str, scratch: &Path) -> String {
    text.replace(scratch.to_str().unwrap(), "@TMP@")
}

fn copy_hook(scratch: &Path, name: &str, omit: &[String]) {
    if !omit.iter().any(|path| path == name) {
        executable::copy(repository().join(name), scratch.join("project").join(name)).unwrap();
    }
}

fn prepare(case: &Case, scratch: &Path, shell: bool) -> Command {
    let project = scratch.join("project");
    for path in ["project/.claude/hooks/_lib", "home", "tmp", "tools"] {
        fs::create_dir_all(scratch.join(path)).unwrap();
    }
    // Both lanes get the same bounded PATH. Only fixture-provided Git is available.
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
        if let Some(real) = tool(name) {
            symlink(real, scratch.join("tools").join(format!("system-{name}"))).unwrap();
        }
    }

    if shell {
        copy_hook(scratch, HOOK, &case.omit);
        copy_hook(
            scratch,
            ".claude/hooks/pre-commit-verification.sh",
            &case.omit,
        );
        for source in fs::read_dir(repository().join(".claude/hooks/_lib")).unwrap() {
            let name = source.unwrap().file_name();
            let path = format!(".claude/hooks/_lib/{}", name.to_str().unwrap());
            copy_hook(scratch, &path, &case.omit);
        }
        let python = project.join(".venv/bin/python");
        fs::create_dir_all(python.parent().unwrap()).unwrap();
        symlink(
            tool("python3").expect("shell lane requires Python 3"),
            python,
        )
        .unwrap();
    }

    for (name, entry) in &case.setup {
        let path = scratch.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        match entry {
            Entry::Link { link } => {
                symlink(expand(link, scratch), &path).unwrap();
            }
            Entry::Directory {
                directory,
                mode: value,
            } => {
                assert!(*directory);
                fs::create_dir_all(&path).unwrap();
                mode(&path, *value);
            }
            Entry::File { text, mode: value } => {
                if path.is_symlink() || path.is_file() {
                    fs::remove_file(&path).unwrap();
                }
                executable::write(&path, expand(text, scratch)).unwrap();
                mode(&path, *value);
            }
            Entry::Copy { copy, mode: value } => {
                match copy {
                    Source::ShippedDenyList => {
                        executable::copy(repository().join(DENY_LIST), &path).unwrap();
                    }
                    Source::ProjectHooks => shared_program::link(NATIVE, &path),
                }
                mode(&path, *value);
            }
        }
    }

    let cwd = expand(&case.cwd, scratch);
    let mut command = if shell {
        let mut bash = Command::new(tool("bash").unwrap());
        let script = if Path::new(&cwd) == project {
            PathBuf::from(HOOK)
        } else {
            project.join(HOOK)
        };
        bash.arg(script);
        bash
    } else {
        let mut native = Command::new(NATIVE);
        native.arg("pre-tool-use");
        native
    };
    command
        .env_clear()
        .env("PATH", scratch.join("tools"))
        .env("HOME", scratch.join("home"))
        .env("MIR_CAPABILITY_HOME", scratch.join("capabilities"))
        .env("TMPDIR", scratch.join("tmp"))
        .env("CLAUDE_PROJECT_DIR", expand(&case.root, scratch))
        .env("PWD", &cwd)
        .env("LC_ALL", "C")
        .env("TZ", "UTC")
        .current_dir(&cwd);
    for (key, value) in &case.env {
        command.env(key, expand(value, scratch));
    }
    command
}

fn snapshot(project: &Path) -> BTreeMap<String, Value> {
    fn visit(root: &Path, dir: &Path, out: &mut BTreeMap<String, Value>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let meta = fs::symlink_metadata(&path).unwrap();
            let permissions = meta.permissions().mode() & 0o7777;
            let value = if meta.is_symlink() {
                json!({"link": fs::read_link(&path).unwrap()})
            } else if meta.is_dir() {
                visit(root, &path, out);
                json!({"directory": true, "mode": permissions})
            } else {
                let bytes = fs::read(&path).unwrap();
                match std::str::from_utf8(&bytes) {
                    Ok(text) => json!({"mode": permissions, "text": text}),
                    Err(_) => json!({"mode": permissions, "sha256": digest::sha256(&bytes)}),
                }
            };
            out.insert(
                path.strip_prefix(root)
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .to_owned(),
                value,
            );
        }
    }
    let mut result = BTreeMap::new();
    visit(project, project, &mut result);
    result
}

fn normalize_changed(
    path: &str,
    mut entry: Value,
    prior: Option<&Value>,
    scratch: &Path,
    shell: bool,
) -> Value {
    if let Some(text) = entry["text"].as_str() {
        let mut text = normalize(text, scratch);
        if matches!(path, INVOCATION | BYPASS) {
            // Preserve ordering, separators, row count and all stable fields.
            let prefix = prior.and_then(|entry| entry["text"].as_str()).unwrap_or("");
            let appended = text
                .strip_prefix(prefix)
                .expect("existing log bytes changed");
            assert!(text.ends_with('\n'), "{path}");
            let timestamp = regex::Regex::new(
                r#""ts":"[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}(\.[0-9]+)?(Z|\+00:00)""#,
            )
            .unwrap();
            // The frozen lines are older than the keys `use` and `reason` of the native guard.
            let appended = if path == INVOCATION && !shell {
                guard_answer::without_keys(appended)
            } else {
                appended.to_owned()
            };
            for row in appended.lines() {
                assert!(timestamp.is_match(row), "{path}: {row}");
                let value: Value = serde_json::from_str(row).unwrap();
                if path == INVOCATION {
                    assert!(value["duration_ms"].as_u64().is_some(), "{path}: {row}");
                }
            }
            text = timestamp
                .replace_all(&appended, r#""ts":"@UTC@""#)
                .into_owned();
            if path == INVOCATION {
                let duration = regex::Regex::new(r#""duration_ms":[0-9]+"#).unwrap();
                text = duration
                    .replace_all(&text, r#""duration_ms":"@DURATION_MS@""#)
                    .into_owned();
            }
            text.insert_str(0, prefix);
        }
        entry["text"] = text.into();
    }
    if let Some(target) = entry["link"].as_str() {
        entry["link"] = normalize(target, scratch).into();
    }
    entry
}

fn run_case(case: &Case, shell: bool, forbid_grep: bool) -> Expected {
    let temp = tempfile::tempdir().unwrap();
    let scratch = temp.path().canonicalize().unwrap();
    let mut command = prepare(case, &scratch, shell);
    let marker = scratch.join("grep-started");
    if forbid_grep {
        let grep = scratch.join("tools/grep");
        // Replace the default symlink and any fixture-provided grep stub.
        for path in [&grep, &scratch.join("tools/system-grep")] {
            if path.is_symlink() || path.is_file() {
                fs::remove_file(path).unwrap();
            }
        }
        executable::write(&grep, "#!/bin/sh\n: > \"$GREP_MARKER\"\nexit 2\n").unwrap();
        mode(&grep, 0o755);
        command
            .env("PATH", scratch.join("tools"))
            .env("GREP_MARKER", &marker);
    }
    let project = PathBuf::from(expand(&case.cwd, &scratch)).join(expand(&case.root, &scratch));
    assert!(project.canonicalize().unwrap().starts_with(&scratch));
    let before = snapshot(&project);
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
    // File-backed stdin accepts large inputs without a pipe writer or early-exit race.
    let stdin = scratch.join("input");
    fs::write(&stdin, expand(&input, &scratch)).unwrap();
    let output = command
        .stdin(Stdio::from(fs::File::open(stdin).unwrap()))
        .output()
        .unwrap();
    assert!(!marker.exists(), "{}: grep marker appeared", case.id);
    let stderr = String::from_utf8(output.stderr).unwrap();
    let stderr = login_shell::without_start_files(&stderr);
    let stderr = if shell {
        &stderr
    } else {
        guard_answer::without_hint(&stderr)
    };
    let after = snapshot(&project);
    Expected {
        exit: output.status.code().unwrap(),
        stdout: normalize(&String::from_utf8(output.stdout).unwrap(), &scratch),
        stderr: normalize(stderr, &scratch),
        delta: after
            .iter()
            .filter(|(path, entry)| before.get(*path) != Some(*entry))
            .map(|(path, entry)| {
                (
                    path.clone(),
                    normalize_changed(path, entry.clone(), before.get(path), &scratch, shell),
                )
            })
            .collect(),
        deleted: before
            .keys()
            .filter(|path| !after.contains_key(*path))
            .cloned()
            .collect(),
    }
}

fn replay(cases: &[Case], shell: bool, forbid_grep: bool) {
    let mut failures = Vec::new();
    for case in cases {
        let observed = run_case(case, shell, forbid_grep);
        let expected = case.expected(shell);
        if observed != expected {
            failures.push(format!(
                "{}\n  expected {expected:?}\n  observed {observed:?}",
                case.id
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn native_matches_frozen_cases() {
    replay(&fixture().cases, false, false);
}

#[test]
fn native_starts_no_grep() {
    replay(&fixture().cases, false, true);
}

#[test]
fn live_shell_matches_frozen_cases() {
    // The frozen bytes were captured with the macOS shell tools; elsewhere the lane is opt-in.
    if !cfg!(target_os = "macos") && env::var("MIR_REQUIRE_SHELL_LANE").as_deref() != Ok("1") {
        eprintln!(
            "live shell lane skipped: frozen on macOS; MIR_REQUIRE_SHELL_LANE=1 runs it here"
        );
        return;
    }
    let missing: Vec<_> = ["bash", "jq", "grep", "python3"]
        .into_iter()
        .filter(|name| tool(name).is_none())
        .collect();
    if !missing.is_empty() {
        let reason = format!("live shell lane unavailable: {}", missing.join(", "));
        assert_ne!(
            env::var("MIR_REQUIRE_SHELL_LANE").as_deref(),
            Ok("1"),
            "{reason}"
        );
        eprintln!("{reason}");
        return;
    }
    let fixture = fixture();
    assert_eq!(fixture.sources.len(), 2);
    for name in [HOOK, DENY_LIST] {
        assert_eq!(
            digest::sha256(&fs::read(repository().join(name)).unwrap()),
            fixture.sources[name],
            "{name}"
        );
    }
    replay(&fixture.cases, true, false);
}

#[test]
fn every_family_has_a_case() {
    let inventory: BTreeMap<_, BTreeSet<_>> = INVENTORY
        .lines()
        .filter_map(|line| line.strip_prefix("| "))
        .filter_map(|line| {
            let (family, ids) = line.split_once(" | ")?;
            FAMILIES
                .contains(&family)
                .then(|| (family, ids.split('`').skip(1).step_by(2).collect()))
        })
        .collect();
    assert_eq!(inventory.len(), FAMILIES.len());
    let fixture = fixture();
    let mut covered = BTreeMap::<_, BTreeSet<_>>::new();
    let mut ids = BTreeSet::new();
    for case in &fixture.cases {
        assert!(ids.insert(case.id.as_str()), "duplicate case {}", case.id);
        covered
            .entry(case.family.as_str())
            .or_default()
            .insert(case.id.as_str());
    }
    assert_eq!(inventory, covered);
}

#[test]
fn listed_differences_are_exact() {
    for case in fixture().cases {
        let differs = case.expected(false) != case.shell;
        assert_eq!(case.native.is_some(), differs, "{} override", case.id);
        assert_eq!(case.native_differs.is_some(), differs, "{} reason", case.id);
        if let Some(reason) = &case.native_differs {
            assert!(!reason.trim().is_empty(), "{} has an empty reason", case.id);
        }
    }
}
