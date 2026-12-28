//! The hook log of a project: one JSON line for each hook call and each report of an agent. The
//! centre reads it, so a line holds fixed words and the sentence of a report, never a command, a
//! path or an argument.
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Read, Seek, SeekFrom, Write},
    path::Path,
    time::{Instant, SystemTime, UNIX_EPOCH},
};

pub const LOG: &str = ".mir/runtime/hook-invocations.jsonl";
/// The one older log that is kept.
const OLDER_LOG: &str = ".mir/runtime/hook-invocations.1.jsonl";
/// Above this size the next line starts a new log.
const MAX_LOG_BYTES: u64 = 4 * 1024 * 1024;
/// How much of the end of a log is read for the last refusal.
const TAIL_BYTES: u64 = 256 * 1024;
const MAX_REASON: usize = 40;
/// A session names a class that its project reported this often in these days, and so many classes.
const REPEATED: usize = 2;
const RECENT_SECONDS: u64 = 14 * 86400;
const MAX_SHOWN: usize = 5;

/// The first of these paths that is there and is not a real directory (`true`) or file, with the
/// word for what it should be. A link is neither. Nothing is read behind an absent path.
pub fn unplain(
    project: &Path,
    paths: &[(&'static str, bool)],
) -> Option<(&'static str, &'static str)> {
    for &(path, directory) in paths {
        let kind = if directory { "directory" } else { "file" };
        let plain = match fs::symlink_metadata(project.join(path)) {
            Ok(meta) if directory => meta.is_dir(),
            Ok(meta) => meta.is_file(),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return None,
            Err(_) => false,
        };
        if !plain {
            return Some((path, kind));
        }
    }
    None
}

/// What keeps a careful writer from the log. The check runs before the use.
pub fn path_error(project: &Path) -> Option<(&'static str, &'static str)> {
    unplain(
        project,
        &[(".mir", true), (".mir/runtime", true), (LOG, false)],
    )
}

fn timestamp() -> String {
    text_of(now())
}

fn now() -> u64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    now.unwrap_or_default().as_secs()
}

fn text_of(seconds: u64) -> String {
    let z = (seconds / 86400) as i64 + 719468;
    let era = z / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        seconds / 3600 % 24,
        seconds / 60 % 60,
        seconds % 60
    )
}

/// The line of one hook call. `used` names the Mir functions of the call, `reason` the rule that
/// refused it; without them the line has no such key. A line that cannot be written is no error.
pub fn hook(
    project: &Path,
    name: &str,
    exit: i32,
    started: Instant,
    used: &[String],
    reason: Option<&'static str>,
) {
    let mut row = format!(
        "{{\"ts\":\"{}\",\"kind\":\"hook\",\"name\":{},\"exit_code\":{exit},\"duration_ms\":{}",
        timestamp(),
        Value::from(name),
        started.elapsed().as_millis()
    );
    if !used.is_empty() {
        row.push_str(&format!(",\"use\":{}", Value::from(used)));
    }
    if let Some(reason) = reason {
        row.push_str(&format!(",\"reason\":\"{reason}\""));
    }
    row.push_str("}\n");
    let _ = append(project, &row);
}

/// The line of one report.
pub fn problem(project: &Path, class: &str, text: &str) -> io::Result<()> {
    let row = format!(
        "{{\"ts\":\"{}\",\"kind\":\"problem\",\"class\":{},\"text\":{}}}\n",
        timestamp(),
        Value::from(class),
        Value::from(text)
    );
    append(project, &row)
}

fn append(project: &Path, row: &str) -> io::Result<()> {
    fs::create_dir_all(project.join(".mir/runtime"))?;
    start_anew(project);
    fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(project.join(LOG))?
        .write_all(row.as_bytes())
}

/// Moves a log above the limit aside. Whatever fails, the caller goes on with the log it finds.
fn start_anew(project: &Path) {
    let path = project.join(LOG);
    let full = || {
        fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_file() && meta.len() > MAX_LOG_BYTES)
    };
    if !full() {
        return;
    }
    let Ok(log) = fs::File::open(&path) else {
        return;
    };
    // Of several calls one moves the log. Another one, which came late, would move the new log
    // over the old one: it looks again behind the lock. A volume without locks has no such care.
    if matches!(log.try_lock(), Err(fs::TryLockError::WouldBlock)) || !full() {
        return;
    }
    let _ = fs::rename(&path, project.join(OLDER_LOG));
}

/// The rule of the last refusal, from the end of the log or, when a new log has none yet, of the
/// older one.
pub fn last_refusal(project: &Path) -> Option<String> {
    [LOG, OLDER_LOG].iter().find_map(|name| {
        let path = project.join(name);
        let meta = fs::symlink_metadata(&path).ok()?;
        let start = meta.len().saturating_sub(TAIL_BYTES);
        let mut file = meta.is_file().then(|| fs::File::open(&path).ok())??;
        file.seek(SeekFrom::Start(start)).ok()?;
        let mut tail = Vec::new();
        file.take(TAIL_BYTES).read_to_end(&mut tail).ok()?;
        // A line that the start cuts, and any other text, is no JSON object.
        tail.rsplit(|byte| *byte == b'\n').find_map(|line| {
            let line: Value = serde_json::from_slice(line).ok()?;
            let reason = line["reason"].as_str()?;
            let id = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-';
            ((1..=MAX_REASON).contains(&reason.len()) && reason.bytes().all(id))
                .then(|| reason.to_owned())
        })
    })
}

/// The classes that the project itself reported repeatedly, the most frequent first.
pub fn repeated_problems(project: &Path) -> Vec<(String, usize)> {
    let since = text_of(now().saturating_sub(RECENT_SECONDS));
    let mut classes = BTreeMap::new();
    if path_error(project).is_some() {
        return vec![];
    }
    for name in [OLDER_LOG, LOG] {
        let path = project.join(name);
        // One line more than the limit fits into a log.
        let plain = fs::symlink_metadata(&path)
            .is_ok_and(|meta| meta.is_file() && meta.len() <= 2 * MAX_LOG_BYTES);
        let Some(log) = plain.then(|| fs::read(&path).ok()).flatten() else {
            continue;
        };
        for line in log.split(|byte| *byte == b'\n') {
            // Nearly all lines are calls: only a report is parsed.
            if !line.windows(16).any(|part| part == b"\"kind\":\"problem\"") {
                continue;
            }
            let row: Value = serde_json::from_slice(line).unwrap_or_default();
            let known = |b: u8| {
                b.is_ascii_lowercase()
                    || b.is_ascii_digit()
                    || matches!(b, b'.' | b'_' | b':' | b'-')
            };
            if let (Some(ts), Some(class)) = (row["ts"].as_str(), row["class"].as_str())
                && ts >= since.as_str()
                && (1..=80).contains(&class.len())
                && class.bytes().all(known)
            {
                *classes.entry(class.to_owned()).or_insert(0) += 1;
            }
        }
    }
    let mut classes: Vec<_> = classes.into_iter().filter(|c| c.1 >= REPEATED).collect();
    classes.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
    classes.truncate(MAX_SHOWN);
    classes
}
