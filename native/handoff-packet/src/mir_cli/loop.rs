//! File-backed continuation cursor CLI, library only.
use crate::mir_core::conductor::dispatch_brief::{Error, atomic_write};
use crate::plugin_pre_tool_entry::read_harness_object;
use crate::project_policy::{Family, read_family};
use crate::tools::{
    autonomous_loop::r#loop::trigger_circuit_breaker,
    plan_archive::archiver::{self, STEP_STATUS_VOCAB, Section},
};
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs, ops::Range, path::Path};
pub const PLAN_PATH: &str = "tasks/plan.md";
pub const MARK_STATUSES: [&str; 5] = STEP_STATUS_VOCAB;
/// The words with which projects close a step. `mark` writes only the first.
pub const DONE_STATUSES: [&str; 5] = ["DONE", "CLOSED", "COMPLETED", "COMPLETE", "SUPERSEDED"];
#[derive(Clone, Debug)]
pub struct PlanStep {
    pub step_id: u64,
    pub status: String,
    pub line: String,
    pub fields: BTreeMap<String, String>,
}
impl PlanStep {
    pub fn attempts(&self) -> i64 {
        self.fields
            .get("attempts")
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0)
    }
    pub fn brief(&self) -> Option<&str> {
        self.fields.get("brief").map(String::as_str)
    }
    /// Why the step stands still, in the words of the plan.
    fn reason(&self) -> Option<&str> {
        let reason = self.fields.get("reason").map(String::as_str);
        reason.filter(|s| !s.is_empty())
    }
    /// The text behind the number, up to the first `|`.
    pub fn summary(&self) -> &str {
        let text = self.line.strip_prefix(&format!("Step {}: ", self.step_id));
        let text = text.unwrap_or(&self.line);
        text.split_once('|').map_or(text, |(text, _)| text).trim()
    }
    pub fn tdd_change_id(&self) -> Option<&str> {
        self.fields
            .get("tdd")?
            .rsplit_once('#')
            .map(|(s, _)| s)
            .filter(|s| !s.is_empty())
    }
    pub fn tdd_category(&self) -> Option<&str> {
        self.fields
            .get("tdd")?
            .rsplit_once('#')
            .map(|(_, s)| s)
            .filter(|s| !s.is_empty())
    }
}
#[derive(Clone, Debug)]
pub struct NextResult {
    pub status: &'static str,
    pub step_id: Option<u64>,
    pub brief: Option<String>,
    pub task_heading: Option<String>,
    pub step_summary: Option<String>,
    pub tdd_change_id: Option<String>,
    pub tdd_category: Option<String>,
    pub reason: Option<String>,
}
impl NextResult {
    pub fn as_dict(&self) -> Value {
        json!({"status":self.status, "step_id":self.step_id, "brief":self.brief,
            "task_heading":self.task_heading, "step_summary":self.step_summary,
            "tdd_change_id":self.tdd_change_id, "tdd_category":self.tdd_category,
            "reason":self.reason})
    }
}
fn result(status: &'static str, step: Option<&PlanStep>, reason: Option<&str>) -> NextResult {
    NextResult {
        status,
        step_id: step.map(|s| s.step_id),
        brief: step.and_then(PlanStep::brief).map(str::to_owned),
        task_heading: None,
        step_summary: step.map(|s| s.summary().to_owned()),
        tdd_change_id: step.and_then(PlanStep::tdd_change_id).map(str::to_owned),
        tdd_category: step.and_then(PlanStep::tdd_category).map(str::to_owned),
        reason: reason.map(str::to_owned),
    }
}
/// `plan_cursor.section` of the project policy.
#[derive(Clone, Copy, PartialEq)]
pub enum Choice {
    First,
    FirstOpen,
    Active,
    Marked,
}
/// The section that the cursor reads, with its place among the task sections: the first one. With
/// `FirstOpen` the first one that has an open step, else the first one that has a step. `Marked` is
/// `FirstOpen` that takes an open section with `ACTIVE` or `IN_PROGRESS` in its heading before others.
pub fn active_task_section(text: &str, choice: Choice) -> Result<Option<(usize, Section)>, Error> {
    let (mut open, mut finished) = (None, None);
    let sections = archiver::parse_sections(text).into_iter();
    let sections = sections.filter(|s| is_task_heading(&s.heading, choice));
    for active in sections.enumerate() {
        if matches!(choice, Choice::First | Choice::Active) {
            return Ok(Some(active));
        }
        let steps = section_steps(&active.1)?;
        if steps
            .iter()
            .any(|step| !DONE_STATUSES.contains(&step.status.as_str()))
        {
            let marked = r"\b(?:ACTIVE|IN_PROGRESS)\b";
            if choice == Choice::FirstOpen || crate::has(marked, &active.1.heading, false)? {
                return Ok(Some(active));
            }
            open.get_or_insert(active);
        } else if !steps.is_empty() {
            finished.get_or_insert(active);
        }
    }
    Ok(open.or(finished))
}
/// What the project in `root` chose. A policy that cannot be read refuses the command: the other
/// section would be the wrong work.
fn section_choice(root: &Path) -> Result<Choice, Error> {
    let policy = read_harness_object(root, "project-policy.json");
    let family = policy.map_or_else(Family::Invalid, |bytes| {
        read_family(
            bytes.as_deref(),
            "plan_cursor",
            &["section"],
            |fields| match fields.get("section").map(Value::as_str) {
                None | Some(Some("first")) => Ok(Choice::First),
                Some(Some("first_open")) => Ok(Choice::FirstOpen),
                Some(Some("active")) => Ok(Choice::Active),
                Some(Some("marked")) => Ok(Choice::Marked),
                _ => Err("invalid section"),
            },
        )
    });
    match family {
        Family::Absent => Ok(Choice::First),
        Family::Valid(choice) => Ok(choice),
        Family::Invalid(reason) => Err(Error::named(
            "LoopError",
            format!("harness/project-policy.json (plan_cursor): {reason}"),
        )),
    }
}
/// With `Active` only the heading `Active`, alone or with a blank and an em dash behind it.
fn is_task_heading(heading: &str, choice: Choice) -> bool {
    if choice == Choice::Active {
        let heading = heading.trim();
        return heading == "Active" || heading.starts_with("Active \u{2014}");
    }
    !heading.is_empty() && !heading.contains("Pinned Tracker Policies")
}
pub fn parse_fields(line: &str) -> BTreeMap<String, String> {
    line.trim_end_matches(['\r', '\n'])
        .split('|')
        .skip(1)
        .filter_map(|part| {
            part.trim()
                .split_once('=')
                .map(|(k, v)| (k.trim().into(), v.trim().into()))
        })
        .collect()
}
pub fn parse_step_line(line: &str) -> Result<Option<PlanStep>, Error> {
    Ok(
        archiver::step_match(line)?.map(|(id, status, _, _)| PlanStep {
            step_id: id,
            status: status.into(),
            line: line.into(),
            fields: parse_fields(line),
        }),
    )
}
pub fn section_steps(section: &Section) -> Result<Vec<PlanStep>, Error> {
    let mut steps = Vec::new();
    for line in crate::lines(&section.content) {
        if let Some(step) = parse_step_line(line)? {
            steps.push(step);
        }
    }
    Ok(steps)
}
fn read_plan(path: &Path) -> Result<String, Error> {
    Ok(with_lf(&read_raw(path)?))
}
fn with_lf(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}
fn read_raw(path: &Path) -> Result<String, Error> {
    match fs::read_to_string(path) {
        Ok(s) => Ok(s),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(Error::named(
            "FileNotFoundError",
            "[Errno 2] No such file or directory: 'tasks/plan.md'",
        )),
        Err(e) => Err(e.into()),
    }
}
pub fn next_step(path: &Path, choice: Choice) -> Result<NextResult, Error> {
    let Some((_, section)) = active_task_section(&read_plan(path)?, choice)? else {
        return Ok(result("BLOCKED", None, Some("no_active_section")));
    };
    let steps = section_steps(&section)?;
    if steps.is_empty() {
        let complete = choice != Choice::Active && archiver::heading_complete(&section.heading)?;
        return Ok(if complete {
            result("COMPLETE", None, None)
        } else {
            result("BLOCKED", None, Some("no_machine_steps"))
        });
    }
    for step in &steps {
        if DONE_STATUSES.contains(&step.status.as_str()) {
            continue;
        }
        let named = match step.status.as_str() {
            "BLOCKED" => result(
                "BLOCKED",
                Some(step),
                step.reason().or_else(|| {
                    trigger_circuit_breaker(&json!({"state":"open"}))
                        .map(|t| t.reason)
                        .or(Some("step_blocked"))
                }),
            ),
            "FAILED" => result(
                "FAILED",
                Some(step),
                step.reason().or(Some("operator_decision_required")),
            ),
            _ => result("STEP", Some(step), None),
        };
        return Ok(NextResult {
            task_heading: Some(section.heading),
            ..named
        });
    }
    Ok(result("COMPLETE", None, None))
}
pub fn set_field(line: &str, key: &str, value: &str) -> String {
    let (body, newline) = if let Some(body) = line.strip_suffix("\r\n") {
        (body, "\r\n")
    } else if let Some(body) = line.strip_suffix('\n') {
        (body, "\n")
    } else {
        (line, "")
    };
    let mut parts: Vec<String> = body.split(" | ").map(str::to_owned).collect();
    let replacement = format!("{key}={value}");
    if let Some(part) = parts
        .iter_mut()
        .skip(1)
        .find(|s| s.starts_with(&format!("{key}=")))
    {
        *part = replacement;
    } else {
        parts.push(replacement);
    }
    parts.join(" | ") + newline
}
pub fn replace_status(line: &str, status: &str) -> Result<String, Error> {
    let (_, _, start, end) = archiver::step_match(line)?
        .ok_or_else(|| Error::named("LoopError", "line is not a machine step"))?;
    Ok(format!("{}{status}{}", &line[..start], &line[end..]))
}
pub fn rewrite_step_line(
    line: &str,
    status: &str,
    reason: Option<&str>,
) -> Result<(String, bool), Error> {
    let step = parse_step_line(line)?
        .ok_or_else(|| Error::named("LoopError", "line is not a machine step"))?;
    if status == "IN_PROGRESS" {
        if step.status == "IN_PROGRESS" {
            return Ok((line.into(), false));
        }
        if step.status != "TODO" {
            return Err(Error::named(
                "LoopError",
                format!(
                    "IN_PROGRESS compare-and-set requires current status TODO (got {})",
                    step.status
                ),
            ));
        }
    } else if DONE_STATUSES.contains(&step.status.as_str()) && status != step.status {
        return Err(Error::named(
            "LoopError",
            format!("refusing to rewrite completed step {}", step.step_id),
        ));
    }
    let mut updated = replace_status(line, status)?;
    if status == "FAILED" {
        updated = set_field(&updated, "attempts", &(step.attempts() + 1).to_string());
    }
    if let Some(reason) = reason.filter(|s| !s.is_empty()) {
        // A line end in it would begin another line of the plan, a separator another field.
        if crate::lines(&format!("{reason}.")).count() != 1 || format!("{reason} ").contains(" | ")
        {
            let message = "a reason is one line without ` | `";
            return Err(Error::named("LoopError", message));
        }
        updated = set_field(&updated, "reason", reason);
    }
    let changed = updated != line;
    Ok((updated, changed))
}
/// The place of step `id` in the file, without its line end. In the section that
/// `next_step` reads it is the line that `next_step` names; elsewhere the only one, but with
/// `Active` none.
fn step_place(text: &str, id: u64, choice: Choice) -> Result<Option<Range<usize>>, Error> {
    let wanted = active_task_section(&with_lf(text), choice)?.map(|(place, _)| place);
    if choice == Choice::Active && wanted.is_none() {
        return Err(Error::named("LoopError", "active plan section not found"));
    }
    let (mut seen, mut active) = (0, false);
    let (mut open, mut done, mut others) = (None, None, Vec::new());
    // The two halves of a CRLF end two lines here. The second is empty: no heading, no step.
    for whole in text.split_inclusive(['\r', '\n']) {
        if let Some(heading) = whole.strip_prefix("## ") {
            let task = is_task_heading(heading.trim_end_matches(['\r', '\n']), choice);
            active = task && wanted == Some(seen);
            seen += usize::from(task);
            continue;
        }
        for line in crate::lines(whole) {
            let Some(step) = parse_step_line(line)?.filter(|step| step.step_id == id) else {
                continue;
            };
            let start = line.as_ptr() as usize - text.as_ptr() as usize;
            let place = start..start + line.len();
            if !active {
                others.push(place);
            } else if DONE_STATUSES.contains(&step.status.as_str()) {
                done.get_or_insert(place);
            } else {
                open.get_or_insert(place);
            }
        }
    }
    let place = open.or(done);
    if place.is_some() || choice == Choice::Active {
        return Ok(place);
    }
    if others.len() > 1 {
        let message = format!("step {id} is in more than one section");
        return Err(Error::named("LoopError", message));
    }
    Ok(others.pop())
}
pub fn mark_step(
    id: u64,
    status: &str,
    reason: Option<&str>,
    path: &Path,
    choice: Choice,
) -> Result<Value, Error> {
    mark_step_with(id, status, reason, path, choice, |path, text| {
        atomic_write(path, text, |_, _| Ok(()))
    })
}
/// Holds off every other `mark` of this plan from the read to the rename. The lock is on the
/// folder, because each write puts a new file in the place of the plan.
#[cfg(unix)]
fn alone(path: &Path) -> Result<Option<fs::File>, Error> {
    // Without a folder there is no plan, and the reader says so.
    let Some(folder) = path.parent().and_then(|p| fs::File::open(p).ok()) else {
        return Ok(None);
    };
    for _ in 0..200 {
        match folder.try_lock() {
            Ok(()) => return Ok(Some(folder)),
            Err(fs::TryLockError::WouldBlock) => {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            // A volume without locks.
            Err(fs::TryLockError::Error(_)) => return Ok(None),
        }
    }
    let message = "another session is writing the plan; nothing was changed";
    Err(Error::named("LoopError", message))
}
fn mark_step_with(
    id: u64,
    status: &str,
    reason: Option<&str>,
    path: &Path,
    choice: Choice,
    write: impl FnOnce(&Path, &str) -> Result<(), Error>,
) -> Result<Value, Error> {
    if !MARK_STATUSES.contains(&status) {
        return Err(Error::named(
            "LoopError",
            format!("unsupported status: {status}"),
        ));
    }
    #[cfg(unix)]
    let _alone = alone(path)?;
    let text = read_raw(path)?;
    let Some(place) = step_place(&text, id, choice)? else {
        return Err(Error::named("LoopError", format!("step not found: {id}")));
    };
    let line = &text[place.clone()];
    let previous = parse_step_line(line)?.map(|step| step.status);
    let (updated, changed) = rewrite_step_line(line, status, reason)?;
    if changed {
        let (before, after) = (&text[..place.start], &text[place.end..]);
        write(path, &[before, &updated, after].concat())?;
    }
    Ok(
        json!({"status":"OK", "step_id":id, "previous_status":previous,
        "new_status":status, "changed":changed}),
    )
}
pub fn json_text(value: &Value) -> String {
    // Python json.dumps(sort_keys=True), with default comma/colon spacing.
    match value {
        Value::Object(map) => format!(
            "{{{}}}",
            map.iter()
                .map(|(k, v)| format!("{}: {}", json!(k), json_text(v)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Value::Array(items) => format!(
            "[{}]",
            items.iter().map(json_text).collect::<Vec<_>>().join(", ")
        ),
        _ => crate::executor_policy_query::ascii_json_text(&value.to_string()),
    }
}
pub fn print_next(result: &NextResult, as_json: bool) -> String {
    if as_json {
        return json_text(&result.as_dict()) + "\n";
    }
    let detail = result
        .reason
        .as_deref()
        .filter(|s| !s.is_empty())
        .or(result.brief.as_deref())
        .unwrap_or("");
    format!(
        "{} step_id={} {detail}",
        result.status,
        result.step_id.map_or("None".into(), |s| s.to_string())
    )
    .trim_end()
    .to_owned()
        + "\n"
}
const USAGE: &str = "usage: mir loop [-h] {next,mark} ...\n";
const NEXT_USAGE: &str = "usage: mir loop next [-h] [--json]\n";
const MARK_USAGE: &str = concat!(
    "usage: mir loop mark [-h] --step STEP --status\n",
    "                     {TODO,IN_PROGRESS,DONE,FAILED,BLOCKED} [--reason REASON]\n",
);
const HELP: &str = concat!(
    "\npositional arguments:\n  {next,mark}\n",
    "    next       read the next plan cursor step\n",
    "    mark       update one plan cursor step\n",
    "\noptions:\n  -h, --help   show this help message and exit\n",
);
const NEXT_HELP: &str = "\noptions:\n  -h, --help  show this help message and exit\n  --json\n";
const MARK_HELP: &str = concat!(
    "\noptions:\n  -h, --help            show this help message and exit\n",
    "  --step STEP\n  --status {TODO,IN_PROGRESS,DONE,FAILED,BLOCKED}\n  --reason REASON\n",
);
#[derive(Debug)]
pub struct CliResult {
    /// Number for normal returns, [SystemExit, code] for argparse exits.
    pub status: Value,
    pub stdout: String,
    pub stderr: String,
}
fn parser_error(mark: bool, message: &str) -> CliResult {
    let (usage, prog) = if mark {
        (MARK_USAGE, "mir loop mark")
    } else {
        (USAGE, "mir loop")
    };
    CliResult {
        status: json!(["SystemExit", 2]),
        stdout: String::new(),
        stderr: format!("{usage}{prog}: error: {message}\n"),
    }
}
fn decimal_integer(text: &str) -> Option<String> {
    let text = text.trim();
    let (negative, digits) = if let Some(rest) = text.strip_prefix('-') {
        (true, rest)
    } else {
        (false, text.strip_prefix('+').unwrap_or(text))
    };
    let mut result = String::new();
    let mut previous_digit = false;
    for c in digits.chars() {
        if c == '_' {
            if !previous_digit {
                return None;
            }
            previous_digit = false;
        } else {
            let digit = crate::python_decimal::decimal_digit(c)?;
            result.push(char::from(b'0' + digit as u8));
            previous_digit = true;
        }
    }
    if !previous_digit {
        return None;
    }
    let result = result.trim_start_matches('0');
    Some(if result.is_empty() {
        "0".into()
    } else if negative {
        format!("-{result}")
    } else {
        result.into()
    })
}

/// Explicit cwd replaces process-wide chdir so concurrent tests are safe.
pub fn main(argv: &[&str], cwd: &Path) -> Result<CliResult, Error> {
    main_with_write(argv, cwd, |path, text| {
        atomic_write(path, text, |_, _| Ok(()))
    })
}
/// Console adapter validates typed argv surrogates at the Python UTF-8 write boundary.
pub fn main_with_write(
    argv: &[&str],
    cwd: &Path,
    write: impl FnOnce(&Path, &str) -> Result<(), Error>,
) -> Result<CliResult, Error> {
    let command = argv.first().copied().unwrap_or("");
    if command == "-h"
        || (command.len() > 2 && command.starts_with("--") && "--help".starts_with(command))
    {
        return Ok(CliResult {
            status: json!(["SystemExit", 0]),
            stdout: USAGE.to_owned() + HELP,
            stderr: String::new(),
        });
    }
    if command.is_empty() {
        return Ok(parser_error(
            false,
            "the following arguments are required: command",
        ));
    }
    if !["next", "mark"].contains(&command) {
        return Ok(parser_error(
            false,
            &format!(
                "argument command: invalid choice: {} (choose from next, mark)",
                crate::executor_execute::repr(command)
            ),
        ));
    }
    let mark = command == "mark";
    let mut id = None;
    let mut status = None;
    let mut reason = None;
    let mut as_json = false;
    let mut unknown = Vec::new();
    let mut index = 1;
    let mut unmatched_id = None;
    let negative_number = regex::Regex::new(r"^-(\d+|\d*\.\d+)$").ok();
    while index < argv.len() {
        let raw = argv[index];
        let (option, attached) = raw
            .split_once('=')
            .map_or((raw, None), |(a, b)| (a, Some(b)));
        let choices: &[&str] = if mark {
            &["--help", "--step", "--status", "--reason"]
        } else {
            &["--help", "--json"]
        };
        let matches: Vec<_> = choices
            .iter()
            .copied()
            .filter(|c| option.len() > 2 && option.starts_with("--") && c.starts_with(option))
            .collect();
        if matches.len() > 1 {
            return Ok(parser_error(
                mark,
                &format!(
                    "ambiguous option: {option} could match {}",
                    matches.join(", ")
                ),
            ));
        }
        let arg = matches.first().copied().unwrap_or(option);
        if let Some(value) = attached
            && matches!(arg, "--help" | "-h" | "--json")
        {
            return Ok(parser_error(
                mark,
                &format!(
                    "argument {arg}: ignored explicit argument {}",
                    crate::executor_execute::repr(value)
                ),
            ));
        }
        if matches!(arg, "--help" | "-h") {
            let (usage, help) = if mark {
                (MARK_USAGE, MARK_HELP)
            } else {
                (NEXT_USAGE, NEXT_HELP)
            };
            return Ok(CliResult {
                status: json!(["SystemExit", 0]),
                stdout: usage.to_owned() + help,
                stderr: String::new(),
            });
        }
        if !mark && arg == "--json" {
            as_json = true;
        } else if mark && ["--step", "--status", "--reason"].contains(&arg) {
            let value = if attached.is_some() {
                attached
            } else {
                index += 1;
                argv.get(index).copied().filter(|v| {
                    !v.starts_with('-') || negative_number.as_ref().is_some_and(|re| re.is_match(v))
                })
            };
            let Some(value) = value else {
                return Ok(parser_error(
                    true,
                    &format!("argument {arg}: expected one argument"),
                ));
            };
            match arg {
                "--step" => {
                    let Some(normalized) = decimal_integer(value) else {
                        return Ok(parser_error(
                            true,
                            &format!(
                                "argument --step: invalid int value: {}",
                                crate::executor_execute::repr(value)
                            ),
                        ));
                    };
                    unmatched_id = normalized.parse::<u64>().err().map(|_| normalized.clone());
                    id = Some(normalized.parse::<u64>().unwrap_or(0));
                }
                "--status" => {
                    if !MARK_STATUSES.contains(&value) {
                        return Ok(parser_error(
                            true,
                            &format!(
                                "argument --status: invalid choice: {} (choose from {})",
                                crate::executor_execute::repr(value),
                                MARK_STATUSES.join(", ")
                            ),
                        ));
                    }
                    status = Some(value);
                }
                "--reason" => reason = Some(value),
                _ => (),
            }
        } else {
            unknown.push(raw);
        }
        index += 1;
    }
    if mark && (id.is_none() || status.is_none()) {
        let missing = [("--step", id.is_none()), ("--status", status.is_none())]
            .into_iter()
            .filter(|(_, missing)| *missing)
            .map(|(name, _)| name)
            .collect::<Vec<_>>()
            .join(", ");
        return Ok(parser_error(
            true,
            &format!("the following arguments are required: {missing}"),
        ));
    }
    if !unknown.is_empty() {
        return Ok(parser_error(
            false,
            &format!("unrecognized arguments: {}", unknown.join(" ")),
        ));
    }
    let path = cwd.join(PLAN_PATH);
    let output = section_choice(cwd).and_then(|choice| {
        if !mark {
            return next_step(&path, choice).map(|r| print_next(&r, as_json));
        }
        if let Some(id) = unmatched_id {
            read_plan(&path)?;
            return Err(Error::named("LoopError", format!("step not found: {id}")));
        }
        let (id, status) = (id.unwrap_or(0), status.unwrap_or(""));
        mark_step_with(id, status, reason, &path, choice, write).map(|v| json_text(&v) + "\n")
    });
    match output {
        Ok(stdout) => Ok(CliResult {
            status: json!(0),
            stdout,
            stderr: String::new(),
        }),
        Err(e) if e.class == "LoopError" => Ok(CliResult {
            status: json!(1),
            stdout: String::new(),
            stderr: format!("[mir loop] {e}\n"),
        }),
        Err(e) => Err(e),
    }
}
