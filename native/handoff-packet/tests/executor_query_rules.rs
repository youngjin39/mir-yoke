//! `status`, `result`, `list-jobs` and `cancel` through the program: which repository they may
//! open, what may stand beside the registry, and which stored text they accept.
use handoff_packet::executor_registry::JobRegistry;
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

type Answer = (String, String, i32);

/// A repository whose registry holds the jobs `first`, `second` and `third`, all of one time.
struct Home {
    _temp: tempfile::TempDir,
    root: PathBuf,
}

impl Home {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let resolved = temp.path().canonicalize().unwrap();
        // Python prints no verbatim prefix on Windows.
        let resolved = resolved.to_str().unwrap();
        let root = PathBuf::from(resolved.strip_prefix(r"\\?\").unwrap_or(resolved));
        let git = Command::new("git").args(["init", "-q"]).arg(&root).status();
        assert!(git.unwrap().success());
        let home = Self { _temp: temp, root };
        let registry = JobRegistry::open(&home.database()).unwrap();
        for job in ["first", "second", "third"] {
            registry
                .insert(
                    &json!({"job_id": job, "repo_root": home.root, "change_id": "change",
                "category": "unit", "codex_args": ["task"], "timeout_seconds": 60,
                "status": "completed", "started_at": "2026-01-01T00:00:00Z",
                "allow_harness_self_modify": false, "resume_count": 0,
                "cancel_requested": false}),
                )
                .unwrap();
        }
        home
    }

    fn database(&self) -> PathBuf {
        self.root.join("tasks").join("jobs.db")
    }

    fn sql(&self, statement: &str, value: &str) {
        let connection = Connection::open(self.database()).unwrap();
        assert_eq!(connection.execute(statement, [value]).unwrap(), 1);
    }

    fn declare(&self, policy: Value) {
        let config = self.root.join("config");
        fs::create_dir_all(&config).unwrap();
        let text = json!({"native_policy": policy}).to_string();
        fs::write(config.join("mir-executor.local.json"), text).unwrap();
    }

    fn run(&self, args: &[&str]) -> Answer {
        self.run_in(&self.root, args, None)
    }

    fn run_in(&self, cwd: &Path, args: &[&str], trace: Option<&Path>) -> Answer {
        let mut command = Command::new(env!("CARGO_BIN_EXE_executor-query"));
        command
            .arg("--home-root")
            .arg(&self.root)
            .args(args)
            .current_dir(cwd);
        for name in [
            "PYTHONIOENCODING",
            "MIR_EXECUTOR_OWNED_RECEIPT",
            "MIR_EXECUTOR_DECLINE_TRACE",
        ] {
            command.env_remove(name);
        }
        if let Some(trace) = trace {
            command.env("MIR_EXECUTOR_DECLINE_TRACE", trace);
        }
        let output = command.output().unwrap();
        let text = |bytes| String::from_utf8(bytes).unwrap().replace("\r\n", "\n");
        (
            text(output.stdout),
            text(output.stderr),
            output.status.code().unwrap(),
        )
    }
}

const SECOND: [&str; 3] = ["status", "--job-id", "second"];

#[test]
fn a_declared_policy_decides_about_another_repository() {
    let target = Home::new();
    let other = target.root.to_str().unwrap();
    let status = ["status", "--job-id", "second", "--repo-root", other];
    let answer = target.run(&SECOND);
    assert_eq!((answer.1.as_str(), answer.2), ("", 0));
    let admission = |authorize: bool| {
        json!({"version": 1, "target_admission": {"authorize_target": authorize,
            "repository_local": {"kind": "SystemExit", "message": "1",
                "stderr": "policy notice\n"}}})
    };
    let stored = fs::read(target.database()).unwrap();
    // No policy, or one that leaves the target alone, opens the repository.
    let home = Home::new();
    assert_eq!(home.run_in(&target.root, &status, None), answer);
    home.declare(admission(false));
    assert_eq!(home.run(&status), answer);
    // One that owns the target opens it from inside and refuses it from elsewhere.
    home.declare(admission(true));
    assert_eq!(home.run_in(&target.root, &status, None), answer);
    let refusal =
        format!("policy notice\n[mir_executor] authorize_target refused {other}: SystemExit: 1\n");
    assert_eq!(home.run(&status), (String::new(), refusal, 1));
    // The option of the commands that start a provider is unknown here, whatever is declared.
    let (stdout, stderr, code) = home.run_in(
        &target.root,
        &[&status[..], &["--family", "sample"]].concat(),
        None,
    );
    assert_eq!((stdout.as_str(), code), ("", 2));
    assert!(
        stderr.contains("error: unrecognized arguments: --family sample\n"),
        "{stderr}"
    );
    home.declare(json!({"version": 99}));
    let (stdout, stderr, code) = home.run_in(&target.root, &status, None);
    assert_eq!((stdout.as_str(), code), ("", 1));
    assert!(
        stderr.contains("native local policy configuration error:"),
        "{stderr}"
    );
    assert_eq!(fs::read(target.database()).unwrap(), stored);
    // A cancel that is let in writes to the target.
    home.declare(admission(true));
    let cancel = ["cancel", "--job-id", "second", "--repo-root", other];
    let written = "[CANCEL] cancel_requested=True for job_id=second\n";
    assert_eq!(
        home.run_in(&target.root, &cancel, None),
        (written.into(), String::new(), 0)
    );
    let flag = Connection::open(target.database()).unwrap().query_row(
        "SELECT cancel_requested FROM jobs WHERE job_id='second'",
        [],
        |row| row.get::<_, i64>(0),
    );
    assert_eq!(flag.unwrap(), 1);
}

#[test]
fn hooks_of_the_home_need_the_facade() {
    let home = Home::new();
    let package = home.root.join("tools").join("mir_executor");
    fs::create_dir_all(&package).unwrap();
    fs::write(
        package.join("local.py"),
        "raise AssertionError('must not run')\n",
    )
    .unwrap();
    let stored = fs::read(home.database()).unwrap();
    for (command, args) in [
        ("result", &["result", "--job-id", "second"][..]),
        ("list-jobs", &["list-jobs"][..]),
        ("cancel", &["cancel", "--job-id", "second"][..]),
    ] {
        let refusal = format!("[mir_executor] legacy {command} hooks require the Python facade\n");
        assert_eq!(home.run(args), (String::new(), refusal, 2));
    }
    assert_eq!(fs::read(home.database()).unwrap(), stored);
}

#[test]
fn an_unknown_command_is_declined_and_only_a_trace_says_so() {
    let home = Home::new();
    let trace = home.root.join("trace");
    let unknown = |trace: Option<&Path>| {
        let answer = home.run_in(&home.root, &["unknown", "--unknown"], trace);
        assert_eq!(answer, (String::new(), String::new(), 64));
    };
    unknown(Some(&trace));
    let first = fs::read_to_string(&trace).unwrap();
    assert!(first.ends_with(": query/cancel admission\n"), "{first}");
    unknown(Some(&trace));
    unknown(None);
    assert_eq!(fs::read_to_string(&trace).unwrap(), first.repeat(2));
    // A trace that cannot be written changes nothing.
    unknown(Some(&home.root));
    unknown(Some(&home.root.join("absent").join("trace")));
    assert!(!home.root.join("absent").exists());
}

#[test]
fn jobs_of_one_time_keep_the_order_of_their_rows() {
    let (stdout, stderr, code) = Home::new().run(&["list-jobs"]);
    assert_eq!((stderr.as_str(), code), ("", 0));
    let names: Vec<_> = stdout
        .lines()
        .map(|line| line.split(' ').nth(1).unwrap())
        .collect();
    assert_eq!(names, ["job_id=first", "job_id=second", "job_id=third"]);
}

#[test]
fn leftovers_beside_the_registry_do_not_change_the_answer() {
    let home = Home::new();
    let answer = home.run(&["list-jobs"]);
    let stored = fs::read(home.database()).unwrap();
    // Nor do dots in its path.
    let dotted = ["--jobs-db", "tasks/../tasks/jobs.db", "list-jobs"];
    assert_eq!(home.run(&dotted), answer);
    for (suffix, stays) in [("-journal", false), ("-wal", false), ("-shm", true)] {
        let file = home.database().with_file_name(format!("jobs.db{suffix}"));
        fs::write(&file, "active database sidecar").unwrap();
        assert_eq!(home.run(&["list-jobs"]), answer, "{suffix}");
        assert_eq!(file.exists(), stays, "{suffix}");
        assert_eq!(fs::read(home.database()).unwrap(), stored, "{suffix}");
    }
}

#[test]
fn a_question_makes_no_registry_and_a_request_makes_one() {
    let unknown = "[mir_executor] job_id not found: 'x'\n".to_owned();
    let none = ("[LIST] no jobs found\n".into(), String::new(), 0);
    let unknown = (String::new(), unknown, 1);
    for linked in [false, cfg!(unix)] {
        let home = Home::new();
        let tasks = home.root.join("tasks");
        fs::remove_dir_all(&tasks).unwrap();
        // A folder that is a dangling link gets the registry at the target of the link.
        #[cfg(unix)]
        if linked {
            std::os::unix::fs::symlink(home.root.join("absent"), &tasks).unwrap();
        }
        let made = home.root.join(["tasks", "absent"][usize::from(linked)]);
        assert_eq!(home.run(&["list-jobs"]), none);
        assert_eq!(home.run(&["status", "--job-id", "x"]), unknown);
        assert_eq!(home.run(&["result", "--job-id", "x"]), unknown);
        assert!(!made.exists(), "a question made {}", made.display());
        assert_eq!(home.run(&["cancel", "--job-id", "x"]), unknown);
        assert!(made.join("jobs.db").exists());
    }
}

#[test]
fn numbers_and_text_are_printed_as_python_prints_them() {
    let home = Home::new();
    let printed = |column: &str, value: &str, line: &str| {
        home.sql(
            &format!("UPDATE jobs SET {column} WHERE job_id='second'"),
            value,
        );
        let (stdout, stderr, code) = home.run(&["result", "--job-id", "second"]);
        assert_eq!((stderr.as_str(), code), ("", 0));
        assert!(
            stdout.lines().any(|printed| printed == line),
            "{line} is not in {stdout}"
        );
    };
    for (value, text) in [
        ("1e-7", "1e-07"),
        ("1e16", "1e+16"),
        ("1e100", "1e+100"),
        ("-1.25", "-1.25"),
    ] {
        let line = format!("[RESULT] duration_seconds={text}");
        printed("duration_seconds=CAST(? AS REAL)", value, &line);
    }
    for (value, text) in [
        // A text without a double quote stands in double quotes when it holds a single one.
        ("it's", r#""it's""#),
        ("it's \"both\"", r#"'it\'s "both"'"#),
        // Controls, separators, unassigned and private characters are escaped, others are not.
        (
            "\u{1}\u{7f}\u{ad}\u{200b}\u{2028}\u{feff}",
            r"'\x01\x7f\xad\u200b\u2028\ufeff'",
        ),
        (
            "\u{301}\u{378}\u{e000}\u{1f600}\u{1fae9}\u{e0001}",
            "'\u{301}\\u0378\\ue000\u{1f600}\\U0001fae9\\U000e0001'",
        ),
    ] {
        printed("stdout=?", value, &format!("[STDOUT] {text}"));
    }
}

#[test]
fn stored_json_is_read_with_the_escapes_of_python() {
    let error = |at: u8| {
        let end = format!("line 1 column {} (char {at})", at + 1);
        format!("json.decoder.JSONDecodeError: Invalid \\uXXXX escape: {end}\n")
    };
    for field in ["codex_args", "ai_run_metadata"] {
        let home = Home::new();
        let answer = home.run(&SECOND);
        assert_eq!((answer.1.as_str(), answer.2), ("", 0));
        for (text, refusal) in [
            // One half of a pair is a string of Python, and an escaped backslash no escape.
            (r#"["\ud800"]"#, None),
            (r#"["\udce2\ud800"]"#, None),
            (r#"["\\u12"]"#, None),
            // The value need not be a list.
            (r#""\udce2""#, None),
            (r#"{"x": ["\udce2", 1]}"#, None),
            (r#"["\u12"]"#, Some(error(3))),
            (r#"["\ud800\u12"]"#, Some(error(9))),
        ] {
            home.sql(
                &format!("UPDATE jobs SET {field}=? WHERE job_id='second'"),
                text,
            );
            let expected = match refusal {
                Some(refusal) => (String::new(), refusal, 1),
                None => answer.clone(),
            };
            assert_eq!(home.run(&SECOND), expected, "{field} {text}");
        }
    }
}
