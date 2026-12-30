//! Run each launcher fixture beside disposable links to the executables.
#![cfg(unix)]

#[path = "support/executable.rs"]
mod executable;
#[path = "support/guard_answer.rs"]
mod guard_answer;
#[path = "support/refusal_text.rs"]
mod refusal_text;
#[path = "support/shared_program.rs"]
mod shared_program;

use handoff_packet::{
    guard_launcher::{self, Outcome, Record},
    guard_supply_state::{Facts, Pins, ScopeKey, Token},
    user_runtime_install::sha256_bytes,
};
use serde::Deserialize;
use serde_json::json;
use std::{
    collections::BTreeMap,
    env, fs,
    io::{self, Read, Seek, Write},
    os::{
        fd::{AsFd, OwnedFd},
        unix::{
            fs::{MetadataExt, PermissionsExt, symlink},
            net::UnixStream,
        },
    },
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Output, Stdio},
    sync::{Mutex, MutexGuard, PoisonError},
    thread,
    time::{Duration, Instant},
};

const LAUNCHER: &str = env!("CARGO_BIN_EXE_guard-launcher");
const WORKER: &str = env!("CARGO_BIN_EXE_project-hooks");
const WATCHDOG: Duration = Duration::from_secs(12);
const FIXTURE: &str = include_str!("fixtures/guard-launcher/outcomes.json");
const DIGEST: &str = "0714800c986f2526ec3737dd61819d9bdac8b0ae9040529e0623f69051a9d232";
/// The smallest budget whose writer cutoff (budget less half the reserve)
/// still leaves the record writer its full allowance after a worker timeout.
const TIMEOUT_BUDGET_MS: u64 = 2_000;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Fixture {
    schema_version: u8,
    default_ms: u64,
    max_reserve_ms: u64,
    budget_ms: u64,
    reserve_ms: u64,
    handoff_slack_ms: u64,
    cases: Vec<Case>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Case {
    id: String,
    group: String,
    body: Option<String>,
    class: String,
    reason: Option<String>,
    stage: Option<String>,
}

#[derive(Deserialize)]
struct Protocol {
    argv: Vec<String>,
    handshake: String,
    admitted_setup: BTreeMap<PathBuf, String>,
    cases: Vec<WorkerCase>,
}

#[derive(Deserialize)]
struct WorkerCase {
    id: String,
    admitted: bool,
    stdin: String,
    verdict: Expected,
}

#[derive(Deserialize)]
struct Expected {
    status: i32,
    stdout: String,
    stderr: String,
}

fn fixture() -> Fixture {
    serde_json::from_str(FIXTURE).unwrap()
}

fn protocol() -> Protocol {
    serde_json::from_str(&refusal_text::current(include_str!(
        "fixtures/guard-worker/cases.json"
    )))
    .unwrap()
}

/// One scenario at a time. The writer syncs its file before the row is visible, and a sync
/// waits for what the whole disk has to write: the programs that the scenarios beside it copy
/// at the same time used up its allowance on Linux.
static ALONE: Mutex<()> = Mutex::new(());

/// A test must not hold two of these: the second waits for the first.
struct Scratch {
    _temp: tempfile::TempDir,
    project: PathBuf,
    bin: PathBuf,
    state: PathBuf,
    _alone: MutexGuard<'static, ()>,
}

impl Scratch {
    fn new() -> Self {
        let alone = ALONE.lock().unwrap_or_else(PoisonError::into_inner);
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let project = root.join("project");
        let bin = root.join("bin");
        let state = root.join("state");
        for dir in [&project, &bin, &state] {
            fs::create_dir(dir).unwrap();
        }
        shared_program::link(LAUNCHER, bin.join("guard-launcher"));
        shared_program::link(env::current_exe().unwrap(), bin.join("fixture-runner"));
        // A new executable pays a one-time start cost the first time it runs, which can use
        // up the record writer's allowance. The registered command starts the launcher with
        // this argument before every guard run, so an installed writer never pays it.
        let warmed = Command::new(bin.join("guard-launcher"))
            .arg("--mir-warmup")
            .env_clear()
            .status()
            .unwrap();
        assert!(warmed.success());
        // The bytes of a new copy are on the disk before a run is measured, as those of an
        // installed launcher are.
        #[cfg(target_os = "linux")]
        for program in ["guard-launcher", "fixture-runner"] {
            fs::File::open(bin.join(program))
                .unwrap()
                .sync_all()
                .unwrap();
        }
        Self {
            _temp: temp,
            project,
            bin,
            state,
            _alone: alone,
        }
    }

    fn install_case(&self, case: &Case) {
        let Some(body) = &case.body else { return };
        let marker = protocol().handshake;
        let script = format!(
            "#!/bin/sh\nmarker='{}'\nmark() {{ printf '%s\\n' \"$marker\"; }}\n{body}\n",
            marker.trim_end_matches('\n')
        );
        let path = self.bin.join("project-hooks");
        executable::write(&path, script).unwrap();
        if case.id != "non-executable" {
            fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
        }
        if case.id.ends_with("-overflow") {
            fs::write(self.project.join("flood"), vec![0; 1_048_577]).unwrap();
        }
    }

    fn admit(&self, protocol: &Protocol) {
        for (path, text) in &protocol.admitted_setup {
            let path = self.project.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
    }

    fn command(&self, name: &str) -> Command {
        let mut command = Command::new(self.bin.join(name));
        command
            .env_clear()
            .env("HOME", &self.project)
            .env(
                "MIR_CAPABILITY_HOME",
                self.project.with_file_name("capabilities"),
            )
            .env("TMPDIR", &self.project)
            .env(
                "MIR_CAPABILITY_HOME",
                self.project.with_file_name("capabilities"),
            )
            .env("CLAUDE_PROJECT_DIR", &self.project)
            .env("LC_ALL", "C")
            .env("PATH", "")
            .current_dir(&self.project);
        command
    }

    fn runner(&self, budget_ms: u64) -> Command {
        let mut command = self.command("fixture-runner");
        command
            .args(["--ignored", "--exact", "fixture_runner"])
            .env("FIXTURE_STATE", &self.state)
            .env("FIXTURE_BUDGET", budget_ms.to_string());
        command
    }

    fn run(&self, input: &[u8], budget_ms: u64) -> (i32, Vec<u8>, Vec<u8>) {
        let output = invoke(&mut self.runner(budget_ms), input);
        assert!(output.status.success(), "{output:?}");
        let status = fs::read_to_string(self.project.join("status"))
            .unwrap()
            .parse()
            .unwrap();
        let stdout = fs::read(self.project.join("stdout")).unwrap();
        let stderr = fs::read(self.project.join("stderr")).unwrap();
        (status, stdout, stderr)
    }

    fn duration(&self) -> Duration {
        let millis = fs::read_to_string(self.project.join("duration-ms"))
            .unwrap()
            .parse()
            .unwrap();
        Duration::from_millis(millis)
    }

    fn row_written(&self) -> bool {
        let facts = facts(&self.state);
        let snapshot = handoff_packet::guard_supply_state::read(&facts).unwrap();
        !snapshot.scopes.is_empty()
    }

    // Timing margin: the writer has the production allowance (250 ms after a
    // failure) to start, lock, write and sync; tests cannot widen it.
    fn assert_row(&self, case: &Case) {
        let facts = facts(&self.state);
        let snapshot = handoff_packet::guard_supply_state::read(&facts).unwrap();
        let [scope] = snapshot.scopes.as_slice() else {
            panic!("{}: {snapshot:?}", case.id)
        };
        let [row] = scope.rows.as_slice() else {
            panic!("{scope:?}")
        };
        let row = serde_json::to_value(row).unwrap();
        assert_eq!(row["class"], case.class, "{}", case.id);
        assert_eq!(
            row["reason"],
            case.reason.as_deref().unwrap(),
            "{}",
            case.id
        );
        assert_eq!(row["stage"], case.stage.as_deref().unwrap(), "{}", case.id);
        assert_eq!(row["source"], "launcher", "{}", case.id);
        assert_eq!(row["count"], 1, "{}", case.id);
    }
}

fn recorded_case(id: &str) -> Case {
    fixture()
        .cases
        .into_iter()
        .find(|case| case.id == id)
        .unwrap()
}

// A loaded host can use up the writer's allowance before the row is durable;
// the launcher then ends the writer and no row lands, which is its contract.
// The allowance itself is never widened here: the scenario runs again in a
// fresh scratch, each run asserts its own verdict and time bounds, and the
// row must land in one of `ROW_ATTEMPTS` runs. A run without a row that was over before the
// allowance is no load: the writer ended by itself, and that is a failure at once.
const ROW_ATTEMPTS: usize = 3;

fn recorded(case: &Case, scenario: impl Fn() -> Scratch) -> Scratch {
    for attempt in 1..=ROW_ATTEMPTS {
        let scratch = scenario();
        if scratch.row_written() {
            scratch.assert_row(case);
            return scratch;
        }
        let took = scratch.duration();
        assert!(
            took >= guard_launcher::WRITER_ALLOWANCE - Duration::from_millis(10),
            "{}: no row, and the writer ended by itself after at most {took:?}",
            case.id
        );
        // Written past the test harness capture: a passing run also shows how often a host
        // used up the allowance.
        let _ = io::Write::write_all(
            &mut io::stderr(),
            format!(
                "{}: run {attempt} of {ROW_ATTEMPTS}: the writer's allowance ended before the row ({took:?})\n",
                case.id
            )
            .as_bytes(),
        );
    }
    panic!("{}: no row in {ROW_ATTEMPTS} runs", case.id)
}

fn watched(child: &mut Child, budget: Duration) -> io::Result<ExitStatus> {
    let began = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        if began.elapsed() >= budget {
            child.kill()?;
            child.wait()?;
            return Err(io::ErrorKind::TimedOut.into());
        }
        thread::sleep(Duration::from_millis(2));
    }
}

fn invoke(command: &mut Command, input: &[u8]) -> Output {
    let mut payload = tempfile::tempfile().unwrap();
    payload.write_all(input).unwrap();
    payload.rewind().unwrap();
    invoke_source(command, payload)
}

fn invoke_source(command: &mut Command, payload: fs::File) -> Output {
    let mut stdout = tempfile::tempfile().unwrap();
    let mut stderr = tempfile::tempfile().unwrap();
    let mut child = command
        .stdin(payload)
        .stdout(stdout.try_clone().unwrap())
        .stderr(stderr.try_clone().unwrap())
        .spawn()
        .unwrap();
    let status = watched(&mut child, WATCHDOG).unwrap();
    stdout.rewind().unwrap();
    stderr.rewind().unwrap();
    let mut output = Output {
        status,
        stdout: Vec::new(),
        stderr: Vec::new(),
    };
    stdout.read_to_end(&mut output.stdout).unwrap();
    stderr.read_to_end(&mut output.stderr).unwrap();
    output
}

fn facts(path: &Path) -> Facts<'_> {
    Facts {
        state_root: path,
        account_uid: fs::metadata(path).unwrap().uid(),
        host_id: Token::new("test-host").unwrap(),
        account_id: Token::new("test-account").unwrap(),
        lock_wait: Duration::from_secs(5),
    }
}

#[test]
#[ignore = "subprocess entry; requires a synthetic state root"]
fn fixture_runner() {
    let state = PathBuf::from(env::var_os("FIXTURE_STATE").unwrap());
    let budget = Duration::from_millis(env::var("FIXTURE_BUDGET").unwrap().parse().unwrap());
    let key: ScopeKey = serde_json::from_value(json!({
        "cli": "codex", "entry_class": "clean-settings", "release_id": "test-release"
    }))
    .unwrap();
    let pins: Pins = serde_json::from_value(json!({
        "target": "test-target", "cli_version": "1.0.0",
        "release_commit": "1".repeat(40), "expected_package": "2".repeat(64),
        "expected_native": "3".repeat(64), "registration": "4".repeat(64),
        "marker_version": "v1"
    }))
    .unwrap();
    let record = Record {
        facts: facts(&state),
        key,
        pins,
    };
    let silent = env::var_os("FIXTURE_SILENT_SOURCE").map(|_| UnixStream::pair().unwrap());
    let (input, mut writer) = match silent {
        Some((reader, writer)) => (fs::File::from(OwnedFd::from(reader)), Some(writer)),
        None => (
            fs::File::from(io::stdin().as_fd().try_clone_to_owned().unwrap()),
            None,
        ),
    };
    let started = Instant::now();
    let outcome = guard_launcher::supervise(input, budget, Some(record));
    // The supervisor's time ends here. The marker files below are this fixture's own
    // writes: on a volume busy with syncs one file creation can take longer than the
    // handoff slack, which is not the launcher's time.
    let elapsed = started.elapsed();
    let (status, stdout, stderr) = match outcome {
        Outcome::Verdict(verdict) => (verdict.status, verdict.stdout, verdict.stderr),
        Outcome::SupplyFailure(failure) => {
            fs::write("failure", format!("{:?}", failure.class)).unwrap();
            (0, Vec::new(), Vec::new())
        }
    };
    // -1 (no child at all) once every worker and writer has been reaped; a
    // child pid or 0 means one is still live or a zombie.
    // SAFETY: a null status pointer is allowed and WNOHANG never blocks.
    let unreaped = unsafe { libc::waitpid(-1, std::ptr::null_mut(), libc::WNOHANG) };
    fs::write("unreaped", unreaped.to_string()).unwrap();
    if let Some(writer) = &mut writer {
        assert_eq!(
            writer.write(b"x").unwrap_err().kind(),
            io::ErrorKind::BrokenPipe
        );
    }
    fs::write("duration-ms", elapsed.as_millis().to_string()).unwrap();
    fs::write("status", status.to_string()).unwrap();
    fs::write("stdout", stdout).unwrap();
    fs::write("stderr", stderr).unwrap();
}

fn failures(fixture: &Fixture) {
    for case in fixture.cases.iter().filter(|case| case.group == "failure") {
        let scratch = recorded(case, || {
            let scratch = Scratch::new();
            scratch.admit(&protocol());
            scratch.install_case(case);
            assert_eq!(
                scratch.run(b"{}", fixture.budget_ms),
                (0, vec![], vec![]),
                "{}",
                case.id
            );
            scratch
        });
        let output = invoke(&mut scratch.command("guard-launcher"), b"{}");
        assert_eq!(output.status.code(), Some(0), "{}", case.id);
        assert!(
            output.stdout.is_empty() && output.stderr.is_empty(),
            "{}",
            case.id
        );
    }
}

#[test]
fn guard_launch_fails_open_and_records() {
    failures(&fixture());
}

fn still_running(pid: libc::pid_t) -> bool {
    // SAFETY: signal zero only tests existence. The PID comes from a worker
    // that this fixture started, or from its explicitly spawned descendant.
    let result = unsafe { libc::kill(pid, 0) };
    result == 0 || std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
}

fn timeouts(fixture: &Fixture) {
    // From 2 s up the reserve is at its 500 ms cap: the worker's deadline is
    // 250 ms before the writer cutoff, the full allowance, as at 7.5 s.
    let budget_ms = fixture.budget_ms.max(TIMEOUT_BUDGET_MS);
    let reserve_ms =
        u64::try_from(guard_launcher::record_reserve(Duration::from_millis(budget_ms)).as_millis())
            .unwrap();
    for case in fixture.cases.iter().filter(|case| case.group == "timeout") {
        recorded(case, || {
            let scratch = Scratch::new();
            scratch.admit(&protocol());
            scratch.install_case(case);
            let input = if case.id == "blocked-input" {
                vec![b'x'; 2 * 1024 * 1024]
            } else {
                b"{}".to_vec()
            };
            let started = Instant::now();
            let outcome = scratch.run(&input, budget_ms);
            let elapsed = scratch.duration();
            let pid = fs::read_to_string(scratch.project.join("ready")).unwrap();
            let pid = pid.trim().parse::<libc::pid_t>().unwrap();
            let reap_limit = Instant::now() + Duration::from_millis(100);
            while still_running(pid) && Instant::now() < reap_limit {
                thread::sleep(Duration::from_millis(2));
            }
            let survived = still_running(pid);
            if survived {
                // The synthetic worker has a finite lifetime, including in the group-kill mutant.
                let cleanup = started + Duration::from_secs(4);
                while still_running(pid) && Instant::now() < cleanup {
                    thread::sleep(Duration::from_millis(20));
                }
            }
            assert!(!survived, "{} left a live process {pid}", case.id);
            // The writer ends by the budget less half its reserve.
            let writer_end = budget_ms - reserve_ms / 2;
            assert!(
                elapsed < Duration::from_millis(writer_end + fixture.handoff_slack_ms),
                "{}: {elapsed:?}",
                case.id
            );
            assert_eq!(outcome, (0, vec![], vec![]), "{}", case.id);
            eprintln!("{}: inner {elapsed:?}", case.id);
            assert_eq!(
                fs::read_to_string(scratch.project.join("failure")).unwrap(),
                "Timeout"
            );
            scratch
        });
    }
}

#[test]
fn guard_timeout_records_within_writer_allocation() {
    timeouts(&fixture());
}

fn verify_verdict(
    scratch: &Scratch,
    input: &[u8],
    budget: u64,
    expected: (i32, Vec<u8>, Vec<u8>),
    label: &str,
) {
    let cli = invoke(&mut scratch.command("guard-launcher"), input);
    assert_eq!(
        (cli.status.code().unwrap(), cli.stdout, cli.stderr),
        expected,
        "{label} (CLI)"
    );
    assert_eq!(scratch.run(input, budget), expected, "{label} (library)");
    assert!(
        fs::read_dir(&scratch.state).unwrap().next().is_none(),
        "{label}: verdict touched state"
    );
}

fn verdicts(fixture: &Fixture) {
    let protocol = protocol();
    for case in &protocol.cases {
        let scratch = Scratch::new();
        shared_program::link(WORKER, scratch.bin.join("project-hooks"));
        if case.admitted {
            scratch.admit(&protocol);
        }
        let direct = invoke(
            scratch.command("project-hooks").args(&protocol.argv),
            case.stdin.as_bytes(),
        );
        let stdout = direct
            .stdout
            .strip_prefix(protocol.handshake.as_bytes())
            .unwrap();
        let stderr = std::str::from_utf8(&direct.stderr).unwrap();
        assert_eq!(
            (
                direct.status.code().unwrap(),
                stdout,
                // The frozen verdict is older than the last line of a refusal.
                guard_answer::without_hint(stderr)
            ),
            (
                case.verdict.status,
                case.verdict.stdout.as_bytes(),
                case.verdict.stderr.as_str()
            ),
            "{}",
            case.id
        );
        let expected = (
            case.verdict.status,
            case.verdict.stdout.as_bytes().to_vec(),
            direct.stderr,
        );
        verify_verdict(
            &scratch,
            case.stdin.as_bytes(),
            fixture.budget_ms,
            expected,
            &case.id,
        );
    }
    for case in fixture.cases.iter().filter(|case| case.group == "verdict") {
        let scratch = Scratch::new();
        scratch.admit(&protocol);
        scratch.install_case(case);
        if case.id == "event-bound" {
            let mut input = vec![b'x'; 16 * 1024 * 1024];
            verify_verdict(
                &scratch,
                &input,
                fixture.budget_ms,
                (0, b"16777216\n".to_vec(), Vec::new()),
                &case.id,
            );
            input.push(b'x');
            verify_verdict(
                &scratch,
                &input,
                fixture.budget_ms,
                (2, Vec::new(), read_refusal()),
                &case.id,
            );
            continue;
        }
        let binary = b"\0\xff\n"
            .repeat(349_525)
            .into_iter()
            .chain([0])
            .collect::<Vec<_>>();
        fs::write(scratch.project.join("event.expected"), &binary).unwrap();
        verify_verdict(
            &scratch,
            b"{}",
            fixture.budget_ms,
            (2, binary, b"err\0\xff".to_vec()),
            &case.id,
        );
    }
}

#[test]
fn guard_verdict_is_relayed_exactly() {
    verdicts(&fixture());

    let protocol = protocol();
    let delegation = protocol
        .cases
        .iter()
        .find(|case| case.id == "delegation-denial")
        .unwrap();
    let scratch = Scratch::new();
    scratch.admit(&protocol);
    scratch.install_case(&recorded_case("linked-launcher"));
    verify_verdict(
        &scratch,
        delegation.stdin.as_bytes(),
        fixture().budget_ms,
        (0, b"installed".to_vec(), Vec::new()),
        "healthy worker handles delegation",
    );
}

#[test]
fn guard_supply_failure_keeps_delegation_denial() {
    let fixture = fixture();
    let case = fixture
        .cases
        .iter()
        .find(|case| case.id == "delegation-denial-on-failure")
        .unwrap();
    let protocol = protocol();
    let delegation = protocol
        .cases
        .iter()
        .find(|case| case.id == "delegation-denial")
        .unwrap();
    recorded(case, || {
        let scratch = Scratch::new();
        scratch.admit(&protocol);
        scratch.install_case(case);
        let outcome = scratch.run(delegation.stdin.as_bytes(), fixture.budget_ms);
        assert_eq!(
            outcome,
            (2, vec![], delegation.verdict.stderr.as_bytes().to_vec())
        );
        scratch
    });
}

fn locked(fixture: &Fixture) {
    for case in fixture.cases.iter().filter(|case| case.group == "locked") {
        let scratch = Scratch::new();
        scratch.admit(&protocol());
        scratch.install_case(case);
        let root = fs::File::open(&scratch.state).unwrap();
        root.try_lock().unwrap();
        assert_eq!(scratch.run(b"{}", fixture.budget_ms), (0, vec![], vec![]));
        assert!(
            scratch.duration()
                < Duration::from_millis(fixture.budget_ms + fixture.handoff_slack_ms)
        );
        drop(root);
        assert!(
            fs::read_dir(&scratch.state).unwrap().next().is_none(),
            "{}",
            case.id
        );
    }
}

#[test]
fn guard_launcher_fixtures_are_consumed() {
    assert_eq!(sha256_bytes(FIXTURE.as_bytes()), DIGEST);
    let fixture = fixture();
    assert_eq!(fixture.schema_version, 1);
    assert_eq!(
        guard_launcher::DEFAULT_BUDGET.as_millis(),
        u128::from(fixture.default_ms)
    );
    assert_eq!(
        guard_launcher::record_reserve(guard_launcher::DEFAULT_BUDGET).as_millis(),
        u128::from(fixture.max_reserve_ms)
    );
    assert_eq!(
        guard_launcher::record_reserve(Duration::from_millis(fixture.budget_ms)).as_millis(),
        u128::from(fixture.reserve_ms)
    );
    assert_eq!(fixture.cases.len(), 23);
    for case in &fixture.cases {
        match case.group.as_str() {
            "failure" | "timeout" | "verdict" | "locked" | "repair" => {}
            group => panic!("unknown fixture group: {group}"),
        }
    }
    // The other groups have a test of their own.
    locked(&fixture);
}

#[test]
fn guard_refusal_survives_held_pipe() {
    let case = recorded_case("refusal-with-held-pipe");
    let scratch = Scratch::new();
    scratch.install_case(&case);
    let protocol = protocol();
    scratch.admit(&protocol);
    let refusal = protocol
        .cases
        .iter()
        .find(|case| case.id == "guard-refusal")
        .unwrap();
    fs::write(scratch.project.join("refusal"), &refusal.verdict.stderr).unwrap();
    assert_eq!(
        scratch.run(refusal.stdin.as_bytes(), fixture().budget_ms),
        (2, vec![], refusal.verdict.stderr.as_bytes().to_vec())
    );
    thread::sleep(Duration::from_secs(2));
    assert!(!scratch.project.join("descendant-survived").exists());
}

#[test]
fn guard_drops_silent_source_on_return() {
    let scratch = Scratch::new();
    scratch.admit(&protocol());
    scratch.install_case(&recorded_case("silent-source"));
    let output = invoke(
        scratch
            .runner(fixture().budget_ms)
            .env("FIXTURE_SILENT_SOURCE", "1"),
        b"",
    );
    assert!(output.status.success(), "{output:?}");
    assert!(!scratch.project.join("failure").exists());
}

fn read_refusal() -> Vec<u8> {
    b"[PreToolUse BLOCK] PreToolUse payload unreadable or exceeds 16777216 bytes\n".to_vec()
}

#[test]
fn guard_refuses_unreadable_source() {
    let scratch = Scratch::new();
    scratch.admit(&protocol());
    shared_program::link(WORKER, scratch.bin.join("project-hooks"));
    let run = |command: &mut Command| {
        let mut child = command
            .stdin(fs::File::open(&scratch.project).unwrap())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        watched(&mut child, WATCHDOG).unwrap();
        let output = child.wait_with_output().unwrap();
        assert_eq!(output.stderr, read_refusal());
        output.status.code()
    };
    assert_eq!(
        run(scratch.command("project-hooks").args(protocol().argv)),
        Some(2)
    );
    assert_eq!(run(&mut scratch.command("guard-launcher")), Some(2));

    // Rust reopens a closed descriptor 0 as /dev/null at startup, so this
    // covers empty stdin and both entries must refuse with the same bytes.
    let closed = |command: &mut Command| {
        use std::os::unix::process::CommandExt;
        // SAFETY: close is async-signal-safe and only closes the child's descriptor 0.
        unsafe {
            command.pre_exec(|| {
                libc::close(0);
                Ok(())
            })
        };
        let mut child = command
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        watched(&mut child, WATCHDOG).unwrap();
        let output = child.wait_with_output().unwrap();
        (output.status.code(), output.stderr)
    };
    let direct = closed(scratch.command("project-hooks").args(protocol().argv));
    assert_eq!(direct.0, Some(2));
    assert_eq!(closed(&mut scratch.command("guard-launcher")), direct);
}

#[test]
fn guard_stalled_stdout_preserves_stderr_and_status() {
    let scratch = Scratch::new();
    scratch.admit(&protocol());
    scratch.install_case(&recorded_case("stalled-output"));
    fs::write(scratch.project.join("event.expected"), vec![0; 1_048_576]).unwrap();
    let mut child = scratch
        .command("guard-launcher")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let reader = thread::spawn(move || {
        let mut bytes = Vec::new();
        stderr.read_to_end(&mut bytes).unwrap();
        bytes
    });
    let status = watched(&mut child, WATCHDOG).unwrap();
    assert_eq!(status.code(), Some(2));
    assert_eq!(reader.join().unwrap(), b"independent stderr");
}

#[test]
fn guard_linked_launcher_selects_installed_sibling() {
    let scratch = Scratch::new();
    scratch.admit(&protocol());
    scratch.install_case(&recorded_case("linked-launcher"));
    let alias = scratch.project.join("alias");
    fs::create_dir(&alias).unwrap();
    symlink(
        scratch.bin.join("guard-launcher"),
        alias.join("guard-launcher"),
    )
    .unwrap();
    let decoy = alias.join("project-hooks");
    fs::write(
        &decoy,
        format!(
            "#!/bin/sh\nprintf '%s' '{}'; printf alias; exit 2\n",
            protocol().handshake
        ),
    )
    .unwrap();
    fs::set_permissions(decoy, fs::Permissions::from_mode(0o700)).unwrap();
    let result = invoke(
        &mut scratch.command(alias.join("guard-launcher").to_str().unwrap()),
        b"{}",
    );
    assert_eq!(
        (result.status.code(), result.stdout),
        (Some(0), b"installed".to_vec())
    );
}

#[test]
fn guard_record_meets_held_lock() {
    let fixture = fixture();
    let case = recorded_case("record-lock-released");
    recorded(&case, || {
        let scratch = Scratch::new();
        scratch.admit(&protocol());
        // Held: the writer waits on the lock until its allowance ends and
        // writes nothing.
        let root = fs::File::open(&scratch.state).unwrap();
        root.try_lock().unwrap();
        assert_eq!(scratch.run(b"{}", fixture.budget_ms), (0, vec![], vec![]));
        let held = scratch.duration();
        assert!(held >= guard_launcher::WRITER_ALLOWANCE / 2, "{held:?}");
        assert!(fs::read_dir(&scratch.state).unwrap().next().is_none());
        // Released: the same failure in the same scratch is written.
        drop(root);
        assert_eq!(scratch.run(b"{}", fixture.budget_ms), (0, vec![], vec![]));
        scratch
    });
}

// Replaces the sibling writer with a script. The fixture runner, not the
// installed launcher, runs the supervisor, so only the writer changes.
fn install_writer(scratch: &Scratch, body: &str) {
    let path = scratch.bin.join("guard-launcher");
    fs::remove_file(&path).unwrap(); // A link: the script gets a file of its own.
    executable::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

#[test]
fn guard_record_requires_sibling_writer() {
    let fixture = fixture();
    let scratch = Scratch::new();
    scratch.admit(&protocol());
    scratch.install_case(&recorded_case("absent"));
    fs::remove_file(scratch.bin.join("guard-launcher")).unwrap();
    assert_eq!(scratch.run(b"{}", fixture.budget_ms), (0, vec![], vec![]));
    assert_eq!(
        fs::read_to_string(scratch.project.join("failure")).unwrap(),
        "FailedLaunch"
    );
    assert!(fs::read_dir(&scratch.state).unwrap().next().is_none());
}

#[test]
fn guard_writer_killed_at_cutoff() {
    let fixture = fixture();
    let scratch = Scratch::new();
    scratch.admit(&protocol());
    install_writer(&scratch, "exec /bin/sleep 5");
    assert_eq!(scratch.run(b"{}", fixture.budget_ms), (0, vec![], vec![]));
    let elapsed = scratch.duration();
    // The supervisor waited for the writer up to its cutoff, then stopped it.
    assert!(
        elapsed >= guard_launcher::WRITER_ALLOWANCE / 2
            && elapsed
                < guard_launcher::WRITER_ALLOWANCE
                    + Duration::from_millis(fixture.handoff_slack_ms),
        "{elapsed:?}"
    );
    // The writer was killed and reaped before the supervisor returned: the
    // fixture process had no child left, live or zombie.
    assert_eq!(
        fs::read_to_string(scratch.project.join("unreaped")).unwrap(),
        "-1"
    );
    assert!(fs::read_dir(&scratch.state).unwrap().next().is_none());
}

#[test]
fn guard_writer_output_is_private() {
    // On a busy disk the writer can miss the production allowance of 250 ms, which tests cannot
    // widen. No try may show its output; one of them has to show that the writer ran to its end.
    assert!((0..3).any(|_| a_writer_stays_private()));
}

/// Whether the writer finished in time.
fn a_writer_stays_private() -> bool {
    let fixture = fixture();
    let scratch = Scratch::new();
    scratch.admit(&protocol());
    install_writer(
        &scratch,
        "printf '%s' \"$*\" > writer-args\n/bin/cat > writer-request\n\
         printf LEAK\nprintf LEAK >&2\n: > writer-done",
    );
    let output = invoke(&mut scratch.runner(fixture.budget_ms), b"{}");
    assert!(output.status.success(), "{output:?}");
    for stream in [&output.stdout, &output.stderr] {
        assert!(
            !stream.windows(4).any(|bytes| bytes == b"LEAK"),
            "{output:?}"
        );
    }
    assert_eq!(
        fs::read_to_string(scratch.project.join("status")).unwrap(),
        "0"
    );
    for name in ["stdout", "stderr"] {
        assert!(
            fs::read(scratch.project.join(name)).unwrap().is_empty(),
            "{name}"
        );
    }
    // Positive control: the writer started, saw EOF on stdin and finished.
    if !scratch.project.join("writer-done").exists() {
        return false;
    }
    assert_eq!(
        fs::read_to_string(scratch.project.join("writer-args")).unwrap(),
        "--mir-record-failure"
    );
    let request: serde_json::Value =
        serde_json::from_slice(&fs::read(scratch.project.join("writer-request")).unwrap()).unwrap();
    assert_eq!(request.as_object().unwrap().len(), 9, "{request}");
    assert_eq!(
        request["observation"].as_object().unwrap().len(),
        9,
        "{request}"
    );
    assert_eq!(request["state_root"], json!(scratch.state), "{request}");
    assert_eq!(request["observation"]["stage"], "launch", "{request}");
    let budget = request["budget_ms"].as_u64().unwrap();
    assert!((1..=250).contains(&budget), "{request}");
    assert!(
        request["lock_wait_ms"].as_u64().unwrap() <= budget,
        "{request}"
    );
    true
}

#[test]
fn guard_driver_watchdog_stops_hung_fixture() {
    let mut child = Command::new("/bin/sleep")
        .arg("3")
        .env_clear()
        .spawn()
        .unwrap();
    assert_eq!(
        watched(&mut child, Duration::from_millis(50))
            .unwrap_err()
            .kind(),
        io::ErrorKind::TimedOut
    );
    assert!(child.try_wait().unwrap().is_some());
}

#[test]
fn supervisor_denies_delegation_on_each_supply_failure() {
    let protocol = protocol();
    let denied = protocol
        .cases
        .iter()
        .find(|case| case.id == "delegation-denial")
        .unwrap();
    let allow = protocol
        .cases
        .iter()
        .find(|case| case.id == "allow")
        .unwrap();
    for id in [
        "absent",
        "non-executable",
        "wrong-handshake",
        "status-three",
        "ignores-term",
    ] {
        let scratch = Scratch::new();
        scratch.admit(&protocol);
        let mut case = recorded_case(id);
        let _hold = if id == "ignores-term" {
            let path = scratch.project.join("hold-open");
            assert!(
                Command::new("/usr/bin/mkfifo")
                    .arg(&path)
                    .env_clear()
                    .status()
                    .unwrap()
                    .success()
            );
            case.body = Some("mark; exec /bin/cat hold-open".into());
            Some(
                fs::File::options()
                    .read(true)
                    .write(true)
                    .open(path)
                    .unwrap(),
            )
        } else {
            None
        };
        scratch.install_case(&case);
        for event in [allow, denied] {
            let output = invoke(
                &mut scratch.command("guard-launcher"),
                event.stdin.as_bytes(),
            );
            assert_eq!(
                (
                    output.status.code(),
                    output.stdout.as_slice(),
                    output.stderr.as_slice()
                ),
                (
                    Some(event.verdict.status),
                    event.verdict.stdout.as_bytes(),
                    event.verdict.stderr.as_bytes()
                ),
                "{id}/{}",
                event.id
            );
        }
        if id == "absent" {
            let output = invoke(
                scratch
                    .command("guard-launcher")
                    .env("MIR_R3_FALLBACK", "1"),
                denied.stdin.as_bytes(),
            );
            assert_eq!(
                (output.status.code(), output.stdout, output.stderr),
                (Some(0), Vec::new(), Vec::new())
            );
        }
        assert!(fs::read_dir(&scratch.state).unwrap().next().is_none());
    }
}

fn install_decoy(scratch: &Scratch) {
    let mut case = recorded_case("linked-launcher");
    case.body = Some(": > worker-started; mark; exit 0".into());
    scratch.install_case(&case);
}

#[test]
fn supervisor_unadmitted_starts_no_worker() {
    let scratch = Scratch::new();
    install_decoy(&scratch);
    let mut input = tempfile::tempfile().unwrap();
    input.write_all(b"{").unwrap();
    input.rewind().unwrap();
    let output = invoke_source(
        &mut scratch.command("guard-launcher"),
        input.try_clone().unwrap(),
    );
    assert_eq!(
        (output.status.code(), output.stdout, output.stderr),
        (Some(0), vec![], vec![])
    );
    assert_eq!(input.stream_position().unwrap(), 0);
    assert!(!scratch.project.join("worker-started").exists());
}

#[test]
fn supervisor_matches_direct_entry_bytes() {
    let protocol = protocol();
    for case in &protocol.cases {
        let scratch = Scratch::new();
        if case.admitted {
            scratch.admit(&protocol);
        }
        shared_program::link(WORKER, scratch.bin.join("project-hooks"));
        let input = case.stdin.as_bytes();
        let direct = invoke(
            scratch
                .command("project-hooks")
                .args(["plugin", "pre-tool-use"]),
            input,
        );
        let supervised = invoke(&mut scratch.command("guard-launcher"), input);
        assert_eq!(
            (supervised.status, supervised.stdout, supervised.stderr),
            (direct.status, direct.stdout, direct.stderr),
            "{}",
            case.id
        );
    }

    // After normalization Agent is visible to the tool-name extractor,
    // while the raw stream scan stops at the NUL in the key.
    let scratch = Scratch::new();
    scratch.admit(&protocol);
    let input = b"1 {\"tool_\0name\":\"Agent\"}";
    let direct = invoke(
        scratch.command(WORKER).args(["plugin", "pre-tool-use"]),
        input,
    );
    assert_eq!(direct.status.code(), Some(2));
    assert_eq!(
        direct.stderr,
        handoff_packet::delegation_policy::MALFORMED.1.as_bytes()
    );
    let supervised = invoke(&mut scratch.command("guard-launcher"), input);
    assert_eq!(
        (supervised.status, supervised.stdout, supervised.stderr),
        (direct.status, direct.stdout, direct.stderr),
        "framed delegation with absent worker"
    );
}

#[test]
fn supervisor_read_cutoff_is_silent() {
    let protocol = protocol();
    let event = protocol
        .cases
        .iter()
        .find(|case| case.id == "delegation-denial")
        .unwrap();
    let scratch = Scratch::new();
    scratch.admit(&protocol);
    install_decoy(&scratch);
    let (source, mut writer) = UnixStream::pair().unwrap();
    writer.write_all(event.stdin.as_bytes()).unwrap();
    let mut child = scratch
        .command("guard-launcher")
        .stdin(fs::File::from(OwnedFd::from(source)))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let status = watched(&mut child, WATCHDOG).unwrap();
    let output = child.wait_with_output().unwrap();
    assert_eq!(
        (status.code(), output.stdout, output.stderr),
        (Some(0), vec![], vec![])
    );
    assert!(!scratch.project.join("worker-started").exists());
    assert_eq!(
        writer.write(b"x").unwrap_err().kind(),
        io::ErrorKind::BrokenPipe
    );
}

// Runs `guard-launcher --mir-warmup` on a readable event with a decoy worker and
// recording provider stubs first on PATH (or no worker at all); returns the scratch.
fn run_warmup(admitted: bool, worker: bool) -> Scratch {
    let protocol = protocol();
    let scratch = Scratch::new();
    if admitted {
        scratch.admit(&protocol);
    }
    if worker {
        install_decoy(&scratch);
    }
    let stubs = scratch.bin.with_file_name("stubs");
    fs::create_dir(&stubs).unwrap();
    for name in ["codex", "claude"] {
        let path = stubs.join(name);
        fs::write(&path, "#!/bin/sh\n: > \"$HOME/provider-ran\"\nexit 97\n").unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let event = protocol
        .cases
        .iter()
        .find(|case| case.id == "delegation-denial")
        .unwrap();
    let mut input = tempfile::tempfile().unwrap();
    input.write_all(event.stdin.as_bytes()).unwrap();
    input.rewind().unwrap();
    let output = invoke_source(
        scratch
            .command("guard-launcher")
            .arg("--mir-warmup")
            .env("PATH", &stubs),
        input.try_clone().unwrap(),
    );
    assert_eq!(input.stream_position().unwrap(), 0, "stdin consumed");
    assert_eq!(
        (output.status.code(), output.stdout, output.stderr),
        (Some(0), vec![], vec![])
    );
    for marker in ["worker-started", "provider-ran"] {
        assert!(!scratch.project.join(marker).exists(), "{marker}");
    }
    scratch
}

#[test]
fn guard_launcher_warmup_exits_zero_without_reading() {
    run_warmup(true, true);
    run_warmup(true, false);
}

#[test]
fn guard_launcher_warmup_silent_unadmitted() {
    let scratch = run_warmup(false, true);
    assert!(fs::read_dir(&scratch.project).unwrap().next().is_none());
}

#[test]
fn guard_launcher_warmup_argument_is_exact() {
    let protocol = protocol();
    let allow = protocol
        .cases
        .iter()
        .find(|case| case.id == "allow")
        .unwrap();
    for args in [["--mir-warmup", "extra"], ["--mir-warmup", "--mir-warmup"]] {
        let scratch = Scratch::new();
        scratch.admit(&protocol);
        install_decoy(&scratch);
        let mut input = tempfile::tempfile().unwrap();
        input.write_all(allow.stdin.as_bytes()).unwrap();
        input.rewind().unwrap();
        let output = invoke_source(
            scratch.command("guard-launcher").args(args),
            input.try_clone().unwrap(),
        );
        assert_eq!(output.status.code(), Some(0), "{args:?}: {output:?}");
        // Not a warmup: the guard read the event and started the worker.
        assert!(input.stream_position().unwrap() > 0, "{args:?}");
        assert!(scratch.project.join("worker-started").exists(), "{args:?}");
    }
}

#[test]
fn guard_launcher_reprobe_unresolved_off_cache_path() {
    let temp = tempfile::tempdir().unwrap();
    let mut child = Command::new(LAUNCHER)
        .arg("--mir-reprobe")
        .env_clear()
        .current_dir(temp.path())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let status = watched(&mut child, WATCHDOG).unwrap();
    let output = child.wait_with_output().unwrap();
    assert_eq!(
        (
            status.code(),
            String::from_utf8(output.stdout).unwrap(),
            output.stderr
        ),
        (
            Some(3),
            "outcome: unresolved\ncause: facts_unresolved\nremedy: rerun this recheck\n".to_owned(),
            Vec::new()
        )
    );
    assert!(fs::read_dir(temp.path()).unwrap().next().is_none());
}
