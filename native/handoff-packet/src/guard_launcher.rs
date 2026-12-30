//! Unregistered supervisor for the sibling pre-tool guard worker.
//! The supervisor reads one event before launch and reaps the leader after signaling
//! its original group and PID. Cleanup on unwind requires panic unwinding.
//! Descendants that leave the group or start a new session, panic-abort builds,
//! and a supervisor that is itself killed are outside the cleanup contract.
//! The OS launch call is synchronous and cannot be interrupted here. The
//! calling CLI's hook deadline bounds a stalled launch.

use crate::guard_supply_state::{Facts, LauncherFailure, Pins, ProbeStage, ScopeKey};
use std::{
    fs::File,
    io,
    process::ExitCode,
    time::{Duration, Instant},
};

pub const DEFAULT_BUDGET: Duration = Duration::from_millis(7_500);

/// Time reserved for process cleanup and optional account recording.
pub fn record_reserve(budget: Duration) -> Duration {
    (budget / 4).min(Duration::from_millis(500))
}

/// The longest the private record writer may run before it is killed.
pub const WRITER_ALLOWANCE: Duration = Duration::from_millis(250);

/// Callers supply verified account and release facts. Without one, the CLI
/// resolves its own facts on a supply failure.
pub struct Record<'a> {
    pub facts: Facts<'a>,
    pub key: ScopeKey,
    pub pins: Pins,
}

#[derive(Debug)]
pub enum Outcome {
    Verdict(Verdict),
    SupplyFailure(Failure),
}

#[derive(Debug)]
pub struct Verdict {
    pub status: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

#[derive(Debug)]
pub struct Failure {
    pub class: LauncherFailure,
    pub stage: ProbeStage,
    pub os_error: Option<i32>,
    pub handshake_seen: bool,
}

const MARKER: &[u8] = b"mir-project-hooks-plugin-pre-tool-use-v1\n";
const STREAM_BYTES: usize = 1_048_576;
const CHUNK_BYTES: usize = 8192;
const POLL_INTERVAL: Duration = Duration::from_millis(1);

impl Failure {
    fn new(class: LauncherFailure, stage: ProbeStage, handshake_seen: bool) -> Self {
        Self {
            class,
            stage,
            os_error: None,
            handshake_seen,
        }
    }

    fn timeout(handshake_seen: bool) -> Self {
        Self::new(
            LauncherFailure::Timeout,
            ProbeStage::Deadline,
            handshake_seen,
        )
    }

    fn worker_exit() -> Self {
        Self::new(LauncherFailure::FailedLaunch, ProbeStage::WorkerExit, true)
    }

    fn spawn(error: io::Error) -> Self {
        Self {
            os_error: error.raw_os_error(),
            ..Self::new(LauncherFailure::FailedLaunch, ProbeStage::Launch, false)
        }
    }
}

fn remaining(start: Instant, budget: Duration) -> Duration {
    budget.saturating_sub(start.elapsed())
}

fn entry_verdict((status, stderr): (u8, &str)) -> Verdict {
    Verdict {
        status: i32::from(status),
        stdout: Vec::new(),
        stderr: stderr.as_bytes().to_vec(),
    }
}

/// Admit the project and consume at most one event from the supplied input.
pub fn supervise(input: File, budget: Duration, record: Option<Record<'_>>) -> Outcome {
    #[cfg(unix)]
    return unix::supervise_current(
        || Ok(input),
        budget,
        std::time::Instant::now(),
        record,
        |_| None,
    )
    .unwrap_or_else(Outcome::Verdict);
    #[cfg(windows)]
    {
        // A record of a failure needs the identity of the account, which only Unix has here.
        let _ = record;
        windows::supervise_current(input, budget, Instant::now()).unwrap_or_else(Outcome::Verdict)
    }
}

pub fn run_cli() -> ExitCode {
    #[cfg(unix)]
    return unix::run_cli();
    #[cfg(windows)]
    windows::run_cli()
}

#[cfg(any(windows, test))]
mod threaded;

#[cfg(windows)]
mod windows {
    use super::{
        threaded::{answer, relay, supervise},
        *,
    };
    use crate::{
        executor_hooks_windows::ProcessJob, plugin_pre_tool_entry::admit_current_project,
        windows_path::Places,
    };
    use std::{
        env,
        io::Read,
        os::windows::process::CommandExt,
        process::{Child, Command, Stdio},
    };

    const CREATE_SUSPENDED: u32 = 0x0000_0004;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    fn start_worker() -> io::Result<(Child, ProcessJob)> {
        let worker = env::current_exe()?.with_file_name("project-hooks.exe");
        let mut command = Command::new(worker);
        command
            .args(["plugin", "pre-tool-use-worker-v1"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            // The job takes the worker in before its first step, so nothing leaves the job.
            .creation_flags(CREATE_SUSPENDED | CREATE_NO_WINDOW);
        if env::var_os("HOME").is_none() {
            // Git takes the profile of the account for the home folder; the reader of Bash asks HOME.
            command.env("HOME", Places::here().home);
        }
        let job = ProcessJob::new()?;
        let mut child = command.spawn()?;
        if let Err(error) = job.assign_and_resume(&child) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
        Ok((child, job))
    }

    pub(super) fn supervise_current(
        input: impl Read + Send + 'static,
        budget: Duration,
        start: Instant,
    ) -> Result<Outcome, Verdict> {
        let admit = || admit_current_project().map(|(project, ..)| project);
        supervise(admit, input, start_worker, budget, start)
    }

    pub(super) fn run_cli() -> ExitCode {
        let start = Instant::now();
        let outcome = supervise_current(io::stdin(), DEFAULT_BUDGET, start);
        let status = relay(
            answer(outcome),
            io::stdout(),
            io::stderr(),
            start,
            DEFAULT_BUDGET,
        );
        ExitCode::from(status as u8)
    }
}

#[cfg(unix)]
pub(crate) use unix::{launch_once, worker_command};

#[cfg(unix)]
mod unix {
    use super::*;
    use crate::{
        executor_process_unix::{available, nonblocking, poll},
        guard_record_facts::{self, Resolved},
        guard_record_writer::{ARGUMENT, Request},
        guard_supply_state::{FailureSource, MarkerVersion, Observation},
        plugin_pre_tool_entry::{
            EVENT_READ_REFUSAL, admit_current_project, delegation_decision, extract_tool_name,
            read_event,
        },
    };
    use std::{
        env,
        io::{self, Read, Write},
        os::{
            fd::{AsFd, AsRawFd, BorrowedFd, RawFd},
            unix::{fs::FileTypeExt, process::CommandExt},
        },
        path::{Path, PathBuf},
        process::{Child, Command, ExitStatus, Stdio},
        thread,
        time::{Instant, SystemTime},
    };

    const REAP_LIMIT: Duration = Duration::from_millis(20);
    // An empty pipe holds at least this much, so writing the request never blocks.
    const REQUEST_LIMIT: usize = 16 * 1024;

    fn interest(fd: Option<RawFd>, events: libc::c_short) -> libc::pollfd {
        libc::pollfd {
            fd: fd.unwrap_or(-1),
            events,
            revents: 0,
        }
    }

    fn poll_for(fds: &mut [libc::pollfd], duration: Duration) -> io::Result<()> {
        let millis = duration.as_millis().max(1).min(i32::MAX as u128) as i32;
        poll(fds, millis)
    }

    // A duplicated descriptor shares its status flags with the caller's fd.
    // Restore the caller's flags when the supervisor stops using the descriptor.
    struct NonblockingFile {
        file: File,
        flags: libc::c_int,
    }

    impl NonblockingFile {
        #[allow(unsafe_code)]
        fn new(file: File) -> io::Result<Self> {
            // SAFETY: file owns the descriptor for the duration of fcntl.
            let flags = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETFL) };
            if flags < 0 {
                return Err(io::Error::last_os_error());
            }
            if flags & libc::O_NONBLOCK == 0 {
                nonblocking(file.as_raw_fd())?;
            }
            Ok(Self { file, flags })
        }
    }

    impl Drop for NonblockingFile {
        #[allow(unsafe_code)]
        fn drop(&mut self) {
            if self.flags & libc::O_NONBLOCK == 0 {
                // SAFETY: self.file still owns the live descriptor.
                unsafe { libc::fcntl(self.file.as_raw_fd(), libc::F_SETFL, self.flags) };
            }
        }
    }

    struct EventSource {
        input: NonblockingFile,
        start: Instant,
        budget: Duration,
    }

    impl Read for EventSource {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            let mut fds = [interest(Some(self.input.file.as_raw_fd()), libc::POLLIN)];
            loop {
                let time = remaining(self.start, self.budget);
                if time.is_zero() {
                    return Err(io::ErrorKind::TimedOut.into());
                }
                poll_for(&mut fds, time)?;
                if fds[0].revents != 0 && !remaining(self.start, self.budget).is_zero() {
                    match self.input.file.read(buffer) {
                        Err(error) if is_retryable(&error) => {}
                        result => return result,
                    }
                }
            }
        }
    }

    struct Capture<P> {
        pipe: Option<P>,
        marker_bytes: usize,
        bytes: Vec<u8>,
    }

    impl<P: AsRawFd + Read> Capture<P> {
        fn new(pipe: P, marker_bytes: usize) -> io::Result<Self> {
            nonblocking(pipe.as_raw_fd())?;
            Ok(Self {
                pipe: Some(pipe),
                marker_bytes,
                bytes: Vec::new(),
            })
        }

        fn handshaken(&self) -> bool {
            self.marker_bytes == MARKER.len()
        }

        fn fd(&self) -> Option<RawFd> {
            self.pipe.as_ref().map(AsRawFd::as_raw_fd)
        }

        fn read(&mut self, limit: usize) -> io::Result<usize> {
            let mut chunk = [0; CHUNK_BYTES];
            let Some(pipe) = &mut self.pipe else {
                return Ok(0);
            };
            let count = match pipe.read(&mut chunk[..limit.min(CHUNK_BYTES)]) {
                Ok(0) => {
                    self.pipe = None;
                    return Ok(0);
                }
                Ok(count) => count,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(0),
                Err(error) => return Err(error),
            };
            let marker_count = count.min(MARKER.len() - self.marker_bytes);
            let marker_end = self.marker_bytes + marker_count;
            if chunk[..marker_count] != MARKER[self.marker_bytes..marker_end] {
                return Err(io::ErrorKind::InvalidData.into());
            }
            self.marker_bytes = marker_end;
            let payload = &chunk[marker_count..count];
            if payload.len() > STREAM_BYTES - self.bytes.len() {
                return Err(io::ErrorKind::InvalidData.into());
            }
            self.bytes.extend_from_slice(payload);
            Ok(count)
        }

        fn buffered(&self) -> io::Result<usize> {
            self.fd().map_or(Ok(0), available)
        }

        fn drain_buffered(&mut self, mut pending: usize) -> io::Result<()> {
            while pending != 0 {
                let count = self.read(pending)?;
                if count == 0 {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
                pending -= count;
            }
            Ok(())
        }
    }

    struct WorkerInput<'a> {
        pipe: Option<std::process::ChildStdin>,
        bytes: &'a [u8],
    }

    impl<'a> WorkerInput<'a> {
        fn new(pipe: std::process::ChildStdin, bytes: &'a [u8]) -> io::Result<Self> {
            nonblocking(pipe.as_raw_fd())?;
            Ok(Self {
                pipe: (!bytes.is_empty()).then_some(pipe),
                bytes,
            })
        }

        fn fd(&self, handshaken: bool) -> Option<RawFd> {
            self.pipe
                .as_ref()
                .filter(|_| handshaken)
                .map(AsRawFd::as_raw_fd)
        }

        fn write(&mut self) {
            if let Some(pipe) = &mut self.pipe {
                match pipe.write(self.bytes) {
                    Ok(count) if count != 0 => {
                        self.bytes = &self.bytes[count..];
                        if self.bytes.is_empty() {
                            self.pipe = None;
                        }
                    }
                    Err(error) if is_retryable(&error) => {}
                    _ => self.pipe = None,
                }
            }
        }
    }

    fn is_retryable(error: &io::Error) -> bool {
        matches!(
            error.kind(),
            io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
        )
    }

    fn collect(
        worker: &mut Worker,
        input: &[u8],
        start: Instant,
        budget: Duration,
        mut probe: impl FnMut(&Child) -> io::Result<bool>,
    ) -> Result<Verdict, Failure> {
        let missing = || {
            Failure::new(
                LauncherFailure::MissingCapability,
                ProbeStage::Handshake,
                false,
            )
        };
        let child = worker.child.as_mut().ok_or_else(Failure::worker_exit)?;
        let mut stdout =
            Capture::new(child.stdout.take().ok_or_else(missing)?, 0).map_err(Failure::spawn)?;
        let mut stderr = Capture::new(child.stderr.take().ok_or_else(missing)?, MARKER.len())
            .map_err(Failure::spawn)?;
        let mut input = WorkerInput::new(child.stdin.take().ok_or_else(missing)?, input)
            .map_err(Failure::spawn)?;

        let mut stderr_failed = false;
        let timed_out = loop {
            let time = remaining(start, budget);
            // Probe before rejecting at cutoff. WNOWAIT preserves ownership
            // of the group ID until cleanup signals it.
            match probe(child) {
                Ok(true) => break false,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => return Err(Failure::worker_exit()),
                Ok(false) => {}
            }
            if time.is_zero() {
                break true;
            }
            let handshaken = stdout.handshaken();
            let mut fds = [
                interest(stdout.fd(), libc::POLLIN),
                interest(stderr.fd(), libc::POLLIN),
                interest(input.fd(handshaken), libc::POLLOUT),
            ];
            poll_for(&mut fds, time.min(POLL_INTERVAL)).map_err(|_| Failure::worker_exit())?;
            if fds[0].revents != 0
                && let Err(error) = stdout.read(CHUNK_BYTES)
                && !is_retryable(&error)
            {
                return Err(if stdout.handshaken() {
                    Failure::worker_exit()
                } else {
                    missing()
                });
            }
            if stdout.pipe.is_none() && !stdout.handshaken() {
                return Err(missing());
            }
            if fds[1].revents != 0
                && let Err(error) = stderr.read(CHUNK_BYTES)
                && !is_retryable(&error)
            {
                stderr.pipe = None;
                stderr_failed = true;
            }
            if stdout.handshaken() && stderr_failed {
                return Err(Failure::worker_exit());
            }
            if fds[2].revents != 0 || (!handshaken && stdout.handshaken()) {
                input.write();
            }
        };

        // Keep the captures across cutoff cleanup. A normal exit can win the
        // race with SIGKILL after the final probe reported a live leader.
        let late_status = if timed_out {
            let timeout = Failure::timeout(stdout.handshaken());
            match worker.finish().ok().and_then(|status| status.code()) {
                Some(status @ (0 | 2)) => Some(status),
                _ => return Err(timeout),
            }
        } else {
            None
        };

        // Snapshot both pipes before draining either, even if descendants
        // still hold the write ends open.
        let out = stdout.buffered().map_err(|_| Failure::worker_exit())?;
        let err = stderr.buffered();
        stdout.drain_buffered(out).map_err(|_| {
            if stdout.handshaken() {
                Failure::worker_exit()
            } else if timed_out {
                Failure::timeout(false)
            } else {
                missing()
            }
        })?;
        if !stdout.handshaken() {
            return Err(if timed_out {
                Failure::timeout(false)
            } else {
                missing()
            });
        }
        if stderr_failed {
            return Err(Failure::worker_exit());
        }
        stderr
            .drain_buffered(err.map_err(|_| Failure::worker_exit())?)
            .map_err(|_| Failure::worker_exit())?;
        let status = match late_status {
            Some(status) => status,
            None => worker
                .finish()
                .map_err(|_| Failure::worker_exit())?
                .code()
                .filter(|status| matches!(status, 0 | 2))
                .ok_or_else(Failure::worker_exit)?,
        };
        Ok(Verdict {
            status,
            stdout: stdout.bytes,
            stderr: stderr.bytes,
        })
    }

    fn exited(child: &Child) -> io::Result<bool> {
        observe_exit(child, libc::WNOHANG)
    }

    #[allow(unsafe_code)]
    fn observe_exit(child: &Child, flags: libc::c_int) -> io::Result<bool> {
        let mut info = std::mem::MaybeUninit::<libc::siginfo_t>::zeroed();
        // SAFETY: info is writable, the child is owned, and WNOWAIT keeps the
        // group leader's PID reserved until the supervisor signals the group.
        let result = unsafe {
            libc::waitid(
                libc::P_PID,
                child.id(),
                info.as_mut_ptr(),
                libc::WEXITED | libc::WNOWAIT | flags,
            )
        };
        if result != 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: zero initialization covers an unchanged structure. A status
        // returned by waitid has si_signo set to SIGCHLD.
        Ok(unsafe { info.assume_init() }.si_signo == libc::SIGCHLD)
    }

    struct Worker {
        child: Option<Child>,
        start: Instant,
        budget: Duration,
    }

    impl Worker {
        fn new(child: Child, start: Instant, budget: Duration) -> Self {
            Self {
                child: Some(child),
                start,
                budget,
            }
        }

        fn finish(&mut self) -> io::Result<ExitStatus> {
            let child = self
                .child
                .take()
                .ok_or_else(|| io::Error::from_raw_os_error(libc::ECHILD))?;
            cleanup(&mut ChildCleanup {
                child,
                start: self.start,
                budget: self.budget,
            })
        }
    }

    trait Cleanup {
        fn signal_group(&mut self) -> io::Result<()>;
        fn signal_leader(&mut self) -> io::Result<()>;
        fn exited(&mut self, blocking: bool) -> io::Result<bool>;
        fn try_wait(&mut self) -> io::Result<Option<ExitStatus>>;
        fn wait(&mut self) -> io::Result<ExitStatus>;
        fn remaining(&mut self) -> Duration;
        fn sleep(&mut self, time: Duration);
    }

    struct ChildCleanup {
        child: Child,
        start: Instant,
        budget: Duration,
    }

    impl Cleanup for ChildCleanup {
        #[allow(unsafe_code)]
        fn signal_group(&mut self) -> io::Result<()> {
            // SAFETY: spawn created this group and the unreaped leader pins
            // its ID. This cleanup owns the child and is its sole reaper.
            if unsafe { libc::kill(-(self.child.id() as libc::pid_t), libc::SIGKILL) } == 0 {
                Ok(())
            } else {
                Err(io::Error::last_os_error())
            }
        }

        fn signal_leader(&mut self) -> io::Result<()> {
            self.child.kill()
        }

        fn exited(&mut self, blocking: bool) -> io::Result<bool> {
            observe_exit(&self.child, if blocking { 0 } else { libc::WNOHANG })
        }

        fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
            self.child.try_wait()
        }

        fn wait(&mut self) -> io::Result<ExitStatus> {
            self.child.wait()
        }

        fn remaining(&mut self) -> Duration {
            remaining(self.start, self.budget)
        }

        fn sleep(&mut self, time: Duration) {
            thread::sleep(time);
        }
    }

    fn if_interrupted<T>(result: io::Result<T>, fallback: T) -> io::Result<T> {
        match result {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => Ok(fallback),
            result => result,
        }
    }

    fn wait_uninterrupted<T>(mut wait: impl FnMut() -> io::Result<T>) -> io::Result<T> {
        loop {
            match wait() {
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                result => return result,
            }
        }
    }

    fn cleanup(cleanup: &mut impl Cleanup) -> io::Result<ExitStatus> {
        let mut group_error = None;
        let mut group_clear = false;
        let mut leader_signaled = false;
        let mut retried_zombie = false;
        let mut retried_at_cutoff = false;
        loop {
            if !group_clear {
                group_error = cleanup
                    .signal_group()
                    .err()
                    .filter(|error| error.raw_os_error() != Some(libc::ESRCH));
                group_clear = group_error.is_none();
            }
            let leader_error = if !leader_signaled || !group_clear {
                let error = cleanup.signal_leader().err();
                leader_signaled |= error.is_none();
                error
            } else {
                None
            };
            if group_clear && let Some(status) = if_interrupted(cleanup.try_wait(), None)? {
                return Ok(status);
            }

            let time = cleanup.remaining();
            let group_denied = group_error
                .as_ref()
                .is_some_and(|error| error.raw_os_error() == Some(libc::EPERM));
            let leader_exited = group_denied
                && if time.is_zero() && leader_signaled {
                    // Preserve the group ID while waiting for the signal to
                    // land. Retry the denied group before reaping the leader.
                    wait_uninterrupted(|| cleanup.exited(true))?
                } else {
                    if_interrupted(cleanup.exited(false), false)?
                };

            // macOS can report EPERM for a zombie-only group. Retry both
            // targets immediately once while the exited leader pins the ID.
            if group_denied && leader_exited {
                if !retried_zombie {
                    retried_zombie = true;
                    continue;
                }
                return wait_uninterrupted(|| cleanup.wait());
            }

            if time.is_zero() {
                if group_clear && leader_signaled {
                    // SIGKILL can still be in flight at cutoff.
                    return wait_uninterrupted(|| cleanup.wait());
                }
                if !retried_at_cutoff {
                    retried_at_cutoff = true;
                    continue;
                }
                // An EPERM group is safe to reap only if this probe itself
                // observes a normal or signaled exit. Other group errors
                // leave the leader unreaped even if it has already exited.
                if group_denied && let Some(status) = if_interrupted(cleanup.try_wait(), None)? {
                    return Ok(status);
                }
                return Err(group_error
                    .or(leader_error)
                    .unwrap_or_else(|| io::ErrorKind::TimedOut.into()));
            }
            cleanup.sleep(time.min(POLL_INTERVAL));
        }
    }

    impl Drop for Worker {
        fn drop(&mut self) {
            if self.child.is_some() {
                let _ = self.finish();
            }
        }
    }

    /// The one worker launch shape: three pipes and the worker's own group.
    pub(crate) fn worker_command(worker: &Path) -> Command {
        let mut command = Command::new(worker);
        command
            .args(["plugin", "pre-tool-use-worker-v1"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0);
        command
    }

    fn start_worker() -> io::Result<Child> {
        let own_exe = env::current_exe()?.canonicalize()?;
        worker_command(&own_exe.with_file_name("project-hooks")).spawn()
    }

    // The writer is always the installed sibling `guard-launcher`, whatever
    // the running executable is called. It prints nothing anywhere.
    fn start_writer() -> io::Result<Child> {
        let own_exe = env::current_exe()?.canonicalize()?;
        Command::new(own_exe.with_file_name("guard-launcher"))
            .arg(ARGUMENT)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
    }

    /// The instant the record writer must end by: `WRITER_ALLOWANCE`
    /// from `now`, and never after `start + budget - record_reserve(budget) / 2`.
    fn writer_cutoff(start: Instant, budget: Duration, now: Instant) -> Option<Instant> {
        let end = start.checked_add(budget - record_reserve(budget) / 2)?;
        Some(end.min(now.checked_add(WRITER_ALLOWANCE)?))
    }

    fn run_with_launch(
        input: &[u8],
        start: Instant,
        total: Duration,
        launch: impl FnOnce() -> io::Result<Child>,
    ) -> Result<Verdict, Failure> {
        let budget = total - record_reserve(total);
        if remaining(start, budget).is_zero() {
            return Err(Failure::timeout(false));
        }
        let launched = launch();
        let late = remaining(start, budget).is_zero();
        let child = launched.map_err(|error| {
            if late {
                Failure::timeout(false)
            } else {
                Failure::spawn(error)
            }
        })?;
        let mut worker = Worker::new(child, start, total);
        if late {
            return Err(Failure::timeout(false));
        }
        collect(&mut worker, input, start, budget, exited)
    }

    /// One supervised launch whose budget starts now.
    pub(crate) fn launch_once(
        input: &[u8],
        total: Duration,
        launch: impl FnOnce() -> io::Result<Child>,
    ) -> Result<Verdict, Failure> {
        run_with_launch(input, Instant::now(), total, launch)
    }

    fn record_failure(record: Record<'_>, failure: &Failure, start: Instant, budget: Duration) {
        if let Some(cutoff) = writer_cutoff(start, budget, Instant::now()) {
            dispatch(record, failure, start, cutoff, start_writer);
        }
    }

    /// Resolve the facts once within the time left before the record cutoff and
    /// dispatch them. No time left, or no facts, records nothing.
    fn record_resolved(
        resolve: impl FnOnce(Duration) -> Option<Resolved>,
        failure: &Failure,
        start: Instant,
        budget: Duration,
        start_writer: impl FnOnce() -> io::Result<Child>,
    ) {
        let left = remaining(start, budget - record_reserve(budget) / 2);
        if left.is_zero() {
            return;
        }
        let Some(Resolved {
            state_root,
            account_uid,
            host_id,
            account_id,
            key,
            pins,
        }) = resolve(left)
        else {
            return;
        };
        let record = Record {
            facts: Facts {
                state_root: &state_root,
                account_uid,
                host_id,
                account_id,
                lock_wait: WRITER_ALLOWANCE,
            },
            key,
            pins,
        };
        // The writer's time counts from the end of the resolution.
        if let Some(cutoff) = writer_cutoff(start, budget, Instant::now()) {
            dispatch(record, failure, start, cutoff, start_writer);
        }
    }

    /// Send the record to a writer process and end that process by `cutoff`.
    /// Nothing starts once the cutoff has passed; the writer's result is
    /// never read, so it cannot change the verdict.
    fn dispatch(
        record: Record<'_>,
        failure: &Failure,
        start: Instant,
        cutoff: Instant,
        start_writer: impl FnOnce() -> io::Result<Child>,
    ) {
        let left = cutoff.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return;
        }
        let request = Request {
            state_root: record.facts.state_root.to_path_buf(),
            account_uid: record.facts.account_uid,
            host_id: record.facts.host_id,
            account_id: record.facts.account_id,
            lock_wait_ms: milliseconds(record.facts.lock_wait.min(left)),
            key: record.key,
            pins: record.pins,
            observation: Observation {
                failure: FailureSource::Launcher(failure.class),
                stage: Some(failure.stage),
                os_error: failure.os_error,
                utc_ms: milliseconds(SystemTime::UNIX_EPOCH.elapsed().unwrap_or_default()),
                timing_ms: milliseconds(start.elapsed()),
                observed_package: None,
                observed_native: None,
                observed_registration: None,
                observed_marker_version: failure.handshake_seen.then_some(MarkerVersion::V1),
            },
            budget_ms: milliseconds(left),
        };
        let Ok(bytes) = serde_json::to_vec(&request) else {
            return;
        };
        if bytes.len() > REQUEST_LIMIT {
            return;
        }
        let Ok(mut writer) = start_writer() else {
            return;
        };
        if let Some(mut stdin) = writer.stdin.take() {
            let _ = stdin.write_all(&bytes);
            // The writer reads to EOF: close its stdin before waiting.
            drop(stdin);
        }
        while Instant::now() < cutoff {
            match writer.try_wait() {
                Ok(None) => thread::sleep(
                    cutoff
                        .saturating_duration_since(Instant::now())
                        .min(POLL_INTERVAL),
                ),
                Ok(Some(_)) => return,
                Err(_) => break,
            }
        }
        // A killed writer has no result. Reap it without blocking: a writer stuck in an
        // uninterruptible disk wait outlives the kill, and the answer must not wait for it.
        let _ = writer.kill();
        let reaped = Instant::now() + REAP_LIMIT;
        while matches!(writer.try_wait(), Ok(None)) && Instant::now() < reaped {
            thread::sleep(Duration::from_millis(1));
        }
    }

    fn milliseconds(duration: Duration) -> u64 {
        duration.as_millis().try_into().unwrap_or(u64::MAX)
    }

    pub(super) fn supervise_current(
        input: impl FnOnce() -> io::Result<File>,
        budget: Duration,
        start: Instant,
        record: Option<Record<'_>>,
        resolve: impl FnOnce(Duration) -> Option<Resolved>,
    ) -> Result<Outcome, Verdict> {
        supervise(
            || admit_current_project().map(|(project, ..)| project),
            input,
            start_worker,
            budget,
            start,
            record,
            resolve,
        )
    }

    // The error branch carries a refusal produced here, with its own delivery rule.
    fn supervise(
        admit: impl FnOnce() -> Option<PathBuf>,
        input: impl FnOnce() -> io::Result<File>,
        launch: impl FnOnce() -> io::Result<Child>,
        budget: Duration,
        start: Instant,
        record: Option<Record<'_>>,
        resolve: impl FnOnce(Duration) -> Option<Resolved>,
    ) -> Result<Outcome, Verdict> {
        let Some(project) = admit() else {
            return Ok(Outcome::Verdict(entry_verdict((0, ""))));
        };
        let event = input()
            .and_then(NonblockingFile::new)
            .map_err(|_| EVENT_READ_REFUSAL)
            .and_then(|input| {
                read_event(EventSource {
                    input,
                    start,
                    budget,
                })
            });
        if remaining(start, budget).is_zero() {
            return Ok(Outcome::Verdict(entry_verdict((0, ""))));
        }
        let input = match event {
            Ok(input) => input,
            Err(refusal) => return Err(entry_verdict(refusal)),
        };
        match run_with_launch(&input, start, budget, launch) {
            Ok(verdict) => Ok(Outcome::Verdict(verdict)),
            Err(failure) => {
                match record {
                    Some(record) => record_failure(record, &failure, start, budget),
                    None => record_resolved(resolve, &failure, start, budget, start_writer),
                }
                if let Some(refusal) = delegation_decision(&input, &project, extract_tool_name)
                    .filter(|answer| answer.status != 0)
                {
                    return Err(entry_verdict((refusal.status, &refusal.stderr)));
                }
                Ok(Outcome::SupplyFailure(failure))
            }
        }
    }

    pub(super) fn run_cli() -> ExitCode {
        let start = Instant::now();
        let input = || io::stdin().as_fd().try_clone_to_owned().map(File::from);
        let outcome = supervise_current(
            input,
            DEFAULT_BUDGET,
            start,
            None,
            guard_record_facts::resolve,
        );
        ExitCode::from(relay(
            outcome,
            io::stdout().as_fd(),
            io::stderr().as_fd(),
            start,
            DEFAULT_BUDGET,
        ) as u8)
    }

    fn relay(
        outcome: Result<Outcome, Verdict>,
        stdout: BorrowedFd<'_>,
        stderr: BorrowedFd<'_>,
        start: Instant,
        budget: Duration,
    ) -> i32 {
        let (verdict, own_refusal) = match outcome {
            Ok(Outcome::Verdict(verdict)) => (verdict, false),
            Err(refusal) => (refusal, true),
            Ok(Outcome::SupplyFailure(_)) => return 0,
        };
        let mut sinks = [
            Sink::new(stdout, &verdict.stdout),
            Sink::new(stderr, &verdict.stderr),
        ];
        if own_refusal && sinks[1].is_stream() {
            sinks[1].write();
        }
        loop {
            let mut fds = sinks
                .each_ref()
                .map(|sink| interest(sink.fd(), libc::POLLOUT));
            if fds.iter().all(|fd| fd.fd < 0) {
                break;
            }
            let time = remaining(start, budget);
            if time.is_zero()
                || poll_for(&mut fds, time).is_err()
                || remaining(start, budget).is_zero()
            {
                break;
            }
            for (sink, fd) in sinks.iter_mut().zip(fds) {
                if fd.revents != 0 {
                    sink.write();
                }
            }
        }
        let [stdout, stderr] = sinks;
        drop(stderr);
        drop(stdout);
        verdict.status
    }

    struct Sink<'a> {
        target: Option<NonblockingFile>,
        bytes: &'a [u8],
    }

    impl<'a> Sink<'a> {
        fn new(fd: BorrowedFd<'_>, bytes: &'a [u8]) -> Self {
            let target = if bytes.is_empty() {
                None
            } else {
                fd.try_clone_to_owned()
                    .ok()
                    .and_then(|fd| NonblockingFile::new(File::from(fd)).ok())
            };
            Self { target, bytes }
        }

        fn fd(&self) -> Option<RawFd> {
            self.target
                .as_ref()
                .filter(|_| !self.bytes.is_empty())
                .map(|target| target.file.as_raw_fd())
        }

        // Only a pipe or socket honours O_NONBLOCK on write; a regular file on a
        // stalled filesystem could hold the launcher past the deadline.
        fn is_stream(&self) -> bool {
            self.target
                .as_ref()
                .and_then(|target| target.file.metadata().ok())
                .is_some_and(|meta| meta.file_type().is_fifo() || meta.file_type().is_socket())
        }

        fn write(&mut self) {
            if let Some(target) = &mut self.target {
                match target.file.write(self.bytes) {
                    Ok(count) if count != 0 => {
                        self.bytes = &self.bytes[count..];
                    }
                    Err(error) if is_retryable(&error) => {}
                    _ => self.bytes = &[],
                }
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::{guard_supply_state::Token, plugin_pre_tool_entry::admit_project};
        use std::{
            cell::Cell,
            fs,
            io::Seek,
            os::{fd::OwnedFd, unix::net::UnixStream},
            path::Path,
        };

        fn admitted_project() -> tempfile::TempDir {
            let project = tempfile::tempdir().unwrap();
            let harness = project.path().join("harness");
            fs::create_dir(&harness).unwrap();
            fs::write(
                harness.join("project-hooks.json"),
                r#"{"schema_version":4,"delivery":"plugin","jobs":["pre-tool-use"],"except":[]}"#,
            )
            .unwrap();
            project
        }

        #[test]
        fn supervisor_input_setup_error_refuses_without_worker() {
            let project = admitted_project();
            let root = project.path();
            let marker = root.join("worker-started");
            let refusal = supervise(
                || admit_project(Some(root.as_os_str()), root),
                || Err(io::Error::other("synthetic input setup error")),
                || {
                    fs::write(&marker, b"started").unwrap();
                    Err(io::ErrorKind::NotFound.into())
                },
                DEFAULT_BUDGET,
                Instant::now(),
                None,
                |_| None,
            )
            .expect_err("input setup error must produce a supervisor refusal");
            assert_eq!(refusal.status, 2);
            assert!(refusal.stdout.is_empty());
            assert_eq!(
                refusal.stderr,
                b"[PreToolUse BLOCK] PreToolUse payload unreadable or exceeds 16777216 bytes\n"
            );
            assert!(!marker.exists());
        }

        #[test]
        fn supervisor_refusals_reach_stream_stderr_after_output_cutoff() {
            let project = admitted_project();
            let root = project.path();
            for (event, expected) in [
                (None, EVENT_READ_REFUSAL.1),
                (
                    Some(b"1 {\"tool_\0name\":\"Agent\"}".as_slice()),
                    crate::delegation_policy::MALFORMED.1,
                ),
            ] {
                let outcome = || {
                    supervise(
                        || admit_project(Some(root.as_os_str()), root),
                        || {
                            let event = event.ok_or(io::ErrorKind::InvalidInput)?;
                            let mut file = tempfile::tempfile()?;
                            file.write_all(event)?;
                            file.rewind()?;
                            Ok(file)
                        },
                        || Err(io::ErrorKind::NotFound.into()),
                        DEFAULT_BUDGET,
                        Instant::now(),
                        None,
                        |_| None,
                    )
                };
                let stdout = tempfile::tempfile().unwrap();
                let (mut reader, writer) = UnixStream::pair().unwrap();
                let file = tempfile::tempfile().unwrap();
                let refused = |outcome, stderr: BorrowedFd<'_>| {
                    relay(
                        outcome,
                        stdout.as_fd(),
                        stderr,
                        Instant::now(),
                        Duration::ZERO,
                    )
                };
                assert_eq!(refused(outcome(), writer.as_fd()), 2);
                drop(writer);
                let mut bytes = Vec::new();
                reader.read_to_end(&mut bytes).unwrap();
                assert_eq!(bytes, expected.as_bytes());
                // A regular file may block on a stalled filesystem: no write after cutoff.
                assert_eq!(refused(outcome(), file.as_fd()), 2);
                assert_eq!(file.metadata().unwrap().len(), 0);
                assert_eq!(stdout.metadata().unwrap().len(), 0);
            }
        }

        #[test]
        fn supervisor_input_cutoff_does_not_consume_ready_bytes() {
            let (reader, mut writer) = UnixStream::pair().unwrap();
            writer.write_all(b"x").unwrap();
            let mut source = EventSource {
                input: NonblockingFile::new(File::from(OwnedFd::from(reader))).unwrap(),
                start: Instant::now(),
                budget: Duration::ZERO,
            };
            let mut byte = [0];
            assert_eq!(
                source.read(&mut byte).unwrap_err().kind(),
                io::ErrorKind::TimedOut
            );
            source.input.file.read_exact(&mut byte).unwrap();
            assert_eq!(byte, *b"x");
        }

        fn shell(script: &str) -> Command {
            let mut command = Command::new("/bin/sh");
            command
                .args(["-c", script, "worker"])
                .env_clear()
                .process_group(0)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            command
        }

        #[allow(unsafe_code)]
        fn assert_reaped(pid: u32) {
            // SAFETY: signal zero checks the PID of a process started by this test.
            assert_eq!(unsafe { libc::kill(pid as libc::pid_t, 0) }, -1);
            assert_eq!(io::Error::last_os_error().raw_os_error(), Some(libc::ESRCH));
        }

        fn wait_for(mut ready: impl FnMut() -> bool) {
            let start = Instant::now();
            while !ready() {
                assert!(start.elapsed() < Duration::from_secs(3));
                thread::sleep(POLL_INTERVAL);
            }
        }

        #[test]
        fn guard_refusal_observed_at_cutoff() {
            let start = Instant::now();
            let child = shell("printf '%s' \"$1\"; printf refusal >&2; exit 2")
                .arg(std::str::from_utf8(MARKER).unwrap())
                .spawn()
                .unwrap();
            let mut worker = Worker::new(child, start, Duration::from_secs(1));
            wait_for(|| exited(worker.child.as_ref().unwrap()).unwrap());
            let verdict = collect(&mut worker, b"", start, Duration::ZERO, exited).unwrap();
            assert_eq!(
                (verdict.status, verdict.stdout, verdict.stderr),
                (2, vec![], b"refusal".to_vec())
            );
        }

        #[test]
        fn guard_refusal_wins_cutoff_cleanup_race() {
            let start = Instant::now();
            let child =
                shell(r#"printf '%s' "$1"; IFS= read -r release; printf refusal >&2; exit 2"#)
                    .arg(std::str::from_utf8(MARKER).unwrap())
                    .spawn()
                    .unwrap();
            let mut release = File::from(
                child
                    .stdin
                    .as_ref()
                    .unwrap()
                    .as_fd()
                    .try_clone_to_owned()
                    .unwrap(),
            );
            let mut worker = Worker::new(child, start, Duration::from_secs(3));
            let verdict = collect(&mut worker, b"", start, Duration::ZERO, |child| {
                // Commit the live result before releasing the fixture. It
                // exits before cleanup acts on that last probe.
                let live_probe = exited(child)?;
                assert!(!live_probe);
                release.write_all(b"go\n").unwrap();
                wait_for(|| exited(child).unwrap());
                Ok(live_probe)
            })
            .unwrap();
            assert_eq!(
                (verdict.status, verdict.stdout, verdict.stderr),
                (2, vec![], b"refusal".to_vec())
            );
        }

        #[test]
        fn guard_interrupted_probe_checks_cutoff() {
            let start = Instant::now();
            let child = shell("exec /bin/sleep 3").spawn().unwrap();
            let pid = child.id();
            let mut worker = Worker::new(child, start, Duration::from_secs(3));
            let mut calls = 0;
            let failure = collect(&mut worker, b"", start, Duration::ZERO, |_| {
                calls += 1;
                assert_eq!(calls, 1, "a second probe bypassed the cutoff");
                Err(io::ErrorKind::Interrupted.into())
            })
            .unwrap_err();
            assert_eq!(failure.class, LauncherFailure::Timeout);
            assert_reaped(pid);
        }

        #[derive(Debug, PartialEq)]
        enum Call {
            Group,
            Leader,
            Exited,
            AwaitExit,
            TryWait,
            Wait,
            Time,
            Sleep,
        }

        struct CleanupScript(std::collections::VecDeque<(Call, i32)>);

        impl CleanupScript {
            fn next(&mut self, call: Call) -> i32 {
                let (expected, result) = self.0.pop_front().expect("extra cleanup action");
                assert_eq!(call, expected);
                result
            }

            fn result(&mut self, call: Call) -> io::Result<i32> {
                let result = self.next(call);
                if result < 0 {
                    Err(io::Error::from_raw_os_error(-result))
                } else {
                    Ok(result)
                }
            }
        }

        impl Cleanup for CleanupScript {
            fn signal_group(&mut self) -> io::Result<()> {
                self.result(Call::Group).map(|_| ())
            }

            fn signal_leader(&mut self) -> io::Result<()> {
                self.result(Call::Leader).map(|_| ())
            }

            fn exited(&mut self, blocking: bool) -> io::Result<bool> {
                let call = if blocking {
                    Call::AwaitExit
                } else {
                    Call::Exited
                };
                self.result(call).map(|result| result != 0)
            }

            fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
                use std::os::unix::process::ExitStatusExt;
                self.result(Call::TryWait)
                    .map(|result| (result != 0).then(|| ExitStatus::from_raw(result)))
            }

            fn wait(&mut self) -> io::Result<ExitStatus> {
                use std::os::unix::process::ExitStatusExt;
                self.result(Call::Wait).map(ExitStatus::from_raw)
            }

            fn remaining(&mut self) -> Duration {
                Duration::from_millis(self.next(Call::Time) as u64)
            }

            fn sleep(&mut self, time: Duration) {
                assert_eq!(time, Duration::from_millis(self.next(Call::Sleep) as u64));
            }
        }

        fn replay_cleanup(steps: Vec<(Call, i32)>) -> io::Result<ExitStatus> {
            let mut script = CleanupScript(steps.into());
            let result = cleanup(&mut script);
            assert!(
                script.0.is_empty(),
                "skipped cleanup actions: {:?}",
                script.0
            );
            result
        }

        #[test]
        fn guard_cleanup_retries_zombie_group_without_sleep() {
            use Call::*;
            assert_eq!(
                replay_cleanup(vec![
                    (Group, -libc::EPERM),
                    (Leader, -libc::ESRCH),
                    (Time, 100),
                    (Exited, 1),
                    (Group, -libc::EPERM),
                    (Leader, -libc::ESRCH),
                    (Time, 100),
                    (Exited, 1),
                    (Wait, 2 << 8),
                ])
                .unwrap()
                .code(),
                Some(2)
            );
        }

        #[test]
        fn guard_cleanup_does_not_block_on_unsignaled_live_leader() {
            use Call::*;
            let denied = -libc::EPERM;
            assert_eq!(
                replay_cleanup(vec![
                    (Group, denied),
                    (Leader, denied),
                    (Time, 100),
                    (Exited, 0),
                    (Sleep, 1),
                    (Group, denied),
                    (Leader, denied),
                    (Time, 0),
                    (Exited, 0),
                    (Group, denied),
                    (Leader, denied),
                    (Time, 0),
                    (Exited, 0),
                    (TryWait, 0),
                ])
                .unwrap_err()
                .raw_os_error(),
                Some(libc::EPERM)
            );
        }

        #[test]
        fn guard_cleanup_reaps_after_signal_reaches_live_leader() {
            use Call::*;
            assert!(
                replay_cleanup(vec![
                    (Group, -libc::ESRCH),
                    (Leader, -libc::EPERM),
                    (TryWait, 0),
                    (Time, 100),
                    (Sleep, 1),
                    (Leader, 0),
                    (TryWait, 0),
                    (Time, 0),
                    (Wait, -libc::EINTR),
                    (Wait, libc::SIGKILL),
                ])
                .unwrap()
                .code()
                .is_none()
            );
        }

        #[test]
        fn guard_cleanup_retries_denied_group_after_signaled_leader_exits() {
            use Call::*;
            assert!(
                replay_cleanup(vec![
                    (Group, -libc::EPERM),
                    (Leader, 0),
                    (Time, 0),
                    (AwaitExit, 1),
                    (Group, -libc::EPERM),
                    (Leader, -libc::ESRCH),
                    (Time, 0),
                    (AwaitExit, 1),
                    (Wait, libc::SIGKILL),
                ])
                .unwrap()
                .code()
                .is_none()
            );
        }

        #[test]
        fn guard_cleanup_reaps_exited_leader_when_group_is_absent() {
            use Call::*;
            assert_eq!(
                replay_cleanup(vec![
                    (Group, -libc::ESRCH),
                    (Leader, -libc::ESRCH),
                    (TryWait, 2 << 8),
                ])
                .unwrap()
                .code(),
                Some(2)
            );
        }

        #[test]
        fn guard_cleanup_returns_nonretryable_wait_errors() {
            use Call::*;
            for error in [libc::EIO, libc::ECHILD] {
                assert_eq!(
                    replay_cleanup(vec![(Group, 0), (Leader, 0), (TryWait, -error)])
                        .unwrap_err()
                        .raw_os_error(),
                    Some(error)
                );
                assert_eq!(
                    replay_cleanup(vec![
                        (Group, 0),
                        (Leader, 0),
                        (TryWait, 0),
                        (Time, 0),
                        (Wait, -error),
                    ])
                    .unwrap_err()
                    .raw_os_error(),
                    Some(error)
                );
            }
        }

        #[test]
        fn guard_cleanup_does_not_reap_after_other_group_errors() {
            use Call::*;
            assert_eq!(
                replay_cleanup(vec![
                    (Group, -libc::EIO),
                    (Leader, 0),
                    (Time, 100),
                    (Sleep, 1),
                    (Group, -libc::EIO),
                    (Leader, -libc::ESRCH),
                    (Time, 0),
                    (Group, -libc::EIO),
                    (Leader, -libc::ESRCH),
                    (Time, 0),
                ])
                .unwrap_err()
                .raw_os_error(),
                Some(libc::EIO)
            );
        }

        #[test]
        fn guard_stderr_overflow_before_handshake_is_missing_capability() {
            let mut flood = tempfile::NamedTempFile::new().unwrap();
            flood.write_all(&vec![0; STREAM_BYTES + 1]).unwrap();
            let start = Instant::now();
            let child = shell("/bin/cat \"$1\" >&2; /bin/sleep 0.1; exit 64")
                .arg(flood.path())
                .spawn()
                .unwrap();
            let mut worker = Worker::new(child, start, Duration::from_secs(2));
            let failure =
                collect(&mut worker, b"", start, Duration::from_secs(1), exited).unwrap_err();
            assert_eq!(failure.class, LauncherFailure::MissingCapability);
            assert!(!failure.handshake_seen);
        }

        #[test]
        fn guard_checks_budget_around_launch() {
            let result = run_with_launch(b"", Instant::now(), Duration::ZERO, || {
                panic!("spent budget started a worker")
            });
            assert_eq!(result.unwrap_err().class, LauncherFailure::Timeout);

            let mut pid = None;
            let result = run_with_launch(b"", Instant::now(), Duration::from_millis(80), || {
                let child = shell("printf '%s' \"$1\"; exit 2")
                    .arg(std::str::from_utf8(MARKER).unwrap())
                    .spawn()?;
                pid = Some(child.id());
                wait_for(|| exited(&child).unwrap());
                thread::sleep(Duration::from_millis(85));
                Ok(child)
            });
            let failure = result.unwrap_err();
            assert_eq!(failure.class, LauncherFailure::Timeout);
            assert!(!failure.handshake_seen);
            assert_reaped(pid.unwrap());
        }

        #[test]
        fn guard_writer_cutoff_default_7250() {
            assert_eq!(WRITER_ALLOWANCE, Duration::from_millis(250));
            let start = Instant::now();
            let cutoff = |budget: Duration, now: u64| {
                writer_cutoff(start, budget, start + Duration::from_millis(now))
                    .map(|cutoff| cutoff - start)
            };
            let at = |millis| Some(Duration::from_millis(millis));
            assert_eq!(cutoff(DEFAULT_BUDGET, 7_000), at(7_250));
            assert_eq!(cutoff(DEFAULT_BUDGET, 5), at(255));
            assert_eq!(cutoff(DEFAULT_BUDGET, 7_400), at(7_250));
            // The fixture budget: 1,600 ms with a 400 ms reserve ends at 1,400 ms.
            assert_eq!(cutoff(Duration::from_millis(1_600), 1_300), at(1_400));
            assert_eq!(cutoff(Duration::from_millis(1_600), 0), at(250));
        }

        fn synthetic_record(state: &Path) -> Record<'_> {
            Record {
                facts: Facts {
                    state_root: state,
                    account_uid: 0,
                    host_id: Token::new("test-host").unwrap(),
                    account_id: Token::new("test-account").unwrap(),
                    lock_wait: Duration::from_secs(5),
                },
                key: serde_json::from_value(serde_json::json!({
                    "cli": "codex", "entry_class": "clean-settings", "release_id": "test-release"
                }))
                .unwrap(),
                pins: serde_json::from_value(serde_json::json!({
                    "target": "test-target", "cli_version": "1.0.0",
                    "release_commit": "1".repeat(40), "expected_package": "2".repeat(64),
                    "expected_native": "3".repeat(64), "registration": "4".repeat(64),
                    "marker_version": "v1"
                }))
                .unwrap(),
            }
        }

        #[test]
        fn guard_writer_skips_dispatch_after_cutoff() {
            let state = tempfile::tempdir().unwrap();
            let start = Instant::now();
            // 8 ms keeps a 2 ms reserve, so the writer had to end by 7 ms.
            let budget = Duration::from_millis(8);
            thread::sleep(budget);
            let cutoff = writer_cutoff(start, budget, Instant::now()).unwrap();
            assert_eq!(cutoff - start, Duration::from_millis(7));
            dispatch(
                synthetic_record(state.path()),
                &Failure::timeout(false),
                start,
                cutoff,
                || panic!("a writer started after the cutoff"),
            );
            assert!(fs::read_dir(state.path()).unwrap().next().is_none());
        }

        fn synthetic_resolved(state: &Path) -> Resolved {
            let Record { facts, key, pins } = synthetic_record(state);
            Resolved {
                state_root: facts.state_root.to_path_buf(),
                account_uid: facts.account_uid,
                host_id: facts.host_id,
                account_id: facts.account_id,
                key,
                pins,
            }
        }

        // One `{}` event, which an admitted project lets through on a supply
        // failure. The resolver counts its calls and answers `None`.
        fn supervise_resolving(
            admit: impl FnOnce() -> Option<PathBuf>,
            launch: impl FnOnce() -> io::Result<Child>,
            budget: Duration,
            calls: &Cell<u32>,
        ) -> Result<Outcome, Verdict> {
            let input = || {
                let mut file = tempfile::tempfile()?;
                file.write_all(b"{}")?;
                file.rewind()?;
                Ok(file)
            };
            supervise(admit, input, launch, budget, Instant::now(), None, |wait| {
                calls.set(calls.get() + 1);
                let limit = budget - record_reserve(budget) / 2;
                assert!(!wait.is_zero() && wait <= limit, "{wait:?}");
                None
            })
        }

        #[test]
        fn guard_resolver_not_called_on_verdict() {
            let project = admitted_project();
            let root = project.path();
            for status in [0, 2] {
                let calls = Cell::new(0);
                let outcome = supervise_resolving(
                    || admit_project(Some(root.as_os_str()), root),
                    || {
                        shell(&format!("printf '%s' \"$1\"; exit {status}"))
                            .arg(std::str::from_utf8(MARKER).unwrap())
                            .spawn()
                    },
                    DEFAULT_BUDGET,
                    &calls,
                );
                assert!(
                    matches!(&outcome, Ok(Outcome::Verdict(verdict)) if verdict.status == status),
                    "{outcome:?}"
                );
                assert_eq!(calls.get(), 0);
            }
        }

        #[test]
        fn guard_resolver_not_called_in_undeclared_repo() {
            let project = tempfile::tempdir().unwrap();
            let root = project.path();
            let calls = Cell::new(0);
            let outcome = supervise_resolving(
                || admit_project(Some(root.as_os_str()), root),
                || panic!("an undeclared project started a worker"),
                DEFAULT_BUDGET,
                &calls,
            );
            assert!(
                matches!(&outcome, Ok(Outcome::Verdict(verdict)) if verdict.status == 0),
                "{outcome:?}"
            );
            assert_eq!(calls.get(), 0);
        }

        #[test]
        fn guard_resolver_called_once_on_supply_failure() {
            let project = admitted_project();
            let root = project.path();
            let calls = Cell::new(0);
            let outcome = supervise_resolving(
                || admit_project(Some(root.as_os_str()), root),
                || Err(io::ErrorKind::NotFound.into()),
                DEFAULT_BUDGET,
                &calls,
            );
            assert!(
                matches!(&outcome, Ok(Outcome::SupplyFailure(_))),
                "{outcome:?}"
            );
            assert_eq!(calls.get(), 1);
        }

        #[test]
        fn guard_resolver_not_called_after_cutoff() {
            let project = admitted_project();
            let root = project.path();
            let calls = Cell::new(0);
            // 80 ms keeps a 20 ms reserve: the launch ends after 60 ms and the
            // record had to start by 70 ms.
            let outcome = supervise_resolving(
                || admit_project(Some(root.as_os_str()), root),
                || {
                    thread::sleep(Duration::from_millis(75));
                    Err(io::ErrorKind::NotFound.into())
                },
                Duration::from_millis(80),
                &calls,
            );
            assert!(
                matches!(&outcome, Ok(Outcome::SupplyFailure(failure))
                    if failure.class == LauncherFailure::Timeout),
                "{outcome:?}"
            );
            assert_eq!(calls.get(), 0);
        }

        #[test]
        fn guard_unresolved_facts_keep_fallback_bytes() {
            let project = admitted_project();
            let root = project.path();
            let calls = Cell::new(0);
            let outcome = supervise_resolving(
                || admit_project(Some(root.as_os_str()), root),
                || Err(io::ErrorKind::NotFound.into()),
                DEFAULT_BUDGET,
                &calls,
            );
            assert_eq!(calls.get(), 1);
            let stdout = tempfile::tempfile().unwrap();
            let stderr = tempfile::tempfile().unwrap();
            let status = relay(
                outcome,
                stdout.as_fd(),
                stderr.as_fd(),
                Instant::now(),
                DEFAULT_BUDGET,
            );
            assert_eq!(status, 0);
            assert_eq!(stdout.metadata().unwrap().len(), 0);
            assert_eq!(stderr.metadata().unwrap().len(), 0);
            // Unresolved facts start no writer.
            record_resolved(
                |_| None,
                &Failure::spawn(io::ErrorKind::NotFound.into()),
                Instant::now(),
                DEFAULT_BUDGET,
                || panic!("a writer started without facts"),
            );
        }

        #[test]
        fn guard_writer_cutoff_counts_from_resolution() {
            let state = tempfile::tempdir().unwrap();
            let started = Cell::new(false);
            // A resolution longer than the writer allowance still leaves the
            // writer its own time.
            record_resolved(
                |_| {
                    thread::sleep(WRITER_ALLOWANCE + Duration::from_millis(20));
                    Some(synthetic_resolved(state.path()))
                },
                &Failure::spawn(io::ErrorKind::NotFound.into()),
                Instant::now(),
                DEFAULT_BUDGET,
                || {
                    started.set(true);
                    Err(io::ErrorKind::NotFound.into())
                },
            );
            assert!(started.get());
            assert!(fs::read_dir(state.path()).unwrap().next().is_none());
        }

        fn worker_fixture(dir: &Path, mode: &str) -> Command {
            let mut command = Command::new(env::current_exe().unwrap());
            command
                .args([
                    "--ignored",
                    "--exact",
                    "guard_launcher::unix::tests::cleanup_fixture",
                ])
                .env_clear()
                .env("HOME", dir)
                .env("TMPDIR", dir)
                .env("MODE", mode)
                .current_dir(dir)
                .process_group(0)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            command
        }

        #[test]
        #[ignore = "subprocess entry for cleanup tests"]
        #[allow(unsafe_code)]
        fn cleanup_fixture() {
            let mode = env::var("MODE").unwrap();
            if mode == "move-leader" {
                // SAFETY: this disposable subprocess moves only itself.
                assert_eq!(
                    unsafe { libc::setpgid(0, libc::getpgid(libc::getppid())) },
                    0
                );
            } else if mode == "escape" {
                // Start as a normal member of the leader's group.
                // SAFETY: this disposable subprocess moves only itself.
                assert_ne!(unsafe { libc::setsid() }, -1);
            } else if mode != "stay" {
                let child = worker_fixture(Path::new("."), "stay").spawn().unwrap();
                let _worker = Worker::new(child, Instant::now(), Duration::from_secs(2));
                wait_for(|| Path::new("stay-ready").exists());
                if mode == "abort" {
                    // Emulate a panic-abort exit without asking the OS for a crash report.
                    // SAFETY: this disposable process exits without running destructors.
                    unsafe { libc::_exit(99) };
                }
                std::fs::write("supervisor-ready", b"").unwrap();
                thread::sleep(Duration::from_secs(2));
                return;
            }
            std::fs::write(format!("{mode}-ready"), b"").unwrap();
            if mode == "move-leader" {
                wait_for(|| Path::new("move-leader-release").exists());
            } else {
                thread::sleep(Duration::from_millis(600));
            }
            std::fs::write(format!("{mode}-survived"), b"").unwrap();
        }

        #[test]
        fn guard_reaps_leader_that_changed_group() {
            let dir = tempfile::tempdir().unwrap();
            let child = worker_fixture(dir.path(), "move-leader").spawn().unwrap();
            let pid = child.id();
            let mut worker = Worker::new(child, Instant::now(), Duration::from_secs(1));
            wait_for(|| dir.path().join("move-leader-ready").exists());
            use std::os::unix::process::ExitStatusExt;
            let status = worker.finish();
            std::fs::write(dir.path().join("move-leader-release"), b"").unwrap();
            assert_eq!(status.unwrap().signal(), Some(libc::SIGKILL));
            assert_reaped(pid);
        }

        #[test]
        fn guard_cleanup_runs_on_unwind() {
            let child = shell("exec /bin/sleep 2").spawn().unwrap();
            let pid = child.id();
            let result = std::panic::catch_unwind(move || {
                let _worker = Worker::new(child, Instant::now(), Duration::from_secs(1));
                panic!("unwind after spawn");
            });
            assert!(result.is_err());
            assert_reaped(pid);
        }

        #[test]
        fn guard_cleanup_limits_are_observable() {
            let dir = tempfile::tempdir().unwrap();
            let executable = env::current_exe().unwrap();
            let child = shell(
                "\"$1\" --ignored --exact guard_launcher::unix::tests::cleanup_fixture >/dev/null &\n\
                 while [ ! -f escape-ready ]; do /bin/sleep 0.01; done; exit 0"
            ).arg(executable).env("MODE", "escape").current_dir(dir.path()).spawn().unwrap();
            let mut worker = Worker::new(child, Instant::now(), Duration::from_secs(1));
            wait_for(|| exited(worker.child.as_ref().unwrap()).unwrap());
            worker.finish().unwrap();
            wait_for(|| dir.path().join("escape-survived").exists());

            for mode in ["abort", "killed"] {
                let dir = tempfile::tempdir().unwrap();
                let mut supervisor = worker_fixture(dir.path(), mode).spawn().unwrap();
                if mode == "killed" {
                    wait_for(|| dir.path().join("supervisor-ready").exists());
                    supervisor.kill().unwrap();
                }
                let mut status = None;
                wait_for(|| {
                    status = supervisor.try_wait().unwrap();
                    status.is_some()
                });
                assert!(!status.unwrap().success());
                wait_for(|| dir.path().join("stay-survived").exists());
            }
        }
    }
}
