//! Frozen executor records replayed on the native binary, one runner for each family of commands.
//! The records come from the pinned Python executor; the binary has to give the same exit code,
//! the same bytes and the same files. The tables name every record of a file and the rule that it
//! holds: a record without a row fails, and so does a row without a record.
#![cfg(unix)]

#[path = "support/executor_records_direct.rs"]
mod direct;
#[path = "support/executable.rs"]
mod executable;
#[path = "support/executor_records_stage_d.rs"]
mod stage_d;

use rusqlite::{Connection, OpenFlags, types::ValueRef};
use serde_json::{Value, json};
use std::{
    ffi::OsString,
    fs,
    io::Read,
    os::unix::{
        ffi::{OsStrExt, OsStringExt},
        fs::{PermissionsExt, symlink},
        process::{CommandExt, ExitStatusExt},
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

/// Name of a record and the rule that only this record holds.
type Rows = &'static [(&'static str, &'static str)];

const STATUS: Rows = &[
    ("ordinary", "every selector is ignored and a job is shown"),
    ("missing-id", "a required option is missing"),
    ("help", "help of the command"),
    (
        "unknown",
        "an unknown option is refused with the outer usage",
    ),
    ("global-help", "help before the command"),
    ("leading-repo-root", "a value where the command must stand"),
    ("help-explicit-value", "help takes no value"),
    ("nonutf8-id", "an argument that is no text"),
    ("stream-ascii-strict", "output that the stream cannot spell"),
    ("stream-utf-16-strict", "a wide stream starts with its mark"),
    (
        "missing-db",
        "a missing database has no job and stays missing",
    ),
    ("nested-db", "missing folders of the database stay missing"),
    ("parent-file", "a file where a folder must be"),
    ("database-directory", "a folder where the database must be"),
    ("bad-db", "a file that is no database"),
    ("wrong-schema", "a table without the needed columns"),
    ("migration", "an old table gets the new columns"),
    ("symlink", "a database behind a link"),
    ("wal", "the journal mode stays"),
    ("chmod", "an open database file becomes private"),
    ("utf-16-exception", "an error text on a wide stream"),
    ("bad-codex-json", "saved arguments that are no JSON"),
    ("utf16-codex-json", "saved JSON in another encoding"),
    ("bad-ai-json", "saved run data that are no JSON"),
    ("bytes-status", "a text column that holds bytes"),
    ("number-family", "a text column that holds a number"),
    (
        "nonprintable-family",
        "characters that Python does not print",
    ),
    ("text-bool", "a flag that holds a text"),
    ("empty-blocked", "a blocked reason without a word"),
    (
        "leading-separators-blocked",
        "Python's white space before the reason",
    ),
    (
        "stderr-blocked",
        "the error output is read when the output is empty",
    ),
    ("bytes-blocked", "an output that holds bytes"),
    ("number-blocked", "an output that holds a number"),
    (
        "numeric-no-affinity-codex_args",
        "saved arguments that are a number",
    ),
    ("numeric-no-affinity-stdout", "an output that is a number"),
    ("repo-root-long-symlink-chain", "a long chain of links"),
    ("repo-root-symlink-cycle", "a ring of links"),
    ("root-missing-repo", "the root option has no value"),
    ("root-missing-jobs", "the database option has no value"),
    (
        "cp1252-grouped-completed_at",
        "neighbours that a code page lacks are one error",
    ),
    ("utf8-sig-invalid-efbbbf80", "broken bytes after a mark"),
    ("root-positional-help-explicit", "outer help takes no value"),
    (
        "job-negative-newline",
        "a negative number with a line end is a value",
    ),
    (
        "leading-unknown-inline-space",
        "an unknown option that holds a space stands for the command",
    ),
];
const RESULT: Rows = &[
    ("ordinary", "the whole report of a finished job"),
    ("help", "help of the command"),
    (
        "numeric-no-affinity-stdout",
        "output that is a number is refused",
    ),
    ("result-status-0", "a running job has no result yet"),
    ("result-status-5", "bytes are not the word running"),
    ("result-stdout-0", "long output is cut between characters"),
    ("result-stdout-1", "output that holds bytes is cut, too"),
    ("result-exit_code-2", "a negative exit code"),
    ("result-exit_code-3", "an exit code that is a text"),
    (
        "result-duration_seconds-1",
        "a duration with all its digits",
    ),
    ("result-duration_seconds-3", "a duration that is a text"),
    ("result-stream-cp1252-strict", "a path outside a code page"),
];
const LIST_JOBS: Rows = &[
    ("ordinary", "one job"),
    ("help", "help of the command"),
    ("filter-completed", "a filter keeps one state"),
    ("empty-filter-failed", "nothing has the state"),
    ("empty", "there is no job"),
    (
        "ordering-and-all-states",
        "newest first, equal times in their order",
    ),
    ("locked-db", "another process holds the database"),
    ("invalid-filter", "a state that does not exist"),
    ("missing-filter", "the filter has no value"),
    ("filter-nonutf8", "a state that is no text"),
    ("duplicate-filter", "the last filter counts"),
    ("unexpected-positional", "a word too many"),
    ("field-job_id-blob", "an identity that holds bytes"),
    ("invalid-utf8-text-job_id", "a text that is no UTF-8"),
    (
        "later-row-eager-json",
        "a bad later row stops the list before its first line",
    ),
    ("later-row-blocked", "a bad reason in a later row"),
    ("later-row-encoding", "a later row that cannot be spelled"),
    ("uppercase-column-job_id", "a column in capital letters"),
    ("help-before-malformed-help", "the first help wins"),
];
const CANCEL: Rows = &[
    ("ordinary", "a flag that is set already"),
    ("help", "help of the command"),
    ("missing-db", "no job in a new database"),
    ("readonly-mode", "a read-only file is made writable"),
    (
        "readonly-directory",
        "a read-only folder refuses the change",
    ),
    ("cancel-flag-zero", "the flag is set"),
    ("cancel-flag-null", "an empty flag is set"),
    ("cancel-no-column", "a table without the flag"),
    ("cancel-update-failure", "the database refuses the change"),
    (
        "cancel-ignore-side-effect",
        "a change that the database drops is no cancellation",
    ),
    (
        "cancel-duplicate-rows",
        "every row of the identity is marked",
    ),
    ("cancel-invalid-utf8-row", "the rest of the row is not read"),
    (
        "ascii-existing-id",
        "the flag stays when the answer cannot be spelled",
    ),
    (
        "trailing-db-slash",
        "a slash after the database file is dropped",
    ),
    ("pid-live-success", "no process is asked or signalled"),
    ("receipt-absent", "no receipt of a mutation is written"),
    (
        "crossroot-path-only-git",
        "the job of another repository is marked there",
    ),
];
const CROSSROOT: Rows = &[
    ("status-empty-path", "without git nothing is admitted"),
    (
        "status-path-only-git",
        "git is asked twice, with the caller's environment",
    ),
    (
        "status-failing-git",
        "a failing git means no shared repository",
    ),
    ("result-path-only-git", "result asks, too"),
    (
        "list-jobs-filtered-path-only-git",
        "list-jobs asks, too, and filters the other root",
    ),
    (
        "status-nonexecutable-git",
        "a git that may not run is named",
    ),
    ("status-invalid-stdout", "git's output is no text"),
    ("status-invalid-stderr", "git's error output is no text"),
    (
        "status-second-call-missing",
        "git disappears between the calls",
    ),
    (
        "status-parser-help",
        "admission is asked before help is shown",
    ),
    (
        "status-parser-unknown",
        "admission is asked before a refusal",
    ),
    (
        "status-native-home-empty-path",
        "a home with its own policy, no git",
    ),
    (
        "cancel-native-home-empty-path",
        "the same rule holds for cancel",
    ),
    (
        "resume-native-home-empty-path",
        "the same rule holds for resume",
    ),
    (
        "sweep-native-home-empty-path",
        "the same rule holds for sweep",
    ),
];

const STATUS_RECORD: &str = include_str!("../../../tests/fixtures/executor_status.json");

/// Selectors of the former Python route; the binary must not read one of them.
fn selectors(command: &mut Command) {
    for name in [
        "MIR_EXECUTOR_IMPL",
        "MIR_EXECUTOR_QUERY_IMPL",
        "MIR_EXECUTOR_STATUS_IMPL",
        "MIR_EXECUTOR_RESULT_IMPL",
        "MIR_EXECUTOR_LIST_JOBS_IMPL",
        "MIR_EXECUTOR_CANCEL_IMPL",
        "MIR_EXECUTOR_EXECUTE_IMPL",
        "MIR_EXECUTOR_DISPATCH_IMPL",
        "MIR_EXECUTOR_RESUME_IMPL",
    ] {
        command.env(name, "python");
    }
    command.env("MIR_NATIVE_HOOKS", "0");
}

/// Python writes a byte that is no text as a lone low surrogate, which JSON for Rust refuses. Each
/// becomes a private character, and `os` turns that back into the byte. Real pairs stay.
fn load(text: &str, raw_bytes: usize) -> Value {
    let (bytes, mut out, mut at, mut found) =
        (text.as_bytes(), String::with_capacity(text.len()), 0, 0);
    while let Some(next) = text[at..].find('\\').map(|n| n + at) {
        out.push_str(&text[at..next]);
        let pair = |i: usize| bytes[i] == b'd' && matches!(bytes[i + 1], b'8'..=b'9' | b'a' | b'b');
        let length = if bytes[next + 1] != b'u' {
            2
        } else if pair(next + 2) {
            12
        } else {
            6
        };
        let escape = &text[next..next + length];
        if let Some(low) = escape.strip_prefix("\\udc") {
            out.push_str("\\uf7");
            out.push_str(low);
            found += 1;
        } else {
            out.push_str(escape);
        }
        at = next + length;
    }
    out.push_str(&text[at..]);
    assert_eq!(
        found, raw_bytes,
        "bytes in the record that are no characters"
    );
    serde_json::from_str(&out).unwrap()
}
fn os(text: &str) -> OsString {
    let mut bytes = Vec::new();
    for c in text.chars() {
        match u32::from(c) {
            code @ 0xf780..=0xf7ff => bytes.push(code as u8),
            _ => bytes.extend(c.encode_utf8(&mut [0; 4]).as_bytes()),
        }
    }
    OsString::from_vec(bytes)
}
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
fn unhex(text: &str) -> Vec<u8> {
    text.as_bytes()
        .chunks(2)
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect()
}
fn mode_text(mode: u32) -> Value {
    json!(format!("0o{:o}", mode & 0o7777))
}
fn chmod(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

/// A folder of one row; the rows leave read-only folders behind.
struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let base = std::env::var_os("MIR_NATIVE_TEST_SCRATCH")
            .map_or_else(std::env::temp_dir, PathBuf::from);
        fs::create_dir_all(&base).unwrap();
        let root = fs::canonicalize(base).unwrap().join(format!(
            "executor-records-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        Self(root)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        for path in walk(&self.0) {
            if fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir()) {
                let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o700));
            }
        }
        let _ = fs::remove_dir_all(&self.0);
    }
}
/// Everything below a folder; links are not followed.
fn walk(root: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };
    let mut entries: Vec<_> = entries.map(|e| e.unwrap().path()).collect();
    entries.sort();
    let mut result = Vec::new();
    for path in entries {
        let folder = fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir());
        result.push(path.clone());
        if folder {
            result.extend(walk(&path));
        }
    }
    result
}
fn relative<'a>(path: &'a Path, root: &Path) -> &'a str {
    path.strip_prefix(root).unwrap().to_str().unwrap()
}

struct Ran {
    code: i32,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}
/// Run to the end, collect both streams and leave no process of the group behind.
fn run(command: &mut Command) -> Ran {
    fn reader(
        mut pipe: impl Read + Send + 'static,
    ) -> std::thread::JoinHandle<std::io::Result<Vec<u8>>> {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            pipe.read_to_end(&mut bytes).map(|_| bytes)
        })
    }
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()
        .unwrap();
    let stdout = reader(child.stdout.take().unwrap());
    let stderr = reader(child.stderr.take().unwrap());
    let deadline = Instant::now() + Duration::from_secs(120);
    let mut ended = false;
    while !ended || !stdout.is_finished() || !stderr.is_finished() {
        if Instant::now() > deadline {
            stop_group(child.id());
            let _ = child.wait();
            panic!("the command did not end in time: {command:?}");
        }
        ended = child.try_wait().unwrap().is_some();
        std::thread::sleep(Duration::from_millis(5));
    }
    stop_group(child.id());
    let status = child.wait().unwrap();
    Ran {
        code: status
            .code()
            .unwrap_or_else(|| -status.signal().unwrap_or(0)),
        stdout: stdout.join().unwrap().unwrap(),
        stderr: stderr.join().unwrap().unwrap(),
    }
}
fn stop_group(leader: u32) {
    // SAFETY: the group was made for this child and only its own children belong to it.
    unsafe { libc::killpg(leader as i32, libc::SIGKILL) };
}
/// The interpreter of the hooks, and git, found on the path of the test process.
fn python() -> &'static str {
    static FOUND: OnceLock<String> = OnceLock::new();
    FOUND.get_or_init(|| {
        let output = Command::new("python3")
            .args(["-c", "import sys; print(sys.executable)"])
            .output()
            .expect("Python runs the local hooks");
        assert!(output.status.success());
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    })
}
fn real_git() -> &'static str {
    static FOUND: OnceLock<String> = OnceLock::new();
    FOUND.get_or_init(|| {
        std::env::split_paths(&system_path())
            .map(|folder| folder.join("git"))
            .find(|git| git.is_file())
            .expect("git is needed")
            .to_str()
            .unwrap()
            .to_owned()
    })
}
fn system_path() -> OsString {
    std::env::var_os("PATH").unwrap()
}
fn git(root: &Path, args: &[&str]) -> String {
    let output = Command::new(real_git())
        .env_clear()
        .env("PATH", system_path())
        .env("HOME", root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .args(["-c", "init.defaultBranch=master", "-C"])
        .arg(root)
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap()
}
/// The package that runs the local hooks, as an adopter has it below the home.
fn package(home: &Path) {
    let target = home.join("tools/mir_executor");
    fs::create_dir_all(&target).unwrap();
    let source = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/_archive/before-mir-central/tools/mir_executor"
    );
    for entry in fs::read_dir(source).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap();
        if path.extension().is_some_and(|e| e == "py") && name != "local.py" {
            fs::copy(&path, target.join(name)).unwrap();
        }
    }
}
fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\"'\"'"))
}

fn replace(bytes: &[u8], from: &[u8], to: &[u8]) -> Vec<u8> {
    let (mut out, mut at) = (Vec::with_capacity(bytes.len()), 0);
    while at < bytes.len() {
        if bytes[at..].starts_with(from) {
            out.extend(to);
            at += from.len();
        } else {
            out.push(bytes[at]);
            at += 1;
        }
    }
    out
}
fn first_difference(expected: &Value, actual: &Value, at: &str) -> Option<String> {
    match (expected, actual) {
        (Value::Object(left), Value::Object(right)) => {
            let mut keys: Vec<_> = left.keys().chain(right.keys()).collect();
            keys.sort();
            keys.dedup();
            keys.into_iter().find_map(|key| {
                let at = format!("{at}/{key}");
                match (left.get(key), right.get(key)) {
                    (Some(a), Some(b)) => first_difference(a, b, &at),
                    (a, _) => Some(format!(
                        "{at} is {}",
                        if a.is_some() { "missing" } else { "new" }
                    )),
                }
            })
        }
        (Value::Array(left), Value::Array(right)) if left.len() == right.len() => left
            .iter()
            .zip(right)
            .enumerate()
            .find_map(|(i, (a, b))| first_difference(a, b, &format!("{at}/{i}"))),
        _ if expected == actual => None,
        _ => {
            let show = |value: &Value| match value.as_str() {
                Some(text) if at.ends_with("hex") || at.ends_with("/bytes") => {
                    if text.len() % 2 == 0 && text.bytes().all(|b| b.is_ascii_hexdigit()) {
                        String::from_utf8_lossy(&unhex(text)).into_owned()
                    } else {
                        text.to_owned()
                    }
                }
                Some(text) => text.to_owned(),
                None => value.to_string(),
            };
            let (left, right) = (show(expected), show(actual));
            let same = left
                .chars()
                .zip(right.chars())
                .take_while(|(a, b)| a == b)
                .count();
            let part = |text: &str| {
                text.chars()
                    .skip(same.saturating_sub(60))
                    .take(400)
                    .collect::<String>()
            };
            Some(format!(
                "{at} from character {same}:\n  expected {:?}\n  actual   {:?}",
                part(&left),
                part(&right)
            ))
        }
    }
}
/// Replay every record of a family; `row` gives what was expected and what happened.
fn replay(
    family: &str,
    record: &Value,
    rows: Rows,
    row: impl Fn(&Value, &Path) -> (Value, Value) + Sync,
) {
    let cases = record["cases"].as_array().unwrap();
    let names: Vec<_> = cases.iter().map(|c| c["name"].as_str().unwrap()).collect();
    let table: Vec<_> = rows.iter().map(|(name, _)| *name).collect();
    assert_eq!(names, table, "{family}: each record has its row");
    let (next, read) = (AtomicUsize::new(0), AtomicUsize::new(0));
    let failures = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..3 {
            scope.spawn(|| {
                while let Some(case) = cases.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let name = case["name"].as_str().unwrap();
                    let rule = rows.iter().find(|(row, _)| *row == name).unwrap().1;
                    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        let scratch = Scratch::new();
                        let (expected, actual) = row(case, &scratch.0);
                        first_difference(&expected, &actual, "")
                    }));
                    read.fetch_add(1, Ordering::Relaxed);
                    if let Some(found) = result.unwrap_or(Some("the row panicked".into())) {
                        failures
                            .lock()
                            .unwrap()
                            .push(format!("{family} {name} ({rule}): {found}"));
                    }
                }
            });
        }
    });
    let failures = failures.into_inner().unwrap();
    assert!(
        failures.is_empty(),
        "{} of {}:\n{}",
        failures.len(),
        rows.len(),
        failures.join("\n")
    );
    assert_eq!(read.into_inner(), rows.len(), "{family}: rows that ran");
}

// The query commands: status, result, list-jobs and cancel.

/// The job of all query rows, made from the frozen columns and values of the first record.
fn job_database(path: &Path) {
    static RECORD: OnceLock<Value> = OnceLock::new();
    let record = RECORD.get_or_init(|| load(STATUS_RECORD, 1));
    let case = &record["cases"][0];
    assert_eq!(case["name"], "ordinary");
    let db = Connection::open(path).unwrap();
    for (table, content) in case["expected"]["storage"]["tasks/jobs.db"]["tables"]
        .as_object()
        .unwrap()
    {
        let columns: Vec<_> = content["columns"]
            .as_array()
            .unwrap()
            .iter()
            .map(|column| {
                format!(
                    "\"{}\" {}{}{}{}",
                    column[1].as_str().unwrap(),
                    column[2].as_str().unwrap(),
                    if column[5] == 0 { "" } else { " PRIMARY KEY" },
                    if column[3] == 0 { "" } else { " NOT NULL" },
                    column[4]
                        .as_str()
                        .map_or(String::new(), |d| format!(" DEFAULT {d}"))
                )
            })
            .collect();
        db.execute_batch(&format!(
            "CREATE TABLE \"{table}\" ({})",
            columns.join(", ")
        ))
        .unwrap();
        for row in content["rows"].as_array().unwrap() {
            insert(&db, table, row.as_array().unwrap());
        }
    }
    db.execute_batch("CREATE INDEX idx_jobs_status ON jobs(status)")
        .unwrap();
}
fn insert(db: &Connection, table: &str, row: &[Value]) {
    let marks = vec!["?"; row.len()].join(",");
    db.execute(
        &format!("INSERT INTO \"{table}\" VALUES ({marks})"),
        rusqlite::params_from_iter(row.iter().map(stored)),
    )
    .unwrap();
}
fn stored(value: &Value) -> rusqlite::types::Value {
    match value {
        Value::Null => rusqlite::types::Value::Null,
        Value::Bool(flag) => i64::from(*flag).into(),
        Value::Number(number) => match number.as_i64() {
            Some(n) => n.into(),
            None => number.as_f64().unwrap().into(),
        },
        Value::String(text) => text.clone().into(),
        value => unhex(value["bytes"].as_str().unwrap()).into(),
    }
}
fn update(db: &Connection, change: &Value, condition: &str) {
    let column = change[0].as_str().unwrap();
    db.execute(
        &format!("UPDATE jobs SET {column}=? {condition}"),
        [stored(&change[1])],
    )
    .unwrap();
}

fn seed_query(home: &Path, case: &Value) {
    fs::create_dir_all(home.join("tasks")).unwrap();
    let path = home.join("tasks/jobs.db");
    job_database(&path);
    let open = || Connection::open(&path).unwrap();
    match case["storage"].as_str().unwrap_or("") {
        "" => (),
        "missing-db" | "nested-db" => fs::remove_file(&path).unwrap(),
        "parent-file" => {
            fs::remove_file(&path).unwrap();
            fs::write(home.join("blocked"), "parent blocker").unwrap();
        }
        "database-directory" => {
            fs::remove_file(&path).unwrap();
            fs::create_dir(&path).unwrap();
        }
        "bad-db" => fs::write(&path, "fixture is not sqlite\n").unwrap(),
        kind @ ("wrong-schema" | "migration") => {
            fs::remove_file(&path).unwrap();
            open()
                .execute_batch(if kind == "wrong-schema" {
                    "CREATE TABLE jobs (job_id TEXT PRIMARY KEY)"
                } else {
                    "CREATE TABLE jobs (
                    job_id TEXT PRIMARY KEY, change_id TEXT NOT NULL, category TEXT NOT NULL,
                    family TEXT, repo_root TEXT NOT NULL, codex_args TEXT NOT NULL,
                    timeout_seconds INTEGER NOT NULL, status TEXT NOT NULL, exit_code INTEGER,
                    stdout TEXT, stderr TEXT, duration_seconds REAL, started_at TEXT NOT NULL,
                    completed_at TEXT, cancel_requested INTEGER NOT NULL DEFAULT 0)"
                })
                .unwrap();
        }
        "symlink" => {
            fs::rename(&path, home.join("target.db")).unwrap();
            symlink("../target.db", &path).unwrap();
        }
        "wal" => open().pragma_update(None, "journal_mode", "WAL").unwrap(),
        "chmod" => chmod(&path, 0o644),
        chain @ ("long-symlink-chain" | "symlink-cycle") => {
            let (count, last) = if chain == "symlink-cycle" {
                (3, "alias0")
            } else {
                (45, ".")
            };
            for i in 0..count {
                let next = format!("alias{}", i + 1);
                let next = if i == count - 1 { last } else { &next };
                symlink(next, home.join(format!("alias{i}"))).unwrap();
            }
        }
        other => panic!("unknown storage {other}"),
    }
    if case["data"] == "unicode" {
        update(&open(), &json!(["family", "caf\u{e9} \u{754c}"]), "");
        update(&open(), &json!(["change_id", "na\u{ef}ve"]), "");
    }
    if let Some(column) = case["raw_type"].as_str() {
        // Without a declared type SQLite keeps a number a number.
        let db = open();
        let ddl: String = db
            .query_row(
                "SELECT sql FROM sqlite_master WHERE name='jobs'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let named = format!("\"{column}\" TEXT");
        assert!(ddl.contains(&named));
        let ddl = ddl.replace(&named, &format!("\"{column}\" BLOB"));
        db.execute_batch(&format!(
            "ALTER TABLE jobs RENAME TO previous_jobs; {ddl};
             INSERT INTO jobs SELECT * FROM previous_jobs; DROP TABLE previous_jobs;
             CREATE INDEX idx_jobs_status ON jobs(status)"
        ))
        .unwrap();
    }
    if case["update"].is_array() {
        update(&open(), &case["update"], "");
    }
    if let Some(kind) = case["rows"].as_str() {
        let db = open();
        let original = rows_of(&db, "jobs").unwrap().1.remove(0);
        let columns = rows_of(&db, "jobs").unwrap().0;
        db.execute_batch("DELETE FROM jobs").unwrap();
        // Not sorted, and with equal times: those keep the order in which they came.
        let states = [
            ("queued", "2000"),
            ("completed", "9000"),
            ("running", "5000"),
            ("failed", "9000"),
            ("cancelled", "1000"),
            ("", "8000"),
            ("custom-state", "5000"),
        ];
        for (i, (state, started)) in states.iter().enumerate().filter(|_| kind == "many") {
            let mut row = original.clone();
            for (key, value) in [
                ("job_id", format!("job-{i}")),
                ("status", (*state).to_owned()),
                ("started_at", (*started).to_owned()),
                ("stdout", String::new()),
                ("stderr", String::new()),
            ] {
                row[columns.iter().position(|c| c == key).unwrap()] = json!(value);
            }
            insert(&db, "jobs", &row);
        }
    }
    if case["later_update"].is_array() {
        update(&open(), &case["later_update"], "WHERE job_id='job-3'");
    }
    match &case["invalid_text"] {
        Value::String(column) => open()
            .execute_batch(&format!("UPDATE jobs SET {column}=CAST(X'61ff00' AS TEXT)"))
            .unwrap(),
        Value::Bool(true) => open()
            .execute_batch("UPDATE jobs SET codex_args=CAST(X'ff00' AS TEXT)")
            .unwrap(),
        _ => (),
    }
    if let Some(column) = case["rename_column"].as_str() {
        open()
            .execute_batch(&format!(
                "ALTER TABLE jobs RENAME COLUMN \"{column}\" TO \"{}\"",
                column.to_uppercase()
            ))
            .unwrap();
    }
    if case["nullable_cancel"] == true || case["duplicate"] == true {
        // A foreign table without types and rules.
        open()
            .execute_batch(&format!(
                "ALTER TABLE jobs RENAME TO previous; CREATE TABLE jobs AS SELECT * FROM previous;
                 DROP TABLE previous; CREATE INDEX idx_jobs_status ON jobs(status); {}",
                if case["duplicate"] == true {
                    "INSERT INTO jobs SELECT * FROM jobs"
                } else {
                    "UPDATE jobs SET cancel_requested=NULL"
                }
            ))
            .unwrap();
    }
    if case["drop_cancel"] == true {
        open()
            .execute_batch("ALTER TABLE jobs DROP COLUMN cancel_requested")
            .unwrap();
    }
    if let Some(trigger) = case["trigger"].as_str() {
        let body = match trigger {
            "abort" => "SELECT RAISE(ABORT, 'cancel fixture refused');",
            "ignore_side_effect" => "UPDATE jobs SET resume_count=77; SELECT RAISE(IGNORE);",
            other => panic!("unknown trigger {other}"),
        };
        open()
            .execute_batch(&format!(
                "CREATE TRIGGER cancel_fixture BEFORE UPDATE OF cancel_requested ON jobs
                 BEGIN {body} END"
            ))
            .unwrap();
    }
    if case["readonly"] == true {
        chmod(&path, 0o400);
    }
    if case["readonly_directory"] == true {
        update(&open(), &json!(["cancel_requested", 0]), "");
        chmod(&home.join("tasks"), 0o500);
    }
    if case["process"].is_string() {
        update(&open(), &json!(["status", "running"]), "");
        update(&open(), &json!(["cancel_requested", 0]), "");
        fs::write(home.join("tasks/worker.lease"), "synthetic lease\n").unwrap();
        fs::write(home.join("tasks/worker.lock"), "synthetic lock\n").unwrap();
    }
}
/// Another repository beside the home, and a `git` that writes down who called it.
fn seed_crossroot(home: &Path, case: &Value) {
    seed_query(home, &json!({}));
    let target = home.join("target");
    fs::create_dir_all(target.join("tasks")).unwrap();
    let path = target.join("tasks/jobs.db");
    job_database(&path);
    update(
        &Connection::open(path).unwrap(),
        &json!(["repo_root", target.to_str().unwrap()]),
        "",
    );
    git(home, &["init", "-q"]);
    if case["native_home"] == true {
        native_home(
            home,
            json!({"family": {"mode": "reject", "failure": {
                "kind": "ValueError", "message": "review family refusal"}}}),
        );
    }
    let mode = case["mode"].as_str().unwrap();
    if mode == "empty-path" {
        return;
    }
    let ending = match mode {
        "invalid-stdout" => "os.write(1, b'\\xff'); sys.exit(7)",
        "invalid-stderr" => "os.write(2, b'\\xff'); sys.exit(7)",
        "second-call-missing" => "Path(sys.argv[1]).unlink(); print(home)",
        "trailing-control" => "print(str(home) + '\\x1c\\x1f')",
        "failing-git" => "sys.exit(7)",
        _ => "print(home)",
    };
    let body = format!(
        "import json, os, sys
from pathlib import Path
home = Path(os.environ['HOME'])
with (home / 'git-trace.jsonl').open('a') as trace:
    trace.write(json.dumps({{'argv': sys.argv[1:], 'cwd': os.getcwd(), 'env': dict(os.environ)}}) + '\\n')
{ending}
"
    );
    fake_git(
        home,
        &format!(
            "exec {} -c {} \"$0\" \"$@\"\n",
            quoted(python()),
            quoted(&body)
        ),
        if mode == "nonexecutable-git" {
            0o644
        } else {
            0o755
        },
    );
}
fn native_home(home: &Path, mut admission: Value) {
    admission["authorize_target"] = json!(true);
    fs::create_dir(home.join("config")).unwrap();
    fs::write(
        home.join("config/mir-executor.local.json"),
        json!({"native_policy": {"version": 1, "target_admission": admission}}).to_string(),
    )
    .unwrap();
}
fn fake_git(home: &Path, body: &str, mode: u32) {
    fs::create_dir(home.join("git-path")).unwrap();
    let git = home.join("git-path/git");
    executable::write(&git, format!("#!/bin/sh\n{body}")).unwrap();
    chmod(&git, mode);
}

/// The names of the columns and the rows; an error has Python's text.
type Table = (Vec<String>, Vec<Vec<Value>>);
fn rows_of(db: &Connection, table: &str) -> Result<Table, String> {
    let text = |error: rusqlite::Error| match error {
        rusqlite::Error::SqliteFailure(_, Some(text)) => text,
        other => other.to_string(),
    };
    let mut statement = db
        .prepare(&format!("SELECT * FROM {table} ORDER BY rowid"))
        .map_err(text)?;
    let names: Vec<_> = statement
        .column_names()
        .iter()
        .map(|n| n.to_string())
        .collect();
    let mut rows = statement.query([]).map_err(text)?;
    let mut result = Vec::new();
    while let Some(row) = rows.next().map_err(text)? {
        let mut cells = Vec::new();
        for (i, name) in names.iter().enumerate() {
            cells.push(match row.get_ref(i).map_err(text)? {
                ValueRef::Null => Value::Null,
                ValueRef::Integer(n) => json!(n),
                ValueRef::Real(n) => json!(n),
                ValueRef::Blob(bytes) => json!({"bytes": hex(bytes)}),
                ValueRef::Text(bytes) => match std::str::from_utf8(bytes) {
                    Ok(text) => json!(text),
                    Err(_) => {
                        let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
                        return Err(format!(
                            "Could not decode to UTF-8 column '{name}' with text '{}'",
                            String::from_utf8_lossy(&bytes[..end])
                        ));
                    }
                },
            });
        }
        result.push(cells);
    }
    Ok((names, result))
}
fn query_database(path: &Path, entry: &mut Value) -> Result<(), String> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|e| e.to_string())?;
    db.busy_timeout(Duration::ZERO).unwrap();
    // The columns of this table are type, name, table, page and text.
    let mut master = rows_of(&db, "sqlite_master")?.1;
    master.sort_by_key(|row| row[1].to_string());
    let kind = |wanted: &'static str| master.iter().filter(move |row| row[0] == wanted);
    entry["tables"] = json!({});
    for row in kind("table") {
        let name = row[1].as_str().unwrap();
        let columns: Vec<_> = {
            let mut statement = db
                .prepare(&format!("PRAGMA table_info(\"{name}\")"))
                .unwrap();
            let mut rows = statement.query([]).unwrap();
            let mut columns = Vec::new();
            while let Some(row) = rows.next().unwrap() {
                let (id, name, kind): (i64, String, String) = (
                    row.get(0).unwrap(),
                    row.get(1).unwrap(),
                    row.get(2).unwrap(),
                );
                let (required, default, key): (i64, Option<String>, i64) = (
                    row.get(3).unwrap(),
                    row.get(4).unwrap(),
                    row.get(5).unwrap(),
                );
                columns.push(json!([id, name, kind, required, default, key]));
            }
            columns
        };
        let rows = rows_of(&db, &format!("\"{name}\""))?.1;
        entry["tables"][name] = json!({"columns": columns, "rows": rows});
    }
    let indexes = kind("index").map(|row| json!([row[1], row[2]]));
    entry["indexes"] = indexes.collect();
    entry["journal_mode"] = db
        .query_row("PRAGMA journal_mode", [], |row| row.get::<_, String>(0))
        .unwrap()
        .into();
    Ok(())
}
fn query_snapshot(home: &Path) -> Value {
    let mut result = json!({});
    for path in walk(home) {
        let name = relative(&path, home);
        let first = name.split('/').next().unwrap();
        if !["tasks", "nested", "blocked", "target.db", "target"].contains(&first)
            && !first.starts_with("alias")
        {
            continue;
        }
        let metadata = fs::symlink_metadata(&path).unwrap();
        let mut entry = json!({"mode": mode_text(metadata.permissions().mode())});
        if metadata.is_symlink() {
            // The records are from macOS; other systems give each link all rights.
            entry["mode"] = json!("0o755");
            entry["kind"] = json!("symlink");
            entry["target"] = json!(fs::read_link(&path).unwrap());
        } else if metadata.is_dir() {
            entry["kind"] = json!("directory");
        } else if name.ends_with(".db") {
            entry["kind"] = json!("database");
            if let Err(error) = query_database(&path, &mut entry) {
                entry["error"] = json!(error);
            }
        } else {
            entry["kind"] = json!("file");
            entry["bytes"] = json!(hex(&fs::read(&path).unwrap()));
        }
        result[name] = entry;
    }
    spelled(result, &[(home.to_str().unwrap(), "<HOME>")])
}
/// Replace host paths in every text of a value.
fn spelled(value: Value, names: &[(&str, &str)]) -> Value {
    match value {
        Value::String(text) => json!(names.iter().fold(text, |t, (from, to)| t.replace(from, to))),
        Value::Array(items) => items.into_iter().map(|v| spelled(v, names)).collect(),
        Value::Object(items) => items
            .into_iter()
            .map(|(key, item)| (key, spelled(item, names)))
            .collect::<serde_json::Map<_, _>>()
            .into(),
        other => other,
    }
}
fn query_command(home: &Path, linked: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_executor-query"));
    command.env_clear();
    selectors(&mut command);
    command
        .arg("--home-root")
        .arg(home)
        .current_dir(home)
        .env("PATH", system_path())
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("PYTHONPATH", home)
        .env("PYTHONUTF8", "1")
        .env("PYTHONIOENCODING", "utf-8:strict")
        .env("TMPDIR", linked)
        .env("MIR_EXECUTOR_ARGPARSE_PROG", "-c")
        .env("MIR_EXECUTOR_PYTHON", python())
        .env("COLUMNS", "80");
    command
}
/// Another spelling of a folder for temporary files must change nothing.
fn linked_folder(scratch: &Path) -> PathBuf {
    let linked = scratch.join("linked");
    fs::create_dir(scratch.join("physical")).unwrap();
    symlink(scratch.join("physical"), &linked).unwrap();
    linked
}
fn query_row(base: &[&str], case: &Value, scratch: &Path) -> (Value, Value) {
    let home = scratch.join("synthetic home");
    let crossroot = case["mode"].is_string();
    if crossroot {
        seed_crossroot(&home, case);
    } else {
        seed_query(&home, case);
    }
    let mut command = query_command(&home, &linked_folder(scratch));
    if crossroot {
        // Every entry of this environment is known, and git must get it unchanged.
        command.env_clear();
        for (key, value) in crossroot_environment(&home, case) {
            command.env(key, value);
        }
    }
    for (key, value) in case["env"].as_object().into_iter().flatten() {
        command.env(key, value.as_str().unwrap());
    }
    match case["storage"].as_str() {
        Some("nested-db") => _ = command.arg("--jobs-db=nested/parents/jobs.db"),
        Some("parent-file") => _ = command.arg("--jobs-db=blocked/jobs.db"),
        _ => (),
    }
    match case["argv"].as_array() {
        Some(argv) => command.args(argv.iter().map(|arg| {
            os(&arg
                .as_str()
                .unwrap()
                .replace("<HOME>", home.to_str().unwrap()))
        })),
        None => command.args(base),
    };
    let mut worker = case["process"].is_string().then(|| {
        let child = Command::new("sleep").arg("60").spawn().unwrap();
        fs::write(home.join("tasks/worker.pid"), child.id().to_string()).unwrap();
        let text = format!(
            "{{\"pid\": {}, \"identity\": \"live\", \"signal_result\": \"success\"}}",
            child.id()
        );
        let db = Connection::open(home.join("tasks/jobs.db")).unwrap();
        update(&db, &json!(["dispatch_options_json", text]), "");
        child
    });
    let lock = (case["locked"] == true).then(|| {
        let db = Connection::open(home.join("tasks/jobs.db")).unwrap();
        db.execute_batch("BEGIN EXCLUSIVE").unwrap();
        db
    });
    let ran = run(&mut command);
    let path = home.to_str().unwrap();
    let text = |bytes: &[u8]| hex(&replace(bytes, path.as_bytes(), b"<HOME>"));
    let mut actual = json!({
        "exit": ran.code,
        "stdout_hex": text(&ran.stdout),
        "stderr_hex": text(&ran.stderr),
        "storage": query_snapshot(&home),
    });
    drop(lock);
    if let Some(worker) = &mut worker {
        actual["child_alive"] = json!(worker.try_wait().unwrap().is_none());
        let _ = worker.kill();
        worker.wait().unwrap();
        let pid = worker.id().to_string();
        assert_eq!(
            fs::read_to_string(home.join("tasks/worker.pid")).unwrap(),
            pid
        );
        actual = spelled(
            actual,
            &[
                (&hex(pid.as_bytes()), &hex(b"<CHILD_PID>")),
                (&format!("\"pid\": {pid}"), "\"pid\": <CHILD_PID>"),
            ],
        );
    }
    let mut expected = case["expected"].clone();
    if crossroot {
        let trace = fs::read_to_string(home.join("git-trace.jsonl")).unwrap_or_default();
        actual["git_trace"] = trace
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .collect();
        actual["git_trace"] = spelled(
            actual["git_trace"].take(),
            &[(path, "<HOME>"), (python(), "<PYTHON>")],
        );
        for side in [&mut expected, &mut actual] {
            for call in side["git_trace"].as_array_mut().unwrap() {
                let environment = call["env"].as_object_mut().unwrap();
                // Added by the shell that starts the wrapper, and by macOS.
                environment.retain(|key, _| {
                    !["PWD", "OLDPWD", "SHLVL", "_", "__CF_USER_TEXT_ENCODING"]
                        .contains(&key.as_str())
                });
            }
        }
    }
    (expected, actual)
}
fn crossroot_environment(home: &Path, case: &Value) -> Vec<(&'static str, OsString)> {
    let home_text = home.as_os_str().to_owned();
    let path = if case["mode"] == "empty-path" {
        OsString::new()
    } else {
        home.join("git-path").into()
    };
    let mut result: Vec<(&str, OsString)> = [
        ("PYTHONDONTWRITEBYTECODE", "1"),
        ("PYTHONUTF8", "1"),
        ("LC_ALL", "C"),
        ("PYTHONIOENCODING", "utf-8:strict"),
        ("COLUMNS", "80"),
        ("MIR_EXECUTOR_ARGPARSE_PROG", "__main__.py"),
        ("MIR_EXECUTOR_PYTHON", python()),
        ("MIR_EXECUTOR_STDOUT_ENCODING", "utf-8"),
        ("MIR_EXECUTOR_STDOUT_ERRORS", "strict"),
        ("MIR_EXECUTOR_STDERR_ENCODING", "utf-8"),
        ("MIR_EXECUTOR_STDERR_ERRORS", "backslashreplace"),
        ("CROSSROOT_ENV_SENTINEL", "unchanged value"),
    ]
    .map(|(key, value)| (key, value.into()))
    .into();
    result.extend([
        ("HOME", home_text.clone()),
        ("USERPROFILE", home_text.clone()),
        ("PYTHONPATH", home_text),
        ("PATH", path),
    ]);
    result
}

#[test]
fn status_records() {
    replay(
        "status",
        &load(STATUS_RECORD, 1),
        STATUS,
        |case, scratch| {
            let (mut expected, actual) =
                query_row(&["status", "--job-id", "fixture"], case, scratch);
            // Exempt since 2026-12-24: Python made the missing database for the question, and
            // the record holds it. A question makes no file now; the answer is the same.
            if ["missing-db", "nested-db"].contains(&case["name"].as_str().unwrap()) {
                let storage = expected["storage"].as_object_mut().unwrap();
                let recorded = storage.len();
                storage.retain(|name, _| name != "tasks/jobs.db" && !name.starts_with("nested"));
                assert!(storage.len() < recorded, "the exemption has no use");
            }
            (expected, actual)
        },
    );
}
#[test]
fn result_records() {
    let record = include_str!("../../../tests/fixtures/executor_result.json");
    replay("result", &load(record, 0), RESULT, |case, scratch| {
        query_row(&["result", "--job-id", "fixture"], case, scratch)
    });
}
#[test]
fn list_jobs_records() {
    let record = include_str!("../../../tests/fixtures/executor_list_jobs.json");
    replay("list-jobs", &load(record, 1), LIST_JOBS, |case, scratch| {
        query_row(&["list-jobs"], case, scratch)
    });
}
#[test]
fn cancel_records() {
    let record = include_str!("../../../tests/fixtures/executor_cancel.json");
    replay("cancel", &load(record, 0), CANCEL, |case, scratch| {
        query_row(&["cancel", "--job-id", "fixture"], case, scratch)
    });
}
#[test]
fn crossroot_records() {
    let record = include_str!("../../../tests/fixtures/executor_crossroot.json");
    replay("crossroot", &load(record, 0), CROSSROOT, |case, scratch| {
        query_row(&[], case, scratch)
    });
}
/// White space that Python strips from git's answer must not open the way past a refusal.
#[test]
fn a_repository_refusal_holds_for_every_command() {
    for command in ["status", "result", "list-jobs", "cancel", "resume", "sweep"] {
        let scratch = Scratch::new();
        let home = scratch.0.join("synthetic home");
        let case = json!({"mode": "empty-path"});
        seed_crossroot(&home, &case);
        native_home(
            &home,
            json!({"repository_local": {
                "kind": "ValueError", "message": "review repository refusal"}}),
        );
        let path = home.to_str().unwrap();
        let answer = format!("printf '%s\\034\\037\\n' {}\n", quoted(path));
        fake_git(&home, &answer, 0o755);
        let mut program = query_command(&home, &linked_folder(&scratch.0));
        program
            .env("PATH", home.join("git-path"))
            .args([command, &format!("--repo-root={path}/target")]);
        if !["list-jobs", "sweep"].contains(&command) {
            program.arg("--job-id=fixture");
        }
        let before = query_snapshot(&home);
        let ran = run(&mut program);
        assert_eq!(
            (
                ran.code,
                String::from_utf8(ran.stdout).unwrap(),
                String::from_utf8(ran.stderr).unwrap()
            ),
            (
                1,
                String::new(),
                format!(
                    "[mir_executor] authorize_target refused {path}/target: \
                     ValueError: review repository refusal\n"
                )
            ),
            "{command}"
        );
        assert_eq!(query_snapshot(&home), before, "{command}");
    }
}
/// Bytes that a path may hold and a text may not.
#[test]
fn raw_bytes_of_a_record_reach_the_command_line() {
    let value = load(r#"{"a":"x\udcff\ud83e\udee9\\udc00"}"#, 1);
    let text = os(value["a"].as_str().unwrap());
    assert_eq!(text.as_bytes(), b"x\xff\xf0\x9f\xab\xa9\\udc00".as_slice());
}
