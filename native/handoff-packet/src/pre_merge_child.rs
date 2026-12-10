//! Bounded child runner for the merge gate: stdin and stderr discarded, stdout discarded or
//! captured up to a cap, and a wall-clock ceiling after which the child is killed and reaped.
use std::io::{ErrorKind, Read};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Debug)]
pub(crate) enum ChildRun {
    Exited { status: ExitStatus, stdout: Vec<u8> },
    TimedOut,
    SpawnFailed,
}

/// Runs `command` (program, arguments and cwd set by the caller). `stdout_cap` `None` discards
/// stdout; `Some(cap)` keeps the first `cap` bytes and drains the rest so the child never blocks.
/// A grandchild that keeps the stdout pipe open cannot hold the call past `ceiling`: the result
/// is then `Exited` with the bytes read so far, and the grandchild is left running.
pub(crate) fn run_child(
    command: &mut Command,
    stdout_cap: Option<usize>,
    ceiling: Duration,
) -> ChildRun {
    let deadline = Instant::now() + ceiling;
    let stdout = match stdout_cap {
        Some(_) => Stdio::piped(),
        None => Stdio::null(),
    };
    command
        .stdin(Stdio::null())
        .stdout(stdout)
        .stderr(Stdio::null());
    let Ok(mut child) = command.spawn() else {
        return ChildRun::SpawnFailed;
    };
    let (sender, chunks) = mpsc::channel::<Vec<u8>>();
    if let (Some(cap), Some(mut pipe)) = (stdout_cap, child.stdout.take()) {
        // Never joined: a grandchild may hold the pipe open past the ceiling.
        let _ = thread::Builder::new().spawn(move || {
            let (mut kept, mut buffer) = (0, [0u8; 8192]);
            loop {
                match pipe.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(read) => {
                        let take = read.min(cap - kept);
                        kept += take;
                        if take > 0 && sender.send(buffer[..take].to_vec()).is_err() {
                            break;
                        }
                    }
                    Err(error) if error.kind() == ErrorKind::Interrupted => {}
                    Err(_) => break,
                }
            }
        });
    } else {
        drop(sender);
    }
    let (mut stdout, mut status, mut open) = (Vec::new(), None, true);
    loop {
        while open {
            match chunks.try_recv() {
                Ok(chunk) => stdout.extend_from_slice(&chunk),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => open = false,
            }
        }
        if status.is_none() {
            status = child.try_wait().ok().flatten();
        }
        let expired = Instant::now() >= deadline;
        match status {
            Some(status) if !open || expired => return ChildRun::Exited { status, stdout },
            None if expired => {
                let _ = child.kill();
                let _ = child.wait();
                return ChildRun::TimedOut;
            }
            _ => thread::sleep(Duration::from_millis(5)),
        }
    }
}
