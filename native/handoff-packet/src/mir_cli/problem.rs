//! `mir problem`: an agent reports a Mir part that fails or misleads, as one line of the hook log of
//! its project. The centre collects the lines; nothing is sent from here.
use crate::{invocation_log, plugin_pre_tool_entry::plugin_project};
use std::{ffi::OsString, fs};

const USAGE: &str = "usage: mir problem --about <subject> \"<sentence>\"\n       mir problem --last-refusal \"<why it was wrong>\"\n";
const HELP: &str = "\nReports a Mir part that failed or misled you, as one line of the hook log of this project.\n\n  \
<subject>       a name of a-z 0-9 . _ : - such as mir-context-pull\n  \
--last-refusal  the subject is the last refusal of the guard\n";
const MAX_SUBJECT: usize = 60;
const MAX_SENTENCE: usize = 300;

enum Subject {
    About(String),
    LastRefusal,
}

/// The subject and the sentence as they were given; `None` for a call of another form.
fn parse(args: &[OsString]) -> Option<(Subject, String)> {
    let mut subject = None;
    let mut sentence = None;
    let mut options = true;
    let mut args = args.iter().map(|arg| arg.to_string_lossy());
    while let Some(arg) = args.next() {
        let given = if options && arg == "--" {
            options = false;
            continue;
        } else if options && arg == "--about" {
            Subject::About(args.next()?.into_owned())
        } else if options && let Some(name) = arg.strip_prefix("--about=") {
            Subject::About(name.to_owned())
        } else if options && arg == "--last-refusal" {
            Subject::LastRefusal
        } else if options && arg.starts_with("--") || sentence.is_some() {
            return None;
        } else {
            sentence = Some(arg.into_owned());
            continue;
        };
        if subject.replace(given).is_some() {
            return None;
        }
    }
    Some((subject?, sentence?))
}

/// One line without control characters, and whether its end was cut off.
fn one_line(sentence: &str) -> (String, bool) {
    let breaks = |c: char| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}');
    let text = sentence.replace(breaks, " ");
    let text = text.trim();
    let kept: String = text.chars().take(MAX_SENTENCE).collect();
    let cut = kept.len() < text.len();
    (kept, cut)
}

/// `refusal:<reason>` is the class that `--last-refusal` finds: for a guard with a log of its own.
fn report_class(subject: &str) -> Option<String> {
    let name = subject.to_lowercase();
    let allowed = |c: char| {
        c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | ':' | '-')
    };
    ((1..=MAX_SUBJECT).contains(&name.len()) && name.chars().all(allowed)).then(|| {
        match name.strip_prefix("refusal:") {
            Some(reason) if !reason.is_empty() => name,
            _ => format!("report:{name}"),
        }
    })
}

fn record(args: &[OsString]) -> Result<String, (i32, String)> {
    let usage = |line: &str| (2, format!("mir problem: {line}\n{USAGE}"));
    let (subject, sentence) =
        parse(args).ok_or_else(|| usage("name one subject and one quoted sentence"))?;
    let about = match subject {
        Subject::About(name) => Some(report_class(&name).ok_or_else(|| {
            usage(&format!(
                "a subject has 1 to {MAX_SUBJECT} of the characters a-z 0-9 . _ : -"
            ))
        })?),
        Subject::LastRefusal => None,
    };
    let (sentence, cut) = one_line(&sentence);
    if sentence.is_empty() {
        return Err(usage("the sentence is empty"));
    }

    let failed = |line: String| (1, format!("mir problem: {line}\n"));
    let project = plugin_project().ok_or_else(|| failed("no project: not in a Git tree".into()))?;
    if let Some((path, kind)) = invocation_log::path_error(&project) {
        return Err(failed(format!("refused: {path} is not a plain {kind}")));
    }
    if fs::symlink_metadata(project.join(".mir")).is_err() {
        return Err(failed("the project has no folder .mir".into()));
    }
    let refusal = || {
        Some(format!(
            "refusal:{}",
            invocation_log::last_refusal(&project)?
        ))
    };
    let class = about.or_else(refusal).ok_or_else(|| {
        failed("the log of this project names no refusal; use --about <subject>".into())
    })?;
    invocation_log::problem(&project, &class, &sentence)
        .map_err(|error| failed(format!("the report was not recorded: {error}")))?;
    let cut = if cut {
        format!("; the sentence was cut to {MAX_SENTENCE} characters")
    } else {
        String::new()
    };
    Ok(format!(
        "mir problem: recorded as {class}; the centre collects it{cut}\n"
    ))
}

pub fn console(args: &[OsString]) -> (i32, String, String) {
    if args
        .first()
        .is_some_and(|arg| arg == "--help" || arg == "-h")
    {
        return (0, format!("{USAGE}{HELP}"), String::new());
    }
    match record(args) {
        Ok(line) => (0, line, String::new()),
        Err((status, message)) => (status, String::new(), message),
    }
}
