use super::*;
use crate::{
    executor_process_unix::{
        FAIL_PIPE_SETUP, TEST_GROUP_SIGNAL_ERROR, TEST_INTERRUPTION, child_exited, process_alive,
    },
    executor_verifier::{ACCOUNT_PROVIDER_CONFIRMATIONS, ACCOUNT_PROVIDER_PROBE_FAILS},
};
use std::{fs, panic::catch_unwind};

struct StandIn(tempfile::TempDir);
impl StandIn {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("provider.c");
        fs::write(
            &source,
            include_bytes!("../../../tests/fixtures/account_provider.c"),
        )
        .unwrap();
        let output = Command::new("/usr/bin/cc")
            .env_clear()
            .args(["-o", "provider"])
            .arg(source)
            .current_dir(root.path())
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        Self(root)
    }

    fn command(&self, mode: &str) -> Command {
        let mut command = Command::new(self.0.path().join("provider"));
        command
            .arg("app-server")
            .env_clear()
            .env("TMPDIR", self.0.path())
            .env("TRANSPORT_TEST_MODE", mode)
            .current_dir(self.0.path());
        command
    }

    fn options(&self, timeout: Duration) -> CallOptions {
        let mut options = CallOptions::new("offline", self.0.path().to_str().unwrap());
        options.timeout = Some(timeout);
        options
    }

    fn spawn(&self, mode: &str) -> AccountClient {
        AccountClient::spawn(self.command(mode), Duration::from_millis(25)).unwrap()
    }

    fn turn(&self, account: AccountClient, timeout_ms: u64) -> AccountTurn {
        let options = self.options(Duration::from_millis(timeout_ms));
        account
            .run(options, Duration::from_secs(2), &mut |_, _| Ok(()))
            .unwrap()
    }
}

fn gone(pid: u32) {
    assert!(!process_alive(pid as libc::pid_t).unwrap(), "PID {pid}");
}

#[test]
fn account_transport_confirms_group_after_immediate_exit() {
    exit_probe("immediate", 42);
}

#[test]
fn account_transport_drains_signalled_exit_with_held_pipes() {
    EXIT_DRAIN_FLOOR.set(None);
    assert_eq!(exit_probe("signalled-held", -libc::SIGTERM), [false; 2]);
    assert_eq!(EXIT_DRAIN_FLOOR.get(), Some(Duration::from_millis(25)));
}

fn exit_probe(mode: &str, code: i32) -> [bool; 2] {
    let fixture = StandIn::new();
    let mut account = fixture.spawn(mode);
    let transport = account.transport();
    transport.setup().unwrap();
    let client = &mut transport.client;
    let deadline = Instant::now() + Duration::from_secs(2);
    while !child_exited(&client.child).unwrap() {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(1));
    }
    let mut wait = |id| {
        client.wait(
            Some(id),
            "probe",
            Some(Duration::from_secs(2)),
            None,
            &mut |_, _| Ok(()),
        )
    };
    assert_eq!(wait(1).unwrap()["frame"], "FINAL");
    assert_eq!(
        wait(2).unwrap_err().to_string(),
        format!("Codex app-server exited with code {code}")
    );
    let eof = [
        client.stdout.as_ref().unwrap().eof,
        client.stderr_pipe.as_ref().unwrap().eof,
    ];
    // Actual delivery: an exited, unreaped lone leader may answer ESRCH or EPERM.
    transport.confirm().unwrap();
    eof
}

#[test]
fn account_transport_confirms_group_with_descendant_holding_pipe() {
    let fixture = StandIn::new();
    let mut account = fixture.spawn("descendant");
    let leader = account.transport().client.child.id();
    let outcome = fixture.turn(account, 2000);
    let _: ProviderGroupConfirmed = outcome.group;
    assert_eq!(outcome.result.unwrap().content_text, "sample output");
    let (pid, pgid) = outcome.stderr[0].split_once(' ').unwrap();
    assert_eq!(pgid.parse::<u32>().unwrap(), leader);
    gone(pid.parse().unwrap());
}

#[test]
fn account_transport_confirms_group_after_timeout() {
    let fixture = StandIn::new();
    let mut account = fixture.spawn("timeout");
    let pid = account.transport().client.child.id();
    let outcome = fixture.turn(account, 100);
    assert!(matches!(outcome.result, Err(Error::Timeout(_))));
    gone(pid);
}

#[test]
fn account_transport_retains_child_on_partial_setup() {
    let fixture = StandIn::new();
    for nth in [1, 2] {
        let mut account = fixture.spawn("timeout");
        let pid = account.transport().client.child.id();
        FAIL_PIPE_SETUP.set(nth);
        let outcome = fixture.turn(account, 2000);
        assert!(matches!(
            outcome.result,
            Err(Error::Spawn {
                raw_os_error: Some(libc::EBADF),
                ..
            })
        ));
        gone(pid);
    }

    FAIL_PIPE_SETUP.set(2);
    TEST_GROUP_SIGNAL_ERROR.set(Some(libc::EINVAL));
    let result = fixture.spawn("timeout").run(
        fixture.options(Duration::from_secs(2)),
        Duration::from_secs(2),
        &mut |_, _| Ok(()),
    );
    let Err(AccountTransportError::GroupUnconfirmed(_, mut retained)) = result else {
        panic!("partial setup failure must return a retained transport");
    };
    let client = &mut retained.0.client;
    let has_pipes =
        client.stdout.is_some() && client.child.stderr.is_some() && client.child.stdin.is_some();
    client.child.kill().unwrap();
    client.child.wait().unwrap();
    assert!(has_pipes, "partial setup must keep all three child pipes");
}

#[test]
fn account_transport_uncertain_probe_is_terminal() {
    let fixture = StandIn::new();
    let attempt = |command| {
        run(
            command,
            fixture.options(Duration::from_secs(2)),
            Duration::from_secs(2),
            Duration::from_millis(25),
            &mut |_, _| Ok(()),
        )
    };
    let missing = attempt(Command::new(fixture.0.path().join("missing")));
    assert!(matches!(
        missing,
        Err(AccountTransportError::BeforeSpawn(Error::Spawn {
            kind: std::io::ErrorKind::NotFound,
            ..
        }))
    ));
    ACCOUNT_PROVIDER_CONFIRMATIONS.set(0);
    LEGACY_CLOSES.set(0);
    TEST_GROUP_SIGNAL_ERROR.set(Some(libc::EINVAL));
    let outcome = attempt(fixture.command("uncertain"));
    let Err(AccountTransportError::GroupUnconfirmed(diagnostic, retained)) = outcome else {
        panic!("delivery failure must return a terminal error with its transport");
    };
    check_retained(retained);
    assert!(diagnostic.to_string().contains("not confirmed empty"));
    assert!(
        diagnostic
            .to_string()
            .contains(&std::io::Error::from_raw_os_error(libc::EINVAL).to_string())
    );
    assert_eq!(
        fs::read_to_string(fixture.0.path().join("transport-spawns")).unwrap(),
        "spawn\n"
    );
}

fn check_retained(mut retained: RetainedTransport) {
    let client = &mut retained.0.client;
    let live = child_exited(&client.child).is_ok_and(|exited| !exited);
    let closed = client.closed;
    let confirming = client.account;
    let has_pipes =
        client.stdout.is_some() && client.stderr_pipe.is_some() && client.send.is_some();
    // Only the fixture may tear down a retained child.
    client.child.kill().unwrap();
    let waitable = client.child.wait().is_ok();
    drop(retained);
    assert!(
        live && waitable && has_pipes,
        "live child and pipes were not retained"
    );
    assert!(!confirming, "confirmation must be terminal");
    assert_eq!(ACCOUNT_PROVIDER_CONFIRMATIONS.get(), 1);
    assert!(closed);
    assert_eq!(LEGACY_CLOSES.get(), 0);
}

#[test]
fn account_transport_retains_reaped_child_after_probe_failure() {
    let fixture = StandIn::new();
    ACCOUNT_PROVIDER_CONFIRMATIONS.set(0);
    ACCOUNT_PROVIDER_PROBE_FAILS.set(true);
    let result = fixture.spawn("uncertain").run(
        fixture.options(Duration::from_secs(2)),
        Duration::from_secs(2),
        &mut |_, _| Ok(()),
    );
    ACCOUNT_PROVIDER_PROBE_FAILS.set(false);
    let Err(AccountTransportError::GroupUnconfirmed(_, mut retained)) = result else {
        panic!("probe failure must return a terminal error with its transport");
    };
    assert!(retained.0.client.child.try_wait().unwrap().is_some());
    assert!(retained.0.client.stderr_pipe.is_some());
    assert_eq!(ACCOUNT_PROVIDER_CONFIRMATIONS.get(), 1);
}

#[test]
fn account_worker_uncertain_group_is_terminal() {
    use crate::account_executor::{VerifiedCodex, target_triple};
    use crate::executor_dispatch_provider::{
        AccountCodexRun, AccountWorkerError, CodexRequest, account_codex_attempt,
    };

    use crate::executor_worktree::{
        account_worktree_fixture::{ID, Seed},
        create_account_dispatch_worktree, recheck_account_worktree,
    };

    let fixture = StandIn::new();
    let root = fixture.0.path().canonicalize().unwrap();
    let home = root.join("capabilities");
    let bin = home.join("active/plugins/mir-lifecycle-hooks/bin");
    fs::create_dir_all(&bin).unwrap();
    fs::create_dir_all(home.join("provider-home/.codex")).unwrap();
    let provider_path = bin.join("codex");
    fs::copy(root.join("provider"), &provider_path).unwrap();
    let bytes = fs::read(provider_path).unwrap();
    let receipt = json!({"schema_version":2,"commit":"a".repeat(40),"materialized_root":home.join("active"),
        "native_artifacts":{"codex":{"plugin":"mir-lifecycle-hooks","install_path":"bin/codex",
            "targets":{(target_triple().unwrap()):{"size":bytes.len(),"sha256":crate::digest::sha256(&bytes)}}}}});
    fs::write(home.join("active.json"), receipt.to_string()).unwrap();
    let verified = VerifiedCodex::verify(&home).unwrap();

    let seed = Seed::new();
    let job = create_account_dispatch_worktree(&seed.root, ID, "offline").unwrap();
    let held = recheck_account_worktree(&seed.root, &job).unwrap();
    let scratch = job.path.join(".mir-dispatch");
    let tmp = scratch.join("tmp");
    fs::write(tmp.join("count-spawns"), "").unwrap();
    let status = scratch.join("status.json");
    fs::write(&status, "initial status").unwrap();
    let events = scratch.join("events.jsonl");
    let run = || {
        account_codex_attempt(
            &verified,
            &seed.root,
            &CodexRequest::new("offline", &job.path),
            &AccountCodexRun {
                backend: "codex",
                approvals: None,
                session: "sample-attempt",
                worktree: &held,
                initialize_timeout: Duration::from_secs(2),
                kill_timeout: Duration::from_millis(25),
            },
        )
    };

    TEST_INTERRUPTION.set(Some(libc::SIGINT));
    let before_spawn = run();
    TEST_INTERRUPTION.set(None);
    assert!(matches!(
        before_spawn,
        Err(AccountWorkerError::BeforeSpawn(_))
    ));
    assert!(!events.exists());
    assert!(!tmp.join("transport-spawns").exists());

    ACCOUNT_PROVIDER_CONFIRMATIONS.set(0);
    LEGACY_CLOSES.set(0);
    ACCOUNT_PROVIDER_PROBE_FAILS.set(true);
    let outcome = run();
    ACCOUNT_PROVIDER_PROBE_FAILS.set(false);
    let Err(AccountWorkerError::GroupUnconfirmed(_, mut retained)) = outcome else {
        panic!("worker must return terminal ownership on a failed group probe");
    };
    assert!(retained.0.client.child.try_wait().unwrap().is_some());
    assert!(retained.0.client.stderr_pipe.is_some());
    assert_eq!(ACCOUNT_PROVIDER_CONFIRMATIONS.get(), 1);
    assert_eq!(LEGACY_CLOSES.get(), 0);
    assert_eq!(
        fs::read_to_string(tmp.join("transport-spawns")).unwrap(),
        "spawn\n"
    );
    assert_eq!(fs::read_to_string(status).unwrap(), "initial status");
    let events = fs::read_to_string(events).unwrap();
    assert_eq!(events.lines().count(), 1, "{events}");
    assert_eq!(
        serde_json::from_str::<Value>(events.trim()).unwrap()["method"],
        "turn/completed"
    );
}

#[test]
fn account_transport_uncertain_unwind_parks_waitable_child() {
    let fixture = StandIn::new();
    ACCOUNT_PROVIDER_CONFIRMATIONS.set(0);
    LEGACY_CLOSES.set(0);
    TEST_GROUP_SIGNAL_ERROR.set(Some(libc::EINVAL));
    let panic = catch_unwind(|| {
        let _ = fixture.spawn("uncertain").run(
            fixture.options(Duration::from_secs(2)),
            Duration::from_secs(2),
            &mut |_, _| panic!("progress callback"),
        );
    })
    .unwrap_err();
    let retained = PARKED_TRANSPORT
        .take()
        .expect("transport must survive unwind");
    check_retained(retained);
    assert_eq!(panic.downcast_ref::<&str>(), Some(&"progress callback"));
}

#[test]
fn account_transport_interrupt_confirms_without_legacy_reap() {
    let fixture = StandIn::new();
    ACCOUNT_PROVIDER_CONFIRMATIONS.set(0);
    let result = fixture.spawn("uncertain").run(
        fixture.options(Duration::from_secs(2)),
        Duration::from_secs(2),
        &mut |method, _| {
            assert_eq!(method, "turn/completed");
            TEST_INTERRUPTION.set(Some(libc::SIGINT));
            Ok(())
        },
    );
    TEST_INTERRUPTION.set(None);
    let outcome = result.expect("confirmation must receive the unreaped leader");
    assert_eq!(
        outcome.result.unwrap_err().to_string(),
        "Codex app-server client closed"
    );
    assert_eq!(ACCOUNT_PROVIDER_CONFIRMATIONS.get(), 1);
}

#[test]
fn account_transport_never_runs_legacy_close() {
    let fixture = StandIn::new();
    LEGACY_CLOSES.set(0);
    assert!(
        fixture
            .turn(fixture.spawn("uncertain"), 2000)
            .result
            .is_ok()
    );
    assert!(fixture.turn(fixture.spawn("timeout"), 100).result.is_err());
    let panic = catch_unwind(|| {
        let _ = fixture.spawn("uncertain").run(
            fixture.options(Duration::from_secs(2)),
            Duration::from_secs(2),
            &mut |_, _| panic!("progress callback"),
        );
    });
    assert!(panic.is_err());
    assert_eq!(LEGACY_CLOSES.get(), 0);
}

#[test]
fn account_transport_publishes_final_partial_stderr() {
    let fixture = StandIn::new();
    let root = fixture.0.path();
    // Model an inherited descriptor staying open until the bounded drain ends.
    STDERR_HELD_OPEN.set(true);
    let outcome = fixture
        .spawn("final-stderr")
        .run(
            fixture.options(Duration::from_secs(2)),
            Duration::from_secs(2),
            &mut |method, _| {
                assert_eq!(method, "turn/completed");
                fs::write(root.join("release-stderr"), "").unwrap();
                let deadline = Instant::now() + Duration::from_secs(2);
                while !root.join("stderr-ready").exists() {
                    assert!(Instant::now() < deadline, "fixture did not flush stderr");
                    thread::sleep(Duration::from_millis(1));
                }
                Ok(())
            },
        )
        .unwrap();
    STDERR_HELD_OPEN.set(false);
    assert!(outcome.result.is_ok());
    assert_eq!(outcome.stderr, ["last diagnostic"]);
}
