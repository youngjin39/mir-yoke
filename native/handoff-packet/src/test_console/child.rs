//! One child of this host. It ends at its deadline at the latest, and what it started ends with it.
use crate::digest::sha256;
use serde_json::{Value, json};
use std::{
    io::{self, Read},
    path::Path,
    process::{Child, Command},
    thread::sleep,
    time::{Duration, Instant},
};

#[cfg(unix)]
pub(super) use unix::run;
#[cfg(windows)]
pub(super) use windows::run;

const CAP: usize = 4 * 1024 * 1024;
const GRACE: Duration = Duration::from_secs(2);
const TICK: Duration = Duration::from_millis(5);

#[derive(Default)]
pub(super) struct Stream {
    pub bytes: Vec<u8>,
    total: usize,
    pub cut: bool,
}

impl Stream {
    fn add(&mut self, chunk: &[u8]) {
        let room = CAP - self.bytes.len();
        self.bytes
            .extend_from_slice(&chunk[..chunk.len().min(room)]);
        self.total += chunk.len();
        self.cut |= self.total > CAP;
    }

    pub fn log(&self, path: &Path) -> Value {
        json!({"path":path.to_string_lossy(),"sha256":sha256(&self.bytes),"bytes":self.total,"cut":self.cut})
    }
}

pub(super) struct Ended {
    pub exit: Option<i32>,
    pub signal: Option<i32>,
    pub by: Option<&'static str>,
    pub group_ended: bool,
    pub stdout: Stream,
    pub stderr: Stream,
}

#[cfg(unix)]
mod unix {
    use super::*;
    use crate::{
        executor_process_unix::{
            available, child_exited, install_interrupts, interruption, signal_owned_group,
        },
        executor_verifier::poll_account_group_empty,
    };
    use std::os::{
        fd::AsRawFd,
        unix::process::{CommandExt, ExitStatusExt},
    };

    /// Runs the command in a process group of its own.
    pub fn run(command: &mut Command, limit: Duration) -> io::Result<Ended> {
        install_interrupts();
        Ok(wait(command.process_group(0).spawn()?, limit))
    }

    /// Takes only what is queued, so a descendant that keeps the pipe open cannot stall us.
    fn queued(pipe: Option<&mut (impl Read + AsRawFd)>) -> io::Result<Vec<u8>> {
        let pipe = pipe.ok_or(io::ErrorKind::BrokenPipe)?;
        let mut chunk = vec![0; available(pipe.as_raw_fd())?];
        if !chunk.is_empty() {
            let count = pipe.read(&mut chunk)?;
            chunk.truncate(count);
        }
        Ok(chunk)
    }

    impl Stream {
        fn take(&mut self, pipe: &mut Option<impl Read + AsRawFd>) -> usize {
            let chunk = queued(pipe.as_mut()).unwrap_or_else(|error| {
                self.cut |= error.kind() != io::ErrorKind::Interrupted;
                Vec::new()
            });
            self.add(&chunk);
            chunk.len()
        }
    }

    /// Waits for the leader, the deadline or a signal, then ends and reaps the whole group.
    /// A descendant that made its own session is outside of the group and stays.
    fn wait(mut child: Child, limit: Duration) -> Ended {
        let started = Instant::now();
        let (mut out, mut err) = (child.stdout.take(), child.stderr.take());
        let (mut stdout, mut stderr) = (Stream::default(), Stream::default());
        let mut drain = || stdout.take(&mut out) + stderr.take(&mut err);
        // The leader stays unreaped until its group was signaled, so the ID stays ours.
        let by = loop {
            if child_exited(&child).unwrap_or(false) {
                break None;
            }
            match interruption() {
                0 => {}
                libc::SIGINT => break Some("SIGINT"),
                _ => break Some("SIGTERM"),
            }
            if started.elapsed() >= limit {
                break Some("timeout");
            }
            if drain() == 0 {
                sleep(TICK);
            }
        };
        if by.is_some() {
            let _ = signal_owned_group(&child, libc::SIGTERM);
            let asked = Instant::now();
            while asked.elapsed() < GRACE && !child_exited(&child).unwrap_or(false) {
                if drain() == 0 {
                    sleep(TICK);
                }
            }
        }
        let _ = signal_owned_group(&child, libc::SIGKILL);
        // Each poll gives a loaded host half a second to reap what was killed.
        let status = (0..10).find_map(|_| poll_account_group_empty(&mut child, "check").ok());
        let ended = Instant::now();
        let mut left = drain();
        while left > 0 && ended.elapsed() < GRACE {
            left = drain();
        }
        // Only a process outside of the group can still write here.
        stdout.cut |= left > 0;
        stderr.cut |= left > 0;
        Ended {
            exit: status.and_then(|s| s.code()),
            signal: status.and_then(|s| s.signal()),
            by,
            group_ended: status.is_some(),
            stdout,
            stderr,
        }
    }
}

#[cfg(windows)]
mod windows {
    use super::*;
    use crate::executor_hooks_windows::ProcessJob;
    use std::{
        process::ExitStatus,
        sync::mpsc::{Receiver, TryRecvError, sync_channel},
        thread,
    };

    /// What a thread read from one pipe. An empty chunk is the end.
    type Chunks = Receiver<io::Result<Vec<u8>>>;

    fn reader(mut pipe: impl Read + Send + 'static) -> Chunks {
        let (send, chunks) = sync_channel(16);
        thread::spawn(move || {
            loop {
                let mut chunk = vec![0; 64 * 1024];
                let read = pipe.read(&mut chunk).map(|count| {
                    chunk.truncate(count);
                    chunk
                });
                let last = read.as_ref().map_or(true, Vec::is_empty);
                if send.send(read).is_err() || last {
                    return;
                }
            }
        });
        chunks
    }

    impl Stream {
        /// How much came in, `None` after the end.
        fn take(&mut self, chunks: &Chunks) -> Option<usize> {
            match chunks.try_recv() {
                Ok(Ok(chunk)) => {
                    self.add(&chunk);
                    Some(chunk.len())
                }
                Ok(Err(_)) => {
                    self.cut = true;
                    Some(0)
                }
                Err(TryRecvError::Empty) => Some(0),
                Err(TryRecvError::Disconnected) => None,
            }
        }
    }

    /// Runs the command in a job, which ends all that it holds when it closes: here, and by the
    /// system when this console ends in any way. Nobody can ask such a tree to end by itself.
    pub fn run(command: &mut Command, limit: Duration) -> io::Result<Ended> {
        let (mut child, job) = ProcessJob::start(command)?;
        let started = Instant::now();
        let missing = || io::Error::from(io::ErrorKind::BrokenPipe);
        let out = reader(child.stdout.take().ok_or_else(missing)?);
        let err = reader(child.stderr.take().ok_or_else(missing)?);
        let (mut stdout, mut stderr) = (Stream::default(), Stream::default());
        let by = loop {
            if exited(&mut child).is_some() {
                break None;
            }
            if started.elapsed() >= limit {
                break Some("timeout");
            }
            let read = [stdout.take(&out), stderr.take(&err)];
            if read.iter().flatten().sum::<usize>() == 0 {
                sleep(TICK);
            }
        };
        if by.is_some() {
            // A closing job ends its processes with the status 0.
            let _ = child.kill();
        }
        drop(job);
        let ended = Instant::now();
        let mut status = exited(&mut child);
        let mut open = [true; 2];
        while (status.is_none() || open != [false; 2]) && ended.elapsed() < GRACE {
            let read = [stdout.take(&out), stderr.take(&err)];
            open = read.map(|read| read.is_some());
            if read.iter().flatten().sum::<usize>() == 0 {
                sleep(TICK);
            }
            status = status.or_else(|| exited(&mut child));
        }
        // Only a process outside of the job can still write here.
        stdout.cut |= open[0];
        stderr.cut |= open[1];
        Ok(Ended {
            exit: status.filter(|_| by.is_none()).and_then(|s| s.code()),
            signal: None,
            by,
            group_ended: status.is_some(),
            stdout,
            stderr,
        })
    }

    fn exited(child: &mut Child) -> Option<ExitStatus> {
        child.try_wait().ok().flatten()
    }
}
