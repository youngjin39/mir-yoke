//! Identify script registrations and remove them without serializing retained JSON.

use super::convert::MAX_BYTES;
use super::simple_call;
use crate::generate_derivatives::hooks::windows_script;
use serde_json::{Value, value::RawValue};
use std::collections::HashSet;
use std::ops::Range;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Edit<'a> {
    None(&'a [u8]),
    Removed {
        bytes: Vec<u8>,
        removed: Vec<Removed>,
    },
    Unproved(Vec<Unproved>),
    Refused(Refusal),
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Position {
    pub(super) job: &'static str,
    pub(super) event: String,
    pub(super) group: usize,
    pub(super) action: usize,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Removed {
    pub(super) position: Position,
    pub(super) command: String,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Unproved {
    pub(super) position: Position,
    pub(super) reason: UnprovedReason,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum UnprovedReason {
    Event,
    Matcher,
    ActionType,
    CommandForm,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Refusal {
    TooLarge,
    InvalidUtf8,
    InvalidJson,
    RootNotObject,
    HooksNotObject,
    DuplicateKey(String),
    UnknownJob,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Legacy {
    None,
    Relative,
    RelativeAndUnbraced,
}

pub(super) struct Job {
    pub(super) name: &'static str,
    event: &'static str,
    pub(super) script: &'static str,
    legacy: Legacy,
}

impl Job {
    const fn new(
        name: &'static str,
        event: &'static str,
        script: &'static str,
        legacy: Legacy,
    ) -> Self {
        Self {
            name,
            event,
            script,
            legacy,
        }
    }

    fn allows(&self, command: &str) -> bool {
        let command = command.trim_ascii();
        let exact = |prefix, suffix| {
            command
                .strip_prefix(prefix)
                .and_then(|rest| rest.strip_suffix(suffix))
                == Some(self.script)
        };
        exact(r#"bash "${CLAUDE_PROJECT_DIR}/.claude/hooks/"#, "\"")
            || (self.event != "StopFailure"
                && exact(
                    concat!(
                        r#"project_root="$(git rev-parse --show-toplevel)" && "#,
                        r#"CLAUDE_PROJECT_DIR="$project_root" bash "$project_root/.claude/hooks/"#,
                    ),
                    "\"",
                ))
            || (self.legacy != Legacy::None
                && (exact("bash .claude/hooks/", "") || exact(".claude/hooks/", "")))
            || (self.legacy == Legacy::RelativeAndUnbraced
                && exact(r#"bash "$CLAUDE_PROJECT_DIR/.claude/hooks/"#, "\""))
    }

    /// Whether a `commandWindows` is the one that the renderer writes for this job.
    fn windows(&self, command: &str) -> bool {
        windows_script(command).and_then(|path| path.strip_prefix(".claude/hooks/"))
            == Some(self.script)
    }

    /// The guard runs on both tool events; every other job runs on its own event only.
    fn on(&self, event: &str) -> bool {
        event == self.event || (self.name == GUARD.name && event == "PermissionRequest")
    }

    pub(super) fn named_by(&self, command: &str) -> bool {
        fn filename_char(c: char) -> bool {
            c.is_alphanumeric() || matches!(c, '_' | '-' | '.')
        }
        command.match_indices(self.script).any(|(offset, script)| {
            !command[..offset].ends_with(filename_char)
                && !command[offset + script.len()..].starts_with(filename_char)
        })
    }
}

pub(super) const JOBS: [Job; crate::plugin_declaration::PLUGIN_JOBS.len()] = [
    Job::new(
        "pre-compact",
        "PreCompact",
        "pre-compact.sh",
        Legacy::RelativeAndUnbraced,
    ),
    Job::new(
        "post-compact",
        "PostCompact",
        "post-compact.sh",
        Legacy::None,
    ),
    Job::new(
        "compact-resume",
        "SessionStart",
        "compact-resume.sh",
        Legacy::None,
    ),
    Job::new("stop-audit", "Stop", "mir-stop.sh", Legacy::Relative),
    Job::new(
        "stop-failure-audit",
        "StopFailure",
        "stop-failure-audit.sh",
        Legacy::Relative,
    ),
    Job::new(
        "prompt-submit",
        "UserPromptSubmit",
        "user-prompt-submit.sh",
        Legacy::Relative,
    ),
    Job::new(
        "session-end",
        "SessionEnd",
        "session-end.sh",
        Legacy::RelativeAndUnbraced,
    ),
    Job::new(
        "post-edit-check",
        "PostToolUse",
        "post-edit-check.sh",
        Legacy::RelativeAndUnbraced,
    ),
    Job::new(
        "post-edit-memory-sync",
        "PostToolUse",
        "post-edit-self-ingest.sh",
        Legacy::Relative,
    ),
];

/// The local guard, outside the nine central jobs: any matcher, and every shipped command form.
pub(super) const GUARD: Job = Job::new(
    "pre-tool-use",
    "PreToolUse",
    "pre-tool-use.sh",
    Legacy::RelativeAndUnbraced,
);

/// The scripts of the other two side jobs, which only a renewal removes: no index lists their
/// published versions.
pub(super) const SIDE: [Job; 2] = [
    Job::new(
        "session-start",
        "SessionStart",
        "session-start.sh",
        Legacy::None,
    ),
    Job::new(
        "pre-merge-gate",
        "PreToolUse",
        "pre-merge-gate.sh",
        Legacy::None,
    ),
];

/// The events a local guard registration is recognised on.
pub(super) const GUARD_EVENTS: [&str; 2] = ["PreToolUse", "PermissionRequest"];
/// The guard events the plugin's guard job serves: its hooks file registers the guard launcher
/// on `PreToolUse` only.
pub(super) const GUARD_SERVED_EVENTS: [&str; 1] = ["PreToolUse"];

const CLAUDE_GUARD_COMMANDS: &[&str] = &[
    // 71149b38
    r#"bash "${CLAUDE_PROJECT_DIR}/.claude/hooks/pre-tool-use.sh""#,
    // a3634c32
    "bash .claude/hooks/pre-tool-use.sh",
    // 72882eb6
    ".claude/hooks/pre-tool-use.sh",
];
const CODEX_GIT_ROOT_PREFIX: &str = r#"project_root="$(git rev-parse --show-toplevel)""#;
const CODEX_GUARD_COMMANDS: &[&str] = &[
    // 71149b38
    concat!(
        r#"project_root="$(git rev-parse --show-toplevel)" && "#,
        r#"CLAUDE_PROJECT_DIR="$project_root" bash "$project_root/.claude/hooks/pre-tool-use.sh""#,
    ),
    // a3634c32 and 72882eb6
    ".claude/hooks/pre-tool-use.sh",
];

pub(super) fn published_guard_registered(
    bytes: &[u8],
    codex: bool,
    git_root: bool,
) -> Option<bool> {
    let text = std::str::from_utf8(bytes).ok()?;
    let _: Value = serde_json::from_str(text).ok()?;
    let reader = Reader(text);
    let root = reader
        .entries(reader.skip_whitespace(0)..text.len(), b'{')
        .ok()?;
    let events = reader.entries(unique_value(&root, "hooks")?, b'{').ok()?;
    let commands = if codex {
        CODEX_GUARD_COMMANDS
    } else {
        CLAUDE_GUARD_COMMANDS
    };
    Some(GUARD_EVENTS.iter().any(|event| {
        unique_value(&events, event)
            .and_then(|span| reader.entries(span, b'[').ok())
            .is_some_and(|groups| {
                groups.iter().any(|group| {
                    published_guard_group(&reader, group, commands, git_root) == Some(true)
                })
            })
    }))
}

fn unique_value(entries: &[Entry], key: &str) -> Option<Range<usize>> {
    let mut matching = entries
        .iter()
        .filter(|entry| entry.key.as_deref() == Some(key));
    let value = &matching.next()?.value;
    matching.next().is_none().then(|| value.clone())
}

fn published_guard_group(
    reader: &Reader<'_>,
    group: &Entry,
    commands: &[&str],
    git_root: bool,
) -> Option<bool> {
    let fields = reader.entries(group.value.clone(), b'{').ok()?;
    let matcher = reader.string(&unique_value(&fields, "matcher")?)?;
    if matcher != "^(Bash|apply_patch|Edit|Write)$" {
        return Some(false);
    }
    let actions = reader.entries(unique_value(&fields, "hooks")?, b'[').ok()?;
    Some(actions.iter().any(|action| {
        let Ok(fields) = reader.entries(action.value.clone(), b'{') else {
            return false;
        };
        let Some(command) = reader.field(&fields, "command") else {
            return false;
        };
        first_duplicate(&fields).is_none()
            && reader.field(&fields, "type").as_deref() == Some("command")
            && commands.contains(&command.as_str())
            && (git_root || !command.starts_with(CODEX_GIT_ROOT_PREFIX))
            && fields
                .iter()
                .filter(|entry| entry.key.as_deref().is_some_and(command_field))
                .all(|entry| reader.string(&entry.value).as_deref() == Some(command.as_str()))
    }))
}

pub(super) fn remove<'a>(bytes: &'a [u8], job: &str) -> Edit<'a> {
    remove_many(bytes, &[job])
}

pub(super) fn remove_many<'a>(bytes: &'a [u8], jobs: &[&str]) -> Edit<'a> {
    edit(bytes, jobs, false).unwrap_or_else(Edit::Refused)
}

/// The removal of a renewal: under any matcher, every command that does nothing but call the
/// script of one of `jobs`, and also the scripts in `SIDE`.
pub(super) fn renew_many<'a>(bytes: &'a [u8], jobs: &[&str]) -> Edit<'a> {
    edit(bytes, jobs, true).unwrap_or_else(Edit::Refused)
}

fn edit<'a>(bytes: &'a [u8], jobs: &[&str], renews: bool) -> Result<Edit<'a>, Refusal> {
    if bytes.len() as u64 > MAX_BYTES {
        return Err(Refusal::TooLarge);
    }
    let text = std::str::from_utf8(bytes).map_err(|_| Refusal::InvalidUtf8)?;
    // Validate retained content as well as the paths traversed by the editor.
    let value: Value = serde_json::from_str(text).map_err(|_| Refusal::InvalidJson)?;
    if !value.is_object() {
        return Err(Refusal::RootNotObject);
    }
    if jobs.iter().any(|job| {
        !crate::plugin_declaration::PLUGIN_JOBS.contains(job)
            && *job != GUARD.name
            && !(renews && SIDE.iter().any(|side| side.name == *job))
    }) {
        return Err(Refusal::UnknownJob);
    }

    let reader = Reader(text);
    let root = reader.entries(reader.skip_whitespace(0)..text.len(), b'{')?;
    let duplicate_hooks = duplicate_keys(&root).contains("hooks").then_some("hooks");
    let mut scan = Scan {
        reader,
        jobs: JOBS
            .iter()
            .chain([&GUARD])
            .chain(&SIDE)
            .filter(|job| jobs.contains(&job.name))
            .collect(),
        renews,
        removed: Vec::new(),
        unproved: Vec::new(),
        deletions: Vec::new(),
    };
    for hooks in root
        .iter()
        .filter(|entry| entry.key.as_deref() == Some("hooks"))
    {
        if bytes[hooks.value.start] != b'{' {
            return Err(Refusal::HooksNotObject);
        }
        scan.events(&hooks.value, duplicate_hooks)?;
    }
    if !scan.unproved.is_empty() {
        return Ok(Edit::Unproved(scan.unproved));
    }
    if scan.removed.is_empty() {
        return Ok(Edit::None(bytes));
    }
    Ok(Edit::Removed {
        bytes: delete_spans(bytes, scan.deletions),
        removed: scan.removed,
    })
}

struct Scan<'a> {
    reader: Reader<'a>,
    jobs: Vec<&'static Job>,
    renews: bool,
    removed: Vec<Removed>,
    unproved: Vec<Unproved>,
    deletions: Vec<Range<usize>>,
}

struct Group<'a> {
    event: &'a str,
    index: usize,
    matcher: Option<&'a str>,
    duplicate: Option<&'a str>,
    matcher_duplicate: bool,
}

impl Scan<'_> {
    fn events(&mut self, value: &Range<usize>, duplicate: Option<&str>) -> Result<(), Refusal> {
        let events = self.reader.entries(value.clone(), b'{')?;
        let repeated = duplicate_keys(&events);
        let mut emptied = Vec::new();
        for (index, entry) in events.iter().enumerate() {
            let Some(event) = entry.key.as_deref() else {
                continue;
            };
            let duplicate = duplicate.or_else(|| repeated.get(event).copied());
            if self.event(event, &entry.value, duplicate)? {
                emptied.push(index);
            }
        }
        mark_entries(self.reader.0, &events, &emptied, &mut self.deletions);
        Ok(())
    }

    fn event(
        &mut self,
        event: &str,
        value: &Range<usize>,
        duplicate: Option<&str>,
    ) -> Result<bool, Refusal> {
        let groups = self.reader.entries(value.clone(), b'[')?;
        let checkpoint = self.deletions.len();
        let mut emptied = Vec::new();
        for (group_index, entry) in groups.iter().enumerate() {
            if self.group(event, group_index, &entry.value, duplicate)? {
                emptied.push(group_index);
            }
        }
        Ok(self.finish_list(&groups, &emptied, checkpoint))
    }

    fn group(
        &mut self,
        event: &str,
        group: usize,
        value: &Range<usize>,
        duplicate: Option<&str>,
    ) -> Result<bool, Refusal> {
        let fields = self.reader.entries(value.clone(), b'{')?;
        let matcher = self.reader.field(&fields, "matcher");
        let repeats = duplicate_keys(&fields);
        let group = Group {
            event,
            index: group,
            matcher: matcher.as_deref(),
            duplicate: duplicate.or_else(|| repeats.get("hooks").copied()),
            matcher_duplicate: event == "SessionStart" && repeats.contains("matcher"),
        };
        let checkpoint = self.deletions.len();
        for entry in fields
            .iter()
            .filter(|entry| entry.key.as_deref() == Some("hooks"))
        {
            let actions = self.reader.entries(entry.value.clone(), b'[')?;
            let mut removed = Vec::new();
            for (action, entry) in actions.iter().enumerate() {
                if self.action(&group, action, &entry.value)? {
                    removed.push(action);
                }
            }
            if self.finish_list(&actions, &removed, checkpoint) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn action(
        &mut self,
        group: &Group<'_>,
        action: usize,
        value: &Range<usize>,
    ) -> Result<bool, Refusal> {
        let fields = self.reader.entries(value.clone(), b'{')?;
        let commands: Vec<_> = fields
            .iter()
            .filter(|entry| entry.key.as_deref().is_some_and(command_field))
            .map(|entry| (entry.key.as_deref(), self.reader.string(&entry.value)))
            .collect();
        let mut remove = false;
        for job in &self.jobs {
            if !commands
                .iter()
                .any(|(_, command)| command.as_deref().is_some_and(|c| job.named_by(c)))
            {
                continue;
            }
            let duplicate = group
                .duplicate
                .or_else(|| {
                    (group.matcher_duplicate && job.event == "SessionStart").then_some("matcher")
                })
                .or_else(|| first_duplicate(&fields));
            if let Some(key) = duplicate {
                return Err(Refusal::DuplicateKey(key.into()));
            }
            let position = Position {
                job: job.name,
                event: group.event.into(),
                group: group.index,
                action,
            };
            let command = commands.iter().find_map(|(key, command)| {
                (*key == Some("command"))
                    .then_some(command.as_deref())
                    .flatten()
            });
            let reason = if !job.on(group.event) {
                UnprovedReason::Event
            } else if !self.renews
                && group.event == "SessionStart"
                && group.matcher != Some("^compact$")
            {
                UnprovedReason::Matcher
            } else if self.reader.field(&fields, "type").as_deref() != Some("command") {
                UnprovedReason::ActionType
            } else if let Some(command) = command
                && commands.iter().all(|(key, candidate)| {
                    candidate.as_deref().is_some_and(|c| {
                        if *key == Some("commandWindows") && job.windows(c) {
                            true
                        } else if self.renews {
                            simple_call::script(c).as_deref() == Some(job.script)
                        } else {
                            job.allows(c)
                        }
                    })
                })
            {
                self.removed.push(Removed {
                    position,
                    command: command.into(),
                });
                remove = true;
                continue;
            } else {
                UnprovedReason::CommandForm
            };
            self.unproved.push(Unproved { position, reason });
        }
        Ok(remove)
    }

    fn finish_list(&mut self, entries: &[Entry], removed: &[usize], checkpoint: usize) -> bool {
        if !removed.is_empty() && entries.len() == removed.len() {
            self.deletions.truncate(checkpoint);
            true
        } else {
            mark_entries(self.reader.0, entries, removed, &mut self.deletions);
            false
        }
    }
}

fn command_field(key: &str) -> bool {
    key.strip_prefix("command").is_some_and(|suffix| {
        suffix.is_empty() || suffix.starts_with(|c: char| c.is_ascii_uppercase())
    })
}

struct Entry {
    key: Option<String>,
    span: Range<usize>,
    value: Range<usize>,
    comma: Option<usize>,
}

fn duplicate_keys(entries: &[Entry]) -> HashSet<&str> {
    let mut seen = HashSet::new();
    entries
        .iter()
        .filter_map(|entry| entry.key.as_deref())
        .filter(|key| !seen.insert(*key))
        .collect()
}

fn first_duplicate(entries: &[Entry]) -> Option<&str> {
    let mut seen = HashSet::new();
    entries
        .iter()
        .filter_map(|entry| entry.key.as_deref())
        .find(|key| !seen.insert(*key))
}

struct Reader<'a>(&'a str);

impl Reader<'_> {
    fn skip_whitespace(&self, at: usize) -> usize {
        self.0[at..]
            .bytes()
            .take_while(u8::is_ascii_whitespace)
            .count()
            + at
    }

    fn token(&self, at: usize) -> Result<Range<usize>, Refusal> {
        let mut stream = serde_json::Deserializer::from_str(&self.0[at..]).into_iter::<&RawValue>();
        stream
            .next()
            .ok_or(Refusal::InvalidJson)?
            .map_err(|_| Refusal::InvalidJson)?;
        Ok(at..at + stream.byte_offset())
    }

    fn entries(&self, span: Range<usize>, opening: u8) -> Result<Vec<Entry>, Refusal> {
        let bytes = self.0.as_bytes();
        if bytes[span.start] != opening {
            return Ok(Vec::new());
        }
        let mut entries = Vec::new();
        let mut at = self.skip_whitespace(span.start + 1);
        while at < span.end && !matches!(bytes[at], b'}' | b']') {
            let start = at;
            let key = if opening == b'{' {
                let key = self.token(at)?;
                at = self.skip_whitespace(self.skip_whitespace(key.end) + 1);
                Some(self.string(&key).ok_or(Refusal::InvalidJson)?)
            } else {
                None
            };
            let value = self.token(at)?;
            at = self.skip_whitespace(value.end);
            let comma = (bytes.get(at) == Some(&b',')).then_some(at);
            entries.push(Entry {
                key,
                span: start..value.end,
                value,
                comma,
            });
            if comma.is_some() {
                at = self.skip_whitespace(at + 1);
            }
        }
        Ok(entries)
    }

    fn string(&self, span: &Range<usize>) -> Option<String> {
        serde_json::from_str(&self.0[span.clone()]).ok()
    }

    fn field(&self, entries: &[Entry], key: &str) -> Option<String> {
        entries
            .iter()
            .find(|entry| entry.key.as_deref() == Some(key))
            .and_then(|entry| self.string(&entry.value))
    }
}

fn mark_entries(text: &str, entries: &[Entry], removed: &[usize], spans: &mut Vec<Range<usize>>) {
    for &index in removed {
        let entry = &entries[index];
        spans.push(entry.span.clone());
        if let Some(comma) = entry.comma {
            spans.push(comma..comma + 1);
        }
    }
    // A deleted suffix has no following comma. Consume the preceding separator too, with the
    // blanks between the kept entry and a comma on its line, so that line gains no trailing blank.
    let mut suffix = entries.len();
    for &index in removed.iter().rev() {
        if suffix != index + 1 {
            break;
        }
        suffix = index;
    }
    if suffix < entries.len()
        && suffix > 0
        && let Some(comma) = entries[suffix - 1].comma
    {
        let kept = entries[suffix - 1].span.end;
        let same_line = !text.as_bytes()[kept..comma].contains(&b'\n');
        spans.push(if same_line { kept } else { comma }..comma + 1);
    }
}

fn delete_spans(bytes: &[u8], mut spans: Vec<Range<usize>>) -> Vec<u8> {
    spans.sort_unstable_by_key(|span| span.start);
    let mut spans = spans.into_iter().peekable();
    let mut out = Vec::with_capacity(bytes.len());
    let mut start = 0;
    for line in bytes.split_inclusive(|&byte| byte == b'\n') {
        let end = start + line.len();
        let before = out.len();
        let mut at = start;
        while let Some(span) = spans.peek().filter(|span| span.start < end) {
            out.extend_from_slice(&bytes[at..span.start.max(at)]);
            at = span.end.min(end);
            if span.end > end {
                break;
            }
            spans.next();
        }
        out.extend_from_slice(&bytes[at..end]);
        if at != start && out[before..].iter().all(u8::is_ascii_whitespace) {
            out.truncate(before);
        }
        start = end;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    // Public script names, paired with synthetic settings documents below.
    pub(super) const JOBS: [(&str, &str, &str); 9] = [
        ("pre-compact", "PreCompact", "pre-compact.sh"),
        ("post-compact", "PostCompact", "post-compact.sh"),
        ("compact-resume", "SessionStart", "compact-resume.sh"),
        ("stop-audit", "Stop", "mir-stop.sh"),
        ("stop-failure-audit", "StopFailure", "stop-failure-audit.sh"),
        ("prompt-submit", "UserPromptSubmit", "user-prompt-submit.sh"),
        ("session-end", "SessionEnd", "session-end.sh"),
        ("post-edit-check", "PostToolUse", "post-edit-check.sh"),
        (
            "post-edit-memory-sync",
            "PostToolUse",
            "post-edit-self-ingest.sh",
        ),
    ];
    const STOP: &str = r#"bash "${CLAUDE_PROJECT_DIR}/.claude/hooks/mir-stop.sh""#;
    const CHECK: &str = r#"bash "${CLAUDE_PROJECT_DIR}/.claude/hooks/post-edit-check.sh""#;
    const SYNC: &str = r#"bash "${CLAUDE_PROJECT_DIR}/.claude/hooks/post-edit-self-ingest.sh""#;
    const KEEP: &str = r#"{ "type": "command", "command" : "echo spare", "timeout":  71 }"#;

    fn rendered(script: &str, codex: bool) -> String {
        if codex {
            format!(
                r#"project_root="$(git rev-parse --show-toplevel)" && CLAUDE_PROJECT_DIR="$project_root" bash "$project_root/.claude/hooks/{script}""#
            )
        } else {
            format!(r#"bash "${{CLAUDE_PROJECT_DIR}}/.claude/hooks/{script}""#)
        }
    }

    fn action(command: &str) -> String {
        format!(
            r#"{{"type":"command","command":{},"timeout":30,"statusMessage":"Sample"}}"#,
            json!(command)
        )
    }

    fn group(event: &str, actions: &str) -> String {
        let matcher = match event {
            "SessionStart" => r#""matcher":"^compact$","#,
            "PostToolUse" => r#""matcher":"SyntheticEdit","#,
            _ => "",
        };
        format!(r#"{{{matcher}"hooks":[{actions}]}}"#)
    }

    fn document(event: &str, groups: &str) -> String {
        format!(r#"{{"hooks":{{"{event}":[{groups}]}}}}"#)
    }

    fn parsed(bytes: &[u8]) -> Value {
        serde_json::from_slice(bytes).unwrap()
    }

    fn without_positions(input: &[u8], removed: &[Removed]) -> Value {
        let mut value = parsed(input);
        let events = value["hooks"].as_object_mut().unwrap();
        for Removed { position, .. } in removed.iter().rev() {
            let groups = events[&position.event].as_array_mut().unwrap();
            let actions = groups[position.group]["hooks"].as_array_mut().unwrap();
            actions.remove(position.action);
            if actions.is_empty() {
                groups.remove(position.group);
            }
            if groups.is_empty() {
                events.remove(&position.event);
            }
        }
        value
    }

    fn assert_edit(
        input: &str,
        jobs: &[&str],
        expected: &str,
        positions: &[(&str, &str, usize, usize, &str)],
    ) {
        let edit = if let [job] = jobs {
            remove(input.as_bytes(), job)
        } else {
            remove_many(input.as_bytes(), jobs)
        };
        let Edit::Removed { bytes, removed } = edit else {
            panic!("expected removal, got {edit:?}");
        };
        let actual: Vec<_> = removed
            .iter()
            .map(|entry| {
                let pos = &entry.position;
                (
                    pos.job,
                    pos.event.as_str(),
                    pos.group,
                    pos.action,
                    entry.command.as_str(),
                )
            })
            .collect();
        assert_eq!(actual, positions, "{input}");
        assert_eq!(bytes, expected.as_bytes(), "{input}");
        assert_eq!(
            parsed(&bytes),
            without_positions(input.as_bytes(), &removed)
        );
        assert_eq!(remove_many(&bytes, jobs), Edit::None(&bytes));
    }

    #[test]
    fn rendered_jobs_and_platform_fields_keep_sibling_bytes() {
        for (job, event, script) in JOBS {
            for codex in [false, true] {
                if codex && event == "StopFailure" {
                    continue;
                }
                let command = rendered(script, codex);
                let primary = format!(" \t{command}\r\n");
                let hook = format!(
                    r#"{{"type":"command","command":{},"commandWindows":{},"timeout":30,"statusMessage":"Sample"}}"#,
                    json!(primary),
                    json!(command)
                );
                let both = group(event, &format!("{hook},{KEEP}"));
                assert_edit(
                    &document(event, &both),
                    &[job],
                    &document(event, &group(event, KEEP)),
                    &[(job, event, 0, 0, &primary)],
                );

                let single = group(event, &action(&command));
                assert_edit(
                    &document(event, &single),
                    &[job],
                    r#"{"hooks":{}}"#,
                    &[(job, event, 0, 0, &command)],
                );
                let input = document(event, &format!("{},{single}", group(event, KEEP)));
                assert_edit(
                    &input,
                    &[job],
                    &document(event, &group(event, KEEP)),
                    &[(job, event, 1, 0, &command)],
                );
            }
        }
    }

    #[test]
    fn historical_forms_are_exact_and_job_specific() {
        let relative = [
            ("pre-compact", "PreCompact", "pre-compact.sh"),
            ("stop-audit", "Stop", "mir-stop.sh"),
            ("stop-failure-audit", "StopFailure", "stop-failure-audit.sh"),
            ("prompt-submit", "UserPromptSubmit", "user-prompt-submit.sh"),
            ("session-end", "SessionEnd", "session-end.sh"),
            ("post-edit-check", "PostToolUse", "post-edit-check.sh"),
            (
                "post-edit-memory-sync",
                "PostToolUse",
                "post-edit-self-ingest.sh",
            ),
        ];
        for (job, event, script) in relative {
            let mut commands = vec![
                format!(".claude/hooks/{script}"),
                format!("bash .claude/hooks/{script}"),
            ];
            if matches!(job, "pre-compact" | "session-end" | "post-edit-check") {
                commands.push(format!(
                    r#"bash "$CLAUDE_PROJECT_DIR/.claude/hooks/{script}""#
                ));
            }
            for command in commands {
                assert_edit(
                    &document(event, &group(event, &action(&command))),
                    &[job],
                    r#"{"hooks":{}}"#,
                    &[(job, event, 0, 0, &command)],
                );
            }
        }
        for (job, event, command) in [
            (
                "post-compact",
                "PostCompact",
                "bash .claude/hooks/post-compact.sh".to_string(),
            ),
            (
                "stop-failure-audit",
                "StopFailure",
                rendered("stop-failure-audit.sh", true),
            ),
        ] {
            let input = document(event, &group(event, &action(&command)));
            assert_unproved(
                &input,
                &[job],
                &[(job, event, 0, 0, UnprovedReason::CommandForm)],
            );
        }
    }

    #[test]
    fn event_commas_first_middle_last_for_every_job() {
        for (job, event, script) in JOBS {
            let command = rendered(script, false);
            let chosen = format!(r#""{event}":[{}]"#, group(event, &action(&command)));
            let x = r#""OtherFirst" : []"#;
            let y = r#""OtherLast": [ ]"#;
            let make = |events: &[&str]| {
                format!(
                    "{{\"name\":\"Example\",\"hooks\":{{{}}},\"tail\":7}}",
                    events.join(",")
                )
            };
            for members in [[&chosen, x, y], [x, &chosen, y], [x, y, &chosen]] {
                assert_edit(
                    &make(&members),
                    &[job],
                    &make(&[x, y]),
                    &[(job, event, 0, 0, &command)],
                );
            }
        }
    }

    #[test]
    fn indentation_line_endings_and_existing_blank_lines_are_preserved() {
        let hook = action(STOP);
        for indent in ["  ", "    ", "\t"] {
            for newline in ["\n", "\r\n"] {
                for tail in ["", newline] {
                    let wrap = |member: &str| {
                        format!("{{\n{indent}\"hooks\": {{\n{member}{indent}{indent}\"Other\" : [ ]\n{indent}}},\n\n{indent}\"extra\": true\n}}").replace('\n', newline) + tail
                    };
                    let group = format!(
                        "{indent}{indent}\"Stop\": [\n{indent}{indent}{indent}{{\"hooks\":[{hook}]}}\n{indent}{indent}],\n"
                    );
                    assert_edit(
                        &wrap(&group),
                        &["stop-audit"],
                        &wrap(""),
                        &[("stop-audit", "Stop", 0, 0, STOP)],
                    );
                }
            }
        }

        let prefix = "{\n  \"hooks\": {\n    \"Stop\": [{\"hooks\":[\n";
        let suffix = "\n    ]}]\n  }\n}";
        let input = format!("{prefix}      {KEEP},\r\n\t {hook} {suffix}");
        let expected = format!("{prefix}      {KEEP}\r\n    ]}}]\n  }}\n}}");
        assert_edit(
            &input,
            &["stop-audit"],
            &expected,
            &[("stop-audit", "Stop", 0, 1, STOP)],
        );

        let input = "{ \"hooks\": {\n    \"Stop\": [ { \"hooks\": [ HOOK ] } ]\n  } }"
            .replace("HOOK", &hook);
        assert_edit(
            &input,
            &["stop-audit"],
            "{ \"hooks\": {\n  } }",
            &[("stop-audit", "Stop", 0, 0, STOP)],
        );
    }

    #[test]
    fn inline_spans_preserve_spaces_and_consecutive_removals() {
        let hook = action(STOP);
        let input = document(
            "Stop",
            &group("Stop", &format!("{hook}, {KEEP}, {hook},  {hook}")),
        );
        let expected = document("Stop", &group("Stop", &format!(" {KEEP}   ")));
        assert_edit(
            &input,
            &["stop-audit"],
            &expected,
            &[
                ("stop-audit", "Stop", 0, 0, STOP),
                ("stop-audit", "Stop", 0, 2, STOP),
                ("stop-audit", "Stop", 0, 3, STOP),
            ],
        );

        let input = document(
            "Stop",
            &format!(
                "{},{},{}",
                group("Stop", &hook),
                group("Stop", &hook),
                group("Stop", KEEP)
            ),
        );
        assert_edit(
            &input,
            &["stop-audit"],
            &document("Stop", &group("Stop", KEEP)),
            &[
                ("stop-audit", "Stop", 0, 0, STOP),
                ("stop-audit", "Stop", 1, 0, STOP),
            ],
        );
    }

    fn assert_unproved(
        input: &str,
        jobs: &[&str],
        positions: &[(&str, &str, usize, usize, UnprovedReason)],
    ) {
        let snapshot = input.as_bytes().to_vec();
        let result = if let [job] = jobs {
            remove(input.as_bytes(), job)
        } else {
            remove_many(input.as_bytes(), jobs)
        };
        let Edit::Unproved(entries) = result else {
            panic!("expected unproved, got {result:?}");
        };
        let actual: Vec<_> = entries
            .iter()
            .map(|entry| {
                let pos = &entry.position;
                (
                    pos.job,
                    pos.event.as_str(),
                    pos.group,
                    pos.action,
                    entry.reason,
                )
            })
            .collect();
        assert_eq!(actual, positions);
        assert_eq!(input.as_bytes(), snapshot);
    }

    #[test]
    fn compact_matcher_must_be_exact_and_other_group_survives() {
        let command = rendered("compact-resume.sh", false);
        let compact = group("SessionStart", &action(&command));
        let startup = r#"{"matcher":"startup|resume|clear","hooks":[{"type":"command","command":"bash .claude/hooks/session-start.sh"}]}"#;
        assert_edit(
            &document("SessionStart", &format!("{startup},{compact}")),
            &["compact-resume"],
            &document("SessionStart", startup),
            &[("compact-resume", "SessionStart", 1, 0, &command)],
        );
        let startup = compact.replace("^compact$", "startup|resume|clear");
        assert_unproved(
            &document("SessionStart", &format!("{compact},{startup}")),
            &["compact-resume"],
            &[(
                "compact-resume",
                "SessionStart",
                1,
                0,
                UnprovedReason::Matcher,
            )],
        );
    }

    #[test]
    fn post_tool_jobs_work_separately_and_together() {
        let event = "PostToolUse";
        let check = action(CHECK);
        let sync = action(SYNC);
        let input = document(event, &group(event, &format!("{check},{sync}")));
        assert_edit(
            &input,
            &["post-edit-check"],
            &document(event, &group(event, &sync)),
            &[("post-edit-check", event, 0, 0, CHECK)],
        );
        assert_edit(
            &input,
            &["post-edit-memory-sync"],
            &document(event, &group(event, &check)),
            &[("post-edit-memory-sync", event, 0, 1, SYNC)],
        );
        assert_edit(
            &input,
            &["post-edit-memory-sync", "post-edit-check"],
            r#"{"hooks":{}}"#,
            &[
                ("post-edit-check", event, 0, 0, CHECK),
                ("post-edit-memory-sync", event, 0, 1, SYNC),
            ],
        );
    }

    #[test]
    fn compound_command_and_other_non_renderer_forms_are_unproved() {
        for command in [
            format!("{STOP} && echo sample"),
            format!("{STOP} --sample"),
            format!("run-wrapper {STOP}"),
            format!("MODE=sample {STOP}"),
            STOP.replacen("bash ", "sh ", 1),
            "bash mir-stop.sh".into(),
            r#"powershell .claude\hooks\mir-stop.sh"#.into(),
        ] {
            let input = document("Stop", &group("Stop", &action(&command)));
            assert_unproved(
                &input,
                &["stop-audit"],
                &[("stop-audit", "Stop", 0, 0, UnprovedReason::CommandForm)],
            );
        }
        let hook = action(STOP).replace(r#""command":"#, r#""commandWindows":"#);
        assert_unproved(
            &document("Stop", &group("Stop", &hook)),
            &["stop-audit"],
            &[("stop-audit", "Stop", 0, 0, UnprovedReason::CommandForm)],
        );
        let hook = action(STOP).replace(r#""type":"command""#, r#""type":"prompt""#);
        assert_unproved(
            &document("Stop", &group("Stop", &hook)),
            &["stop-audit"],
            &[("stop-audit", "Stop", 0, 0, UnprovedReason::ActionType)],
        );
    }

    #[test]
    fn wrong_event_is_unproved() {
        let input = document("CustomEvent", &group("CustomEvent", &action(STOP)));
        assert_unproved(
            &input,
            &["stop-audit"],
            &[("stop-audit", "CustomEvent", 0, 0, UnprovedReason::Event)],
        );
    }

    #[test]
    fn platform_command_for_another_script_is_unproved() {
        for platform in ["commandWindows", "commandLinux", "commandMacOS"] {
            let hook = format!(
                r#"{{"type":"command","command":{},"{platform}":{}}}"#,
                json!(STOP),
                json!(CHECK)
            );
            assert_unproved(
                &document("Stop", &group("Stop", &hook)),
                &["stop-audit"],
                &[("stop-audit", "Stop", 0, 0, UnprovedReason::CommandForm)],
            );
        }
    }

    fn windows(script: &str) -> String {
        format!(
            concat!(
                r#""%ProgramFiles%\Git\bin\bash.exe" -c "r=$(git rev-parse --show-toplevel); "#,
                r#"export CLAUDE_PROJECT_DIR=$r; IFS=; set -f; exec bash $r/.claude/hooks/{}""#,
            ),
            script
        )
    }

    #[test]
    fn the_windows_text_of_the_renderer_belongs_to_its_job() {
        let hook = |command: &str, windows: &str| {
            format!(
                r#"{{"type":"command","command":{},"commandWindows":{}}}"#,
                json!(command),
                json!(windows)
            )
        };
        let guard = (GUARD.name, "PreToolUse", GUARD.script);
        for (job, event, script) in JOBS.into_iter().chain([guard]) {
            if event == "StopFailure" {
                continue;
            }
            let command = rendered(script, true);
            let input = document(event, &group(event, &hook(&command, &windows(script))));
            assert_edit(
                &input,
                &[job],
                r#"{"hooks":{}}"#,
                &[(job, event, 0, 0, &command)],
            );
            assert!(matches!(
                renew_many(input.as_bytes(), &[job]),
                Edit::Removed { .. }
            ));
            // Another script, more than the text, and the text where no system reads it.
            for (command, windows) in [
                (command.clone(), windows("other.sh")),
                (command.clone(), format!("{} & echo x", windows(script))),
                (windows(script), windows(script)),
            ] {
                let input = document(event, &group(event, &hook(&command, &windows)));
                let position = (job, event, 0, 0, UnprovedReason::CommandForm);
                assert_unproved(&input, &[job], &[position]);
                assert!(matches!(
                    renew_many(input.as_bytes(), &[job]),
                    Edit::Unproved(_)
                ));
            }
        }
    }

    #[test]
    fn multiple_jobs_are_atomic_on_unproved_or_refused() {
        let event = "PostToolUse";
        let check = action(CHECK);
        let bad_sync = action(&format!("{SYNC} --sample"));
        let input = document(event, &group(event, &format!("{check},{bad_sync}")));
        for jobs in [
            ["post-edit-check", "post-edit-memory-sync"],
            ["post-edit-memory-sync", "post-edit-check"],
        ] {
            assert_unproved(
                &input,
                &jobs,
                &[(
                    "post-edit-memory-sync",
                    event,
                    0,
                    1,
                    UnprovedReason::CommandForm,
                )],
            );
        }
        let duplicate = bad_sync.replace(r#""timeout":30"#, r#""command":"echo sibling""#);
        let input = document(event, &group(event, &format!("{check},{duplicate}")));
        assert_eq!(
            remove_many(
                input.as_bytes(),
                &["post-edit-check", "post-edit-memory-sync"]
            ),
            Edit::Refused(Refusal::DuplicateKey("command".into()))
        );
    }

    #[test]
    fn duplicate_keys_on_candidate_paths_are_refused_even_when_shadowed() {
        let hook = action(STOP);
        let stop = group("Stop", &hook);
        let compact = group(
            "SessionStart",
            &action(&rendered("compact-resume.sh", false)),
        );
        for (input, job, key) in [
            (
                format!(r#"{{"hooks":{{"Stop":[{stop}]}},"ho\u006fks":{{}}}}"#),
                "stop-audit",
                "hooks",
            ),
            (
                format!(r#"{{"hooks":{{"Stop":[{stop}],"Stop":[]}}}}"#),
                "stop-audit",
                "Stop",
            ),
            (
                document("Stop", &format!(r#"{{"hooks":[{hook}],"hooks":[]}}"#)),
                "stop-audit",
                "hooks",
            ),
            (
                document(
                    "Stop",
                    &group(
                        "Stop",
                        &hook.replace(r#""timeout":30"#, r#""comm\u0061nd":"echo later""#),
                    ),
                ),
                "stop-audit",
                "command",
            ),
            (
                document(
                    "SessionStart",
                    &compact.replace(
                        r#""matcher":"^compact$","#,
                        r#""matcher":"^compact$","matcher":"sample","#,
                    ),
                ),
                "compact-resume",
                "matcher",
            ),
        ] {
            assert_eq!(
                remove(input.as_bytes(), job),
                Edit::Refused(Refusal::DuplicateKey(key.into())),
                "{input}"
            );
        }
    }

    #[test]
    fn duplicate_keys_in_unrelated_branches_are_preserved() {
        let stop = group("Stop", &action(STOP));
        let tail = r#""Other":[{"hooks":[],"hooks":[{"type":"command","command":"echo sample","command":"echo spare"}]}]},"extra":{"a":1,"a":2}}"#;
        let input = format!(r#"{{"hooks":{{"Stop":[{stop}],{tail}"#);
        let expected = format!(r#"{{"hooks":{{{tail}"#);
        assert_edit(
            &input,
            &["stop-audit"],
            &expected,
            &[("stop-audit", "Stop", 0, 0, STOP)],
        );
    }

    #[test]
    fn refusal_and_none_outcomes_preserve_the_input() {
        for (input, reason) in [
            (&b"[]"[..], Refusal::RootNotObject),
            (b"null", Refusal::RootNotObject),
            (b"{", Refusal::InvalidJson),
            (b"{}{}", Refusal::InvalidJson),
            (b"{\"hooks\":[]}", Refusal::HooksNotObject),
            (b"\"\xff\"", Refusal::InvalidUtf8),
        ] {
            assert_eq!(remove(input, "stop-audit"), Edit::Refused(reason));
        }
        let mut at_limit = vec![b' '; 1_048_576];
        at_limit[..2].copy_from_slice(b"{}");
        assert_eq!(remove(&at_limit, "stop-audit"), Edit::None(&at_limit));
        at_limit.push(b' ');
        assert_eq!(
            remove(&at_limit, "stop-audit"),
            Edit::Refused(Refusal::TooLarge)
        );
        for input in [
            r#"{ "unrelated": false }"#,
            r#"{ "hooks": {} }"#,
            r#"{ "hooks": {"Stop":[{"hooks":[{"type":"command","command":"bash .claude/hooks/mir-stop.sh.backup"}]}]} }"#,
        ] {
            assert_eq!(
                remove(input.as_bytes(), "stop-audit"),
                Edit::None(input.as_bytes())
            );
        }
    }

    #[test]
    fn whitespace_before_a_consumed_comma_goes_with_the_comma() {
        let kept = r#"          {"type": "command", "command": "bash .claude/hooks/kept.sh"}"#;
        let removed = concat!(
            r#"          {"type": "command", "command": "#,
            r#""bash \"${CLAUDE_PROJECT_DIR}/.claude/hooks/mir-stop.sh\""}"#,
        );
        let document = |actions: &str| {
            format!(
                "{{\n  \"hooks\": {{\n    \"Stop\": [\n      {{\n        \"hooks\": [\n{actions}        ]\n      }}\n    ]\n  }}\n}}\n"
            )
        };
        for separator in [" \t,\n", "\n          ,\n", " ,\r\n"] {
            let input = document(&format!("{kept}{separator}{removed}\n"));
            let Edit::Removed { bytes, .. } = remove(input.as_bytes(), "stop-audit") else {
                panic!("expected a removal for {separator:?}");
            };
            let ending = if separator.ends_with("\r\n") {
                "\r\n"
            } else {
                "\n"
            };
            assert_eq!(
                String::from_utf8(bytes).unwrap(),
                document(&format!("{kept}{ending}")),
                "{separator:?}"
            );
        }
    }

    const GUARD_SCRIPT: &str = "pre-tool-use.sh";

    fn guard_forms() -> [String; 5] {
        [
            rendered(GUARD_SCRIPT, false),
            rendered(GUARD_SCRIPT, true),
            format!("bash .claude/hooks/{GUARD_SCRIPT}"),
            format!(".claude/hooks/{GUARD_SCRIPT}"),
            format!(r#"bash "$CLAUDE_PROJECT_DIR/.claude/hooks/{GUARD_SCRIPT}""#),
        ]
    }

    fn guard_group(matcher: Option<&str>, actions: &str) -> String {
        let matcher = matcher
            .map(|matcher| format!(r#""matcher":{},"#, json!(matcher)))
            .unwrap_or_default();
        format!(r#"{{{matcher}"hooks":[{actions}]}}"#)
    }

    fn events(members: &[&str]) -> String {
        format!(r#"{{"hooks":{{{}}}}}"#, members.join(","))
    }

    #[test]
    fn guard_removed_on_both_events_in_every_shipped_form() {
        for command in guard_forms() {
            for matcher in [Some("^(Bash|apply_patch|Edit|Write)$"), Some("Bash"), None] {
                let guard = action(&command);
                let kept = guard_group(matcher, KEEP);
                let pre = format!(
                    r#""PreToolUse":[{}]"#,
                    guard_group(matcher, &format!("{guard},{KEEP}"))
                );
                let permission =
                    format!(r#""PermissionRequest":[{}]"#, guard_group(matcher, &guard));
                assert_edit(
                    &events(&[&pre, &permission]),
                    &[GUARD.name],
                    &events(&[&format!(r#""PreToolUse":[{kept}]"#)]),
                    &[
                        (GUARD.name, "PreToolUse", 0, 0, &command),
                        (GUARD.name, "PermissionRequest", 0, 0, &command),
                    ],
                );
                for event in ["PreToolUse", "PermissionRequest"] {
                    let member = format!(r#""{event}":[{}]"#, guard_group(matcher, &guard));
                    assert_edit(
                        &events(&[&member]),
                        &[GUARD.name],
                        r#"{"hooks":{}}"#,
                        &[(GUARD.name, event, 0, 0, &command)],
                    );
                }
            }
        }
    }

    #[test]
    fn guard_unquoted_variable_form_unproved() {
        let proved = format!(
            r#""PermissionRequest":[{}]"#,
            guard_group(None, &action(&rendered(GUARD_SCRIPT, false)))
        );
        for command in [
            format!("bash $CLAUDE_PROJECT_DIR/.claude/hooks/{GUARD_SCRIPT}"),
            format!("bash ${{CLAUDE_PROJECT_DIR}}/.claude/hooks/{GUARD_SCRIPT}"),
            format!("$CLAUDE_PROJECT_DIR/.claude/hooks/{GUARD_SCRIPT}"),
        ] {
            let member = format!(
                r#""PreToolUse":[{}]"#,
                guard_group(Some("Bash"), &action(&command))
            );
            assert_unproved(
                &events(&[&member, &proved]),
                &[GUARD.name],
                &[(GUARD.name, "PreToolUse", 0, 0, UnprovedReason::CommandForm)],
            );
        }
    }

    #[test]
    fn guard_prompt_action_unproved() {
        for event in ["PreToolUse", "PermissionRequest"] {
            let hook = action(&rendered(GUARD_SCRIPT, false))
                .replace(r#""type":"command""#, r#""type":"prompt""#);
            let member = format!(r#""{event}":[{}]"#, guard_group(None, &hook));
            assert_unproved(
                &events(&[&member]),
                &[GUARD.name],
                &[(GUARD.name, event, 0, 0, UnprovedReason::ActionType)],
            );
        }
    }

    #[test]
    fn guard_and_job_removed_atomically() {
        let guard = rendered(GUARD_SCRIPT, false);
        let stop = |command: &str| format!(r#""Stop":[{}]"#, group("Stop", &action(command)));
        let pre =
            |command: &str| format!(r#""PreToolUse":[{}]"#, guard_group(None, &action(command)));
        for jobs in [["stop-audit", GUARD.name], [GUARD.name, "stop-audit"]] {
            assert_edit(
                &events(&[&stop(STOP), &pre(&guard)]),
                &jobs,
                r#"{"hooks":{}}"#,
                &[
                    ("stop-audit", "Stop", 0, 0, STOP),
                    (GUARD.name, "PreToolUse", 0, 0, &guard),
                ],
            );
            let unquoted = format!("bash $CLAUDE_PROJECT_DIR/.claude/hooks/{GUARD_SCRIPT}");
            assert_unproved(
                &events(&[&stop(STOP), &pre(&unquoted)]),
                &jobs,
                &[(GUARD.name, "PreToolUse", 0, 0, UnprovedReason::CommandForm)],
            );
            assert_unproved(
                &events(&[&stop(&format!("{STOP} --sample")), &pre(&guard)]),
                &jobs,
                &[("stop-audit", "Stop", 0, 0, UnprovedReason::CommandForm)],
            );
        }
    }

    #[test]
    fn existing_jobs_unchanged_by_guard_job() {
        let guard = format!(
            r#""PreToolUse":[{}]"#,
            guard_group(None, &action(&rendered(GUARD_SCRIPT, false)))
        );
        for (job, event, script) in JOBS {
            let command = rendered(script, false);
            let member = format!(r#""{event}":[{}]"#, group(event, &action(&command)));
            assert_edit(
                &events(&[&member, &guard]),
                &[job],
                &events(&[&guard]),
                &[(job, event, 0, 0, &command)],
            );
            let only = events(&[&member]);
            assert_eq!(
                remove(only.as_bytes(), GUARD.name),
                Edit::None(only.as_bytes())
            );
            let permission = format!(
                r#""PermissionRequest":[{}]"#,
                group("PermissionRequest", &action(&command))
            );
            assert_unproved(
                &events(&[&permission]),
                &[job],
                &[(job, "PermissionRequest", 0, 0, UnprovedReason::Event)],
            );
        }
        let all: Vec<_> = JOBS.iter().map(|(job, _, _)| *job).collect();
        let input = events(&[&guard]);
        assert_eq!(
            remove_many(input.as_bytes(), &all),
            Edit::None(input.as_bytes())
        );
        assert_eq!(
            remove(input.as_bytes(), "pre-tool-use-sample"),
            Edit::Refused(Refusal::UnknownJob)
        );
    }
}
