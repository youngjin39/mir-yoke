//! `project-hooks plugin pre-merge-gate`: the merge gate as a plugin side job. Silent unless
//! the admitted project's declaration serves it; then the direct job's bytes for that root. A
//! declaration that exists but cannot be used adds one stderr line; the status stays 0.
#![cfg(unix)]
use serde_json::json;
use std::{
    fs,
    io::{Read, Write},
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const ALL: &str = r#"{"schema_version":4,"delivery":"plugin","jobs":"all","except":[]}"#;
const GATE: &str = r#"{"schema_version":1,"merge_gate":{"mode":"pr_gate"}}"#;
const INVALID: &str = r#"{"schema_version":1,"merge_gate":{"mode":"pr_gate","extra":true}}"#;
const SANITIZE: &[u8] = b"[merge-gate] blocked: the command contains a restricted string\n";
const CONSISTENCY: &[u8] = b"[merge-gate] blocked: the consistency check did not pass\n";
const STAND_INS: [&str; 4] = ["codex", "claude", "git", "uv"];
/// A job that reads the held-open stdin blocks until this deadline.
const DEADLINE: Duration = Duration::from_secs(20);

struct Scratch {
    _dir: tempfile::TempDir,
    root: PathBuf,
}

#[derive(Debug, PartialEq)]
struct Run {
    code: Option<i32>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

impl Scratch {
    /// `repo` holds a `.git` folder and a `sub` folder; `other` lies outside any Git root.
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let s = Self { _dir: dir, root };
        for name in ["bin", "marks", "home", "repo/.git", "repo/sub", "other"] {
            fs::create_dir_all(s.root.join(name)).unwrap();
        }
        for name in STAND_INS {
            let script = s.root.join("bin").join(name);
            let marker = s.root.join("marks").join(name);
            let text = format!("#!/bin/sh\n: > '{}'\nexit 97\n", marker.display());
            fs::write(&script, text).unwrap();
            fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        }
        assert!(
            s.other().ancestors().all(|dir| !dir.join(".git").exists()),
            "the scratch folder lies inside a Git root"
        );
        s
    }

    fn repo(&self) -> PathBuf {
        self.root.join("repo")
    }

    fn sub(&self) -> PathBuf {
        self.root.join("repo/sub")
    }

    fn other(&self) -> PathBuf {
        self.root.join("other")
    }

    fn marker(&self) -> PathBuf {
        self.root.join("marks/pwd")
    }

    /// `stdin` `Some`: written, then closed. `None`: a pipe held open and never written, so a
    /// job that reads it blocks until the deadline and the run fails.
    fn run(
        &self,
        args: &[&str],
        project_dir: Option<&Path>,
        cwd: &Path,
        stdin: Option<&[u8]>,
        vars: &[(&str, &str)],
    ) -> Run {
        let mut command = Command::new(env!("CARGO_BIN_EXE_project-hooks"));
        command
            .args(args)
            .env_clear()
            .env("HOME", self.root.join("home"))
            .env("MIR_CAPABILITY_HOME", self.root.join("home/capabilities"))
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", self.root.join("bin").display()),
            )
            .env("LC_ALL", "C")
            .envs(vars.iter().copied())
            .current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(dir) = project_dir {
            command.env("CLAUDE_PROJECT_DIR", dir);
        }
        let mut child = command.spawn().unwrap();
        let mut pipe = child.stdin.take();
        if let Some(bytes) = stdin {
            // The job may exit without reading; a closed pipe is not an error here.
            let _ = pipe.take().unwrap().write_all(bytes);
        }
        let started = Instant::now();
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if started.elapsed() > DEADLINE {
                child.kill().unwrap();
                child.wait().unwrap();
                panic!("{args:?} did not exit: it read the held-open stdin");
            }
            thread::sleep(Duration::from_millis(20));
        };
        drop(pipe);
        let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
        child.stdout.unwrap().read_to_end(&mut stdout).unwrap();
        child.stderr.unwrap().read_to_end(&mut stderr).unwrap();
        for name in STAND_INS {
            assert!(
                !self.root.join("marks").join(name).exists(),
                "stand-in {name} ran"
            );
        }
        Run {
            code: status.code(),
            stdout,
            stderr,
        }
    }

    fn plugin(
        &self,
        dir: Option<&Path>,
        cwd: &Path,
        stdin: Option<&[u8]>,
        vars: &[(&str, &str)],
    ) -> Run {
        self.run(&["plugin", "pre-merge-gate"], dir, cwd, stdin, vars)
    }

    fn direct(
        &self,
        dir: Option<&Path>,
        cwd: &Path,
        stdin: Option<&[u8]>,
        vars: &[(&str, &str)],
    ) -> Run {
        self.run(&["pre-merge-gate"], dir, cwd, stdin, vars)
    }
}

fn write(root: &Path, name: &str, text: &str) {
    let path = root.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn declare(root: &Path, text: &str) {
    write(root, "harness/project-hooks.json", text);
}

fn policy(root: &Path, text: &str) {
    write(root, "harness/project-policy.json", text);
}

fn bash(command: &str) -> Vec<u8> {
    json!({"tool_name": "Bash", "tool_input": {"command": command}})
        .to_string()
        .into_bytes()
}

fn silent() -> Run {
    Run {
        code: Some(0),
        stdout: Vec::new(),
        stderr: Vec::new(),
    }
}

#[test]
fn plugin_pre_merge_undeclared_project_is_silent_and_reads_nothing() {
    for text in [GATE, INVALID] {
        let s = Scratch::new();
        for root in [s.repo(), s.other()] {
            policy(&root, text);
        }
        // Positive control: the direct job reads this policy and refuses it on stdout.
        if text == INVALID {
            let direct = s.direct(Some(&s.other()), &s.other(), None, &[]);
            assert_eq!(direct.code, Some(0));
            assert!(
                direct.stdout.starts_with(b"{\"continue\": true"),
                "{direct:?}"
            );
        }
        for (dir, cwd, case) in [
            (Some(s.other()), s.other(), "undeclared override"),
            (None, s.sub(), "undeclared Git root"),
            (None, s.other(), "no Git root: lookup fails"),
        ] {
            let run = s.plugin(dir.as_deref(), &cwd, None, &[]);
            assert_eq!(run, silent(), "{text} {case}");
        }
    }
}

/// Declarations that parse but do not serve the job, and JSON objects without `delivery` (a
/// legacy hook definition is no declaration). Unusable ones are in
/// `plugin_pre_merge_unusable_declaration_one_line_gate_not_run`.
#[test]
fn plugin_pre_merge_unserved_project_is_silent() {
    let legacy = fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../templates/common-harness/harness/project-hooks.json"),
    )
    .unwrap();
    assert!(legacy.contains("\"events\"") && !legacy.contains("\"delivery\""));
    for declaration in [
        r#"{"schema_version":4,"delivery":"plugin","jobs":"all","except":["pre-merge-gate"]}"#,
        r#"{"schema_version":4,"delivery":"plugin","jobs":["pre-compact","session-start"],"except":[]}"#,
        legacy.as_str(),
        r#"{"schema_version":1}"#,
    ] {
        for text in [GATE, INVALID] {
            let s = Scratch::new();
            declare(&s.repo(), declaration);
            policy(&s.repo(), text);
            for (dir, cwd) in [(Some(s.repo()), s.other()), (None, s.sub())] {
                let run = s.plugin(dir.as_deref(), &cwd, None, &[]);
                assert_eq!(run, silent(), "{declaration} {text} {cwd:?}");
            }
        }
    }
}

/// Each form of a declaration that exists at the plugin path but cannot be used.
const UNUSABLE: [&str; 8] = [
    "file link",
    "folder link",
    "directory",
    "oversized",
    "not UTF-8",
    "wrong first byte",
    "truncated",
    "old schema",
];

/// Builds `form` at `repo/harness/project-hooks.json`; a link points at a serving declaration.
fn unusable(s: &Scratch, form: &str) {
    let repo = s.repo();
    let path = repo.join("harness/project-hooks.json");
    match form {
        "file link" => {
            write(&s.root, "elsewhere/project-hooks.json", ALL);
            fs::create_dir_all(repo.join("harness")).unwrap();
            symlink(s.root.join("elsewhere/project-hooks.json"), &path).unwrap();
        }
        "folder link" => {
            write(&s.root, "elsewhere/project-hooks.json", ALL);
            symlink(s.root.join("elsewhere"), repo.join("harness")).unwrap();
        }
        "directory" => fs::create_dir_all(&path).unwrap(),
        "oversized" => declare(&repo, &format!("{ALL}{}", " ".repeat(65_537 - ALL.len()))),
        "not UTF-8" => {
            fs::create_dir_all(repo.join("harness")).unwrap();
            let bytes: &[u8] =
                b"{\"schema_version\":4,\"delivery\":\"plugin\",\"jobs\":\"all\",\"except\":[\"\xff\"]}";
            fs::write(&path, bytes).unwrap();
        }
        "wrong first byte" => declare(&repo, "[]"),
        "truncated" => declare(&repo, "{"),
        // It carries `delivery`, so it is a declaration of an unknown version, not a legacy one.
        "old schema" => declare(
            &repo,
            r#"{"schema_version":3,"delivery":"plugin","jobs":"all","except":[]}"#,
        ),
        _ => unreachable!("{form}"),
    }
}

#[test]
fn plugin_pre_merge_unusable_declaration_one_line_gate_not_run() {
    for form in UNUSABLE {
        // A gate that ran would block on the held-open stdin (pr_gate) or print the policy
        // refusal on stdout (invalid policy).
        for text in [GATE, INVALID] {
            let s = Scratch::new();
            unusable(&s, form);
            policy(&s.repo(), text);
            let line = format!(
                "[merge-gate] the gate did not run: {} cannot be used\n",
                s.repo().join("harness/project-hooks.json").display()
            );
            for (dir, cwd) in [(Some(s.repo()), s.other()), (None, s.sub())] {
                let run = s.plugin(dir.as_deref(), &cwd, None, &[]);
                let expected = Run {
                    code: Some(0),
                    stdout: Vec::new(),
                    stderr: line.clone().into_bytes(),
                };
                assert_eq!(run, expected, "{form} {text} {cwd:?}");
            }
        }
    }
}

#[test]
fn plugin_pre_merge_line_only_for_an_unusable_declaration() {
    let s = Scratch::new();
    policy(&s.repo(), INVALID);
    // No declaration beside the policy: silent.
    let run = s.plugin(Some(&s.repo()), &s.other(), None, &[]);
    assert_eq!(run, silent(), "absent");
    // A usable declaration that does not serve the job: silent.
    declare(
        &s.repo(),
        r#"{"schema_version":4,"delivery":"plugin","jobs":"all","except":["pre-merge-gate"]}"#,
    );
    let run = s.plugin(Some(&s.repo()), &s.other(), None, &[]);
    assert_eq!(run, silent(), "not serving");
    // A serving declaration: the gate runs and refuses the invalid policy, with no line.
    declare(&s.repo(), ALL);
    let run = s.plugin(Some(&s.repo()), &s.other(), None, &[]);
    assert_eq!(run.code, Some(0));
    assert!(run.stdout.starts_with(b"{\"continue\": true"), "{run:?}");
    assert!(
        !String::from_utf8_lossy(&run.stderr).contains("did not run"),
        "{run:?}"
    );
}

#[test]
fn plugin_pre_merge_served_mode_off_exits_zero_unread() {
    for text in [
        None,
        Some(r#"{"schema_version":1,"merge_gate":{"mode":"off"}}"#),
        Some(r#"{"schema_version":1,"merge_gate":{}}"#),
    ] {
        let s = Scratch::new();
        declare(&s.repo(), ALL);
        if let Some(text) = text {
            policy(&s.repo(), text);
        }
        let run = s.plugin(Some(&s.repo()), &s.other(), None, &[]);
        assert_eq!(run, silent(), "{text:?}");
    }
}

#[test]
fn plugin_pre_merge_served_blocks_restricted_string_like_direct() {
    let s = Scratch::new();
    declare(&s.repo(), ALL);
    policy(&s.repo(), GATE);
    let vars = [("MIR_SANITIZE_PATTERNS", "alpha\nrestricted-x")];
    let event = bash("gh pr merge 1 # restricted-x");
    let plugin = s.plugin(Some(&s.repo()), &s.other(), Some(&event), &vars);
    assert_eq!(plugin.code, Some(2));
    assert_eq!(plugin.stdout, b"");
    assert_eq!(plugin.stderr, SANITIZE);
    let direct = s.direct(Some(&s.repo()), &s.other(), Some(&event), &vars);
    assert_eq!(plugin, direct);
    // Other outcomes of the same job: a miss, an unreadable event and an invalid policy.
    for (event, code) in [(bash("ls"), 0), (b"not json".to_vec(), 2)] {
        let plugin = s.plugin(Some(&s.repo()), &s.other(), Some(&event), &vars);
        assert_eq!(plugin.code, Some(code));
        assert_eq!(
            plugin,
            s.direct(Some(&s.repo()), &s.other(), Some(&event), &vars)
        );
    }
    policy(&s.repo(), INVALID);
    let plugin = s.plugin(Some(&s.repo()), &s.other(), None, &vars);
    assert!(
        plugin.stdout.starts_with(b"{\"continue\": true"),
        "{plugin:?}"
    );
    assert_eq!(plugin, s.direct(Some(&s.repo()), &s.other(), None, &vars));
}

#[test]
fn plugin_pre_merge_served_consistency_failure_blocks_like_direct() {
    let s = Scratch::new();
    declare(&s.repo(), ALL);
    policy(&s.repo(), GATE);
    write(&s.repo(), "config/harness-consistency.json", "{}\n");
    let vars = [("MIR_HARNESS_CONSISTENCY_CMD", "exit 3")];
    let event = bash("gh pr merge 1");
    let plugin = s.plugin(Some(&s.repo()), &s.other(), Some(&event), &vars);
    assert_eq!(plugin.code, Some(2));
    assert_eq!(plugin.stdout, b"");
    assert!(plugin.stderr.ends_with(CONSISTENCY), "{plugin:?}");
    assert_eq!(
        plugin,
        s.direct(Some(&s.repo()), &s.other(), Some(&event), &vars)
    );
}

#[test]
fn plugin_pre_merge_uses_admitted_root() {
    let s = Scratch::new();
    declare(&s.repo(), ALL);
    policy(&s.repo(), GATE);
    write(&s.repo(), "config/harness-consistency.json", "{}\n");
    let record = format!("pwd > '{}'; exit 3", s.marker().display());
    let vars = [("MIR_HARNESS_CONSISTENCY_CMD", record.as_str())];
    let event = bash("gh pr merge 1");
    // No override: the admitted root is the Git root above the working directory.
    let plugin = s.plugin(None, &s.sub(), Some(&event), &vars);
    assert_eq!(plugin.code, Some(2));
    assert!(plugin.stderr.ends_with(CONSISTENCY), "{plugin:?}");
    let ran_in = fs::read_to_string(s.marker()).unwrap();
    assert_eq!(ran_in, format!("{}\n", s.repo().display()));
    fs::remove_file(s.marker()).unwrap();
    // A nonempty override wins over the working directory, also when it is not declared.
    policy(&s.other(), GATE);
    let run = s.plugin(Some(&s.other()), &s.sub(), None, &vars);
    assert_eq!(run, silent());
    assert!(!s.marker().exists());
}

#[test]
fn direct_pre_merge_subcommand_unchanged() {
    let s = Scratch::new();
    declare(&s.repo(), ALL);
    policy(&s.repo(), GATE);
    write(&s.repo(), "config/harness-consistency.json", "{}\n");
    let record = format!("pwd > '{}'; exit 3", s.marker().display());
    let vars = [("MIR_HARNESS_CONSISTENCY_CMD", record.as_str())];
    let event = bash("gh pr merge 1");
    // The direct root stays the working directory: no policy there, stdin unread.
    assert_eq!(s.direct(None, &s.sub(), None, &vars), silent());
    assert!(!s.marker().exists());
    let direct = s.direct(Some(&s.repo()), &s.other(), Some(&event), &vars);
    assert_eq!(direct.code, Some(2));
    assert_eq!(direct.stdout, b"");
    assert_eq!(
        String::from_utf8(direct.stderr).unwrap(),
        "[merge-gate] warning: no restricted-string list is configured\n\
         [merge-gate] advisory: the TDD ledger has open work or could not be read\n\
         [merge-gate] blocked: the consistency check did not pass\n"
    );
    let ran_in = fs::read_to_string(s.marker()).unwrap();
    assert_eq!(ran_in, format!("{}\n", s.repo().display()));
}
