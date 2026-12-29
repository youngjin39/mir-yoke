//! `mir check docs`: does every path that the documents of a project name exist, and do its
//! decision records agree with each other and with their index. It changes nothing. Git lists
//! the documents, so what Git ignores is not read.
#![forbid(unsafe_code)]
mod decisions;
mod paths;

use super::{argparse, memory};
use crate::plugin_pre_tool_entry::read_harness_object;
use crate::project_policy::{Family, read_family};
use serde::Serialize;
use serde_json::{Map, Value};
use std::{
    collections::BTreeSet,
    ffi::OsString,
    fs,
    io::{self, Write},
    path::Path,
    process::{Command, Stdio},
};

const COMMANDS: [(&str, &str); 1] = [(
    "docs",
    "check the documents, the paths they name and the\ndecision records",
)];
const USAGE: &str = "usage: mir check docs [-h] [--json]\n";
const ABOUT: &str = "
Checks the project in the current directory and changes nothing:
  - every path that an instruction file or a document names exists;
  - decision records that replace each other say so on both sides, have a known
    status and stand in the index;
  - the memory map and the lessons are what the memory store holds (a warning);
  - no link leads to a file of one computer, a code span that starts with a
    folder of the project names something that exists, and a decision number in
    an instruction file has a record (warnings).
A path that Git ignores or that the Profile declares may be absent.

options:
  -h, --help            show this help message and exit
  --json                one JSON object instead of lines

exit codes: 0 nothing found, 1 findings, 2 the check could not run
";

/// The family `documents` of `harness/project-policy.json`.
pub(crate) const KEYS: [&str; 2] = ["check_paths", "memory_map_exclude"];

#[derive(Default)]
pub(crate) struct Settings {
    /// Further documents whose paths are checked like those of an instruction file.
    check_paths: Vec<String>,
    /// Documents that the memory map leaves out, by the start of their path.
    pub(crate) memory_map_exclude: Vec<String>,
}

/// The values of the family: lists of paths in the project.
pub(crate) fn decode(fields: &Map<String, Value>) -> Result<Settings, &'static str> {
    let inside = |path: &str| {
        let path = path.strip_suffix('/').unwrap_or(path);
        path.len() <= 255
            && !path.contains(['\\', '\0'])
            && path.split('/').all(|part| !matches!(part, "" | "." | ".."))
    };
    let list = |key: &str, reason| {
        let Some(value) = fields.get(key) else {
            return Ok(Vec::new());
        };
        let items = value.as_array().into_iter().flatten();
        let paths: Vec<_> = items
            .filter_map(|item| item.as_str().filter(|path| inside(path)))
            .map(str::to_owned)
            .collect();
        let whole = value.as_array().is_some_and(|all| all.len() == paths.len());
        whole.then_some(paths).ok_or(reason)
    };
    Ok(Settings {
        check_paths: list(KEYS[0], "invalid check_paths")?,
        memory_map_exclude: list(KEYS[1], "invalid memory_map_exclude")?,
    })
}

pub(crate) fn settings(root: &Path) -> Result<Settings, String> {
    let family = match read_harness_object(root, "project-policy.json") {
        Ok(bytes) => read_family(bytes.as_deref(), "documents", &KEYS, |f| decode(&f)),
        Err(reason) => Family::Invalid(reason),
    };
    match family {
        Family::Absent => Ok(Settings::default()),
        Family::Valid(settings) => Ok(settings),
        Family::Invalid(reason) => {
            Err(format!("harness/project-policy.json (documents): {reason}"))
        }
    }
}

/// One place that a person has to look at.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
struct Place {
    file: String,
    line: usize,
    rule: &'static str,
    message: String,
}

#[derive(Default, Serialize)]
pub struct Report {
    documents: usize,
    paths: usize,
    decisions: usize,
    findings: Vec<Place>,
    warnings: Vec<Place>,
    /// The instructions of the project with their text.
    #[serde(skip)]
    instructions: Vec<(String, String)>,
}

impl Report {
    fn warn(&mut self, file: &str, line: usize, rule: &'static str, message: String) {
        self.warnings.push(Place {
            file: file.to_owned(),
            line,
            rule,
            message,
        });
    }

    fn find(&mut self, file: &str, line: usize, rule: &'static str, message: String) {
        self.findings.push(Place {
            file: file.to_owned(),
            line,
            rule,
            message,
        });
    }

    fn text(&self) -> String {
        let mut text = String::new();
        for (places, kind) in [(&self.findings, ""), (&self.warnings, "warning: ")] {
            for at in places {
                let (file, line) = (&at.file, at.line);
                text += &format!("{file}:{line}: {kind}{}: {}\n", at.rule, at.message);
            }
        }
        let count = |n: usize, one: &str| format!("{n} {one}{}", if n == 1 { "" } else { "s" });
        text + &format!(
            "checked {}, {} and {}: {}, {}\n",
            count(self.documents, "document"),
            count(self.paths, "path"),
            count(self.decisions, "decision"),
            count(self.findings.len(), "finding"),
            count(self.warnings.len(), "warning"),
        )
    }
}

/// Runs Git in the project and gives its exit code and output. `input` goes to its standard
/// input from a second thread, because both pipes can be full.
fn git(root: &Path, args: &[&str], input: Vec<u8>) -> io::Result<(Option<i32>, Vec<u8>)> {
    let mut child = Command::new("git")
        .args(["--no-optional-locks", "-c", "core.fsmonitor=false"])
        .args(args)
        .current_dir(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let pipe = child.stdin.take();
    let writer = std::thread::spawn(move || pipe.map(|mut pipe| pipe.write_all(&input)));
    let output = child.wait_with_output()?;
    let _ = writer.join();
    Ok((output.status.code(), output.stdout))
}

/// The Markdown files of the project that are regular files, as Git spells them.
fn documents(root: &Path) -> Result<BTreeSet<String>, String> {
    let args = "ls-files -z --cached --others --exclude-standard -- *.md llms.txt";
    let args: Vec<_> = args.split(' ').collect();
    match git(root, &args, Vec::new()) {
        Ok((Some(0), out)) => Ok(out
            .split(|byte| *byte == 0)
            .filter_map(|name| std::str::from_utf8(name).ok())
            .filter(|name| fs::symlink_metadata(root.join(name)).is_ok_and(|m| m.is_file()))
            .map(str::to_owned)
            .collect()),
        Ok(_) => Err("Git does not list the files of this directory".into()),
        Err(error) => Err(format!("Git did not start: {error}")),
    }
}

/// The text of a file; a byte that is not UTF-8 is no reason to stop.
fn read(root: &Path, file: &str) -> Result<String, String> {
    let bytes = fs::read(root.join(file)).map_err(|error| format!("{file}: {error}"))?;
    Ok(String::from_utf8_lossy(&bytes).replace("\r\n", "\n"))
}

/// The two documents that the memory store writes, compared with what it would write now.
fn generated(root: &Path, settings: &Settings, report: &mut Report) -> Result<(), String> {
    let store = root.join(".mir/memory.db");
    if !store.is_file() {
        return Ok(());
    }
    for (file, target) in [
        ("docs/memory-map.md", "memory-map"),
        ("tasks/lessons.md", "lessons"),
    ] {
        if !root.join(file).is_file() {
            continue;
        }
        let text = read(root, file)?;
        let message = match memory::generated(&store, target, &settings.memory_map_exclude) {
            Ok(block) if text.contains(&block) => continue,
            Ok(_) => format!(
                "the memory store holds something else; write it again with `mir memory render --target {target} --output-path {file} --apply`"
            ),
            Err(error) => format!("not compared, the memory store cannot be read: {error}"),
        };
        let line = text.lines().position(|line| line == memory::START);
        report.warnings.push(Place {
            file: file.into(),
            line: line.map_or(1, |line| line + 1),
            rule: "old generated file",
            message,
        });
    }
    Ok(())
}

/// Everything but the comparison with the memory store. A project without documents gives an
/// empty report, and Git is not asked.
fn check(root: &Path, settings: &Settings) -> Result<Report, String> {
    let mut report = Report::default();
    let known = ["CLAUDE.md", "AGENTS.md", "README.md", "docs"];
    if known.iter().any(|name| root.join(name).exists()) {
        let documents = documents(root)?;
        paths::check(root, settings, &documents, &mut report)?;
        decisions::check(root, &documents, &mut report)?;
        report.findings.sort_unstable();
        report.warnings.sort_unstable();
    }
    Ok(report)
}

/// Why the merge gate stops for the documents, or nothing. The gate never opens the memory
/// store: an old generated file is only a warning.
pub fn refusal(root: &Path) -> Option<String> {
    match settings(root).and_then(|settings| check(root, &settings)) {
        Ok(report) if report.findings.is_empty() => None,
        Ok(report) => Some(format!(
            "the document check has findings ({}); `mir check docs` lists them",
            report.findings.len()
        )),
        Err(reason) => Some(format!("the documents could not be checked: {reason}")),
    }
}

/// The findings for a session that ends, each with its file and as its line; nothing in a project
/// without a document. As for the gate, the memory store stays closed.
pub(crate) fn findings(root: &Path) -> Result<Option<Vec<(String, String)>>, String> {
    let report = check(root, &settings(root)?)?;
    let lines = report.findings.into_iter().map(|at| {
        let line = format!("{}:{}: {}: {}", at.file, at.line, at.rule, at.message);
        (at.file, line)
    });
    Ok((report.documents > 0).then(|| lines.collect()))
}

fn docs() -> Result<Report, String> {
    let root = std::env::current_dir().map_err(|error| error.to_string())?;
    let settings = settings(&root)?;
    let mut report = check(&root, &settings)?;
    if report.documents == 0 {
        return Err("no document here; start it in the root of a project".into());
    }
    generated(&root, &settings, &mut report)?;
    Ok(report)
}

pub fn console(args: &[OsString]) -> i32 {
    let args: Vec<_> = args.iter().map(|arg| arg.to_string_lossy()).collect();
    let args: Vec<_> = args.iter().map(AsRef::as_ref).collect();
    let (code, text) = match args[..] {
        ["-h" | "--help"] => {
            let names = argparse::names(&COMMANDS, ",");
            let help = argparse::parent_help(&COMMANDS);
            (0, format!("usage: mir check [-h] {{{names}}} ...\n{help}"))
        }
        ["docs", "-h" | "--help"] => (0, format!("{USAGE}{ABOUT}")),
        ["docs"] | ["docs", "--json"] => match docs() {
            Ok(report) => {
                let json = || serde_json::to_string(&report).unwrap_or_default() + "\n";
                let text = if args.len() == 2 {
                    json()
                } else {
                    report.text()
                };
                (i32::from(!report.findings.is_empty()), text)
            }
            Err(reason) => {
                eprintln!("mir check docs: {reason}");
                return 2;
            }
        },
        _ => {
            eprint!("{USAGE}");
            return 2;
        }
    };
    match io::stdout().write_all(text.as_bytes()) {
        Ok(()) => code,
        Err(_) => 2,
    }
}
