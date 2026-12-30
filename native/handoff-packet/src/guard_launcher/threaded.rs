//! The supervisor for Windows, which has no `poll` and no process groups: a thread reads each pipe, and
//! a Job Object holds the worker with all that it starts. It keeps the promise of the Unix one: an
//! answer within the budget, status 0 or 2 of a worker that named itself, and nothing left running.
//! Only the start of the worker knows Windows, so the tests run on every system.
use super::*;
use crate::guard_start::REMEDY;
use crate::plugin_pre_tool_entry::{
    EVENT_READ_REFUSAL, delegation_decision, extract_tool_name, read_event,
};
use std::{
    io::{Read, Write},
    path::PathBuf,
    process::Child,
    sync::mpsc::{self, Receiver, RecvTimeoutError, Sender},
    thread,
};

/// How long the pipes of a worker that ended may stay open after its tree was ended.
const DRAIN: Duration = Duration::from_millis(200);
/// The time that a refusal of the supervisor itself always has to reach the client.
const REFUSAL: Duration = Duration::from_millis(100);

#[derive(Clone, Copy)]
enum Pipe {
    Out,
    Err,
}

enum Said {
    Bytes(Pipe, Vec<u8>),
    /// The end of the pipe, or an error of it.
    End(Pipe),
}

fn listen(pipe: Pipe, mut source: impl Read + Send + 'static, tell: Sender<Said>) {
    thread::spawn(move || {
        let mut chunk = [0; CHUNK_BYTES];
        loop {
            match source.read(&mut chunk) {
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Ok(count) if count != 0 => {
                    if tell
                        .send(Said::Bytes(pipe, chunk[..count].to_vec()))
                        .is_err()
                    {
                        return;
                    }
                }
                _ => break,
            }
        }
        let _ = tell.send(Said::End(pipe));
    });
}

/// What the worker said so far.
#[derive(Default)]
struct Answer {
    out: Vec<u8>,
    err: Vec<u8>,
    out_ended: bool,
    err_ended: bool,
}

impl Answer {
    /// Whether the worker named itself. An error when it said something else.
    fn handshaken(&self) -> Result<bool, ()> {
        let count = self.out.len().min(MARKER.len());
        if self.out[..count] != MARKER[..count] {
            return Err(());
        }
        Ok(count == MARKER.len())
    }

    /// `None` when a stream is longer than a worker may write.
    fn take(&mut self, said: Said) -> Option<()> {
        match said {
            Said::Bytes(Pipe::Out, bytes) => self.out.extend(bytes),
            Said::Bytes(Pipe::Err, bytes) => self.err.extend(bytes),
            Said::End(Pipe::Out) => self.out_ended = true,
            Said::End(Pipe::Err) => self.err_ended = true,
        }
        let whole = self.out.len() <= STREAM_BYTES + MARKER.len() && self.err.len() <= STREAM_BYTES;
        whole.then_some(())
    }
}

/// A started worker. Dropping `tree` ends every process that it started.
struct Worker<T> {
    child: Child,
    tree: Option<T>,
}

impl<T> Worker<T> {
    /// Ends the worker itself first: a process that a closing Job Object ends has status 0, which
    /// would read as an answer.
    fn end(&mut self) -> Option<i32> {
        let _ = self.child.kill();
        self.tree = None;
        let end = Instant::now() + DRAIN;
        loop {
            match self.child.try_wait() {
                Ok(Some(status)) => return status.code(),
                Ok(None) if Instant::now() < end => thread::sleep(POLL_INTERVAL),
                _ => return None,
            }
        }
    }
}

impl<T> Drop for Worker<T> {
    fn drop(&mut self) {
        if self.tree.is_some() {
            self.end();
        }
    }
}

fn missing() -> Failure {
    Failure::new(
        LauncherFailure::MissingCapability,
        ProbeStage::Handshake,
        false,
    )
}

fn run_with_launch<T>(
    input: Vec<u8>,
    start: Instant,
    total: Duration,
    launch: impl FnOnce() -> io::Result<(Child, T)>,
) -> Result<Verdict, Failure> {
    let budget = total - record_reserve(total);
    if remaining(start, budget).is_zero() {
        return Err(Failure::timeout(false));
    }
    let (child, tree) = launch().map_err(Failure::spawn)?;
    let mut worker = Worker {
        child,
        tree: Some(tree),
    };
    let (Some(stdin), Some(stdout), Some(stderr)) = (
        worker.child.stdin.take(),
        worker.child.stdout.take(),
        worker.child.stderr.take(),
    ) else {
        return Err(missing());
    };
    let (tell, hear) = mpsc::channel();
    listen(Pipe::Out, stdout, tell.clone());
    listen(Pipe::Err, stderr, tell);
    let mut event = Some((stdin, input));
    let mut answer = Answer::default();
    let status = loop {
        if let Ok(Some(status)) = worker.child.try_wait() {
            break status.code();
        }
        let time = remaining(start, budget);
        if time.is_zero() {
            // An exit of its own can win against the end.
            let handshaken = answer.handshaken().is_ok_and(|v| v);
            match worker.end() {
                Some(status @ (0 | 2)) if handshaken => break Some(status),
                _ => return Err(Failure::timeout(handshaken)),
            }
        }
        match hear.recv_timeout(time.min(POLL_INTERVAL)) {
            Ok(said) => {
                let whole = answer.take(said);
                let handshaken = answer.handshaken().map_err(|()| missing())?;
                whole.ok_or_else(if handshaken {
                    Failure::worker_exit
                } else {
                    missing
                })?;
                if handshaken && let Some((mut stdin, input)) = event.take() {
                    // A worker may answer before it has read the whole event.
                    thread::spawn(move || stdin.write_all(&input));
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            // Both pipes ended, the worker did not yet.
            Err(RecvTimeoutError::Disconnected) => thread::sleep(time.min(POLL_INTERVAL)),
        }
    };
    // What the worker started holds its pipes open no longer.
    worker.tree = None;
    let whole = drain(&hear, &mut answer);
    if !answer.handshaken().map_err(|()| missing())? {
        return Err(missing());
    }
    let status = status.filter(|status| [0, 2].contains(status) && whole);
    Ok(Verdict {
        status: status.ok_or_else(Failure::worker_exit)?,
        stdout: answer.out.split_off(MARKER.len()),
        stderr: answer.err,
    })
}

/// Hears the rest of both pipes, and says whether it was short enough. A pipe that stays open all the
/// same does not hold the answer.
fn drain(hear: &Receiver<Said>, answer: &mut Answer) -> bool {
    let end = Instant::now() + DRAIN;
    while !(answer.out_ended && answer.err_ended) {
        match hear.recv_timeout(end.saturating_duration_since(Instant::now())) {
            Ok(said) => {
                if answer.take(said).is_none() {
                    return false;
                }
            }
            Err(_) => break,
        }
    }
    true
}

/// What `work` gives within `limit`. After it the thread is left behind; it ends with this program.
fn within<V: Send + 'static>(
    limit: Duration,
    work: impl FnOnce() -> V + Send + 'static,
) -> Option<V> {
    let (tell, hear) = mpsc::channel();
    thread::spawn(move || tell.send(work()));
    hear.recv_timeout(limit).ok()
}

/// The error branch carries a refusal that is made here, as in the supervisor for Unix.
pub(super) fn supervise<T>(
    admit: impl FnOnce() -> Option<PathBuf>,
    input: impl Read + Send + 'static,
    launch: impl FnOnce() -> io::Result<(Child, T)>,
    budget: Duration,
    start: Instant,
) -> Result<Outcome, Verdict> {
    let Some(project) = admit() else {
        return Ok(Outcome::Verdict(entry_verdict((0, ""))));
    };
    let event = within(remaining(start, budget), move || read_event(input));
    let input = match event {
        // The client sent no whole event in time.
        None => return Ok(Outcome::Verdict(entry_verdict((0, "")))),
        Some(Err(_)) => return Err(entry_verdict(EVENT_READ_REFUSAL)),
        Some(Ok(input)) => input,
    };
    match run_with_launch(input.clone(), start, budget, launch) {
        Ok(verdict) => Ok(Outcome::Verdict(verdict)),
        Err(failure) => {
            let refusal = delegation_decision(&input, &project, extract_tool_name);
            match refusal.filter(|answer| answer.status != 0) {
                Some(answer) => Err(entry_verdict((answer.status, &answer.stderr))),
                None => Ok(Outcome::SupplyFailure(failure)),
            }
        }
    }
}

/// The answer for the client. No record of a supply failure exists on Windows, so the call itself
/// says that nothing checked it.
pub(super) fn answer(outcome: Result<Outcome, Verdict>) -> (Verdict, bool) {
    match outcome {
        Ok(Outcome::Verdict(verdict)) => (verdict, false),
        Err(refusal) => (refusal, true),
        Ok(Outcome::SupplyFailure(failure)) => {
            let reason = match failure.class {
                LauncherFailure::FailedLaunch => "the worker did not start or did not end well",
                LauncherFailure::MissingCapability => "the worker is of another release",
                LauncherFailure::Timeout => "the worker gave no answer in time",
            };
            let line = format!(
                "[mir] the central guard did not check this call: {reason}. Tell the user when it happens again. {REMEDY}"
            );
            let said = crate::plugin_pre_tool_entry::with_context("", "PreToolUse", &line);
            let verdict = Verdict {
                stdout: said.into_bytes(),
                ..entry_verdict((0, ""))
            };
            (verdict, false)
        }
    }
}

pub(super) fn relay(
    (verdict, own_refusal): (Verdict, bool),
    mut stdout: impl Write + Send + 'static,
    mut stderr: impl Write + Send + 'static,
    start: Instant,
    budget: Duration,
) -> i32 {
    let (out, err) = (verdict.stdout, verdict.stderr);
    let least = if own_refusal { REFUSAL } else { Duration::ZERO };
    let (tell, hear) = mpsc::channel();
    let both = tell.clone();
    thread::spawn(move || {
        let _ = stderr.write_all(&err).and_then(|()| stderr.flush());
        both.send(())
    });
    thread::spawn(move || {
        let _ = stdout.write_all(&out).and_then(|()| stdout.flush());
        tell.send(())
    });
    for _ in 0..2 {
        let _ = hear.recv_timeout(remaining(start, budget).max(least));
    }
    verdict.status
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::{
        fs,
        os::unix::process::CommandExt,
        path::Path,
        process::{Command, Stdio},
    };

    /// Ends the group of a worker, as the Job Object does on Windows.
    struct Group(u32);
    impl Drop for Group {
        fn drop(&mut self) {
            let group = format!("-{}", self.0);
            let _ = Command::new("/bin/kill")
                .args(["-9", "--", &group])
                .stderr(Stdio::null())
                .status();
        }
    }

    fn run(script: &str, input: &[u8], total: u64) -> Result<Verdict, Failure> {
        let marker = String::from_utf8(MARKER.to_vec()).unwrap();
        let script = script.replace("NAME", &format!("printf '%s\\n' '{}'", marker.trim_end()));
        run_with_launch(
            input.to_vec(),
            Instant::now(),
            Duration::from_millis(total),
            || {
                let child = Command::new("/bin/sh")
                    .args(["-c", &script])
                    .process_group(0)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()?;
                let group = Group(child.id());
                Ok((child, group))
            },
        )
    }

    #[test]
    fn a_named_worker_answers_with_its_streams() {
        let event = vec![b'x'; 300_000];
        let verdict = run(
            "NAME; wc -c | tr -d ' '; echo no >&2; exit 2",
            &event,
            4_000,
        )
        .unwrap();
        assert_eq!(verdict.status, 2);
        assert_eq!(verdict.stdout, b"300000\n");
        assert_eq!(verdict.stderr, b"no\n");
        // It may answer before it reads.
        let verdict = run("NAME; exit 0", &event, 4_000).unwrap();
        assert_eq!((verdict.status, verdict.stdout.len()), (0, 0));
    }

    #[test]
    fn every_other_end_is_a_supply_failure() {
        use LauncherFailure::{FailedLaunch, MissingCapability, Timeout};
        for (script, class, handshake) in [
            ("echo other; exit 0", MissingCapability, false),
            ("exit 0", MissingCapability, false),
            ("exit 2", MissingCapability, false),
            ("NAME; exit 1", FailedLaunch, true),
            ("NAME; kill -9 $$", FailedLaunch, true),
            (
                "NAME; head -c 2000000 /dev/zero; exit 0",
                FailedLaunch,
                true,
            ),
            (
                "NAME; head -c 2000000 /dev/zero >&2; exit 0",
                FailedLaunch,
                true,
            ),
            ("NAME; exec sleep 9", Timeout, true),
            ("exec sleep 9", Timeout, false),
        ] {
            let started = Instant::now();
            let failure = run(script, b"{}", 1_000).unwrap_err();
            assert_eq!(
                (failure.class, failure.handshake_seen),
                (class, handshake),
                "{script}"
            );
            assert!(started.elapsed() < Duration::from_millis(1_400), "{script}");
        }
        let gone = run_with_launch(Vec::new(), Instant::now(), DEFAULT_BUDGET, || {
            Err::<(Child, ()), _>(io::ErrorKind::NotFound.into())
        });
        assert_eq!(gone.unwrap_err().class, FailedLaunch);
    }

    #[test]
    fn what_the_worker_started_ends_with_it_and_holds_no_answer() {
        let folder = tempfile::tempdir().unwrap();
        let mark = folder.path().join("mark");
        let script = format!(
            "NAME; (sleep 1; echo late >'{}') & echo said; exit 2",
            mark.display()
        );
        let started = Instant::now();
        let verdict = run(&script, b"{}", 4_000).unwrap();
        assert_eq!((verdict.status, verdict.stdout), (2, b"said\n".to_vec()));
        assert!(started.elapsed() < Duration::from_millis(900));
        thread::sleep(Duration::from_millis(1_300));
        assert!(!mark.exists());
    }

    fn project(folder: &Path) -> PathBuf {
        folder.to_path_buf()
    }

    #[test]
    fn a_failure_is_said_and_a_refused_delegation_stays_refused() {
        let folder = tempfile::tempdir().unwrap();
        fs::create_dir(folder.path().join("harness")).unwrap();
        fs::write(
            folder.path().join("harness/project-policy.json"),
            r#"{"schema_version":1,"delegation":{"mode":"no_delegation"}}"#,
        )
        .unwrap();
        let ask = |event: &'static [u8]| {
            let nothing = || Err::<(Child, ()), _>(io::ErrorKind::NotFound.into());
            let admit = || Some(project(folder.path()));
            supervise(admit, event, nothing, DEFAULT_BUDGET, Instant::now())
        };
        let (said, own) = answer(ask(
            br#"{"tool_name":"Bash","tool_input":{"command":"ls"}}"#,
        ));
        assert_eq!((said.status, own), (0, false));
        assert!(
            String::from_utf8(said.stdout)
                .unwrap()
                .contains("did not check this call")
        );
        // A stream that hides the tool is refused without a worker.
        let refused = ask(b"1 {\"tool_\0name\":\"Agent\"}").unwrap_err();
        assert_eq!(refused.status, 2);

        let (status, out, err) = (Err(refused), tempfile::tempfile(), tempfile::tempfile());
        let (out, err) = (out.unwrap(), err.unwrap());
        assert_eq!(
            relay(
                answer(status),
                out,
                err.try_clone().unwrap(),
                Instant::now(),
                Duration::ZERO
            ),
            2
        );
        assert_ne!(err.metadata().unwrap().len(), 0);
    }

    #[test]
    fn a_silent_client_is_not_waited_for() {
        let (reader, _writer) = io::pipe().unwrap();
        let folder = tempfile::tempdir().unwrap();
        let outcome = supervise(
            || Some(project(folder.path())),
            reader,
            || Err::<(Child, ()), _>(io::ErrorKind::NotFound.into()),
            Duration::from_millis(100),
            Instant::now(),
        );
        assert!(matches!(
            outcome,
            Ok(Outcome::Verdict(Verdict { status: 0, .. }))
        ));
    }
}
