//! Deterministic merge admission and isolated local verifier execution.
//!
//! Callers supply the dispatch, environment and scratch boundary explicitly. This
//! library never merges, commits, discovers repositories or launches a provider.
//! Verifiers execute argv directly in a detached checkout of the selected commit.
//! A legacy timeout kills and reaps the immediate child, like Python subprocess.run;
//! descendant process groups are not part of that contract.
//! Dispatch metadata and profile paths remain caller-owned trusted inputs, as in
//! the Python oracle: profile copying follows symlinks and is not a sandbox.
use crate::{executor_local::LocalConfig, executor_worktree::DispatchWorktree};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    ffi::OsStr,
    fmt, fs,
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    sync::atomic::{AtomicU64, Ordering},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    Unicode(std::string::FromUtf8Error),
    Git { code: Option<i32>, stderr: String },
    Local(crate::executor_local::Error),
    Worktree(crate::executor_worktree::Error),
    Invalid(String),
    Type(String),
    Pattern(crate::Error),
}
impl Error {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Io(e) => match e.kind() {
                io::ErrorKind::NotFound => "FileNotFoundError",
                io::ErrorKind::PermissionDenied => "PermissionError",
                io::ErrorKind::NotADirectory => "NotADirectoryError",
                io::ErrorKind::IsADirectory => "IsADirectoryError",
                io::ErrorKind::AlreadyExists => "FileExistsError",
                _ => "OSError",
            },
            Self::Unicode(_) => "UnicodeDecodeError",
            Self::Git { .. } => "CalledProcessError",
            Self::Local(e) => e.kind(),
            Self::Worktree(e) => e.kind(),
            Self::Invalid(_) | Self::Pattern(_) => "ValueError",
            Self::Type(_) => "TypeError",
        }
    }
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => e.fmt(f),
            Self::Unicode(e) => e.fmt(f),
            Self::Git { code, stderr } => write!(f, "git failed ({code:?}): {stderr}"),
            Self::Local(e) => e.fmt(f),
            Self::Worktree(e) => e.fmt(f),
            Self::Invalid(e) | Self::Type(e) => f.write_str(e),
            Self::Pattern(e) => write!(f, "pattern failed: {e:?}"),
        }
    }
}
impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(e) => Some(e),
            Self::Unicode(e) => Some(e),
            Self::Local(e) => Some(e),
            Self::Worktree(e) => Some(e),
            Self::Git { .. } | Self::Invalid(_) | Self::Type(_) | Self::Pattern(_) => None,
        }
    }
}
impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}
impl From<std::string::FromUtf8Error> for Error {
    fn from(e: std::string::FromUtf8Error) -> Self {
        Self::Unicode(e)
    }
}
pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeGate {
    pub approved: bool,
    pub reason: String,
    pub changed_files: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct GateOptions {
    pub allowlist: Vec<String>,
    pub verification_commands: Vec<String>,
    /// JSON preserves the reference timeout validator, including booleans and
    /// fractional seconds. None means no timeout.
    pub verify_timeout: Option<Value>,
    pub allow_harness_self_modify: bool,
    pub expect_changes: bool,
    pub source_commit: Option<String>,
    pub scratch_root: PathBuf,
    pub source_env: BTreeMap<String, String>,
}
impl Default for GateOptions {
    fn default() -> Self {
        Self {
            allowlist: Vec::new(),
            verification_commands: Vec::new(),
            verify_timeout: None,
            allow_harness_self_modify: false,
            expect_changes: true,
            source_commit: None,
            scratch_root: std::env::temp_dir(),
            source_env: BTreeMap::new(),
        }
    }
}

fn git(root: &Path, args: &[&OsStr], check: bool) -> Result<Output> {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()?;
    if check && !output.status.success() {
        return Err(Error::Git {
            code: output.status.code(),
            stderr: String::from_utf8(output.stderr)?,
        });
    }
    Ok(output)
}
fn git_text(root: &Path, args: &[&str]) -> Result<String> {
    let args: Vec<_> = args.iter().map(OsStr::new).collect();
    Ok(String::from_utf8(git(root, &args, true)?.stdout)?)
}
fn dirty(root: &Path) -> Result<bool> {
    Ok(!git_text(
        root,
        &[
            "status",
            "--porcelain=v2",
            "-z",
            "--untracked-files=all",
            "--",
            ".",
            ":(exclude).mir-dispatch",
            ":(exclude).mir-dispatch/**",
        ],
    )?
    .is_empty())
}
fn denied(path: &str, self_modify: bool) -> bool {
    if path == "tasks/tdd.json" {
        return false;
    }
    let liftable = [".claude/", ".ai-harness/", "config/", "docs/"];
    if self_modify && liftable.iter().any(|prefix| path.starts_with(prefix)) {
        return false;
    }
    liftable.iter().any(|prefix| path.starts_with(prefix)) || path.starts_with("tasks/")
}

/// Only an explicitly declared meta-harness profile enables self-modification.
/// Missing, unreadable, malformed and differently shaped profiles deny it.
pub fn resolve_harness_self_modify(main_repo_root: &Path) -> bool {
    fs::read_to_string(main_repo_root.join(".mir/repo-profile.toml"))
        .ok()
        .and_then(|text| text.parse::<toml::Value>().ok())
        .and_then(|profile| {
            profile
                .get("repo")?
                .get("repository_type")?
                .as_str()
                .map(str::to_owned)
        })
        .is_some_and(|kind| kind == "meta_harness")
}

// Python fnmatchcase accepts slashes in '*', literal unmatched '[' and reversed
// ranges. Keep the same translator as the lifecycle gate's pinned implementation.
pub(crate) fn matches(pattern: &str, text: &str) -> Result<bool> {
    let chars: Vec<char> = pattern.chars().collect();
    let mut out = String::from("\\A(?s:");
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '*' => out.push_str(".*"),
            '?' => out.push('.'),
            '[' => {
                let mut j = i + 1;
                if chars.get(j) == Some(&'!') {
                    j += 1;
                }
                if chars.get(j) == Some(&']') {
                    j += 1;
                }
                while j < chars.len() && chars[j] != ']' {
                    j += 1;
                }
                if j >= chars.len() {
                    out.push_str("\\[");
                } else {
                    let mut chunks: Vec<Vec<char>> = Vec::new();
                    let mut start = i + 1;
                    let mut k = start + if chars[start] == '!' { 2 } else { 1 };
                    while let Some(offset) = chars[k.min(j)..j].iter().position(|c| *c == '-') {
                        k += offset;
                        chunks.push(chars[start..k].to_vec());
                        start = k + 1;
                        k += 3;
                    }
                    if start < j {
                        chunks.push(chars[start..j].to_vec());
                    } else if let Some(last) = chunks.last_mut() {
                        last.push('-');
                    }
                    for index in (1..chunks.len()).rev() {
                        if chunks[index - 1].last() > chunks[index].first() {
                            let next = chunks.remove(index);
                            chunks[index - 1].pop();
                            chunks[index - 1].extend(next.into_iter().skip(1));
                        }
                    }
                    let negate = chunks.first().and_then(|s| s.first()) == Some(&'!');
                    if negate {
                        chunks[0].remove(0);
                    }
                    if chunks.iter().all(Vec::is_empty) {
                        out.push_str(if negate { "." } else { "(?!)" });
                    } else {
                        out.push('[');
                        if negate {
                            out.push('^');
                        }
                        for (index, chunk) in chunks.iter().enumerate() {
                            if index > 0 {
                                out.push('-');
                            }
                            for c in chunk {
                                if matches!(c, '\\' | '-' | '[' | ']' | '^' | '&' | '~' | '|') {
                                    out.push('\\');
                                }
                                out.push(*c);
                            }
                        }
                        out.push(']');
                    }
                    i = j;
                }
            }
            c => out.push_str(&regex::escape(&c.to_string())),
        }
        i += 1;
    }
    out.push_str(")\\z");
    crate::has(&out, text, false).map_err(Error::Pattern)
}
fn path_allowed(path: &str, allowlist: &[String]) -> Result<bool> {
    for allowed in allowlist {
        if path == allowed
            || path.starts_with(&format!("{}/", allowed.trim_end_matches('/')))
            || matches(allowed, path)?
        {
            return Ok(true);
        }
    }
    Ok(false)
}
pub(crate) fn secret_patterns(repo: &Path) -> Result<Vec<String>> {
    // Missing, unreadable and malformed profiles are all explicitly ignored by
    // the Python profile-secret helper; unrelated errors elsewhere propagate.
    let Ok(bytes) = fs::read(repo.join(".mir/repo-profile.toml")) else {
        return Ok(Vec::new());
    };
    Ok(parse_secret_patterns(&String::from_utf8(bytes)?))
}
pub(crate) fn parse_secret_patterns(text: &str) -> Vec<String> {
    let Ok(profile) = text.parse::<toml::Value>() else {
        return Vec::new();
    };
    profile
        .get("boundaries")
        .and_then(|v| v.get("secrets"))
        .and_then(toml::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(toml::Value::as_str)
        .map(str::to_owned)
        .collect()
}
pub(crate) fn is_secret(path: &str, patterns: &[String]) -> Result<bool> {
    for pattern in patterns {
        if pattern.contains('/') {
            if matches(pattern, path)? {
                return Ok(true);
            }
        } else {
            for part in path.split('/') {
                if matches(pattern, part)? {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}
fn repr(text: &str) -> Result<String> {
    let nonprintable =
        regex::Regex::new(r"[\p{C}\p{Z}]").map_err(|e| Error::Invalid(e.to_string()))?;
    let quote = if text.contains('\'') && !text.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = quote.to_string();
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if c != ' ' && nonprintable.is_match(c.encode_utf8(&mut [0; 4])) => {
                let n = c as u32;
                out.push_str(&if n <= 0xff {
                    format!("\\x{n:02x}")
                } else if n <= 0xffff {
                    format!("\\u{n:04x}")
                } else {
                    format!("\\U{n:08x}")
                });
            }
            c => out.push(c),
        }
    }
    out.push(quote);
    Ok(out)
}
pub(crate) fn changed_repr(changed: &[String]) -> Result<String> {
    Ok(format!(
        "[{}]",
        changed
            .iter()
            .map(|s| repr(s))
            .collect::<Result<Vec<_>>>()?
            .join(", ")
    ))
}

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
struct TempDir(PathBuf, bool);
impl TempDir {
    fn create(root: &Path, prefix: &str) -> Result<Self> {
        fs::create_dir_all(root)?;
        let root = crate::supply::plain(fs::canonicalize(root)?);
        for _ in 0..100 {
            let stamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_err(|_| Error::Invalid("system clock predates epoch".into()))?
                .as_nanos();
            let path = root.join(format!(
                "{prefix}{}-{stamp}-{}",
                std::process::id(),
                NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
            ));
            #[cfg(unix)]
            let builder = {
                use std::os::unix::fs::DirBuilderExt;
                let mut builder = fs::DirBuilder::new();
                builder.mode(0o700);
                builder
            };
            #[cfg(not(unix))]
            let builder = fs::DirBuilder::new();
            match builder.create(&path) {
                Ok(()) => return Ok(Self(path, true)),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e.into()),
            }
        }
        Err(Error::Invalid(
            "cannot allocate verifier temporary directory".into(),
        ))
    }

    fn close(&mut self) -> Result<()> {
        match fs::remove_dir_all(&self.0) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        self.1 = false;
        Ok(())
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        if self.1 {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}

fn verifier_env(
    repo: &Path,
    options: &GateOptions,
) -> Result<(BTreeMap<String, String>, Option<TempDir>)> {
    let config = LocalConfig::load(repo).map_err(Error::Local)?;
    if config.verifier_env().map_err(Error::Local)? == "inherit" {
        return Ok((
            crate::executor_worktree::dispatch_env(repo, &options.source_env, None, true)
                .map_err(Error::Worktree)?,
            None,
        ));
    }
    let mut keys = vec!["PATH".to_owned(), "LANG".into(), "TMPDIR".into()];
    if let Some(extras) = config.raw().get("child_env_extra_keys") {
        match extras {
            Value::Array(values) => {
                for value in values {
                    match value {
                        Value::String(s) => keys.push(s.clone()),
                        Value::Array(_) => {
                            return Err(Error::Type("unhashable type: 'list'".into()));
                        }
                        Value::Object(_) if value.get(config.numeric_tag()).is_none() => {
                            return Err(Error::Type("unhashable type: 'dict'".into()));
                        }
                        _ => {}
                    }
                }
            }
            Value::Object(values) if extras.get(config.numeric_tag()).is_none() => {
                keys.extend(values.keys().cloned())
            }
            Value::String(s) => keys.extend(s.chars().map(|c| c.to_string())),
            _ => return Err(Error::Type("child_env_extra_keys must be iterable".into())),
        }
    }
    let mut env: BTreeMap<_, _> = options
        .source_env
        .iter()
        .filter(|(k, _)| keys.contains(k) || k.starts_with("LC_"))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let home = TempDir::create(&options.scratch_root, "mir-verifier-")?;
    let cache = home.0.join("uv-cache");
    fs::create_dir(&cache)?;
    env.insert(
        "HOME".into(),
        home.0
            .to_str()
            .ok_or_else(|| Error::Invalid("non UTF-8 verifier home".into()))?
            .into(),
    );
    env.insert(
        "UV_CACHE_DIR".into(),
        cache
            .to_str()
            .ok_or_else(|| Error::Invalid("non UTF-8 verifier cache".into()))?
            .into(),
    );
    Ok((env, Some(home)))
}

pub(crate) fn timeout_duration(value: Option<&Value>) -> Result<Option<Duration>> {
    match value.filter(|v| !v.is_null()) {
        None => Ok(None),
        Some(value) => {
            let seconds = if value == &Value::Bool(true) {
                1.0
            } else {
                value
                    .as_f64()
                    .ok_or_else(|| Error::Invalid("unrepresentable timeout".into()))?
            };
            Duration::try_from_secs_f64(seconds)
                .map(Some)
                .map_err(|_| Error::Invalid("unrepresentable timeout".into()))
        }
    }
}

mod outcome {
    #[derive(Debug)]
    #[cfg_attr(all(test, unix), derive(PartialEq, Eq))]
    pub(crate) enum Verification {
        Success,
        Failed,
        Timeout,
    }
}
pub(crate) use outcome::Verification;

fn run_verifier(
    argv: &[String],
    root: &Path,
    env: &BTreeMap<String, String>,
    timeout: Option<Duration>,
) -> Result<Verification> {
    // Drain both pipes immediately, including descriptors inherited by a
    // verifier's descendants, like subprocess.communicate. Every exit path joins
    // both readers after reaping the child; no reader threads are detached.
    let program = argv
        .first()
        .ok_or_else(|| Error::Invalid("empty verifier argv".into()))?;
    let mut command = Command::new(program);
    command
        .args(&argv[1..])
        .current_dir(root)
        .env_clear()
        .envs(env)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let child = command
        .spawn()
        .map_err(|e| Error::Worktree(crate::executor_worktree::path_io(e, Path::new(program))))?;
    wait_for_verifier(child, timeout)
}

fn wait_for_verifier(mut child: Child, timeout: Option<Duration>) -> Result<Verification> {
    let started = Instant::now();
    let Some(stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return Err(Error::Invalid("missing verifier stdout pipe".into()));
    };
    let Some(stderr) = child.stderr.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return Err(Error::Invalid("missing verifier stderr pipe".into()));
    };
    let stdout_reader = match thread::Builder::new()
        .name("verifier-stdout".into())
        .spawn(move || read_pipe(stdout))
    {
        Ok(reader) => reader,
        Err(e) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(e.into());
        }
    };
    let stderr_reader = match thread::Builder::new()
        .name("verifier-stderr".into())
        .spawn(move || read_pipe(stderr))
    {
        Ok(reader) => reader,
        Err(e) => {
            let _ = child.kill();
            let _ = child.wait();
            let _ = finish_reader(stdout_reader);
            return Err(e.into());
        }
    };
    let mut child_status = None;
    let outcome = loop {
        match child.try_wait() {
            Ok(Some(status)) => child_status = Some(status),
            Ok(None) => {}
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                break Err(e.into());
            }
        }
        if stdout_reader.is_finished()
            && stderr_reader.is_finished()
            && let Some(status) = child_status
        {
            break Ok(if status.success() {
                Verification::Success
            } else {
                Verification::Failed
            });
        }
        if timeout.is_some_and(|limit| started.elapsed() >= limit) {
            // Always reap, even when the process exits between the poll and kill.
            let kill = child.kill();
            let status = child.wait();
            break status.map_err(Error::Io).and_then(|_| {
                if let Err(e) = kill
                    && e.kind() != io::ErrorKind::InvalidInput
                {
                    return Err(e.into());
                }
                Ok(Verification::Timeout)
            });
        }
        let pause = timeout.map_or(Duration::from_millis(5), |limit| {
            limit
                .saturating_sub(started.elapsed())
                .min(Duration::from_millis(5))
        });
        thread::sleep(pause);
    };
    let stdout = finish_reader(stdout_reader);
    let stderr = finish_reader(stderr_reader);
    match outcome? {
        Verification::Timeout => Ok(Verification::Timeout),
        completed => {
            String::from_utf8(stdout?)?;
            String::from_utf8(stderr?)?;
            Ok(completed)
        }
    }
}

#[cfg(all(test, unix))]
thread_local! {
    pub(crate) static ACCOUNT_VERIFIER_GROUP_STILL_PRESENT: std::cell::Cell<bool> = const {
        std::cell::Cell::new(false)
    };
    pub(crate) static ACCOUNT_PROVIDER_PROBE_FAILS: std::cell::Cell<bool> = const {
        std::cell::Cell::new(false)
    };
    pub(crate) static BEFORE_ACCOUNT_GROUP_PROBE: std::cell::Cell<Option<fn(&str)>> =
        const { std::cell::Cell::new(None) };
    pub(crate) static ACCOUNT_PROVIDER_CONFIRMATIONS: std::cell::Cell<usize> = const {
        std::cell::Cell::new(0)
    };
    pub(crate) static ACCOUNT_PROVIDER_PROBE_FAIL_ON: std::cell::Cell<Option<usize>> =
        const { std::cell::Cell::new(None) };
    pub(crate) static ACCOUNT_LOSE_REMOVAL_PROOF: std::cell::Cell<bool> =
        const { std::cell::Cell::new(false) };
}

#[cfg(unix)]
#[derive(Debug)]
pub(crate) struct GroupsConfirmedEmpty(());

#[cfg(unix)]
#[derive(Debug)]
pub struct ProviderGroupConfirmed(());

/// The provider must have been started as the leader of its own process group.
#[cfg(unix)]
pub(crate) fn confirm_account_provider_group(child: &mut Child) -> Result<ProviderGroupConfirmed> {
    #[cfg(test)]
    ACCOUNT_PROVIDER_CONFIRMATIONS.set(ACCOUNT_PROVIDER_CONFIRMATIONS.get() + 1);
    crate::executor_process_unix::signal_owned_group(child, libc::SIGKILL).map_err(|error| {
        Error::Invalid(format!(
            "provider process group {} not confirmed empty: {error}",
            child.id()
        ))
    })?;
    poll_account_group_empty(child, "provider")?;
    Ok(ProviderGroupConfirmed(()))
}

#[cfg(unix)]
pub struct AttemptGroups {
    scratch: crate::adoption_fs::Identity,
    proof: Option<GroupsConfirmedEmpty>,
}

#[cfg(unix)]
impl AttemptGroups {
    pub fn new(
        ProviderGroupConfirmed(()): ProviderGroupConfirmed,
        held: &crate::executor_worktree::RecheckedWorktree,
    ) -> Self {
        Self {
            scratch: held.scratch_identity(),
            proof: Some(GroupsConfirmedEmpty(())),
        }
    }

    pub(crate) fn record_reviewer(&mut self, _: ProviderGroupConfirmed) {
        // A confirmed reviewer preserves the current proof; it cannot restore a poisoned one.
    }

    pub(crate) fn record_verifier(&mut self, result: &AccountVerifierRun) {
        // BeforeSpawn covers Scope, Verifier, and VerifierScratch wrapping
        // Supply or Verifier from setup or a failed spawn.
        if matches!(result, Err(AccountVerifierError::AfterSpawn(_))) {
            self.proof = None;
        }
    }

    pub(crate) fn proof(
        &self,
        held: &crate::executor_worktree::RecheckedWorktree,
    ) -> Option<&GroupsConfirmedEmpty> {
        if self.scratch == held.scratch_identity() {
            self.proof.as_ref()
        } else {
            None
        }
    }
}

#[cfg(unix)]
fn wait_for_account_verifier(
    mut child: Child,
    timeout: Option<Duration>,
) -> Result<(Verification, GroupsConfirmedEmpty)> {
    use crate::executor_process_unix::{available, child_exited};
    use std::os::fd::AsRawFd;

    fn drain(pipe: &mut (impl Read + AsRawFd), bytes: &mut Vec<u8>) -> io::Result<()> {
        // The runner is the sole reader. Read only the bytes already queued,
        // so an inherited writer cannot stall the timeout or final drain.
        let count = available(pipe.as_raw_fd())?;
        pipe.take(count as u64).read_to_end(bytes)?;
        Ok(())
    }

    let started = Instant::now();
    let mut stdout = child.stdout.take();
    let mut stderr = child.stderr.take();
    let mut output = Vec::new();
    let mut errors = Vec::new();
    let mut drain_output = || -> io::Result<()> {
        let missing_pipe = || io::Error::other("missing account verifier output pipe");
        drain(stdout.as_mut().ok_or_else(missing_pipe)?, &mut output)?;
        drain(stderr.as_mut().ok_or_else(missing_pipe)?, &mut errors)
    };
    let timed_out = (|| loop {
        // Keep the leader unreaped until the group has been signaled.
        match child_exited(&child) {
            Ok(true) => break Ok(false),
            Ok(false) => {}
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => break Err(error),
        }
        if timeout.is_some_and(|limit| started.elapsed() >= limit) {
            break Ok(true);
        }
        drain_output()?;
        // Like the legacy loop, never poll past the deadline.
        thread::sleep(timeout.map_or(Duration::from_millis(5), |limit| {
            limit
                .saturating_sub(started.elapsed())
                .min(Duration::from_millis(5))
        }));
    })();

    let status =
        confirm_account_group_empty(&mut child, "verifier", !matches!(timed_out, Ok(false)))?;
    let proof = GroupsConfirmedEmpty(());
    if timed_out? {
        return Ok((Verification::Timeout, proof));
    }
    drain_output()?;
    String::from_utf8(output)?;
    String::from_utf8(errors)?;
    let verification = if status.success() {
        Verification::Success
    } else {
        Verification::Failed
    };
    Ok((verification, proof))
}

#[cfg(unix)]
fn confirm_account_group_empty(
    child: &mut Child,
    owner: &str,
    kill_leader: bool,
) -> Result<std::process::ExitStatus> {
    // Preserve the test-only verifier's existing delivery and polling policy.
    let signaled = crate::executor_process_unix::signal_owned_verifier_group(child, libc::SIGKILL);
    if kill_leader {
        let _ = child.kill();
    }
    signaled.map_err(|_| group_confirmation_error(owner, child.id()))?;
    poll_account_group_empty(child, owner)
}

#[cfg(unix)]
fn group_confirmation_error(owner: &str, pgid: u32) -> Error {
    Error::Invalid(format!("{owner} process group {pgid} not confirmed empty"))
}

#[cfg(unix)]
pub(crate) fn poll_account_group_empty(
    child: &mut Child,
    owner: &str,
) -> Result<std::process::ExitStatus> {
    use crate::executor_process_unix::process_alive;

    #[cfg(test)]
    if let Some(hook) = BEFORE_ACCOUNT_GROUP_PROBE.get() {
        hook(owner);
    }
    let pgid = child.id();
    let started = Instant::now();
    let group_error = || group_confirmation_error(owner, pgid);
    poll_account_group(
        Duration::from_millis(500),
        || started.elapsed(),
        thread::sleep,
        || child.try_wait(),
        || {
            #[cfg(test)]
            {
                if owner == "provider"
                    && (ACCOUNT_PROVIDER_PROBE_FAILS.get()
                        || ACCOUNT_PROVIDER_PROBE_FAIL_ON.get()
                            == Some(ACCOUNT_PROVIDER_CONFIRMATIONS.get()))
                {
                    return Err(io::Error::other("injected provider group probe failure"));
                }
                if ACCOUNT_VERIFIER_GROUP_STILL_PRESENT.get() {
                    return Ok(true);
                }
            }
            process_alive(-(pgid as libc::pid_t))
        },
    )
    .map_err(|_| group_error())?
    .ok_or_else(group_error)
}

#[cfg(unix)]
fn poll_account_group<T>(
    timeout: Duration,
    mut elapsed: impl FnMut() -> Duration,
    mut pause: impl FnMut(Duration),
    mut poll_leader: impl FnMut() -> io::Result<Option<T>>,
    mut group_present: impl FnMut() -> io::Result<bool>,
) -> io::Result<Option<T>> {
    while elapsed() <= timeout {
        if let Some(status) = poll_leader()?
            && elapsed() <= timeout
            && !group_present()?
            && elapsed() <= timeout
        {
            return Ok(Some(status));
        }
        let now = elapsed();
        let remaining = timeout.saturating_sub(now);
        if remaining.is_zero() {
            break;
        }
        pause(remaining.min(Duration::from_millis(5)));
    }
    Ok(None)
}

#[cfg(all(test, unix))]
#[test]
fn account_group_confirmation_respects_deadline() {
    use std::cell::Cell;
    let ms = Duration::from_millis;
    for (overshoot, leader_delay, probe_delay, present, expected, probes) in [
        (0, 0, 0, true, None, vec![7]),
        (0, 0, 0, false, Some(()), vec![7]),
        (1, 0, 0, false, None, vec![]),
        (0, 1, 0, false, None, vec![]),
        (0, 0, 1, false, None, vec![7]),
    ] {
        let clock = Cell::new(ms(0));
        let mut pauses = Vec::new();
        let mut leader_polls = Vec::new();
        let mut group_polls = Vec::new();
        let result = poll_account_group(
            ms(7),
            || clock.get(),
            |pause| {
                pauses.push(pause);
                clock.set(
                    clock.get() + pause + ms(if clock.get() == ms(5) { overshoot } else { 0 }),
                );
            },
            || {
                let now = clock.get();
                leader_polls.push(now);
                if now >= ms(7) {
                    clock.set(now + ms(leader_delay));
                    Ok(Some(()))
                } else {
                    Ok(None)
                }
            },
            || {
                group_polls.push(clock.get());
                clock.set(clock.get() + ms(probe_delay));
                Ok(present)
            },
        )
        .unwrap();
        assert_eq!(pauses, [ms(5), ms(2)]);
        assert_eq!(
            leader_polls,
            if overshoot == 0 {
                vec![ms(0), ms(5), ms(7)]
            } else {
                vec![ms(0), ms(5)]
            }
        );
        assert_eq!(group_polls, probes.into_iter().map(ms).collect::<Vec<_>>());
        assert_eq!(result, expected);
    }
}

#[cfg(unix)]
#[derive(Debug)]
pub(crate) enum AccountVerifierError {
    BeforeSpawn(crate::account_executor::DispatchGateError),
    AfterSpawn(crate::account_executor::DispatchGateError),
}

#[cfg(unix)]
pub(crate) type AccountVerifierRun =
    std::result::Result<(Verification, GroupsConfirmedEmpty), AccountVerifierError>;

#[cfg(all(test, unix))]
pub(crate) fn run_account_verifier(
    verifier: &crate::account_executor::VerifiedAccountVerifier,
    root: &Path,
    scratch: &Path,
    timeout: Option<Duration>,
) -> std::result::Result<Verification, crate::account_executor::DispatchGateError> {
    run_account_verifier_with(verifier, root, scratch, timeout, |_| {})
        .map(|(result, _)| result)
        .map_err(|error| match error {
            AccountVerifierError::BeforeSpawn(source)
            | AccountVerifierError::AfterSpawn(source) => source,
        })
}

#[cfg(unix)]
pub(crate) fn run_account_verifier_with(
    verifier: &crate::account_executor::VerifiedAccountVerifier,
    root: &Path,
    scratch: &Path,
    timeout: Option<Duration>,
    #[cfg(test)] before_create: impl FnMut(&str),
) -> AccountVerifierRun {
    use crate::account_executor::DispatchGateError;

    let (child, paths) = spawn_account_verifier(
        verifier,
        root,
        scratch,
        #[cfg(test)]
        before_create,
    )
    .map_err(AccountVerifierError::BeforeSpawn)?;
    wait_for_account_verifier(child, timeout).map_err(|error| {
        AccountVerifierError::AfterSpawn(DispatchGateError::VerifierScratch {
            source: Box::new(DispatchGateError::Verifier(error)),
            paths,
        })
    })
}

#[cfg(unix)]
fn spawn_account_verifier(
    verifier: &crate::account_executor::VerifiedAccountVerifier,
    root: &Path,
    scratch: &Path,
    #[cfg(test)] mut before_create: impl FnMut(&str),
) -> std::result::Result<(Child, [PathBuf; 2]), crate::account_executor::DispatchGateError> {
    use crate::{
        account_executor::{DispatchGateError, SYSTEM_PATH},
        adoption_fs,
    };
    use std::os::unix::{fs::MetadataExt, process::CommandExt};

    // Open the scratch directory itself through its absolute, no-follow chain.
    let anchor = scratch.join("verifier-scratch-anchor");
    let held = adoption_fs::parent(scratch, &anchor).map_err(|_| DispatchGateError::Scope)?;
    let metadata = held
        .directory
        .metadata()
        .map_err(|_| DispatchGateError::Scope)?;
    if metadata.uid() != verifier.uid() || metadata.mode() & 0o022 != 0 {
        return Err(DispatchGateError::Scope);
    }
    let scratch_error = |error| {
        DispatchGateError::Verifier(adoption_fs::verifier_path_error(scratch, error).into())
    };
    held.verify_parent(scratch, &anchor)
        .map_err(scratch_error)?;
    #[cfg_attr(not(test), allow(unused_mut))]
    let mut allocate = |prefix| {
        #[cfg(test)]
        before_create(prefix);
        // The builder chooses a basename; the checked descriptor owns creation.
        tempfile::Builder::new()
            .prefix(prefix)
            .disable_cleanup(true)
            .make_in(scratch, |path| {
                let name = path
                    .file_name()
                    .ok_or_else(|| io::Error::other("missing verifier scratch basename"))?;
                let directory = held
                    .create_verifier_directory(name)
                    .map_err(|error| adoption_fs::verifier_path_error(path, error))?;
                Ok((path.to_owned(), directory))
            })
            .map(tempfile::NamedTempFile::into_file)
    };
    let directory_error = |path: &Path, error| {
        DispatchGateError::Verifier(adoption_fs::verifier_path_error(path, error).into())
    };
    let (home_path, home) =
        allocate("mir-account-home-").map_err(|error| DispatchGateError::Verifier(error.into()))?;
    home.set_private_mode()
        .map_err(|error| directory_error(&home_path, error))?;
    let (tmp_path, tmp) =
        allocate("mir-account-tmp-").map_err(|error| directory_error(&home_path, error))?;

    let child = (|| {
        tmp.set_private_mode()
            .map_err(|error| directory_error(&tmp_path, error))?;
        let path = verifier.path();
        let mut command = Command::new(path);
        command
            .current_dir(root)
            .env_clear()
            .env("PATH", SYSTEM_PATH)
            .env("LC_ALL", "C")
            .env("HOME", &home_path)
            .env("TMPDIR", &tmp_path)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0);
        // The pass adds close-on-exec without closing live descriptors. A
        // descriptor opened without close-on-exec by another thread between
        // the pass and spawn can still be inherited.
        adoption_fs::close_descriptors_on_exec()
            .map_err(|error| DispatchGateError::Verifier(error.into()))?;
        verifier.recheck()?;
        let home_error = home
            .verify_visible(scratch, &home_path)
            .map_err(|error| adoption_fs::verifier_path_error(&home_path, error))
            .err();
        let tmp_error = tmp
            .verify_visible(scratch, &tmp_path)
            .map_err(|error| adoption_fs::verifier_path_error(&tmp_path, error))
            .err();
        match (home_error, tmp_error) {
            (Some(home), Some(tmp)) => {
                return Err(DispatchGateError::Verifier(
                    io::Error::other(format!("{home}\n{tmp}")).into(),
                ));
            }
            (Some(error), None) | (None, Some(error)) => {
                return Err(DispatchGateError::Verifier(error.into()));
            }
            (None, None) => {}
        }
        command.spawn().map_err(|error| {
            DispatchGateError::Verifier(Error::Worktree(crate::executor_worktree::path_io(
                error, path,
            )))
        })
    })();
    // Both directories belong to the caller's scratch, including on failure.
    let paths = [home_path, tmp_path];
    match child {
        Ok(child) => Ok((child, paths)),
        Err(source) => Err(DispatchGateError::VerifierScratch {
            source: Box::new(source),
            paths,
        }),
    }
}

fn read_pipe(mut pipe: impl Read) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    pipe.read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn finish_reader(reader: thread::JoinHandle<io::Result<Vec<u8>>>) -> Result<Vec<u8>> {
    reader
        .join()
        .map_err(|_| Error::Invalid("verifier output reader panicked".into()))?
        .map_err(Error::Io)
}

fn isolated(
    wt: &DispatchWorktree,
    source: &str,
    commands: &[Vec<String>],
    options: &GateOptions,
) -> Result<String> {
    let mut temp = TempDir::create(&options.scratch_root, "mir-verify-")?;
    let root = temp.0.join("worktree");
    git(
        &wt.main_repo_root,
        &[
            OsStr::new("worktree"),
            OsStr::new("add"),
            OsStr::new("--detach"),
            root.as_os_str(),
            OsStr::new(source),
        ],
        true,
    )?;
    let result = (|| {
        let profile = wt.path.join(".mir/repo-profile.toml");
        if profile.is_file() {
            let target = root.join(".mir/repo-profile.toml");
            fs::create_dir_all(
                target
                    .parent()
                    .ok_or_else(|| Error::Invalid("missing profile parent".into()))?,
            )?;
            fs::copy(profile, target)?;
        }
        for (id, argv) in options.verification_commands.iter().zip(commands) {
            let (env, mut home) = verifier_env(&wt.main_repo_root, options)?;
            let result = timeout_duration(options.verify_timeout.as_ref())
                .and_then(|timeout| run_verifier(argv, &root, &env, timeout));
            // The isolated-home context exits even on spawn errors or timeout;
            // unlike worktree scratch cleanup, its failures must propagate.
            if let Some(home) = home.as_mut() {
                home.close()?;
            }
            match result? {
                Verification::Timeout => return Ok("verification-timeout".into()),
                Verification::Failed => return Ok(format!("verification-failed:{id}")),
                Verification::Success => {}
            }
        }
        Ok("approved".into())
    })();
    let removed = git(
        &wt.main_repo_root,
        &[
            OsStr::new("worktree"),
            OsStr::new("remove"),
            OsStr::new("--force"),
            root.as_os_str(),
        ],
        false,
    );
    if !removed.is_ok_and(|output| output.status.success()) {
        let _ = git(
            &wt.main_repo_root,
            &[OsStr::new("worktree"), OsStr::new("prune")],
            false,
        );
        if root.exists() {
            // Preserve failed-cleanup evidence; do not delete a still registered
            // worktree behind Git's back. Ownership passes to the caller.
            temp.1 = false;
        }
        return Ok("verification-cleanup-failed".into());
    }
    result
}

pub(crate) fn gate_path_reason(
    changed: &[String],
    expect_changes: bool,
    allow_self_modify: bool,
    secrets: &[String],
    allowlist: &[String],
    has_verifiers: bool,
) -> Result<Option<String>> {
    if expect_changes && changed.is_empty() {
        return Ok(Some("empty-diff fail-closed".into()));
    }
    if let Some(path) = changed.iter().find(|path| denied(path, allow_self_modify)) {
        return Ok(Some(format!(
            "denied-harness:{path}; changed={}",
            changed_repr(changed)?
        )));
    }
    for path in changed {
        if is_secret(path, secrets)? {
            return Ok(Some(format!("secret-path:{path}")));
        }
    }
    for path in changed {
        if !path_allowed(path, allowlist)? {
            return Ok(Some(format!("out-of-allowlist:{path}")));
        }
    }
    if !has_verifiers {
        return Ok(Some("no-verification-commands (fail-closed)".into()));
    }
    Ok(None)
}

/// Preserve gate ordering: timeout policy, pinned diff, harness/secrets/allowlist,
/// verifier definitions, dispatch cleanliness, isolated execution and cleanup,
/// then dispatch cleanliness again. Cleanup failure overrides verifier outcomes.
pub fn evaluate_merge_gate(wt: &DispatchWorktree, options: &GateOptions) -> Result<MergeGate> {
    let config = LocalConfig::load(&wt.main_repo_root).map_err(Error::Local)?;
    config
        .validate_timeout(options.verify_timeout.as_ref())
        .map_err(Error::Local)?;
    let source = match &options.source_commit {
        Some(source) => source.clone(),
        None => git_text(&wt.path, &["rev-parse", "HEAD"])?
            .trim()
            .to_owned(),
    };
    let changed: Vec<String> = git_text(
        &wt.path,
        &[
            "diff",
            "--no-renames",
            "--name-only",
            "-z",
            &wt.base_commit,
            &source,
        ],
    )?
    .split('\0')
    .filter(|p| !p.is_empty())
    .map(str::to_owned)
    .collect();
    let gate = |reason: String| MergeGate {
        approved: reason == "approved",
        reason,
        changed_files: changed.clone(),
    };
    // Keep the legacy profile read behind the empty-diff and harness checks.
    let secrets = if (options.expect_changes && changed.is_empty())
        || changed
            .iter()
            .any(|path| denied(path, options.allow_harness_self_modify))
    {
        Vec::new()
    } else {
        secret_patterns(&wt.main_repo_root)?
    };
    if let Some(reason) = gate_path_reason(
        &changed,
        options.expect_changes,
        options.allow_harness_self_modify,
        &secrets,
        &options.allowlist,
        !options.verification_commands.is_empty(),
    )? {
        return Ok(gate(reason));
    }
    let ids: Vec<_> = options
        .verification_commands
        .iter()
        .map(String::as_str)
        .collect();
    let commands = match config.verifier_commands(&ids) {
        Ok(commands) => commands,
        Err(crate::executor_local::Error::Invalid(reason))
            if reason.starts_with("unknown-verifier:")
                || reason.starts_with("invalid-verifier:") =>
        {
            return Ok(gate(reason));
        }
        Err(e) => return Err(Error::Local(e)),
    };
    if dirty(&wt.path)? {
        return Ok(gate("dispatch-dirty".into()));
    }
    let reason = isolated(wt, &source, &commands, options)?;
    if reason != "approved" {
        return Ok(gate(reason));
    }
    if dirty(&wt.path)? {
        return Ok(gate("dispatch-dirty".into()));
    }
    Ok(gate("approved".into()))
}

#[cfg(test)]
mod spawn_tests {
    use super::*;

    fn check_spawn_error(case_name: &str) {
        let root = tempfile::tempdir_in(
            std::env::var_os("MIR_NATIVE_TEST_SCRATCH")
                .map(PathBuf::from)
                .unwrap_or_else(std::env::temp_dir),
        )
        .unwrap();
        let golden: Value = serde_json::from_str(include_str!(
            "../tests/fixtures/executor_spawn_windows.json"
        ))
        .unwrap();
        let env = BTreeMap::new();
        let record = golden["records"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["case"] == case_name)
            .unwrap();
        let case = record["case"].as_str().unwrap();
        let program = match case {
            "missing" => root.path().join("missing.exe"),
            "permission-denied" => {
                // Executing a directory is denied by the real OS on both platforms.
                let path = root.path().join("denied.exe");
                fs::create_dir(&path).unwrap();
                path
            }
            "malformed" => {
                let path = root.path().join("malformed.exe");
                fs::write(&path, b"WT-SPAWN malformed executable\n").unwrap();
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
                }
                path
            }
            _ => unreachable!("unexpected capture: {record:?}"),
        };
        let argv = vec![program.to_str().unwrap().to_owned()];
        let result = run_verifier(&argv, root.path(), &env, None);
        assert!(result.is_err(), "{case}: {result:?}");
        let error = result.err().unwrap();
        assert_eq!(
            error.kind(),
            record["class"].as_str().unwrap(),
            "{case}: {error:?}"
        );
        // std's Windows PATH search can lose the raw code. Reproduce that
        // representation from a real OS failure, rather than injecting an Error.
        let os = Command::new(&program)
            .current_dir(root.path())
            .env_clear()
            .spawn();
        assert!(os.is_err(), "{case}: {os:?}");
        let os = os.err().unwrap();
        #[cfg(windows)]
        if let Some(code) = os.raw_os_error() {
            assert_eq!(
                i64::from(code),
                record["winerror"].as_i64().unwrap(),
                "{case}: {os:?}"
            );
        }
        let kind_only = io::Error::from(os.kind());
        let text = kind_only.to_string();
        let error = Error::Worktree(crate::executor_worktree::path_io(kind_only, &program));
        assert_eq!(
            error.kind(),
            record["class"].as_str().unwrap(),
            "{case}: {error:?}"
        );
        assert_eq!(error.to_string(), text, "{case}: {error:?}");
    }

    #[test]
    fn spawn_missing_preserves_class() {
        check_spawn_error("missing");
    }
    #[test]
    fn spawn_permission_denied_preserves_class() {
        check_spawn_error("permission-denied");
    }
    #[cfg(windows)]
    #[test]
    fn spawn_malformed_preserves_class() {
        check_spawn_error("malformed");
    }

    #[test]
    fn spawn_search_missing_program_preserves_class() {
        let root = tempfile::tempdir().unwrap();
        let argv = vec!["mir-e7-nonexistent-verifier".into()];
        let result = run_verifier(&argv, root.path(), &BTreeMap::new(), None);
        assert!(result.is_err(), "{result:?}");
        let error = result.err().unwrap();
        assert_eq!(error.kind(), "FileNotFoundError", "{error:?}");
    }
}

#[cfg(all(test, unix))]
pub(crate) mod account_verifier_tests {
    use super::*;
    use crate::account_executor::{DispatchGateError, admit_account_verifiers, target_triple};
    use serde_json::json;
    use std::os::unix::fs::{PermissionsExt, symlink};

    const ID: &str = "sample";
    const BIN: &str = "active/plugins/mir-lifecycle-hooks/bin";
    const SUPPLY: (&str, i32) = (
        "mir: account executor unavailable; sync Mir capabilities for this account\n",
        127,
    );
    const COMPATIBILITY: (&str, i32) = (
        "mir executor: execute --dispatch requires Python compatibility; use the existing project executor\n",
        2,
    );
    const SCOPE: (&str, i32) = ("mir executor: account project scope refused\n", 2);

    pub(crate) struct Fixture {
        tree: tempfile::TempDir,
        pub(crate) home: PathBuf,
        checkout: PathBuf,
        scratch: PathBuf,
    }

    impl Fixture {
        pub(crate) fn new() -> Self {
            let base = std::env::temp_dir().canonicalize().unwrap();
            assert!(base.ancestors().all(|path| matches!(
                fs::symlink_metadata(path.join(".git")),
                Err(error) if error.kind() == io::ErrorKind::NotFound
            )));
            let tree = tempfile::tempdir_in(base).unwrap();
            let home = tree.path().join("capabilities");
            let checkout = tree.path().join("checkout");
            let scratch = tree.path().join("scratch");
            for path in [
                home.join(BIN),
                home.join("provider-home"),
                checkout.clone(),
                scratch.clone(),
            ] {
                fs::create_dir_all(path).unwrap();
            }
            // Also the account home, so that no test reads the real account's files.
            crate::account_home::FIXTURE_HOME.set(Some(home.clone()));
            Self {
                tree,
                home,
                checkout,
                scratch,
            }
        }

        pub(crate) fn path(&self, id: &str) -> PathBuf {
            self.home.join(BIN).join(format!("executor-verifier-{id}"))
        }

        fn pin(&self, id: &str, bytes: &[u8]) {
            let receipt = self.home.join("active.json");
            let mut data = if receipt.exists() {
                serde_json::from_slice(&fs::read(&receipt).unwrap()).unwrap()
            } else {
                json!({
                    "schema_version": 2,
                    "commit": "a".repeat(40),
                    "materialized_root": self.home.join("active"),
                    "native_artifacts": {},
                })
            };
            let name = format!("executor-verifier-{id}");
            data["native_artifacts"][&name] = json!({
                "plugin": "mir-lifecycle-hooks",
                "install_path": format!("bin/{name}"),
                "targets": {(target_triple().unwrap()): {
                    "size": bytes.len(),
                    "sha256": crate::digest::sha256(bytes),
                }},
            });
            fs::write(receipt, data.to_string()).unwrap();
        }

        fn config(&self, id: &str) -> LocalConfig {
            local(json!({"verifier_env":"isolated", "verifiers":{(id):[self.path(id)]}}))
        }

        fn command(&self, path: &Path) -> Command {
            let mut cmd = Command::new(path);
            cmd.env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env("HOME", self.home.join("provider-home"))
                .env("TMPDIR", &self.scratch)
                .env("MIR_CAPABILITY_HOME", &self.home)
                .current_dir(self.tree.path());
            cmd
        }

        fn compile_stand_in(&self) {
            self.compile(ID, include_str!("../tests/fixtures/account_provider.c"));
        }

        pub(crate) fn confirmed_empty_proof(&self) -> GroupsConfirmedEmpty {
            self.compile_stand_in();
            let verifier = admit_account_verifiers(&self.home, &self.config(ID), &[ID])
                .unwrap()
                .pop()
                .unwrap();
            let (result, proof) =
                run_account_verifier_with(&verifier, &self.checkout, &self.scratch, None, |_| {})
                    .unwrap();
            assert!(matches!(result, Verification::Success));
            proof
        }

        pub(crate) fn codex(&self) -> crate::account_executor::VerifiedCodex {
            self.compile(
                "worker",
                include_str!("../tests/fixtures/account_provider.c"),
            );
            let executable = self.path("worker");
            fs::rename(&executable, executable.with_file_name("codex")).unwrap();
            fs::create_dir(self.home.join("provider-home/.codex")).unwrap();
            let receipt = self.home.join("active.json");
            let mut pin: Value = serde_json::from_slice(&fs::read(&receipt).unwrap()).unwrap();
            let artifacts = pin["native_artifacts"].as_object_mut().unwrap();
            let mut worker = artifacts.remove("executor-verifier-worker").unwrap();
            worker["install_path"] = json!("bin/codex");
            artifacts.insert("codex".into(), worker);
            fs::write(receipt, pin.to_string()).unwrap();
            crate::account_executor::VerifiedCodex::verify(&self.home).unwrap()
        }

        pub(crate) fn compile(&self, id: &str, source: &str) {
            let file = self.tree.path().join("stand-in.c");
            fs::write(&file, source).unwrap();
            let path = self.path(id);
            let output = self
                .command(Path::new("/usr/bin/cc"))
                .arg(&file)
                .arg("-o")
                .arg(&path)
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
            self.pin(id, &fs::read(path).unwrap());
        }

        fn assert_empty(&self) {
            assert!(fs::read_dir(&self.scratch).unwrap().next().is_none());
        }
    }

    pub(crate) fn local(value: Value) -> LocalConfig {
        LocalConfig::parse(&value.to_string()).unwrap()
    }

    fn refused(error: DispatchGateError, (message, code): (&str, i32)) {
        assert_eq!(
            error.refusal_output(),
            Some((String::new(), message.into(), code)),
            "{error:?}"
        );
    }

    fn reason(error: DispatchGateError, expected: &str) {
        assert!(
            matches!(&error, DispatchGateError::VerifierReason(reason) if reason == expected),
            "{expected}: {error:?}",
        );
    }

    fn snapshot(root: &Path) -> BTreeMap<PathBuf, (u32, Vec<u8>)> {
        let mut entries = BTreeMap::new();
        for entry in fs::read_dir(root).unwrap() {
            let entry = entry.unwrap();
            let metadata = fs::symlink_metadata(entry.path()).unwrap();
            if metadata.is_dir() {
                entries.insert(entry.path(), (metadata.permissions().mode(), Vec::new()));
                entries.extend(snapshot(&entry.path()));
            } else {
                entries.insert(
                    entry.path(),
                    (
                        metadata.permissions().mode(),
                        fs::read(entry.path()).unwrap(),
                    ),
                );
            }
        }
        entries
    }

    #[test]
    fn account_verifier_admits_only_pinned_artifacts() {
        let fixture = Fixture::new();
        let path = fixture.path(ID);
        fs::copy("/usr/bin/true", &path).unwrap();
        let bytes = fs::read(&path).unwrap();
        let config = fixture.config(ID);
        let admit = |config: &LocalConfig, ids: &[&str]| {
            let before = snapshot(fixture.tree.path());
            let result = admit_account_verifiers(&fixture.home, config, ids);
            assert_eq!(snapshot(fixture.tree.path()), before);
            result
        };
        refused(admit(&config, &[ID]).unwrap_err(), SUPPLY);
        fixture.pin(ID, &bytes);
        assert_eq!(admit(&config, &[ID]).unwrap().len(), 1);
        let omitted = local(json!({"verifiers":{(ID):[path]}}));
        assert_eq!(admit(&omitted, &[ID]).unwrap().len(), 1);

        for argv in [
            json!(["./executor-verifier-sample"]),
            json!(["executor-verifier-sample"]),
            json!([path, "--extra"]),
            json!([fixture.scratch.join("executor-verifier-sample")]),
            json!([fixture.checkout.join("sample-wrapper")]),
        ] {
            let other = local(json!({"verifier_env":"isolated", "verifiers":{(ID):argv}}));
            refused(admit(&other, &[ID]).unwrap_err(), COMPATIBILITY);
        }
        for (key, value) in [
            ("verifier_env", json!("inherit")),
            ("child_env_extra_keys", json!([])),
            ("child_env_extra_keys", json!(["SAMPLE_EXTRA"])),
            ("child_env_extra_keys", json!("SAMPLE_EXTRA")),
        ] {
            let mut data = Value::Object(config.raw().clone());
            data[key] = value;
            refused(admit(&local(data), &[ID]).unwrap_err(), COMPATIBILITY);
        }
        let mut invalid = Value::Object(config.raw().clone());
        invalid["verifier_env"] = json!("unsupported");
        let error = admit(&local(invalid), &[ID]).unwrap_err();
        let DispatchGateError::Verifier(Error::Local(error)) = error else {
            panic!("{error:?}");
        };
        assert_eq!(error.kind(), "ValueError");
        assert_eq!(
            error.to_string(),
            "verifier_env must be \"inherit\" or \"isolated\""
        );
        reason(
            admit(&config, &[]).unwrap_err(),
            "no-verification-commands (fail-closed)",
        );
        reason(
            admit(&config, &["unknown"]).unwrap_err(),
            "unknown-verifier:unknown",
        );
        let invalid_argv = local(json!({"verifier_env":"isolated", "verifiers":{(ID):[]}}));
        reason(
            admit(&invalid_argv, &[ID]).unwrap_err(),
            "invalid-verifier:sample",
        );

        for id in ["", "Upper", "_sample", "bad.dot", &"a".repeat(65)] {
            fs::copy("/usr/bin/true", fixture.path(id)).unwrap();
            fixture.pin(id, &bytes);
            reason(
                admit(&fixture.config(id), &[id]).unwrap_err(),
                &format!("invalid-verifier:{id}"),
            );
        }
        let longest = format!("0_{}-", "a".repeat(61));
        fs::copy("/usr/bin/true", fixture.path(&longest)).unwrap();
        fixture.pin(&longest, &bytes);
        assert_eq!(
            admit(&fixture.config(&longest), &[&longest]).unwrap().len(),
            1
        );
        fs::remove_file(&path).unwrap();
        refused(admit(&config, &[ID]).unwrap_err(), SUPPLY);
        fs::copy("/usr/bin/false", &path).unwrap();
        refused(admit(&config, &[ID]).unwrap_err(), SUPPLY);
        let script = b"#!/bin/sh\nexit 0\n";
        fs::write(&path, script).unwrap();
        fixture.pin(ID, script);
        refused(admit(&config, &[ID]).unwrap_err(), SUPPLY);
    }

    #[test]
    fn account_verifier_env_is_closed() {
        let fixture = Fixture::new();
        let output = fixture
            .command(&std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "executor_verifier::account_verifier_tests::account_verifier_closed_env_child",
            ])
            .env("PATH", fixture.scratch.join("sample-path"))
            .env("GIT_DIR", fixture.scratch.join("sample-git"))
            .env("GIT_CONFIG_COUNT", "1")
            .env("LD_LIBRARY_PATH", &fixture.scratch)
            .env("DYLD_LIBRARY_PATH", &fixture.scratch)
            .env("SAMPLE_CREDENTIAL", "fake")
            .env("UV_CACHE_DIR", &fixture.scratch)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(
            String::from_utf8(output.stdout)
                .unwrap()
                .contains("1 passed")
        );
        fixture.assert_empty();
    }

    #[test]
    #[ignore = "subprocess-only fixture entry"]
    fn account_verifier_closed_env_child() {
        assert_eq!(std::env::var("SAMPLE_CREDENTIAL").as_deref(), Ok("fake"));
        let fixture = Fixture::new();
        fixture.compile_stand_in();
        let config = local(json!({"verifiers":{(ID):[fixture.path(ID)]}}));
        let mut handles = admit_account_verifiers(&fixture.home, &config, &[ID]).unwrap();
        let handle = handles.pop().unwrap();
        let outcome =
            run_account_verifier(&handle, &fixture.checkout, &fixture.scratch, None).unwrap();
        assert!(matches!(outcome, Verification::Success));
        let record = fixture.checkout.join("verifier-env");
        let contents = fs::read_to_string(&record).unwrap();
        let mut lines = contents.lines();
        assert_eq!(lines.next(), fixture.checkout.to_str());
        assert_eq!(lines.next(), fixture.path(ID).to_str());
        assert_eq!(lines.next(), Some("700"));
        assert_eq!(lines.next(), Some("700"));
        assert_eq!(lines.clone().count(), 4);
        let env = lines
            .map(|line| line.split_once('=').unwrap())
            .collect::<BTreeMap<_, _>>();
        assert_eq!(env["PATH"], "/usr/bin:/bin");
        assert_eq!(env["LC_ALL"], "C");
        assert_ne!(env["HOME"], env["TMPDIR"]);
        for name in ["HOME", "TMPDIR"] {
            let path = Path::new(env[name]);
            assert_eq!(path.parent(), Some(fixture.scratch.as_path()));
            assert_private_directory(path);
        }
        assert_eq!(private_scratch_paths(&fixture.scratch).len(), 2);
        fs::remove_file(&record).unwrap();

        let link = fixture.tree.path().join("scratch-link");
        symlink(&fixture.scratch, &link).unwrap();
        let nested = fixture.scratch.join("nested");
        fs::create_dir(&nested).unwrap();
        for unsafe_path in [
            &link,
            &link.join("nested"),
            &fixture.scratch.join("missing"),
            &fixture.path(ID),
        ] {
            refused(
                run_account_verifier(&handle, &fixture.checkout, unsafe_path, None).unwrap_err(),
                SCOPE,
            );
            assert!(!record.exists());
            assert!(fs::read_dir(&nested).unwrap().next().is_none());
            assert_eq!(fs::read_dir(&fixture.scratch).unwrap().count(), 3);
        }
        fs::remove_dir(nested).unwrap();
        for mode in [0o770, 0o707] {
            fs::set_permissions(&fixture.scratch, fs::Permissions::from_mode(mode)).unwrap();
            refused(
                run_account_verifier(&handle, &fixture.checkout, &fixture.scratch, None)
                    .unwrap_err(),
                SCOPE,
            );
            assert_eq!(private_scratch_paths(&fixture.scratch).len(), 2);
            assert!(!record.exists());
        }
    }

    #[test]
    fn account_verifier_scratch_replaced_before_creation() {
        let fixture = Fixture::new();
        fixture.compile_stand_in();
        let handle = admit_account_verifiers(&fixture.home, &fixture.config(ID), &[ID])
            .unwrap()
            .pop()
            .unwrap();
        let moved = fixture.tree.path().join("moved");
        let preserved_time = SystemTime::UNIX_EPOCH + Duration::from_secs(12345);
        let result = run_account_verifier_with(
            &handle,
            &fixture.checkout,
            &fixture.scratch,
            None,
            |prefix| {
                if prefix != "mir-account-home-" {
                    return;
                }
                fs::rename(&fixture.scratch, &moved).unwrap();
                fs::create_dir(&fixture.scratch).unwrap();
                fs::set_permissions(&fixture.scratch, fs::Permissions::from_mode(0o777)).unwrap();
                fs::File::open(&fixture.scratch)
                    .unwrap()
                    .set_times(fs::FileTimes::new().set_modified(preserved_time))
                    .unwrap();
            },
        );
        assert_eq!(
            fs::metadata(&fixture.scratch).unwrap().modified().unwrap(),
            preserved_time
        );
        let error = format!("{:?}", result.unwrap_err());
        assert_eq!(
            error.matches("mutation parent changed").count(),
            2,
            "{error}"
        );
        let retained = private_scratch_paths(&moved);
        assert_eq!(retained.len(), 2);
        for path in retained {
            let visible = fixture.scratch.join(path.file_name().unwrap());
            let diagnostic = format!("{}: mutation parent changed", visible.display());
            assert!(error.contains(&diagnostic), "{error}");
        }
        assert!(!fixture.checkout.join("verifier-env").exists());
        fixture.assert_empty();
    }

    #[test]
    fn account_verifier_names_home_left_when_tmp_creation_fails() {
        let fixture = Fixture::new();
        fixture.compile_stand_in();
        let handle = admit_account_verifiers(&fixture.home, &fixture.config(ID), &[ID])
            .unwrap()
            .pop()
            .unwrap();
        if handle.uid() == 0 {
            return;
        }
        let set_mode =
            |mode| fs::set_permissions(&fixture.scratch, fs::Permissions::from_mode(mode));
        let result = run_account_verifier_with(
            &handle,
            &fixture.checkout,
            &fixture.scratch,
            None,
            |prefix| {
                if prefix == "mir-account-tmp-" {
                    set_mode(0o500).unwrap();
                }
            },
        );
        set_mode(0o700).unwrap();
        let error = format!("{:?}", result.unwrap_err());
        let retained = private_scratch_paths(&fixture.scratch);
        assert_eq!(retained.len(), 1);
        assert!(error.contains(retained[0].to_str().unwrap()), "{error}");
        assert!(!fixture.checkout.join("verifier-env").exists());
    }

    fn assert_private_directory(path: &Path) {
        let metadata = fs::symlink_metadata(path).unwrap();
        assert!(metadata.is_dir(), "{}", path.display());
        assert_eq!(metadata.permissions().mode() & 0o7777, 0o700);
    }

    fn private_scratch_paths(scratch: &Path) -> Vec<PathBuf> {
        fs::read_dir(scratch)
            .unwrap()
            .map(|entry| {
                let path = entry.unwrap().path();
                assert_private_directory(&path);
                path
            })
            .collect()
    }

    #[test]
    fn account_verifier_leaves_distinct_directories_per_run() {
        let fixture = Fixture::new();
        fixture.compile_stand_in();
        let handle = admit_account_verifiers(&fixture.home, &fixture.config(ID), &[ID])
            .unwrap()
            .pop()
            .unwrap();
        let record = fixture.checkout.join("verifier-env");
        let outside_scratch = || {
            let mut entries = snapshot(fixture.tree.path());
            entries.retain(|path, _| !path.starts_with(&fixture.scratch) && *path != record);
            entries
        };
        let before = outside_scratch();
        let mut retained = Vec::new();
        for _ in 0..2 {
            assert!(matches!(
                run_account_verifier(&handle, &fixture.checkout, &fixture.scratch, None).unwrap(),
                Verification::Success
            ));
            let contents = fs::read_to_string(&record).unwrap();
            for name in ["HOME=", "TMPDIR="] {
                let path = Path::new(
                    contents
                        .lines()
                        .find_map(|line| line.strip_prefix(name))
                        .unwrap(),
                );
                assert_eq!(path.parent(), Some(fixture.scratch.as_path()));
                assert!(!retained.contains(&path.to_owned()));
                retained.push(path.to_owned());
            }
            assert_eq!(outside_scratch(), before);
        }
        retained.sort_unstable();
        let mut actual = private_scratch_paths(&fixture.scratch);
        actual.sort_unstable();
        assert_eq!(actual, retained);
    }

    #[test]
    fn account_verifier_refuses_when_descriptor_enumeration_fails() {
        use crate::adoption_fs::FAIL_DESCRIPTOR_LISTING;

        let fixture = Fixture::new();
        fixture.compile_stand_in();
        let handle = admit_account_verifiers(&fixture.home, &fixture.config(ID), &[ID])
            .unwrap()
            .pop()
            .unwrap();
        FAIL_DESCRIPTOR_LISTING.with(|flag| flag.set(true));
        let result = run_account_verifier(&handle, &fixture.checkout, &fixture.scratch, None);
        FAIL_DESCRIPTOR_LISTING.with(|flag| flag.set(false));
        let error = format!("{:?}", result.unwrap_err());
        assert!(
            error.contains("descriptor enumeration unavailable"),
            "{error}"
        );
        assert!(!fixture.checkout.join("verifier-env").exists());
        let retained = private_scratch_paths(&fixture.scratch);
        assert_eq!(retained.len(), 2);
        for path in retained {
            assert!(error.contains(path.to_str().unwrap()), "{error}");
        }
    }

    #[test]
    fn account_verifier_creation_requires_a_basename() {
        let fixture = Fixture::new();
        let held =
            crate::adoption_fs::parent(&fixture.scratch, &fixture.scratch.join("anchor")).unwrap();
        let escaped = fixture.tree.path().join("escaped");
        for name in [
            std::ffi::OsStr::new("../escaped"),
            escaped.as_os_str(),
            std::ffi::OsStr::new(""),
            std::ffi::OsStr::new("."),
            std::ffi::OsStr::new(".."),
        ] {
            let error = held
                .create_verifier_directory(name)
                .err()
                .expect("invalid basename");
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
            assert_eq!(error.to_string(), "expected a single basename");
        }
        assert!(!escaped.exists());
        fixture.assert_empty();
    }

    fn scratch_subprocess(mode: &str) {
        let fixture = Fixture::new();
        fixture.compile_stand_in();
        let output = fixture
            .command(&fixture.path(ID))
            .arg(mode)
            .arg(std::env::current_exe().unwrap())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
    }

    #[test]
    fn account_verifier_scratch_ignores_owner_write_umask() {
        scratch_subprocess("verifier-umask");
    }

    #[test]
    fn account_verifier_names_directory_left_by_unreadable_umask() {
        scratch_subprocess("verifier-unreadable");
    }

    #[test]
    fn account_verifier_only_inherits_standard_descriptors() {
        scratch_subprocess("verifier-descriptor");
    }

    #[test]
    #[ignore = "subprocess-only fixture entry"]
    fn account_verifier_scratch_child() {
        let root = std::env::current_dir().unwrap();
        let checkout = root.join("checkout");
        let scratch = root.join("scratch");
        let home = root.join("capabilities");
        let config = local(json!({
            "verifier_env": "isolated",
            "verifiers": {(ID): [home.join(BIN).join("executor-verifier-sample")]},
        }));
        let handle = admit_account_verifiers(&home, &config, &[ID])
            .unwrap()
            .pop()
            .unwrap();
        let mode = std::env::var("VERIFIER_TEST_MODE").unwrap();
        if mode == "verifier-unreadable" {
            if handle.uid() != 0 {
                let error = run_account_verifier(&handle, &checkout, &scratch, None).unwrap_err();
                let mut entries = fs::read_dir(&scratch).unwrap();
                let home = entries.next().unwrap().unwrap();
                assert!(entries.next().is_none());
                assert_eq!(
                    home.metadata().unwrap().permissions().mode() & 0o7777,
                    0o300
                );
                assert!(
                    format!("{error:?}").contains(home.path().to_str().unwrap()),
                    "{error:?}"
                );
                assert!(!checkout.join("verifier-env").exists());
            }
            return;
        }
        fs::write(checkout.join(&mode), "").unwrap();
        assert!(matches!(
            run_account_verifier(&handle, &checkout, &scratch, None).unwrap(),
            Verification::Success
        ));
        let record = fs::read_to_string(checkout.join("verifier-env")).unwrap();
        if mode == "verifier-umask" {
            assert_eq!(
                record.lines().skip(2).take(2).collect::<Vec<_>>(),
                ["700", "700"]
            );
        } else {
            assert_eq!(record.lines().nth(4), Some("fds=0,1,2,"));
        }
        assert_eq!(private_scratch_paths(&scratch).len(), 2);
    }

    #[test]
    fn account_verifier_rechecks_before_spawn() {
        let fixture = Fixture::new();
        fixture.compile_stand_in();
        let mut handles =
            admit_account_verifiers(&fixture.home, &fixture.config(ID), &[ID]).unwrap();
        let handle = handles.pop().unwrap();
        // The two names point to the same, still runnable image.
        fs::hard_link(fixture.path(ID), fixture.tree.path().join("late-link")).unwrap();
        let error =
            run_account_verifier(&handle, &fixture.checkout, &fixture.scratch, None).unwrap_err();
        let diagnostic = format!("{error:?}");
        refused(error, SUPPLY);
        assert!(!fixture.checkout.join("verifier-env").exists());
        let retained = private_scratch_paths(&fixture.scratch);
        assert_eq!(retained.len(), 2);
        for path in retained {
            assert!(diagnostic.contains(path.to_str().unwrap()), "{diagnostic}");
        }
    }

    #[test]
    fn account_verifier_outcomes_match_legacy() {
        let fixture = Fixture::new();
        fixture.compile_stand_in();
        let mut handles =
            admit_account_verifiers(&fixture.home, &fixture.config(ID), &[ID]).unwrap();
        let handle = handles.pop().unwrap();
        let argv = [fixture.path(ID).to_str().unwrap().to_owned()];
        let legacy_env = fixture
            .command(&fixture.path(ID))
            .get_envs()
            .map(|(key, value)| {
                (
                    key.to_str().unwrap().to_owned(),
                    value.unwrap().to_str().unwrap().to_owned(),
                )
            })
            .collect();
        for (index, (marker, timeout, expected)) in [
            ("verifier-none", None, Verification::Success),
            ("verifier-fail", None, Verification::Failed),
            (
                "verifier-delay",
                Some(Duration::from_millis(250)),
                Verification::Timeout,
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let marker = fixture.checkout.join(marker);
            fs::write(&marker, "").unwrap();
            let account =
                run_account_verifier(&handle, &fixture.checkout, &fixture.scratch, timeout)
                    .unwrap();
            let legacy = run_verifier(&argv, &fixture.checkout, &legacy_env, timeout).unwrap();
            assert_eq!(
                std::mem::discriminant(&account),
                std::mem::discriminant(&expected)
            );
            assert_eq!(
                std::mem::discriminant(&account),
                std::mem::discriminant(&legacy)
            );
            assert!(fixture.checkout.join("verifier-env").exists());
            fs::remove_file(marker).unwrap();
            assert_eq!(
                private_scratch_paths(&fixture.scratch).len(),
                2 * (index + 1)
            );
        }
    }
}
