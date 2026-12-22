//! One bounded child of this host. Only the declared argv runs, in the project itself.
use super::{
    Reply,
    contract::{self, Check},
    record::Run,
    resolver, verdict,
};
use crate::{
    digest::sha256,
    executor_process_unix::{
        available, child_exited, install_interrupts, interruption, signal_owned_group,
    },
    executor_verifier::poll_account_group_empty,
    executor_worktree::redact_secret_like_content,
    mir_core::capabilities::mcp::closed_json_bytes,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    ffi::OsString,
    io::{self, Read},
    os::{
        fd::AsRawFd,
        unix::process::{CommandExt, ExitStatusExt},
    },
    path::Path,
    process::{Child, Command, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};

const CAP: usize = 4 * 1024 * 1024;
const GRACE: Duration = Duration::from_secs(2);
const TICK: Duration = Duration::from_millis(5);

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Request {
    v: u8,
    kind: String,
    project: String,
    contract: String,
    // Null as in the view: there is no snapshot and no host policy to name.
    input: (),
    policy: (),
    source: Value,
    level: String,
    ids: Vec<String>,
    test: Option<String>,
}

fn parse(input: &[u8]) -> Option<Request> {
    let value = closed_json_bytes(input)?;
    let request: Request = serde_json::from_value(value.clone()).ok()?;
    (request.v == 1
        && request.kind == "run"
        && contract::valid_source(&request.source)
        && serde_json::to_value(&request).ok()? == value)
        .then_some(request)
}

/// Adds one test name where the framework takes an exact name. A declaration that already
/// selects tests, or hides the framework behind a wrapper, has no such place.
fn exact(
    check: &Check,
    cwd: &Path,
    argv: &mut Vec<String>,
    name: &str,
) -> Result<(), &'static str> {
    // pytest reads arguments from a file for `@name`.
    if name.is_empty()
        || name.starts_with(['-', '@'])
        || name.chars().count() > 512
        || name.chars().any(char::is_control)
    {
        return Err("invalid-test");
    }
    let after = |word: &str, from: usize| {
        let is = |a: &String| Path::new(a).file_name().is_some_and(|n| n == word);
        Some(from + argv.get(from..)?.iter().position(is)? + 1)
    };
    let free = match check.adapter.as_str() {
        "pytest" => after("pytest", 0).filter(|&at| {
            let selects =
                |a: &String| !a.starts_with('-') && (a.contains("::") || cwd.join(a).exists());
            name.contains("::") && !argv[at..].iter().any(selects)
        }),
        "unittest" => after("unittest", 0)
            .filter(|&at| at > 1 && argv[at - 2] == "-m")
            .filter(|&at| argv[at..].iter().all(|a| a.starts_with('-'))),
        "cargo" => after("cargo", 0).and_then(|at| after("test", at)),
        _ => None,
    };
    let at = free.ok_or("no-exact-test")?;
    if check.adapter == "cargo" {
        if !argv[at..].iter().any(|a| a == "--") {
            argv.push("--".into());
        }
        argv.push("--exact".into());
    }
    argv.push(name.into());
    Ok(())
}

/// The crate's own grammar for secret names, and names that hold such a word anywhere.
fn credential(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    let line = format!("{name}=x");
    ["TOKEN", "SECRET", "PASSWORD", "CREDENTIAL", "API_KEY"]
        .iter()
        .any(|word| upper.contains(word))
        || redact_secret_like_content(&line).map_or(true, |clean| clean != line)
}

#[derive(Default)]
pub(super) struct Stream {
    pub bytes: Vec<u8>,
    total: usize,
    pub cut: bool,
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
        let room = CAP - self.bytes.len();
        self.bytes
            .extend_from_slice(&chunk[..chunk.len().min(room)]);
        self.total += chunk.len();
        self.cut |= self.total > CAP;
        chunk.len()
    }

    fn log(&self, path: &Path) -> Value {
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

pub(super) fn run(input: &[u8]) -> Result<Reply, &'static str> {
    let request = parse(input).ok_or("invalid-request")?;
    contract::working(&request.source)?;
    let project = super::project()?;
    let contract = project.contract.as_ref().ok_or("missing-contract")?;
    if contract.project != request.project {
        return Err("project-mismatch");
    }
    if project.hash != request.contract {
        return Err("contract-changed");
    }
    let mut chosen = contract.checks.iter().filter(|check| {
        check.level == request.level && (request.ids.is_empty() || request.ids.contains(&check.id))
    });
    let check = chosen.next().ok_or("unknown-check")?;
    if request.ids.len() > 1 || chosen.next().is_some() {
        return Err("one-check-per-run");
    }
    let (mut argv, tool) = project.admit(check)?;
    let cwd = resolver::cwd(&project.root, check);
    if let Some(name) = &request.test {
        exact(check, &cwd, &mut argv, name)?;
    }
    let removed: Vec<OsString> = std::env::vars_os()
        .map(|(name, _)| name)
        .filter(|name| credential(&name.to_string_lossy()))
        .collect();
    let mut command = Command::new(&tool);
    command
        .args(&argv[1..])
        .current_dir(&cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    for name in &removed {
        command.env_remove(name);
    }
    let record = Run::create(&contract.project)?;
    install_interrupts();
    let started = Instant::now();
    let Ok(child) = command.spawn() else {
        record.discard();
        return Err("spawn-failed");
    };
    let ended = wait(child, Duration::from_secs(check.timeout_s.into()));
    let duration = started.elapsed().as_millis() as u64;
    let verdict = verdict::judge(&check.adapter, &ended);
    let mut gaps = super::GAPS.to_vec();
    if !argv[0].contains('/') {
        gaps.push("tool-unpinned");
    }
    if !record.prune() {
        gaps.push("old-runs-kept");
    }
    let mut removed: Vec<_> = removed.iter().map(|n| n.to_string_lossy()).collect();
    removed.sort_unstable();
    let mut status = verdict.status;
    let mut result = json!({
        "v":1,"kind":"result","run":record.id,"project":contract.project,"root":project.root.to_string_lossy(),
        "contract":project.hash,"input":null,"policy":null,"backend":null,"source":request.source,
        "check":check.id,"level":check.level,"claim":check.claim,"adapter":check.adapter,"test":request.test,
        "argv":argv,"tool":tool.to_string_lossy(),"cwd":check.cwd,"env_removed":removed,
        "status":status,"observed":verdict.observed,"exit":ended.exit,"signal":ended.signal,
        "ended_by":ended.by,"group_ended":ended.group_ended,"timeout_s":check.timeout_s,
        "start_ms":record.start_ms,"duration_ms":duration,"counts":verdict.counts,
        "failures":verdict.failures,"more_failures":verdict.more,
        "logs":{"stdout":ended.stdout.log(&record.dir.join("stdout.log")),
            "stderr":ended.stderr.log(&record.dir.join("stderr.log"))},
        "gaps":gaps
    });
    if record.save(&ended, &result).is_err() {
        // The observation stands, but `show` could not repeat it.
        status = "not-recorded";
        result["status"] = json!(status);
    }
    Ok((verdict::code(status), result))
}
