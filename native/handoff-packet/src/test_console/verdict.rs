//! What a framework's own report says, read together with how the command ended.
use super::child::Ended;
use crate::executor_worktree::redact_secret_like_content;
use serde::Serialize;
use serde_json::Value;
use std::{collections::BTreeMap, path::Path};

const TEXT: usize = 2048;
const NAMED: usize = 20;

/// Null is a number that the framework does not print.
type Counts = BTreeMap<&'static str, Option<u64>>;

#[derive(Serialize)]
pub(super) struct Failure {
    name: Option<String>,
    phase: &'static str,
    text: Option<String>,
}

/// Everything adds up over both streams. No line wins because it came last.
struct Report<'a> {
    cwd: &'a Path,
    counts: Counts,
    failures: Vec<Failure>,
    began: usize,
    summaries: usize,
    red: bool,
    unclear: bool,
}

impl Report<'_> {
    fn fail(&mut self, name: &str, phase: &'static str, text: &str) {
        self.red = true;
        let name = redact_secret_like_content(name).ok();
        self.failures.push(Failure {
            name: name.map(|n| n.chars().take(512).collect()),
            phase,
            text: excerpt(text),
        });
    }

    fn count(&self, label: &str) -> u64 {
        self.counts.get(label).copied().flatten().unwrap_or(0)
    }

    fn add(&mut self, label: &'static str, n: u64) {
        self.counts.insert(label, Some(self.count(label) + n));
    }

    /// Adds outcomes of a framework that prints each of them.
    fn outcome(&mut self, label: &'static str, n: u64) {
        self.add(label, n);
        self.red |= n > 0 && matches!(label, "failed" | "errors");
        if matches!(label, "passed" | "failed" | "xfail" | "xpass") {
            self.add("executed", n);
        }
    }
}

/// The end of a text, where frameworks put the message. Redaction comes before the cut.
fn excerpt(text: &str) -> Option<String> {
    let mut text = text.trim_end().trim_start_matches('\n');
    if text.len() > 64 * 1024 {
        // Start on a full line: half of a credential would not be recognized.
        let start = text.ceil_char_boundary(text.len() - 64 * 1024);
        text = text[start..].split_once('\n')?.1;
    }
    let clean = redact_secret_like_content(text).ok()?;
    let skip = clean.chars().count().saturating_sub(TEXT);
    (!clean.is_empty()).then(|| clean.chars().skip(skip).collect())
}

fn plain(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let mut parts = text.split("\u{1b}[");
    let mut plain = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let mut rest = part
            .trim_start_matches(|c: char| c.is_ascii_digit() || c == ';')
            .chars();
        rest.next();
        plain.push_str(rest.as_str());
    }
    plain
}

/// The title in a line such as `=== FAILURES ===`.
fn framed(line: &str, edge: char) -> Option<&str> {
    let inner = line.strip_prefix(edge)?.strip_suffix(edge)?;
    let title = inner
        .trim_matches(edge)
        .strip_prefix(' ')?
        .strip_suffix(' ')?;
    title.contains(char::is_alphanumeric).then_some(title)
}

fn pytest_summary(line: &str, report: &mut Report) -> bool {
    let Some((items, time)) = line.rsplit_once(" in ") else {
        return false;
    };
    let seconds = time.split(' ').next().and_then(|t| t.strip_suffix('s'));
    let found = items.split(", ").map(|item| {
        let (n, word) = item.split_once(' ')?;
        let label = match word {
            "passed" => "passed",
            "failed" => "failed",
            "error" | "errors" => "errors",
            "skipped" => "skipped",
            "xfailed" => "xfail",
            "xpassed" => "xpass",
            "deselected" | "warning" | "warnings" | "rerun" | "subtests passed" => "",
            _ => return None,
        };
        Some((label, n.parse::<u64>().ok()?))
    });
    let found: Vec<_> = found.filter(|_| items != "no tests ran").collect();
    if seconds.is_none_or(|t| t.parse::<f64>().is_err())
        || !found.is_empty() && found.iter().all(Option::is_none)
    {
        return false;
    }
    report.unclear |= found.iter().any(Option::is_none);
    for (label, n) in found
        .into_iter()
        .flatten()
        .filter(|(label, _)| !label.is_empty())
    {
        report.outcome(label, n);
    }
    report.began += 1;
    report.summaries += 1;
    true
}

fn pytest(text: &str, report: &mut Report) {
    let (mut section, mut captured) = ("", false);
    let mut blocks = Vec::<(&str, String)>::new();
    let mut listed = Vec::new();
    for line in text.lines() {
        let title = framed(line, '=');
        if pytest_summary(title.unwrap_or(line), report) {
            section = "";
        } else if let Some(title) = title {
            section = title;
        } else if matches!(section, "FAILURES" | "ERRORS") {
            if let Some(title) = framed(line, '_') {
                blocks.push((title, String::new()));
                captured = false;
            } else if framed(line, '-').is_some_and(|t| t.starts_with("Captured ")) {
                captured = true;
            } else if let Some((_, body)) = blocks.last_mut().filter(|_| !captured) {
                *body += line;
                body.push('\n');
            }
        } else if section == "short test summary info"
            && let Some((kind, rest)) = line.split_once(' ')
            && matches!(kind, "FAILED" | "ERROR")
        {
            let (id, message) = rest.split_once(" - ").unwrap_or((rest, ""));
            listed.push((kind == "ERROR", id, message));
        }
    }
    for (title, body) in blocks {
        let (error, phase, name) = [
            ("setup", "ERROR at setup of "),
            ("teardown", "ERROR at teardown of "),
            ("collect", "ERROR collecting "),
        ]
        .into_iter()
        .find_map(|(phase, prefix)| Some((true, phase, title.strip_prefix(prefix)?)))
        .unwrap_or((false, "call", title));
        // The short list holds the node ID, the title only its last part.
        let same = |id: &str| {
            let test = id.split_once("::").map_or(id, |(_, test)| test);
            test.replace("::", ".") == name.replace("::", ".")
        };
        let id = listed.iter().position(|l| l.0 == error && same(l.1));
        report.fail(id.map_or(name, |i| listed.remove(i).1), phase, &body);
    }
    for (error, id, message) in listed {
        let phase = match (error, id.contains("::")) {
            (false, _) => "call",
            (true, false) => "collect",
            (true, true) => "error",
        };
        report.fail(id, phase, message);
    }
}

fn cargo(text: &str, report: &mut Report) {
    let (mut list, mut block) = (false, false);
    let (mut names, mut blocks) = (Vec::new(), Vec::<(&str, String)>::new());
    for line in text.lines() {
        let suite = line.strip_prefix("running ").and_then(|l| {
            l.strip_suffix(" tests")
                .or_else(|| l.strip_suffix(" test"))?
                .parse::<u64>()
                .ok()
        });
        if suite.is_some() {
            report.began += 1;
            (list, block) = (false, false);
        } else if let Some(result) = line.strip_prefix("test result: ") {
            let (word, items) = result.split_once(". ").unwrap_or((result, ""));
            let count = |label: &str| {
                let mut items = items.split("; ");
                items.find_map(|item| item.strip_suffix(label)?.trim_end().parse::<u64>().ok())
            };
            let found = [
                ("passed", "passed"),
                ("failed", "failed"),
                ("skipped", "ignored"),
            ]
            .map(|(label, word)| (label, count(word)));
            report.unclear |= found.iter().any(|(_, n)| n.is_none());
            for (label, n) in found {
                report.outcome(label, n.unwrap_or(0));
            }
            report.red |= word != "ok";
            report.summaries += 1;
            (list, block) = (false, false);
        } else if line == "failures:" {
            (list, block) = (true, false);
        } else if let Some(name) = line
            .strip_prefix("---- ")
            .and_then(|l| l.strip_suffix(" stdout ----"))
            .filter(|_| list || block)
        {
            blocks.push((name, String::new()));
            (list, block) = (false, true);
        } else if let Some((_, body)) = blocks.last_mut().filter(|_| block) {
            *body += line;
            body.push('\n');
        } else if let Some(name) = line.strip_prefix("    ").filter(|_| list) {
            names.push(name);
        }
    }
    for (name, body) in blocks {
        if let Some(i) = names.iter().position(|n| *n == name) {
            names.remove(i);
        }
        report.fail(name, "call", &body);
    }
    for name in names {
        report.fail(name, "call", "");
    }
}

fn unittest(text: &str, report: &mut Report) {
    let lines: Vec<&str> = text.lines().collect();
    let rule = |i: usize, edge: char| {
        let line = lines.get(i).copied().unwrap_or("");
        line.len() >= 70 && line.chars().all(|c| c == edge)
    };
    let ran = |i: usize| {
        let (n, rest) = lines.get(i)?.strip_prefix("Ran ")?.split_once(" test")?;
        (rest.contains(" in ") && rule(i.checked_sub(1)?, '-')).then(|| n.parse::<u64>().ok())?
    };
    for i in 0..lines.len() {
        if rule(i, '=')
            && let Some((kind, rest)) = lines.get(i + 1).and_then(|l| l.split_once(": "))
            && matches!(kind, "ERROR" | "FAIL" | "UNEXPECTED SUCCESS")
        {
            let end = (i + 2..lines.len()).find(|&j| rule(j, '=') || ran(j + 1).is_some());
            let body: Vec<_> = (i + 2..end.unwrap_or(lines.len()))
                .filter(|&j| !rule(j, '-'))
                .map(|j| lines[j])
                .collect();
            let body = body.join("\n");
            let (method, place) = rest.split_once(" (").unwrap_or((rest, ""));
            let (place, tail) = place.split_once(')').unwrap_or((place, ""));
            let import = place.starts_with("unittest.loader._FailedTest");
            let name = if place.is_empty() || import {
                method.to_owned()
            } else if place.ends_with(&format!(".{method}")) {
                format!("{place}{tail}")
            } else {
                format!("{place}.{method}{tail}")
            };
            let phase = if import {
                "collect"
            } else if method.starts_with("setUp") || body.contains(", in setUp") {
                "setup"
            } else if method.starts_with("tearDown") || body.contains(", in tearDown") {
                "teardown"
            } else {
                "call"
            };
            report.fail(&name, phase, &body);
        }
        let Some(ran) = ran(i) else { continue };
        report.began += 1;
        let last = lines[i + 1..].iter().find(|l| !l.trim().is_empty());
        let (word, detail) = last.map_or(("", ""), |l| l.split_once(" (").unwrap_or((l, "")));
        if !matches!(word, "OK" | "FAILED" | "NO TESTS RAN") {
            continue;
        }
        let (skipped, xfail) = (report.count("skipped"), report.count("xfail"));
        let items = detail.trim_end_matches(')').split(", ");
        for item in items.filter(|item| !item.is_empty()) {
            let (key, n) = item.split_once('=').unwrap_or((item, ""));
            let label = match key {
                "failures" => "failed",
                "errors" => "errors",
                "skipped" => "skipped",
                "expected failures" => "xfail",
                "unexpected successes" => "xpass",
                _ => "",
            };
            match n.parse() {
                Ok(n) if !label.is_empty() => report.add(label, n),
                _ => report.unclear = true,
            }
        }
        // `Ran` includes skipped tests but not the errors of a class fixture, so the number
        // of passed tests is only known without a failure.
        let executed = ran.saturating_sub(report.count("skipped") - skipped);
        report.add("executed", executed);
        report.add(
            "passed",
            executed.saturating_sub(report.count("xfail") - xfail),
        );
        report.red |= word == "FAILED";
        report.summaries += 1;
    }
    if report.red {
        report.counts.insert("passed", None);
    }
}

struct DartTest {
    id: Value,
    name: String,
    phase: &'static str,
    /// The label of the outcome, empty until a known one is there.
    end: &'static str,
    red: bool,
    text: String,
}

/// One JSON event in each line. An error can come after the end of its test.
fn flutter(text: &str, report: &mut Report) {
    let (mut suites, mut tests) = (Vec::<Value>::new(), Vec::<DartTest>::new());
    for line in text.lines() {
        // The tool prints lines of its own between the events.
        let Ok(event) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let word = |key: &str| event[key].as_str().unwrap_or("");
        match word("type") {
            "start" => report.began += 1,
            "suite" => suites.push(event["suite"].clone()),
            "testStart" => {
                let test = &event["test"];
                let suite = suites.iter().rev().find(|s| s["id"] == test["suiteID"]);
                let path = suite.and_then(|s| s["path"].as_str()).unwrap_or("");
                let inside = Path::new(path).strip_prefix(report.cwd);
                let path = inside.ok().and_then(Path::to_str).unwrap_or(path);
                // One name of a test on every system; Flutter takes it like this on Windows too.
                let path = if cfg!(windows) {
                    &path.replace('\\', "/")
                } else {
                    path
                };
                let name = test["name"].as_str().unwrap_or("");
                // Only the loading of a file is in no group.
                let phase = if test["groupIDs"].as_array().is_some_and(Vec::is_empty) {
                    "collect"
                } else if name.ends_with("(setUpAll)") {
                    "setup"
                } else if name.ends_with("(tearDownAll)") {
                    "teardown"
                } else {
                    "call"
                };
                tests.push(DartTest {
                    id: test["id"].clone(),
                    name: match phase {
                        "collect" => path.to_owned(),
                        _ => format!("{path}::{name}"),
                    },
                    phase,
                    end: "",
                    red: false,
                    text: String::new(),
                });
            }
            // It is null when the run was closed before its end.
            "done" => {
                if let Some(green) = event["success"].as_bool() {
                    report.summaries += 1;
                    report.red |= !green;
                }
            }
            kind => {
                // A second run in the same stream counts from the same number again.
                let test = tests.iter_mut().rev().find(|t| t.id == event["testID"]);
                let Some(test) = test else { continue };
                match kind {
                    "testDone" => {
                        test.end = match word("result") {
                            "success" if event["skipped"] == true => "skipped",
                            "success" => "passed",
                            "failure" | "error" => "failed",
                            _ => "",
                        };
                    }
                    // A widget test prints what went wrong. Its error only points there.
                    "print" if !test.red => test.text += &format!("{}\n", word("message")),
                    // Later errors only follow from the first one.
                    "error" if !test.red => {
                        test.text += &format!("{}\n{}", word("stackTrace"), word("error"));
                        test.red = true;
                    }
                    _ => {}
                }
            }
        }
    }
    for test in tests {
        let own = test.phase == "call";
        if test.red {
            report.outcome(if own { "failed" } else { "errors" }, 1);
            report.fail(&test.name, test.phase, &test.text);
        } else if own && !test.end.is_empty() {
            report.outcome(test.end, 1);
        }
        report.unclear |= test.end.is_empty();
    }
}

pub(super) struct Verdict {
    pub status: &'static str,
    /// A test ran and failed. An error of an import, a build or a fixture alone is no failure.
    pub tested: bool,
    pub observed: &'static str,
    pub counts: Option<Counts>,
    pub failures: Vec<Failure>,
    pub more: u64,
}

pub(super) fn judge(adapter: &str, cwd: &Path, ended: &Ended) -> Verdict {
    let read: Option<fn(&str, &mut Report)> = match adapter {
        "pytest" => Some(pytest),
        "cargo" => Some(cargo),
        "unittest" => Some(unittest),
        "flutter" => Some(flutter),
        _ => None,
    };
    let labels = [
        "executed", "passed", "failed", "errors", "skipped", "xfail", "xpass",
    ];
    let mut report = Report {
        cwd,
        counts: labels.map(|label| (label, Some(0))).into(),
        failures: Vec::new(),
        began: 0,
        summaries: 0,
        red: false,
        unclear: false,
    };
    // The framework's own stream may not be cut. A wrapper may move the report to the other.
    let home = usize::from(adapter == "unittest");
    let streams = [&ended.stdout, &ended.stderr];
    let size = |r: &Report| r.began + r.failures.len();
    let mut cut = false;
    for (i, stream) in streams.into_iter().enumerate() {
        let before = size(&report);
        if let Some(read) = read {
            read(&plain(&stream.bytes), &mut report);
        }
        cut |= stream.cut && (i == home || size(&report) > before);
    }
    cut |= size(&report) == 0 && streams.iter().any(|stream| stream.cut);
    let complete = !cut && report.summaries > 0 && report.summaries == report.began;
    let clean = ended.exit == Some(0);
    let status = match ended.by {
        Some("timeout") => "timeout",
        Some(_) => "cancelled",
        None if !ended.group_ended => "not-reaped",
        None if ended.signal.is_some() => "signaled",
        None if read.is_none() && clean => "passed",
        None if read.is_none() => "failed",
        None if cut => "output-cut",
        None if !complete => "no-summary",
        None if report.red && clean => "exit-hides-failure",
        None if report.red => "failed",
        None if report.unclear || adapter != "cargo" && report.summaries > 1 => "unclear-report",
        None if report.count("executed") == 0 => "no-tests",
        None if clean => "passed",
        None => "exit-without-failure",
    };
    let red = report.count("failed") + report.count("errors");
    let mut failures = report.failures;
    let phase = |name: &str| failures.iter().any(|f| f.phase == name);
    let unnamed = failures.is_empty() && report.counts["failed"] > Some(0);
    let tested = read.is_none() || (phase("call") || unnamed) && !phase("collect");
    let known = red.max(failures.len() as u64);
    failures.truncate(NAMED);
    let more = known - failures.len() as u64;
    if failures.is_empty() && !matches!(status, "passed" | "no-tests") {
        let text = excerpt(&plain(&ended.stderr.bytes));
        failures.push(Failure {
            name: None,
            phase: "command",
            text: text.or_else(|| excerpt(&plain(&ended.stdout.bytes))),
        });
    }
    Verdict {
        status,
        tested,
        observed: match (read, complete) {
            (None, _) => "exit-code",
            (_, true) => "report",
            _ => "none",
        },
        counts: complete.then_some(report.counts),
        failures,
        more,
    }
}

pub(super) fn code(status: &str) -> i32 {
    match status {
        "passed" | "caught" => 0,
        "not-caught" | "failed" | "exit-hides-failure" | "exit-without-failure" => 1,
        _ => 4,
    }
}
