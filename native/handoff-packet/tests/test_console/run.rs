//! `mir test run` and `mir test show` against fake tools that print a recorded report.
#[path = "../support/executable.rs"]
pub mod executable;

use handoff_packet::project_path::canonical;
use serde_json::{Value, json};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::{
    collections::BTreeSet,
    env::consts::EXE_SUFFIX,
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

/// Windows starts a program by its ending. The recorded cases name `scripts/tool`.
const TOOL: &str = if cfg!(windows) {
    "scripts/tool.exe"
} else {
    "scripts/tool"
};
#[cfg(unix)]
const FAKE: &str =
    "#!/bin/sh\nprintf '%s\\n' \"$@\" > ../ran\n/bin/cat ../out\n/bin/cat ../err >&2\n";

pub fn cases() -> Value {
    serde_json::from_str(include_str!("../fixtures/test_console/run.json")).unwrap()
}

/// Literal text, `@name` for a recorded report, `@name<text` for its part before that text.
/// The recorded project `/work/demo` becomes the one of the case.
pub fn stream(cases: &Value, parts: &Value, root: &Path) -> String {
    let part = |part: &Value| {
        let part = part.as_str().unwrap();
        let Some(name) = part.strip_prefix('@') else {
            return part.to_owned();
        };
        let (name, end) = name
            .split_once('<')
            .map_or((name, None), |(n, e)| (n, Some(e)));
        let text = cases["reports"][name].as_str().unwrap();
        let text = end.map_or(text, |end| text.split_once(end).unwrap().0);
        if cfg!(windows) && name.starts_with("flutter") {
            return windows_paths(text, root);
        }
        text.to_owned()
    };
    let text: String = parts.as_array().unwrap().iter().map(part).collect();
    text.replace("/work/demo", root.to_str().unwrap())
}

/// The JSON of Flutter with the paths and the addresses that it has on Windows.
fn windows_paths(report: &str, root: &Path) -> String {
    let path = regex::Regex::new(r"(file://)?/work/demo((?:/\w+(?:\.dart)?)*)").unwrap();
    let root = root.to_str().unwrap();
    let change = |found: &regex::Captures| {
        let path = format!("{root}{}", &found[2]);
        if found.get(1).is_some() {
            format!("file:///{}", path.replace('\\', "/"))
        } else {
            path.replace('/', "\\").replace('\\', "\\\\")
        }
    };
    path.replace_all(report, change).into_owned()
}

pub fn merge(value: &mut Value, change: &Value) {
    for (key, item) in change.as_object().unwrap() {
        value[key] = item.clone();
    }
}

/// One project, one temporary directory and one fake tool under several names.
pub struct Case {
    pub _tree: tempfile::TempDir,
    pub root: PathBuf,
}

impl Case {
    pub fn new(adapter: &str) -> Self {
        let tree = tempfile::tempdir().unwrap();
        let base = canonical(tree.path()).unwrap();
        let root = base.join("demo");
        for dir in ["demo/harness", "demo/scripts", "demo/tests", "tmp"] {
            fs::create_dir_all(base.join(dir)).unwrap();
        }
        let case = Self { _tree: tree, root };
        case.declare(&json!({"adapter": adapter}));
        case.tool("", "", "exit 0");
        case
    }

    pub fn declare(&self, change: &Value) {
        let adapter = change["adapter"].as_str().unwrap_or("pytest");
        let argv = match adapter {
            "cargo" => json!(["cargo", "test"]),
            "unittest" => json!(["python3", "-m", "unittest"]),
            "flutter" => json!(["flutter", "test"]),
            "validator" => json!([TOOL, "a b", "$HOME", "*", ";exit"]),
            _ => json!(["pytest", "-q"]),
        };
        let mut check = json!({"id":"demo.unit","level":"unit","claim":"product","command":{"argv":argv},
            "cwd":".","adapter":adapter,"recipe":"local","timeout_s":60,"admission":"auto"});
        merge(&mut check, change);
        let mut second = check.clone();
        second["id"] = json!("demo.second");
        let contract = json!({"v":1,"kind":"contract","project":"demo","scratch":"private","checks":[check, second]});
        let contract = contract
            .to_string()
            .replace("\"scripts/tool\"", &format!("\"{TOOL}\""));
        fs::write(self.root.join("harness/project-tests.json"), contract).unwrap();
    }

    pub fn at(&self, name: &str) -> PathBuf {
        self.root.with_file_name(name)
    }

    pub fn program(&self, name: &str) -> PathBuf {
        let name = format!("{name}{EXE_SUFFIX}");
        self.root.join("scripts").join(name)
    }

    pub fn tool(&self, out: &str, err: &str, end: &str) {
        fs::write(self.at("out"), out).unwrap();
        fs::write(self.at("err"), err).unwrap();
        #[cfg(windows)]
        fs::write(self.at("end"), end).unwrap();
        for name in ["pytest", "cargo", "python3", "flutter", "dart", "tool"] {
            let path = self.program(name);
            #[cfg(windows)]
            fs::write(path, super::windows::stand_in()).unwrap();
            #[cfg(unix)]
            {
                executable::write(&path, format!("{FAKE}{end}\n")).unwrap();
                fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
    }

    pub fn start(&self, op: &str, request: &Value, env: &[(&str, &str)]) -> Child {
        let mut console = Command::new(env!("CARGO_BIN_EXE_mir"));
        console.env_clear();
        #[cfg(windows)]
        console
            .env("SystemRoot", std::env::var_os("SystemRoot").unwrap())
            .env("TEMP", self.at("tmp"))
            .env("TMP", self.at("tmp"));
        let mut child = console
            .args(["test", op])
            .current_dir(&self.root)
            .env("PATH", self.root.join("scripts"))
            .env("TMPDIR", self.at("tmp"))
            .envs(env.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(request.to_string().as_bytes()).unwrap();
        child
    }

    pub fn call(&self, op: &str, request: &Value, code: i32) -> Value {
        reply(self.start(op, request, &[]), code)
    }

    pub fn view(&self) -> Value {
        let source = json!({"working":true,"add":[]});
        self.call(
            "inspect",
            &json!({"v":1,"kind":"inspect","source":source}),
            0,
        )
    }

    pub fn request(&self) -> Value {
        let view = self.view();
        json!({"v":1,"kind":"run","project":view["project"],"contract":view["contract"],
            "input":view["input"],"policy":view["policy"],"source":view["source"],
            "level":"unit","ids":["demo.unit"],"test":null})
    }

    pub fn run(&self, code: i32) -> Value {
        self.call("run", &self.request(), code)
    }

    pub fn show(&self, run: &Value, code: i32) -> Value {
        self.call("show", &json!({"v":1,"kind":"show","run":run}), code)
    }

    pub fn runs(&self) -> PathBuf {
        self.at("tmp").join("mir-test-runs/demo")
    }

    fn refused(&self, reply: &Value, name: &str) {
        assert_eq!(reply["kind"], "refusal", "{name}: {reply}");
        assert!(!self.at("ran").exists(), "{name}: the tool started");
        let left = names(&self.at("tmp"));
        assert!(left.is_empty(), "{name}: {left:?} was written");
    }
}

pub fn reply(child: Child, code: i32) -> Value {
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(code), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

pub fn names(dir: &Path) -> BTreeSet<String> {
    let name = |entry: std::io::Result<fs::DirEntry>| entry.unwrap().file_name();
    let entries = dir.read_dir().unwrap();
    entries.map(|e| name(e).into_string().unwrap()).collect()
}

#[cfg(unix)]
pub fn mode(path: &Path) -> u32 {
    path.symlink_metadata().unwrap().permissions().mode() & 0o777
}

pub fn wait_for(path: &Path) -> String {
    let limit = Instant::now() + Duration::from_secs(30);
    loop {
        match fs::read_to_string(path) {
            Ok(text) if text.ends_with('\n') => return text.trim().to_owned(),
            _ => assert!(Instant::now() < limit, "{} did not appear", path.display()),
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(unix)]
pub fn signal(kind: &str, pid: &str) -> bool {
    let mut kill = Command::new("/bin/kill");
    kill.args([kind, pid]).stderr(Stdio::null());
    kill.status().unwrap().success()
}

#[test]
fn the_report_and_the_exit_code_decide_together() {
    each_report_decides("\n");
}

/// A tool on Windows ends its lines with CR LF.
#[test]
fn a_report_with_other_line_ends_decides_the_same() {
    each_report_decides("\r\n");
}

fn each_report_decides(line_end: &str) {
    let cases = cases();
    for case in cases["runs"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        // Windows ends a process with a code only.
        if cfg!(windows) && !case["signal"].is_null() {
            continue;
        }
        let project = Case::new(case["adapter"].as_str().unwrap());
        let [out, err] = ["stdout", "stderr"]
            .map(|key| stream(&cases, &case[key], &project.root).replace('\n', line_end));
        project.tool(&out, &err, case["end"].as_str().unwrap());
        let before = names(&project.root);
        let output = project.start("run", &project.request(), &[]);
        let output = output.wait_with_output().unwrap();
        let r: Value = serde_json::from_slice(&output.stdout).unwrap();
        for key in ["status", "counts", "observed", "more_failures"] {
            assert_eq!(r[key], case[key], "{name}: {key}: {r}");
        }
        assert_eq!(output.status.code().unwrap(), case["code"], "{name}: {r}");
        assert_eq!(r["signal"], case["signal"], "{name}: {r}");
        let end = case["end"].as_str().unwrap().strip_prefix("exit ");
        assert_eq!(
            r["exit"],
            json!(end.map(|n| n.parse::<i32>().unwrap())),
            "{name}: {r}"
        );
        let failures = r["failures"].as_array().unwrap();
        let expected = case["failures"].as_array().unwrap();
        assert_eq!(failures.len(), expected.len(), "{name}: {r}");
        for (seen, wanted) in failures.iter().zip(expected) {
            assert_eq!(
                [&seen["name"], &seen["phase"]],
                [&wanted[0], &wanted[1]],
                "{name}"
            );
            let text = seen["text"].as_str().unwrap_or("");
            assert!(
                text.contains(wanted[2].as_str().unwrap_or("")),
                "{name}: {text}"
            );
            assert!(!text.contains("hunter2"), "{name}: {text}");
        }
        for (key, text) in [("stdout", &out), ("stderr", &err)] {
            let log = &r["logs"][key];
            assert_eq!(
                &fs::read_to_string(log["path"].as_str().unwrap()).unwrap(),
                text
            );
            assert_eq!(
                (&log["bytes"], &log["cut"]),
                (&json!(text.len()), &json!(false))
            );
        }
        assert_eq!(names(&project.root), before, "{name}");
        assert_eq!(project.show(&r["run"], 0)["result"], r, "{name}");
    }
}

#[test]
fn a_refused_request_starts_and_writes_nothing() {
    for case in cases()["refusals"].as_array().unwrap() {
        let name = case[0].as_str().unwrap();
        let project = Case::new("pytest");
        project.declare(&case[1]);
        let mut request = project.request();
        merge(&mut request, &case[2]);
        let r = project.call(
            "run",
            &request,
            i32::try_from(case[3].as_i64().unwrap()).unwrap(),
        );
        assert_eq!(r["reason"], case[4], "{name}: {r}");
        assert_eq!(r["op"], "run", "{name}: {r}");
        project.refused(&r, name);
    }
    // The declaration is edited between inspect and run.
    let project = Case::new("pytest");
    let request = project.request();
    project.declare(&json!({"timeout_s": 61}));
    let r = project.call("run", &request, 3);
    assert_eq!(r["reason"], "contract-changed");
    project.refused(&r, "an edited contract");
}

#[test]
fn only_the_declared_argv_reaches_the_tool() {
    let project = Case::new("validator");
    let r = project.run(0);
    let argv = json!([TOOL, "a b", "$HOME", "*", ";exit"]);
    assert_eq!(r["argv"], argv);
    assert_eq!(r["tool"], json!(project.program("tool")));
    assert_eq!(
        fs::read_to_string(project.at("ran")).unwrap(),
        "a b\n$HOME\n*\n;exit\n"
    );
    for case in cases()["exact"].as_array().unwrap() {
        let project = Case::new("pytest");
        project.declare(&json!({"adapter":case[0],"command":{"argv":case[1]}}));
        let mut request = project.request();
        request["test"] = case[2].clone();
        let r = project.call("run", &request, 4);
        let arguments: Vec<_> = case[3].as_array().unwrap().iter().collect();
        let seen = fs::read_to_string(project.at("ran")).unwrap();
        assert_eq!(seen.lines().collect::<Vec<_>>(), arguments);
        assert_eq!(
            r["argv"].as_array().unwrap()[1..]
                .iter()
                .collect::<Vec<_>>(),
            arguments
        );
        assert_eq!(r["test"], case[2]);
    }
}

#[test]
fn inspect_names_the_file_that_a_run_would_start() {
    let project = Case::new("pytest");
    let row = |change: Value| {
        project.declare(&change);
        let row = project.view()["checks"][0].take();
        ["runnable", "refusal", "tool", "effective", "reason"].map(|key| row[key].clone())
    };
    let tool = |name: &str| json!(project.program(name));
    let bare = json!([true, null, tool("pytest"), "auto", "tool-unpinned"]);
    assert_eq!(json!(row(json!({}))), bare);
    let local = json!({"command":{"argv":["scripts/tool"]}});
    let started = json!([true, null, tool("tool"), "auto", "backend-unavailable"]);
    assert_eq!(json!(row(local)), started);
    // What the console adds to a declared command is visible before the run.
    project.declare(&json!({"adapter":"flutter"}));
    let resolved = project.view()["checks"][0]["resolved"].take();
    assert_eq!(resolved, json!(["flutter", "test", "--reporter=json"]));
    let absent = json!({"command":{"argv":["absent"]}});
    let expected = json!([false, "tool-missing", null, "blocked", "tool-unpinned"]);
    assert_eq!(json!(row(absent)), expected);
    let approval = json!([false, "approval-required", null, "blocked", "tool-unpinned"]);
    assert_eq!(json!(row(json!({"admission":"approval"}))), approval);
    assert!(!project.at("ran").exists());
    project.declare(&json!({}));
    let commit = json!({"v":1,"kind":"inspect","source":{"commit":"a".repeat(40)}});
    let row = project.call("inspect", &commit, 0)["checks"][0].take();
    assert_eq!(
        [&row["runnable"], &row["refusal"]],
        [&json!(false), &json!("commit-source")]
    );
    let r = project.run(4);
    assert_eq!(r["tool"], tool("pytest"));
    assert!(
        r["gaps"]
            .as_array()
            .unwrap()
            .contains(&json!("tool-unpinned"))
    );
}

// Ignores TERM and holds both pipes.
#[cfg(unix)]
const STUBBORN: &str = concat!(
    "/bin/sh -c 'trap \"\" TERM; echo $$ > ../grandchild; while :; do /bin/sleep 0.1; done' &\n",
    "wait"
);

#[cfg(unix)]
#[test]
fn the_deadline_ends_the_whole_group() {
    let project = Case::new("pytest");
    project.declare(&json!({"timeout_s": 1}));
    project.tool("2 passed in 0.01s\n", "", STUBBORN);
    let started = Instant::now();
    let r = project.run(4);
    let grandchild = wait_for(&project.at("grandchild"));
    let alive = signal("-0", &grandchild);
    signal("-KILL", &grandchild);
    assert!(!alive, "the grandchild outlived the run: {r}");
    assert!(started.elapsed() < Duration::from_secs(30));
    assert_eq!(
        [&r["status"], &r["ended_by"]],
        ["timeout", "timeout"],
        "{r}"
    );
    assert_eq!(r["group_ended"], true);
    assert!(r["duration_ms"].as_u64().unwrap() >= 1000);
}

#[cfg(unix)]
#[test]
fn a_check_gets_the_chance_to_clean_up_at_the_deadline() {
    let project = Case::new("pytest");
    project.declare(&json!({"timeout_s": 1}));
    let end = "trap 'echo done > ../cleaned; exit 0' TERM\nwhile :; do /bin/sleep 0.1; done";
    project.tool("2 passed in 0.01s\n", "", end);
    let r = project.run(4);
    assert_eq!(r["status"], "timeout", "{r}");
    assert_eq!(fs::read_to_string(project.at("cleaned")).unwrap(), "done\n");
}

#[cfg(unix)]
#[test]
fn a_signal_to_the_console_ends_the_whole_group() {
    for (kind, name) in [("-INT", "SIGINT"), ("-TERM", "SIGTERM")] {
        let project = Case::new("pytest");
        project.tool("2 passed in 0.01s\n", "", STUBBORN);
        let console = project.start("run", &project.request(), &[]);
        let grandchild = wait_for(&project.at("grandchild"));
        assert!(signal(kind, &console.id().to_string()));
        let r = reply(console, 4);
        let alive = signal("-0", &grandchild);
        signal("-KILL", &grandchild);
        assert!(!alive, "the grandchild outlived the run: {r}");
        assert_eq!([&r["status"], &r["ended_by"]], ["cancelled", name], "{r}");
        assert_eq!(project.show(&Value::Null, 0)["result"], r);
    }
}

#[test]
fn a_cut_stream_cannot_hide_the_summary() {
    let noise = "x".repeat(99) + "\n";
    let noise = noise.repeat(50_000);
    let green = "2 passed in 0.01s\n";
    for (adapter, out, err, status, code) in [
        (
            "pytest",
            noise.clone() + green,
            String::new(),
            "output-cut",
            4,
        ),
        (
            "pytest",
            green.to_owned() + &noise,
            String::new(),
            "output-cut",
            4,
        ),
        ("pytest", green.to_owned(), noise.clone(), "passed", 0),
        ("pytest", noise.clone(), green.to_owned(), "output-cut", 4),
        ("unittest", noise.clone(), String::new(), "output-cut", 4),
        ("flutter", noise.clone(), String::new(), "output-cut", 4),
        ("validator", noise.clone(), String::new(), "passed", 0),
    ] {
        let project = Case::new(adapter);
        project.tool(&out, &err, "exit 0");
        let r = project.run(code);
        assert_eq!(r["status"], status, "{}", r["logs"]);
        for (key, text) in [("stdout", &out), ("stderr", &err)] {
            let log = &r["logs"][key];
            assert_eq!(log["bytes"], text.len());
            assert_eq!(log["cut"], text.len() > 4 * 1024 * 1024, "{key}: {log}");
            assert!(fs::metadata(log["path"].as_str().unwrap()).unwrap().len() <= 4 * 1024 * 1024);
        }
    }
}

#[test]
fn a_message_is_redacted_before_it_is_cut() {
    let project = Case::new("pytest");
    let secret = "s3cr3t".repeat(500);
    let body = format!(
        "=== FAILURES ===\n___ test_x ___\n{}\nE   password=\"{secret}\"\n",
        "E   context\n".repeat(300)
    );
    project.tool(&format!("{body}=== 1 failed in 0.01s ===\n"), "", "exit 1");
    let r = project.run(1);
    let text = r["failures"][0]["text"].as_str().unwrap();
    assert!(
        text.contains("[REDACTED]") && !text.contains("s3cr3t"),
        "{text}"
    );
    assert_eq!(text.chars().count(), 2048);
    let log = fs::read_to_string(r["logs"]["stdout"]["path"].as_str().unwrap()).unwrap();
    assert!(log.contains(&secret));
}

#[test]
fn a_later_flutter_error_does_not_push_out_the_first() {
    let project = Case::new("flutter");
    let report = stream(&cases(), &json!(["@flutter-load"]), &project.root);
    // The second error of a file that does not compile holds only a stack of the tool.
    let frame = "_RawReceivePort._handleMessage";
    assert_eq!(report.matches(frame).count(), 1);
    project.tool(&report.replace(frame, &"x".repeat(2048)), "", "exit 1");
    let r = project.run(1);
    let text = r["failures"][0]["text"].as_str().unwrap();
    assert!(text.contains("Undefined name 'total'"), "{text}");
}

#[test]
fn credentials_of_the_caller_do_not_reach_the_child() {
    let project = Case::new("validator");
    project.tool("", "", "/usr/bin/env");
    let secret = [
        "DEMO_TOKEN",
        "PGPASSWORD",
        "demo_api_key",
        "SAMPLE_CREDENTIALS",
        "DEMO_ACCESS_KEY",
        "SECRET_FILE",
    ];
    let mut env: Vec<_> = secret.iter().map(|name| (*name, "hunter2")).collect();
    env.push(("DEMO_PLAIN", "visible"));
    let r = reply(project.start("run", &project.request(), &env), 0);
    let log = fs::read_to_string(r["logs"]["stdout"]["path"].as_str().unwrap()).unwrap();
    assert!(
        log.contains("DEMO_PLAIN=visible\n") && log.contains("PATH="),
        "{log}"
    );
    assert!(!log.contains("hunter2"), "{log}");
    let removed: BTreeSet<_> = serde_json::from_value(r["env_removed"].clone()).unwrap();
    assert_eq!(removed, secret.map(str::to_owned).into());
}

#[test]
fn two_runs_at_the_same_time_keep_their_own_private_records() {
    let project = Case::new("validator");
    project.tool("same\n", "", "/bin/sleep 0.3");
    let request = project.request();
    let both = [(); 2].map(|()| project.start("run", &request, &[]));
    let ids = both.map(|child| reply(child, 0)["run"].as_str().unwrap().to_owned());
    assert_eq!(names(&project.runs()), ids.clone().into());
    #[cfg(unix)]
    for folder in [&project.runs(), &project.at("tmp").join("mir-test-runs")] {
        assert_eq!(mode(folder), 0o700);
    }
    for id in ids {
        let run = project.runs().join(id);
        let files = names(&run);
        assert_eq!(
            files,
            ["result.json", "stderr.log", "stdout.log"]
                .map(str::to_owned)
                .into()
        );
        #[cfg(unix)]
        {
            assert_eq!(mode(&run), 0o700);
            assert!(files.iter().all(|file| mode(&run.join(file)) == 0o600));
        }
    }
}

#[test]
fn a_shared_record_directory_is_refused_before_the_start() {
    for link in [false, true] {
        let project = Case::new("validator");
        let base = project.at("tmp").join("mir-test-runs");
        if link {
            fs::create_dir(project.at("elsewhere")).unwrap();
            #[cfg(unix)]
            std::os::unix::fs::symlink(project.at("elsewhere"), &base).unwrap();
            #[cfg(windows)]
            std::os::windows::fs::symlink_dir(project.at("elsewhere"), &base).unwrap();
        } else {
            fs::create_dir(&base).unwrap();
            // On Windows it has the rights of the folder above.
            #[cfg(unix)]
            fs::set_permissions(&base, fs::Permissions::from_mode(0o777)).unwrap();
        }
        assert_eq!(project.run(3)["reason"], "record-unsafe");
        assert!(!project.at("ran").exists() && names(&base).is_empty());
    }
}

#[test]
fn show_reads_the_record_and_runs_nothing() {
    let project = Case::new("validator");
    let refuse = |run: Value, code, reason: &str| {
        let r = project.show(&run, code);
        assert_eq!([&r["op"], &r["reason"]], ["show", reason], "{r}");
    };
    refuse(Value::Null, 3, "unknown-run");
    assert!(names(&project.at("tmp")).is_empty());
    let first = project.run(0);
    let second = project.run(0);
    fs::remove_file(project.at("ran")).unwrap();
    let shown = project.show(&Value::Null, 0);
    assert_eq!(shown["result"], second);
    assert_eq!(
        [&shown["contract_changed"], &shown["newer_unfinished"]],
        [&json!(false), &json!(0)]
    );
    assert_eq!(project.show(&first["run"], 0)["result"], first);
    refuse(json!("0".repeat(32)), 3, "unknown-run");
    for bad in [
        json!("../demo"),
        json!("ABCDEF0123456789ABCDEF0123456789"),
        json!(1),
    ] {
        refuse(bad, 2, "invalid-request");
    }
    // A console that was killed leaves a directory without a result.
    let newest = "f".repeat(32);
    fs::create_dir(project.runs().join(&newest)).unwrap();
    refuse(json!(newest), 4, "unfinished-run");
    let shown = project.show(&Value::Null, 0);
    assert_eq!(
        [&shown["result"], &shown["newer_unfinished"]],
        [&second, &json!(1)]
    );
    // A second checkout with the same project name has its own newest run.
    let mut other = second.clone();
    other["root"] = json!("/work/other");
    other["run"] = json!("e".repeat(32));
    fs::create_dir(project.runs().join("e".repeat(32))).unwrap();
    fs::write(
        project.runs().join("e".repeat(32)).join("result.json"),
        other.to_string(),
    )
    .unwrap();
    assert_eq!(project.show(&Value::Null, 0)["result"], second);
    project.declare(&json!({"adapter":"validator","timeout_s":59}));
    assert_eq!(project.show(&second["run"], 0)["contract_changed"], true);
    fs::write(first["logs"]["stderr"]["path"].as_str().unwrap(), "edited").unwrap();
    refuse(first["run"].clone(), 4, "log-changed");
    fs::remove_file(second["logs"]["stdout"]["path"].as_str().unwrap()).unwrap();
    refuse(second["run"].clone(), 4, "log-changed");
    assert!(!project.at("ran").exists());
}

#[test]
fn the_newest_twenty_runs_stay_and_only_own_directories_go() {
    let project = Case::new("validator");
    let real = project.run(0)["run"].as_str().unwrap().to_owned();
    let copy = |name: &str| {
        let dir = project.runs().join(name);
        fs::create_dir(&dir).unwrap();
        for file in names(&project.runs().join(&real)) {
            fs::copy(project.runs().join(&real).join(&file), dir.join(&file)).unwrap();
        }
        dir
    };
    let old: Vec<_> = (1..=20).map(|n| format!("{n:032x}")).collect();
    old.iter().for_each(|name| drop(copy(name)));
    // Older than every run, but not made by this tool.
    fs::write(copy(&"0".repeat(32)).join("notes.txt"), "keep").unwrap();
    copy("notes");
    let newest = project.run(0)["run"].as_str().unwrap().to_owned();
    let mut expected: BTreeSet<_> = old[2..].iter().cloned().collect();
    expected.extend([real, newest, "0".repeat(32), "notes".into()]);
    assert_eq!(names(&project.runs()), expected);
    assert!(
        project
            .runs()
            .join("0".repeat(32))
            .join("result.json")
            .exists()
    );
}

#[test]
fn a_run_without_a_child_or_a_record_does_not_pass() {
    let project = Case::new("validator");
    executable::write(project.program("tool"), "#!/absent/interpreter\n").unwrap();
    assert_eq!(project.run(4)["reason"], "spawn-failed");
    assert!(names(&project.runs()).is_empty() && !project.at("ran").exists());
    project.tool("", "", "/bin/chmod 500 \"$TMPDIR\"/mir-test-runs/demo/*");
    let r = project.run(4);
    assert_eq!(
        [&r["status"], &r["exit"]],
        [&json!("not-recorded"), &json!(0)]
    );
}

#[test]
fn an_unfinished_run_of_another_console_is_not_removed() {
    let project = Case::new("validator");
    // It makes the directories with their rights.
    project.run(0);
    let now = std::time::UNIX_EPOCH.elapsed().unwrap().as_millis();
    let id = |ms: u128| format!("{ms:012x}{}", "0".repeat(20));
    // Twenty newer runs push both unfinished ones out of the newest twenty.
    for n in 1..=20 {
        let dir = project.runs().join(id(now + 3_600_000 + n));
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("result.json"), "{}").unwrap();
    }
    let (live, dead) = (id(now - 10_000), id(now - 3 * 3_600_000));
    for name in [&live, &dead] {
        fs::create_dir(project.runs().join(name)).unwrap();
    }
    let r = project.run(0);
    let left = names(&project.runs());
    assert!(left.contains(&live) && !left.contains(&dead), "{left:?}");
    assert!(left.contains(r["run"].as_str().unwrap()));
}
