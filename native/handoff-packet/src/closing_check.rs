//! The side job `closing-check`: at the end of a turn after which many files differ from the last
//! check, the session goes on once and compares documents, memory and checks with them. The number
//! of changed files decides, never the words of a prompt. The first prompt of a session stores the
//! state of the work tree and a check that speaks stores it anew, so no change is named twice.
//! Whatever fails, the session ends as it would without the job.
#![forbid(unsafe_code)]
use crate::delegation_policy::{PROJECT_FILE, account_document};
use crate::executor_policy::{ACCOUNT, PROJECT};
use crate::global_settings::RELEASE;
use crate::invocation_log::unplain;
use crate::mir_cli::check_docs;
use crate::plugin_pre_tool_entry::read_harness_object;
use crate::project_path::NOTHING;
use crate::project_policy::{Family, read_family};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    io::{self, Seek, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

pub(crate) const FAMILY: &str = "closing_check";
pub(crate) const KEYS: [&str; 2] = ["mode", "files"];
/// What the release sets.
const MODE: Mode = Mode::Continue;
const FILES: u64 = 10;
const MOST_FILES: u64 = 10_000;

/// One file for each session. `mir-init` lets Git ignore `.mir/`.
const FOLDER: &str = ".mir/runtime/closing-check";
const KEPT: Duration = Duration::from_secs(7 * 86_400);
const MAX_STATE_BYTES: u64 = 8 * 1024 * 1024;
/// A work tree with more changed files than this has no check.
const MAX_CHANGED: usize = 20_000;

/// For all Git calls of one run, and for the document check. The hook has 30 seconds.
const GIT_TIME: Duration = Duration::from_secs(5);
const DOCUMENTS_TIME: Duration = Duration::from_secs(3);

/// The text for the session stays below this number of characters.
const MAX_TEXT: usize = 1500;
const MAX_PATHS: usize = 20;
const MAX_PATH: usize = 100;
const MAX_FINDINGS: usize = 3;
const MAX_FINDING: usize = 110;

const TASK: &str = "\nIf the work is not finished, say so and go on with it. If it is, look at these files only:
- documents and instructions that name what changed
- generated copies of a changed source
- the project's memory and handoff, through its own commands
- declared checks that cover the change and have not run since
Repair what belongs to this work and list the rest. Change nothing outside the task, and do not repeat a check that passed on the same state. End with the complete final answer once more: the caller may read only the last message.";

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Mode {
    Continue,
    Notice,
    Off,
}

impl Mode {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Continue => "continue",
            Self::Notice => "notice",
            Self::Off => "off",
        }
    }
}

/// The values of one layer. The number is a JSON number.
pub(crate) fn decode(
    fields: &Map<String, Value>,
) -> Result<(Option<Mode>, Option<u64>), &'static str> {
    let mode = match fields.get(KEYS[0]).map(Value::as_str) {
        None => None,
        Some(Some("continue")) => Some(Mode::Continue),
        Some(Some("notice")) => Some(Mode::Notice),
        Some(Some("off")) => Some(Mode::Off),
        Some(_) => return Err("invalid mode"),
    };
    let files = match fields.get(KEYS[1]).map(Value::as_u64) {
        None => None,
        Some(Some(files @ 1..=MOST_FILES)) => Some(files),
        Some(_) => return Err("invalid files"),
    };
    Ok((mode, files))
}

/// Each value with the layer that set it.
#[derive(Debug, PartialEq)]
pub(crate) struct Settings {
    pub(crate) mode: (Mode, &'static str),
    pub(crate) files: (u64, &'static str),
    /// Why the account's values do not count.
    pub(crate) warning: Option<String>,
}

/// The project's value, else the account's, else the release's. An invalid family is an error, as
/// for every job; an invalid member of the account file is named and the release decides. The
/// account file is read only when the project leaves a value open.
pub(crate) fn settings(
    policy: Result<Option<&[u8]>, &'static str>,
    account: impl FnOnce() -> Option<PathBuf>,
) -> Result<Settings, String> {
    let family = match policy {
        Ok(bytes) => read_family(bytes, FAMILY, &KEYS, |fields| decode(&fields)),
        Err(reason) => Family::Invalid(reason),
    };
    let own = match family {
        Family::Absent => (None, None),
        Family::Valid(own) => own,
        Family::Invalid(reason) => return Err(format!("{PROJECT_FILE} ({FAMILY}): {reason}")),
    };
    let mut shared = (None, None);
    let mut warning = None;
    if (own.0.is_none() || own.1.is_none())
        && let Some(file) = account()
    {
        match account_values(&file) {
            Ok(values) => shared = values,
            Err(reason) => warning = Some(format!("{} ({FAMILY}): {reason}", file.display())),
        }
    }
    fn layered<T>(own: Option<T>, shared: Option<T>, release: T) -> (T, &'static str) {
        let shared = shared.map(|value| (value, ACCOUNT));
        own.map(|value| (value, PROJECT))
            .or(shared)
            .unwrap_or((release, RELEASE))
    }
    Ok(Settings {
        mode: layered(own.0, shared.0, MODE),
        files: layered(own.1, shared.1, FILES),
        warning,
    })
}

/// A key that this release does not know is left alone here, like every other unknown member of
/// the account file: programs of several releases read the same file.
fn account_values(file: &Path) -> Result<(Option<Mode>, Option<u64>), &'static str> {
    match account_document(file)?.as_ref().and_then(|d| d.get(FAMILY)) {
        None => Ok((None, None)),
        Some(Value::Object(fields)) => decode(fields),
        Some(_) => Err("closing_check must be an object"),
    }
}

/// What the release sets for the values that an account member names, for a comparison of the two.
pub(crate) fn release_values(member: &Value) -> Value {
    let mut values = json!({KEYS[0]: MODE.name(), KEYS[1]: FILES});
    if let (Some(values), Some(member)) = (values.as_object_mut(), member.as_object()) {
        values.retain(|key, _| member.contains_key(key));
    }
    values
}

/// The state of a work tree: its commit, the second in which it was read, and for each file that
/// differs from the commit what tells one content from another.
#[derive(Serialize, Deserialize)]
struct State {
    head: Option<String>,
    start: u64,
    dirty: BTreeMap<String, String>,
}

/// Stores the state for a session that has none. Later prompts of the session end at one look at
/// the file, so only the first one asks Git.
pub fn first_prompt(project: &Path, input: &[u8], account: impl FnOnce() -> Option<PathBuf>) {
    let Some(event) = object(input) else { return };
    let Some(file) = state_file(project, &event) else {
        return;
    };
    if fs::symlink_metadata(&file).is_ok() || git_folder(project).is_none() {
        return;
    }
    let policy = read_harness_object(project, "project-policy.json");
    let policy = policy.as_ref().map(Option::as_deref).map_err(|e| *e);
    if !settings(policy, account).is_ok_and(|settings| settings.mode.0 != Mode::Off) {
        return;
    }
    // Without a state the session has no check: a tree that is too slow to read costs one prompt.
    let state = Git::new(project).state();
    if store(project, &file, state.as_ref()).is_ok() {
        drop_old(project);
    }
}

/// What the job prints at the end of a turn, on standard output and on standard error.
pub fn stop(
    project: &Path,
    input: &[u8],
    account: impl FnOnce() -> Option<PathBuf>,
) -> (String, String) {
    let silent = || (String::new(), String::new());
    let Some(event) = object(input) else {
        return silent();
    };
    // Without a clear word that this end was not continued yet, the job never continues it. A task
    // in the background wakes the session again.
    let waits = event["background_tasks"]
        .as_array()
        .is_some_and(|tasks| !tasks.is_empty());
    if event["stop_hook_active"] != false || waits {
        return silent();
    }
    let Some(folder) = git_folder(project) else {
        return silent();
    };
    let policy = read_harness_object(project, "project-policy.json");
    let bytes = policy.as_ref().map(Option::as_deref).map_err(|e| *e);
    let settings = match settings(bytes, account) {
        Ok(settings) => settings,
        Err(reason) => {
            let answer = json!({"continue": true, "systemMessage": reason});
            return (format!("{answer}\n"), String::new());
        }
    };
    let warning = settings.warning.as_ref();
    let warning = warning.map(|line| format!("[mir closing check] {line}\n"));
    let answer = || {
        if settings.mode.0 == Mode::Off || in_progress(&folder) {
            return None;
        }
        let file = state_file(project, &event)?;
        let before = read_state(&file)?;
        let git = Git::new(project);
        let now = git.state()?;
        let records = record_folders(bytes.ok().flatten());
        let least = settings.files.0 as usize;
        let changed = git.changed(&before, &now, &records, least)?;
        let documents = documents(project, &changed);
        // The new state comes before the answer: a session that is stopped here has had its check.
        store(project, &file, Some(&now)).ok()?;
        let text = text(&changed, &documents, settings.mode.0 == Mode::Continue);
        Some(if settings.mode.0 == Mode::Continue {
            json!({"decision": "block", "reason": text})
        } else {
            json!({"systemMessage": text})
        })
    };
    let answer = answer().map(|answer| format!("{answer}\n"));
    (answer.unwrap_or_default(), warning.unwrap_or_default())
}

fn object(input: &[u8]) -> Option<Value> {
    serde_json::from_slice(input).ok().filter(Value::is_object)
}

/// The Git folder of this work tree. A linked one and a submodule name theirs in a file.
fn git_folder(project: &Path) -> Option<PathBuf> {
    let entry = project.join(".git");
    let kind = fs::symlink_metadata(&entry).ok()?;
    if kind.is_dir() {
        return Some(entry);
    }
    let text = kind.is_file().then(|| fs::read_to_string(&entry).ok())??;
    let folder = text.strip_prefix("gitdir: ")?;
    Some(project.join(folder.trim_end_matches(['\n', '\r'])))
}

fn in_progress(folder: &Path) -> bool {
    let markers = [
        "MERGE_HEAD",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "rebase-merge",
        "rebase-apply",
    ];
    markers.iter().any(|name| folder.join(name).exists())
}

/// The folders in which the Stop job writes its records, each with a slash at its end.
fn record_folders(policy: Option<&[u8]>) -> Vec<String> {
    let policy: Value = policy
        .and_then(|bytes| serde_json::from_slice(bytes).ok())
        .unwrap_or_default();
    let keys = ["stop_directory", "stop_failure_directory"];
    let named = keys.map(|key| policy["stop_audit"][key].as_str());
    let named = named.into_iter().flatten().chain(["tasks/sessions"]);
    named.map(|folder| format!("{folder}/")).collect()
}

/// The place of a session's state, or nothing when a link stands in the way. The name of the
/// session is a text of the client, so its digest names the file.
fn state_file(project: &Path, event: &Value) -> Option<PathBuf> {
    let session = event["session_id"].as_str().filter(|id| !id.is_empty())?;
    let folders = [(".mir", true), (".mir/runtime", true), (FOLDER, true)];
    if unplain(project, &folders).is_some() {
        return None;
    }
    let name = crate::digest::sha256(session.as_bytes());
    Some(project.join(FOLDER).join(format!("{name}.json")))
}

fn read_state(file: &Path) -> Option<State> {
    let meta = fs::symlink_metadata(file).ok()?;
    if !meta.is_file() || meta.len() > MAX_STATE_BYTES {
        return None;
    }
    serde_json::from_slice(&fs::read(file).ok()?).ok()
}

/// The file appears whole or not at all, and takes the place of a link without following it.
fn store(project: &Path, file: &Path, state: Option<&State>) -> io::Result<()> {
    let bytes = serde_json::to_vec(&state)?;
    if bytes.len() as u64 > MAX_STATE_BYTES {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    let folder = project.join(FOLDER);
    fs::create_dir_all(&folder)?;
    let mut staged = tempfile::Builder::new().tempfile_in(&folder)?;
    staged.write_all(&bytes)?;
    crate::adoption_fs::replace(staged.into_temp_path(), file)
}

/// Removes the states of sessions that nobody continued for some days.
fn drop_old(project: &Path) {
    let entries = fs::read_dir(project.join(FOLDER));
    for entry in entries.into_iter().flatten().flatten() {
        let old = entry.metadata().is_ok_and(|meta| {
            let age = meta.modified().ok().and_then(|time| time.elapsed().ok());
            meta.is_file() && age.is_some_and(|age| age > KEPT)
        });
        if old {
            let _ = fs::remove_file(entry.path());
        }
    }
}

struct Git<'a> {
    project: &'a Path,
    deadline: Instant,
    /// The settings that keep the filters of the repository from starting a program.
    filters: Vec<(String, &'static str)>,
}

impl<'a> Git<'a> {
    fn new(project: &'a Path) -> Self {
        let mut git = Self {
            project,
            deadline: Instant::now() + GIT_TIME,
            filters: Vec::new(),
        };
        // Git compares the content of a file whose time changed, and a filter could run for that.
        let pattern = r"^filter\..*\.(clean|process|required)$";
        let names = ["config", "-z", "--name-only", "--get-regexp", pattern];
        let names = git.run(&names, None).unwrap_or_default();
        git.filters = names
            .into_iter()
            .map(|name| {
                let off = if name.ends_with("required") {
                    "false"
                } else {
                    ""
                };
                (name, off)
            })
            .collect();
        git
    }

    /// The parts of what a Git command prints between NUL bytes. No setting of the repository
    /// starts a program, no index is written and nothing is fetched.
    fn run(&self, args: &[&str], input: Option<fs::File>) -> Option<Vec<String>> {
        let mut command = Command::new("git");
        command
            .args(["--no-optional-locks", "-c", "core.fsmonitor=false"])
            .args(["-c", &format!("core.hooksPath={NOTHING}")])
            .args(args)
            .current_dir(self.project)
            .env("GIT_NO_LAZY_FETCH", "1")
            .stdin(input.map_or_else(Stdio::null, Stdio::from));
        for name in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_COMMON_DIR",
            "GIT_INDEX_FILE",
        ] {
            command.env_remove(name);
        }
        if !self.filters.is_empty() {
            // Behind the settings that the environment already has. A name may hold any character,
            // so it is no argument of `-c`.
            let count = env::var("GIT_CONFIG_COUNT").ok();
            let first: usize = count.and_then(|n| n.parse().ok()).unwrap_or(0);
            command.env("GIT_CONFIG_COUNT", (first + self.filters.len()).to_string());
            for (n, (name, value)) in (first..).zip(&self.filters) {
                command.env(format!("GIT_CONFIG_KEY_{n}"), name);
                command.env(format!("GIT_CONFIG_VALUE_{n}"), value);
            }
        }
        let output = crate::readonly_index::capture(command, self.deadline).ok()??;
        output.status.success().then(|| {
            let parts = output.stdout.split(|byte| *byte == 0);
            parts
                .filter(|part| !part.is_empty())
                .map(|part| String::from_utf8_lossy(part).into_owned())
                .collect()
        })
    }

    fn state(&self) -> Option<State> {
        let start = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
        // Another repository inside this one is looked at from outside only.
        let status = self.run(
            &[
                "status",
                "--porcelain=v2",
                "--branch",
                "-z",
                "--no-ahead-behind",
                "--no-renames",
                "--untracked-files=all",
                "--ignore-submodules=dirty",
            ],
            None,
        )?;
        let mut head = None;
        let mut dirty = BTreeMap::new();
        for line in &status {
            if let Some(commit) = line.strip_prefix("# branch.oid ") {
                head = (commit != "(initial)").then(|| commit.to_owned());
                continue;
            }
            // The path is the last field; the ones before it hold no blank.
            let fields = match line.as_bytes().first() {
                Some(b'1') => 9,
                Some(b'u') => 11,
                Some(b'?') => 2,
                _ => continue,
            };
            let path = line.splitn(fields, ' ').nth(fields - 1)?;
            dirty.insert(path.to_owned(), signature(self.project, path));
        }
        (dirty.len() <= MAX_CHANGED).then_some(State { head, start, dirty })
    }

    /// The files that changed between two states, when there are at least so many.
    fn changed(
        &self,
        before: &State,
        now: &State,
        records: &[String],
        least: usize,
    ) -> Option<BTreeSet<String>> {
        // A file that was dirty and is as it was is no change, also when a commit took it up.
        let changed = |path: &String| {
            let inside = |folder: &String| path.starts_with(folder.as_str());
            let known = before.dirty.get(path);
            !path.starts_with(".mir/")
                && !records.iter().any(inside)
                && known.is_none_or(|known| *known != signature(self.project, path))
        };
        let dirty: BTreeSet<_> = now.dirty.keys().filter(|p| changed(p)).cloned().collect();
        let mut committed = self.committed(before, now)?;
        committed.retain(&changed);
        if dirty.union(&committed).count() < least {
            return None;
        }
        // A commit that was replaced or taken back leaves only its difference to the old state.
        if let (Some(old), Some(new)) = (&before.head, &now.head)
            && !committed.is_empty()
        {
            let words = ["diff-tree", "-r", "-z", "--name-only", "--no-renames"];
            let left = self.run(&[&words[..], &[old, new]].concat(), None)?;
            let left: BTreeSet<_> = left.into_iter().collect();
            committed.retain(|path| left.contains(path));
        }
        committed.extend(dirty);
        (committed.len() >= least).then_some(committed)
    }

    /// The files of the commits that were made since the start. A pull brings commits of before
    /// it, and a merge has no work of its own.
    fn committed(&self, before: &State, now: &State) -> Option<BTreeSet<String>> {
        let Some(head) = now.head.as_ref().filter(|_| now.head != before.head) else {
            return Some(BTreeSet::new());
        };
        let old = before.head.as_ref().map(|old| format!("^{old}"));
        let mut words = vec!["rev-list", "--no-merges", "--timestamp", head];
        words.extend(old.as_deref());
        // One text: these lines have no NUL byte.
        let listed = self.run(&words, None)?.concat();
        let commits: String = listed
            .lines()
            .filter_map(|line| line.split_once(' '))
            .filter(|(time, _)| time.parse::<u64>().is_ok_and(|time| time >= before.start))
            .map(|(_, commit)| format!("{commit}\n"))
            .collect();
        if commits.is_empty() {
            return Some(BTreeSet::new());
        }
        let mut input = tempfile::tempfile().ok()?;
        input.write_all(commits.as_bytes()).ok()?;
        input.rewind().ok()?;
        let words = [
            "diff-tree",
            "--stdin",
            "--root",
            "--no-commit-id",
            "-r",
            "-z",
            "--name-only",
            "--no-renames",
        ];
        Some(self.run(&words, Some(input))?.into_iter().collect())
    }
}

/// What tells the content of a file from another one, without reading it: its size and its time.
fn signature(project: &Path, path: &str) -> String {
    match fs::symlink_metadata(project.join(path)) {
        // Another repository; its time says nothing.
        Ok(meta) if meta.is_dir() => "folder".into(),
        Ok(meta) => {
            let time = meta.modified().ok();
            let time = time.and_then(|time| time.duration_since(UNIX_EPOCH).ok());
            format!("{}:{}", meta.len(), time.unwrap_or_default().as_nanos())
        }
        Err(_) => "gone".into(),
    }
}

/// The sentence about `mir check docs`: its findings, the ones of changed files first. A project
/// with a consistency check of its own has that one, and the merge gate runs it.
fn documents(project: &Path, changed: &BTreeSet<String>) -> String {
    if project.join("config/harness-consistency.json").is_file()
        && project.join("tools/harness_consistency").is_dir()
    {
        return String::new();
    }
    let (sender, receiver) = mpsc::channel();
    let root = project.to_owned();
    // Never joined: the end of the program ends it.
    let started = thread::Builder::new().spawn(move || sender.send(check_docs::findings(&root)));
    let answer = started
        .ok()
        .and_then(|_| receiver.recv_timeout(DOCUMENTS_TIME).ok());
    match answer {
        None => "\n`mir check docs` was not finished in time; run it.".into(),
        Some(Err(reason)) => clip(&format!("\n`mir check docs` could not run: {reason}"), 200),
        Some(Ok(None)) => String::new(),
        Some(Ok(Some(findings))) if findings.is_empty() => {
            "\n`mir check docs` has no findings.".into()
        }
        Some(Ok(Some(mut findings))) => {
            findings.sort_by_key(|(file, _)| !changed.contains(file));
            let count = findings.len();
            let shown = findings.iter().take(MAX_FINDINGS);
            let shown: Vec<_> = shown.map(|(_, line)| clip(line, MAX_FINDING)).collect();
            let more = if count > MAX_FINDINGS { "; …" } else { "" };
            let plural = if count == 1 { "" } else { "s" };
            format!(
                "\n`mir check docs` has {count} finding{plural}: {}{more}",
                shown.join("; ")
            )
        }
    }
}

/// The text for the session, or for the person when it does not `go_on`.
fn text(changed: &BTreeSet<String>, documents: &str, go_on: bool) -> String {
    let count = changed.len();
    let plural = if count == 1 { "" } else { "s" };
    let head = format!(
        "[mir closing check] {count} file{plural} changed in this project since the last check: "
    );
    let task = if go_on { TASK } else { "" };
    let used = [&head, documents, task].map(|part| part.chars().count());
    // The rest is for the paths, without the words that count the ones left out.
    let mut room = MAX_TEXT.saturating_sub(used.iter().sum::<usize>() + 20);
    let mut shown = Vec::new();
    for path in changed.iter().take(MAX_PATHS) {
        let quoted = format!("`{}`", tail(&path.replace('`', "\u{fffd}"), MAX_PATH));
        let Some(left) = room.checked_sub(quoted.chars().count() + 2) else {
            break;
        };
        room = left;
        shown.push(quoted);
    }
    let more = match count - shown.len() {
        0 => ".".to_owned(),
        more => format!(" and {more} more."),
    };
    format!("{head}{}{more}{documents}{task}", shown.join(", "))
}

/// One line of at most so many characters, cut at its end.
fn clip(text: &str, most: usize) -> String {
    let (first, rest) = match text.strip_prefix('\n') {
        Some(rest) => ("\n", rest),
        None => ("", text),
    };
    let plain = plain(rest);
    if plain.chars().count() <= most {
        return format!("{first}{plain}");
    }
    let cut: String = plain.chars().take(most - 1).collect();
    format!("{first}{cut}…")
}

/// The same, cut at its start: the end of a path says more.
fn tail(text: &str, most: usize) -> String {
    let plain = plain(text);
    let count = plain.chars().count();
    if count <= most {
        return plain;
    }
    let cut: String = plain.chars().skip(count - (most - 1)).collect();
    format!("…{cut}")
}

/// A name of a file is a text of the repository: it gets no line of its own.
fn plain(text: &str) -> String {
    text.replace(char::is_control, "\u{fffd}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_longest_text_stays_below_the_limit() {
        let long = |n: usize| format!("{n:04}{}", "\u{4e2d}".repeat(400));
        let changed: BTreeSet<_> = (0..9999).map(long).collect();
        let documents = format!(
            "\n`mir check docs` has 99999 findings: {}; …",
            vec![clip(&long(1), MAX_FINDING); MAX_FINDINGS].join("; ")
        );
        let text = text(&changed, &documents, true);
        assert!(text.chars().count() < MAX_TEXT, "{}", text.chars().count());
        assert!(text.contains(" more.\n") && text.ends_with(TASK), "{text}");
        assert!(text.contains(&format!("`…{}`", "\u{4e2d}".repeat(MAX_PATH - 1))));
    }

    #[test]
    fn a_comparison_names_only_the_values_that_the_account_sets() {
        for (member, release) in [
            (json!({"files": 25}), json!({"files": 10})),
            (
                json!({"mode": "off", "later": 1}),
                json!({"mode": "continue"}),
            ),
            (json!({}), json!({})),
        ] {
            assert_eq!(release_values(&member), release);
        }
    }
}
