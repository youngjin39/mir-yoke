//! PostToolUse durable-memory adapter. The receipt-bound external CLI owns DB writes: the
//! facts of an edited decision record, where the project asks for them, and the archive sync.
use crate::{
    mir_core::memory::{
        external_store::chunks::BARE,
        store::{self, ledger},
    },
    project_policy::{Family, read_family},
    python_json::{self, Value},
    windows_path::shown,
};
use std::{
    env, fs, io,
    path::{Component, Path, PathBuf},
    process::{Command, Output, Stdio},
    thread,
    time::{Duration, Instant},
};

const POLICY_KEYS: &[&str] = &["scope", "fact_scope"];
const ADR: &str = "docs/decisions/adr-";
/// The time of one edit, inside the 30 seconds of the hook.
const TIMEOUT: Duration = Duration::from_secs(25);
const MAX_RECORDS: usize = 16;

#[derive(Clone, Copy)]
enum Scope {
    Native,
    AdrMarkdown,
}

#[derive(Clone, Copy)]
pub struct Policy {
    scope: Scope,
    /// Where an edited record also becomes facts. `scope` never implies it.
    facts: Option<&'static str>,
}

pub fn policy(bytes: Result<Option<Vec<u8>>, &'static str>) -> Result<Policy, &'static str> {
    let family = match bytes {
        Ok(bytes) => read_family(
            bytes.as_deref(),
            "post_edit_memory_sync",
            POLICY_KEYS,
            |fields| {
                let scope = match fields.get("scope").map(|value| value.as_str()) {
                    None | Some(Some("native")) => Scope::Native,
                    Some(Some("adr_markdown")) => Scope::AdrMarkdown,
                    _ => return Err("invalid scope"),
                };
                let facts = match fields.get("fact_scope").map(|value| value.as_str()) {
                    None | Some(Some("off")) => None,
                    Some(Some("adr_markdown")) => Some(ADR),
                    Some(Some("decisions_markdown")) => Some("docs/decisions/"),
                    _ => return Err("invalid fact_scope"),
                };
                Ok(Policy { scope, facts })
            },
        ),
        Err(reason) => Family::Invalid(reason),
    };
    match family {
        Family::Absent => Ok(Policy {
            scope: Scope::Native,
            facts: None,
        }),
        Family::Valid(policy) => Ok(policy),
        Family::Invalid(reason) => Err(reason),
    }
}

// Large Write/apply_patch events must still index their durable paths. Bound the
// raw reader at 16 MiB before decoding/allocating JSON, rather than silently
// inheriting the general hook parser's 1 MiB character limit.
pub const MAX_PAYLOAD_BYTES: usize = 16 * 1024 * 1024;

fn diagnostic(reason: &str) -> String {
    format!("[mir-memory] durable edit was not indexed: {reason}\n")
}
fn whitespace(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}
fn absolute(path: &Path) -> io::Result<PathBuf> {
    let path = if path.is_absolute() {
        path.to_owned()
    } else {
        env::current_dir()?.join(path)
    };
    let mut result = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => (),
            Component::ParentDir => {
                result.pop();
            }
            other => result.push(other),
        }
    }
    Ok(result)
}
/// The home of an account by its name, or of this account.
#[cfg(unix)]
pub(crate) fn account_home(user: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    crate::runtime_account_home(user)
}
#[cfg(not(unix))]
pub(crate) fn account_home(user: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    // Windows finds only the own one without a request to the system.
    std::env::home_dir().filter(|_| user.is_none())
}
fn expanded(path: &Path) -> io::Result<PathBuf> {
    let Some(text) = path.to_str() else {
        return Ok(path.to_owned());
    };
    if !text.starts_with('~') {
        return Ok(path.to_owned());
    }
    let (user, rest) = text.split_once('/').unwrap_or((text, ""));
    let home = if user == "~" {
        env::var_os("HOME")
            .map(PathBuf::from)
            .or_else(|| account_home(None))
    } else {
        account_home(Some(std::ffi::OsStr::new(&user[1..])))
    }
    .ok_or_else(|| io::Error::other("could not determine home directory"))?;
    Ok(home.join(rest))
}
// Resolve symlinks before '..', including paths whose deleted leaf no longer exists.
fn resolved(path: &Path, depth: usize) -> io::Result<PathBuf> {
    if depth > 40 {
        return Err(io::Error::other("symlink loop"));
    }
    // Every path from outside enters here. Windows knows no folder of the name `\\?\C:`.
    let path = crate::supply::plain(if path.is_absolute() {
        path.to_owned()
    } else {
        env::current_dir()?.join(path)
    });
    let mut result = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => (),
            Component::ParentDir => {
                result.pop();
            }
            other => {
                result.push(other);
                match fs::symlink_metadata(&result) {
                    Ok(meta) if meta.file_type().is_symlink() => {
                        let target = fs::read_link(&result)?;
                        result.pop();
                        result = resolved(&result.join(target), depth + 1)?;
                    }
                    Ok(_) => (),
                    Err(e)
                        if matches!(
                            e.kind(),
                            io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                        ) => {}
                    Err(e) => return Err(e),
                }
            }
        }
    }
    Ok(result)
}
/// The project-relative path of an edited Markdown file, with `/`, unless the project generates it.
fn durable(raw: &str, root: &Path) -> io::Result<Option<String>> {
    let raw = raw.trim_matches(whitespace);
    if raw.is_empty() {
        return Ok(None);
    }
    let path = resolved(&root.join(raw), 0)?;
    let relative = path.strip_prefix(root).ok().and_then(Path::to_str);
    Ok(relative.map(shown).filter(|path| {
        path.ends_with(".md") && !matches!(&**path, "docs/memory-map.md" | "tasks/lessons.md")
    }))
}
fn relevant(relative: &str, scope: Scope) -> bool {
    ["docs/", "tasks/", ".ai-harness/"]
        .iter()
        .any(|prefix| relative.starts_with(prefix))
        && match scope {
            Scope::Native => true,
            Scope::AdrMarkdown => relative.starts_with(ADR),
        }
}
/// A path as an event writes it.
struct Edited<'a> {
    path: &'a str,
    /// The sync asks for it, as it always did: not for the new path of a moved file.
    indexed: bool,
    /// The edit wrote this file, so it can be a record.
    written: bool,
}
/// The paths of one event in their order.
fn edited(payload: &Value) -> Vec<Edited<'_>> {
    let Some(input) = payload.get("tool_input").and_then(Value::as_object) else {
        return Vec::new();
    };
    let text = |field: &str| input.get(field).and_then(Value::as_str);
    let mut paths = Vec::new();
    let mut add = |path, indexed, written| {
        paths.push(Edited {
            path,
            indexed,
            written,
        });
    };
    let named: Vec<_> = ["file_path", "path"].into_iter().filter_map(text).collect();
    named.iter().for_each(|path| add(path, true, true));
    for field in ["command", "patch", "input", "content"] {
        // The content of a named file can quote a patch, which then edited nothing.
        let patch = field != "content" || named.is_empty();
        for line in text(field).unwrap_or_default().split('\n') {
            for (prefix, indexed, written) in [
                ("*** Add File: ", true, patch),
                ("*** Update File: ", true, patch),
                ("*** Delete File: ", true, false),
                ("*** Move to: ", false, patch),
            ] {
                if let Some(path) = line.strip_prefix(prefix) {
                    add(path, indexed, written);
                }
            }
        }
    }
    paths
}
fn checked_command(
    cli: &Path,
    args: &[std::ffi::OsString],
    root: &Path,
    timeout: Duration,
) -> io::Result<Output> {
    // File-backed capture avoids pipe deadlocks while preserving the 25-second deadline.
    let stdout = tempfile::tempfile()?;
    let stderr = tempfile::tempfile()?;
    let mut command = Command::new(cli);
    command
        .args(args)
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(stdout.try_clone()?)
        .stderr(stderr.try_clone()?);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let mut child = command.spawn()?;
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if started.elapsed() >= timeout {
            #[cfg(unix)]
            crate::executor_process_unix::signal_group(&child, libc::SIGKILL);
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Mir CLI timed out after 25 seconds",
            ));
        }
        thread::sleep(Duration::from_millis(2));
    };
    use std::io::{Read, Seek, SeekFrom};
    fn bytes(mut file: fs::File) -> io::Result<Vec<u8>> {
        file.seek(SeekFrom::Start(0))?;
        let mut result = Vec::new();
        file.read_to_end(&mut result)?;
        Ok(result)
    }
    let stdout = bytes(stdout)?;
    let stderr = bytes(stderr)?;
    if std::str::from_utf8(&stdout).is_err() || std::str::from_utf8(&stderr).is_err() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid UTF-8 output",
        ));
    }
    Ok(Output {
        status,
        stdout,
        stderr,
    })
}
fn hash_matches(path: &Path, expected: &Value) -> io::Result<bool> {
    let Some(expected) = expected.as_str() else {
        return Ok(false);
    };
    Ok(crate::digest::sha256(&fs::read(path)?) == expected)
}
fn executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        crate::executor_process_unix::path_access(path, libc::X_OK)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}
fn database(root: &Path) -> PathBuf {
    root.join(".mir/memory.db")
}
/// The admitted program of this project, checked once for all children of an edit.
fn admit(root: &Path, left: impl Fn() -> Duration) -> Result<PathBuf, String> {
    if !root.join("harness_a.toml").is_file() || !database(root).is_file() {
        return Err(diagnostic("bootstrap memory is not ready"));
    }
    let unavailable = || diagnostic("external Mir CLI is unavailable");
    let receipt_bytes =
        fs::read(root.join(".mir/bootstrap-receipt.json")).map_err(|_| unavailable())?;
    let receipt_text = std::str::from_utf8(&receipt_bytes).map_err(|_| unavailable())?;
    let receipt = python_json::parse(receipt_text).map_err(|_| unavailable())?;
    // A central-form receipt names its program as `console`; `cli` still wins. The console
    // that runs is the account console resolved now, which the receipt must name; its
    // recorded digest is not the proof, so a release update does not stop the sync.
    let (cli, live_console) = match receipt.get("cli").filter(|v| v.is_object()) {
        Some(cli) => (cli, None),
        None => {
            let console = receipt
                .get("console")
                .filter(|v| v.is_object())
                .ok_or_else(unavailable)?;
            let live = crate::account_console::resolve().ok_or_else(unavailable)?;
            if console.get("executable").and_then(Value::as_str) != live.to_str() {
                return Err(unavailable());
            }
            (console, Some(live))
        }
    };
    let from_console = live_console.is_some();
    let cli_path = match live_console {
        Some(live) => live,
        None => {
            let raw = cli
                .get("executable")
                .and_then(Value::as_str)
                .ok_or_else(unavailable)?;
            absolute(&expanded(Path::new(raw)).map_err(|_| unavailable())?)
                .map_err(|_| unavailable())?
        }
    };
    let resolved_cli = fs::canonicalize(&cli_path).map_err(|_| unavailable())?;
    let expected = if from_console {
        None
    } else {
        Some(cli.get("sha256").ok_or_else(unavailable)?)
    };
    if resolved_cli.starts_with(root) {
        return Err(diagnostic("Mir CLI must be outside the project"));
    }
    if !resolved_cli.is_file() || !executable(&cli_path) {
        return Err(diagnostic("Mir CLI is not executable"));
    }
    if let Some(expected) = expected
        && !hash_matches(&cli_path, expected).map_err(|_| unavailable())?
    {
        return Err(diagnostic("external Mir CLI hash changed"));
    }
    if let Some(manifest_raw) = cli
        .get("runtime_manifest")
        .filter(|v| !from_console && v.truthy())
    {
        let changed = || diagnostic("external Mir runtime changed");
        let raw = manifest_raw.py_str();
        let runtime_root = cli_path
            .parent()
            .and_then(Path::parent)
            .ok_or_else(changed)?;
        let manifest = resolved(&expanded(Path::new(&raw)).map_err(|_| changed())?, 0)
            .map_err(|_| changed())?;
        if manifest != runtime_root.join("runtime-manifest.json")
            || !manifest.is_file()
            || manifest.is_symlink()
            || !hash_matches(&manifest, &cli["runtime_manifest_sha256"]).map_err(|_| changed())?
        {
            return Err(changed());
        }
        let mut args: Vec<std::ffi::OsString> = vec![
            "runtime-manifest".into(),
            "verify".into(),
            "--runtime-root".into(),
            runtime_root.into(),
            "--manifest".into(),
            manifest.into_os_string(),
        ];
        for (flag, field) in [
            ("--source-url", "source_url"),
            ("--source-commit", "source_commit"),
            ("--constraints-sha256", "constraints_sha256"),
        ] {
            args.push(flag.into());
            args.push(cli.get(field).map(Value::py_str).unwrap_or_default().into());
        }
        let output = checked_command(&cli_path, &args, root, left()).map_err(|_| changed())?;
        if !output.status.success() {
            return Err(changed());
        }
    }
    Ok(cli_path)
}
/// What a failed child says: its standard error, else its standard output.
fn detail(output: &Output) -> String {
    [&output.stderr, &output.stdout]
        .map(|bytes| {
            let text = String::from_utf8_lossy(bytes).replace("\r\n", "\n");
            text.replace('\r', "\n").trim_matches(whitespace).to_owned()
        })
        .into_iter()
        .find(|text| !text.is_empty())
        .unwrap_or_else(|| "unknown failure".into())
}
/// Gives the line about documents that the sync stored without vectors, or an empty text.
fn sync(cli: &Path, root: &Path, timeout: Duration) -> Result<String, String> {
    let failed = |detail| format!("[mir-memory] durable edit sync failed: {detail}\n");
    if timeout.is_zero() {
        return Err(failed(format!("not started, {TIME_OVER}")));
    }
    let output = checked_command(
        cli,
        &[
            "context".into(),
            "sync".into(),
            "--db".into(),
            database(root).into_os_string(),
        ],
        root,
        timeout,
    )
    .map_err(|e| failed(e.to_string()))?;
    let text = String::from_utf8_lossy(&output.stdout);
    let bare = text
        .split_inclusive('\n')
        .find(|line| line.starts_with(BARE));
    let bare = bare.unwrap_or_default();
    if !output.status.success() {
        let said = failed(detail(&output));
        return Err(if said.contains(bare) {
            said
        } else {
            said + bare
        });
    }
    Ok(bare.replacen("[degraded]", "[mir-memory]", 1))
}
const TIME_OVER: &str = "the 25 seconds of this edit are over";
/// The sync refuses these databases, `memory ingest-md` alone would write to them.
fn refusal(root: &Path, timeout: Duration) -> Option<String> {
    let db = database(root);
    if !db.is_symlink() && !resolved(&db, 0).is_ok_and(|path| path == db) {
        return Some("memory.db is reached through a link".into());
    }
    match ledger::is_current(&db, &store::lock_root(), timeout.as_secs_f64().min(5.0)) {
        Ok(true) => None,
        Ok(false) => {
            let latest = store::latest_schema_version().unwrap_or_default();
            Some(format!(
                "memory.db schema 017 is older than this Mir ({latest})"
            ))
        }
        Err(e) => Some(e.to_string()),
    }
}
fn ingest(cli: &Path, root: &Path, record: &str, timeout: Duration) -> Result<(), String> {
    let output = checked_command(
        cli,
        &[
            "memory".into(),
            "ingest-md".into(),
            record.into(),
            "--db".into(),
            database(root).into_os_string(),
        ],
        root,
        timeout,
    )
    .map_err(|e| e.to_string())?;
    // The command also exits 0 when it refuses the path, so its answer decides.
    let answers = ["ingested: ", "no_op[unchanged]", "no_op[empty_frontmatter]"];
    if output.status.success()
        && answers
            .iter()
            .any(|a| output.stdout.starts_with(a.as_bytes()))
    {
        return Ok(());
    }
    // The last line of a usage error or of a traceback names the reason.
    Err(detail(&output)
        .lines()
        .next_back()
        .unwrap_or_default()
        .into())
}
/// Stores each record as facts. Returns one line for each failure and one for the records
/// that were not started, with the command that repeats it.
fn facts(cli: &Path, root: &Path, records: &[String], left: impl Fn() -> Duration) -> String {
    let mut lines = String::new();
    let mut line = |what: &str, how: &str| {
        let text = format!(
            "[mir-memory] durable edit facts {what}; repeat the edit or run scripts/mir.sh memory ingest-md {how}"
        );
        lines.push_str(&text.replace(char::is_control, " "));
        lines.push('\n');
    };
    // A shell reads the name as one word, whatever is in it.
    let quoted = |record: &String| format!("'{}'", record.replace('\'', "'\\''"));
    let over = || left().is_zero().then(|| TIME_OVER.to_owned());
    let (now, later) = records.split_at(records.len().min(MAX_RECORDS));
    let mut waiting = now.iter();
    let mut stop = refusal(root, left()).or_else(over);
    while stop.is_none()
        && let Some(record) = waiting.next()
    {
        if let Err(reason) = ingest(cli, root, record, left()) {
            line(&format!("failed: {reason}"), &quoted(record));
        }
        stop = over();
    }
    let waiting: Vec<_> = waiting.map(quoted).collect();
    if let Some(reason) = stop.filter(|_| !waiting.is_empty()) {
        let how = format!("for each of {}", waiting.join(", "));
        line(&format!("not stored: {reason}"), &how);
    }
    if let Some(first) = later.first() {
        let (count, all) = (later.len(), records.len());
        let what = format!("not stored: {count} of {all} records, the limit is {MAX_RECORDS}");
        line(&what, &format!("for each one from {} on", quoted(first)));
    }
    lines
}
/// Resolve the project root for both policy lookup and path admission.
pub fn project_root(project: &Path) -> Result<PathBuf, String> {
    resolved(
        &expanded(project).map_err(|e| diagnostic(&e.to_string()))?,
        0,
    )
    .map_err(|e| diagnostic(&e.to_string()))
}

/// Gives what a sync that went well has to say, or an empty text.
pub fn run(root: &Path, input: &[u8], policy: Policy) -> Result<String, String> {
    // External hook payloads intentionally allow unknown fields and malformed JSON is quiet.
    if input.len() > MAX_PAYLOAD_BYTES {
        return Err(diagnostic(
            "payload exceeds 16777216 bytes; repair: scripts/mir.sh project-hooks install --project-root .; retry sync with scripts/mir.sh context sync",
        ));
    }
    let Ok(payload) = python_json::parse_stdin_with_limit(input, MAX_PAYLOAD_BYTES) else {
        return Ok(String::new());
    };
    let (mut indexed, mut records) = (Ok(false), Vec::new());
    for edit in edited(&payload) {
        let path = match durable(edit.path, root) {
            Ok(Some(path)) => path,
            Err(e) if edit.indexed => {
                indexed = indexed.and(Err(diagnostic(&e.to_string())));
                continue;
            }
            _ => continue,
        };
        if edit.indexed && relevant(&path, policy.scope) {
            indexed = indexed.map(|_| true);
        }
        if edit.written
            && policy.facts.is_some_and(|facts| path.starts_with(facts))
            && !records.contains(&path)
            && root.join(&path).is_file()
        {
            records.push(path);
        }
    }
    // Without a record the sync is alone, and each child has the whole time.
    let (alone, started) = (records.is_empty(), Instant::now());
    if alone && !indexed.clone()? {
        return Ok(String::new());
    }
    let left = || {
        if alone {
            TIMEOUT
        } else {
            TIMEOUT.saturating_sub(started.elapsed())
        }
    };
    let cli = admit(root, left)?;
    let mut lines = String::new();
    if !alone {
        lines = facts(&cli, root, &records, left);
    }
    let synced = match indexed {
        Ok(true) => sync(&cli, root, left()),
        other => other.map(|_| String::new()),
    };
    match synced {
        Ok(bare) if lines.is_empty() => Ok(bare),
        Ok(text) | Err(text) => Err(lines + &text),
    }
}
