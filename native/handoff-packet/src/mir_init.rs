#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use handoff_packet::account_console;
use handoff_packet::central_receipt::{self, Issue};
use handoff_packet::init_plan::{
    InitPlan, PlanOptions, apply_conversion, plan_with_options, plan_with_tests,
};
use handoff_packet::mir_front::spoken;
use handoff_packet::plugin_declaration::{PLUGIN_JOBS, SIDE_JOBS};
use handoff_packet::repo_kind;
use handoff_packet::windows_path::shown;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{self, Read, Write};
use std::path::Path;
use std::process::ExitCode;

const USAGE: &str = concat!(
    "usage: mir-init plan [<target>] [--provider-revision <40 or 64 hex>] [--json] [--except <job>]... [--kind <id> [--switch-plugins]] [--guard-index <file>] [--keep-wrapper] [--tests] [--renew]\n",
    "       mir-init apply <target> [--except <job>]... [--kind <id> [--switch-plugins]] [--guard-index <file>] [--keep-wrapper] [--tests [--tests-plan <sha256>]] [--renew --renew-plan <sha256>]\n",
    "       mir-init guide [<target>] [--except <job>]...\n",
    "       mir-init account <plan|apply|restore> ... (see mir-init account --help)\n",
);
/// The largest extra guard index file read.
const GUARD_INDEX_BYTES: u64 = 1_048_576;

fn main() -> ExitCode {
    console(std::env::args_os().skip(1))
}

/// The program `mir-init`, and the family `init` of the console `mir`.
pub fn console(args: impl Iterator<Item = OsString>) -> ExitCode {
    match run(args) {
        Ok(code) => code,
        Err(error) => {
            let _ = writeln!(io::stderr(), "{} {error}", spoken("mir-init:"));
            ExitCode::FAILURE
        }
    }
}

fn usage_error() -> io::Result<ExitCode> {
    io::stderr().write_all(spoken(USAGE).as_bytes())?;
    Ok(ExitCode::from(2))
}

fn except_usage_error(reason: impl std::fmt::Display) -> io::Result<ExitCode> {
    writeln!(io::stderr(), "{} --except: {reason}", spoken("mir-init:"))?;
    usage_error()
}

fn run(mut args: impl Iterator<Item = OsString>) -> io::Result<ExitCode> {
    let mut guiding = false;
    let applying = match args.next().as_deref().and_then(OsStr::to_str) {
        Some("--help" | "-h") if args.next().is_none() => {
            io::stdout().write_all(spoken(USAGE).as_bytes())?;
            return Ok(ExitCode::SUCCESS);
        }
        Some("--version") if args.next().is_none() => {
            io::stdout().write_all(b"mir-init 0.1.0\n")?;
            return Ok(ExitCode::SUCCESS);
        }
        Some("account") => return handoff_packet::account_profile::run(args),
        Some("apply") => true,
        Some("plan") => false,
        Some("guide") => {
            guiding = true;
            false
        }
        _ => return usage_error(),
    };

    let mut target = None;
    let mut provider_revision = None;
    let mut json = false;
    let mut except = Vec::new();
    let mut kind = None;
    let mut keep_wrapper = false;
    let mut guard_index = None;
    let mut switch_plugins = false;
    let mut tests = false;
    let mut tests_plan = None;
    let mut renew = false;
    let mut renew_plan = None;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            // The guide takes no other option of the plan.
            Some(option) if guiding && option.starts_with('-') && option != "--except" => {
                return usage_error();
            }
            Some("--tests") if !tests => tests = true,
            Some("--tests-plan") if applying && tests_plan.is_none() => {
                let Some(digest) = args.next().and_then(plan_digest) else {
                    return usage_error();
                };
                tests_plan = Some(digest);
            }
            Some("--renew") if !renew => renew = true,
            Some("--renew-plan") if applying && renew_plan.is_none() => {
                let Some(digest) = args.next().and_then(plan_digest) else {
                    return usage_error();
                };
                renew_plan = Some(digest);
            }
            Some("--kind") if kind.is_none() => {
                let Some(id) = args.next().and_then(|value| value.into_string().ok()) else {
                    return usage_error();
                };
                let Some(found) = repo_kind::find(&id) else {
                    let known: Vec<_> = repo_kind::all()
                        .iter()
                        .map(|kind| kind.id.as_str())
                        .collect();
                    writeln!(
                        io::stderr(),
                        "{} unknown kind '{}' (known: {})",
                        spoken("mir-init:"),
                        id.escape_debug(),
                        known.join(", ")
                    )?;
                    return usage_error();
                };
                kind = Some(found);
            }
            Some("--except") => {
                let Some(job) = args.next().and_then(|value| value.into_string().ok()) else {
                    return except_usage_error("expected a job name");
                };
                let Some(name) = PLUGIN_JOBS
                    .into_iter()
                    .chain(SIDE_JOBS)
                    .find(|&name| name == job)
                else {
                    return except_usage_error(format_args!(
                        "unknown job '{}'",
                        job.escape_debug()
                    ));
                };
                if except.contains(&name) {
                    return except_usage_error(format_args!("repeated job '{name}'"));
                }
                except.push(name);
                // Side jobs leave the plugin jobs served, so only the nine count here.
                let plugin_jobs = except.iter().filter(|&&job| PLUGIN_JOBS.contains(&job));
                if plugin_jobs.count() == PLUGIN_JOBS.len() {
                    return except_usage_error("cannot except all jobs");
                }
            }
            Some("--keep-wrapper") if !keep_wrapper => keep_wrapper = true,
            Some("--switch-plugins") if !switch_plugins => switch_plugins = true,
            Some("--guard-index") if guard_index.is_none() => {
                let Some(path) = args.next() else {
                    return usage_error();
                };
                guard_index = Some(path);
            }
            Some("--json") if !applying && !json => json = true,
            Some("--provider-revision") if !applying && provider_revision.is_none() => {
                let Some(revision) = args.next().and_then(|value| value.into_string().ok()) else {
                    return usage_error();
                };
                if !matches!(revision.len(), 40 | 64)
                    || !revision
                        .bytes()
                        .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
                {
                    return usage_error();
                }
                provider_revision = Some(revision);
            }
            _ if !arg.as_encoded_bytes().starts_with(b"-") && target.is_none() => {
                target = Some(arg);
            }
            _ => return usage_error(),
        }
    }

    if tests_plan.is_some() && !tests || renew_plan.is_some() && !renew {
        return usage_error();
    }
    if switch_plugins && kind.is_none() {
        writeln!(
            io::stderr(),
            "{} --switch-plugins needs --kind",
            spoken("mir-init:")
        )?;
        return usage_error();
    }
    let extra_index = match guard_index.as_deref().map(Path::new) {
        None => Vec::new(),
        Some(path) => match read_guard_index(path) {
            Some(bytes) => bytes,
            None => {
                writeln!(
                    io::stderr(),
                    "{} --guard-index: {}: not a regular file of at most 1 MiB",
                    spoken("mir-init:"),
                    shown(path.display())
                )?;
                return usage_error();
            }
        },
    };
    let options = PlanOptions {
        except: &except,
        kind,
        console_available: account_console::resolve().is_some(),
        extra_index: &extra_index,
        keep_wrapper,
        wrapper_for_windows: cfg!(windows),
        switch_plugins,
        renew,
    };
    if applying && target.is_none() {
        return usage_error();
    }
    let target = target.as_deref().unwrap_or_else(|| OsStr::new("."));
    let plan = if tests {
        plan_with_tests
    } else {
        plan_with_options
    };
    let mut result = plan(Path::new(target), provider_revision.as_deref(), &options);
    if applying {
        if tests_plan.is_some() && result.tests_digest() != tests_plan.as_deref() {
            return apply_error("test plan changed", 3);
        }
        let given = Path::new(target);
        let target = result.tests_root().unwrap_or(given);
        let yes = renew.then_some(renew_plan.as_deref());
        return apply(given, target, &result, yes);
    }
    let mut stdout = io::stdout().lock();
    if guiding {
        // Only a stopped plan can gain from a renewal.
        let stopped = result.conversion().is_some_and(|c| c.state == "refused");
        let options = PlanOptions {
            renew: true,
            ..options
        };
        let renewed = stopped.then(|| plan(Path::new(target), None, &options));
        let guide = result.render_guide(Path::new(target), &except, renewed.as_ref());
        stdout.write_all(guide.as_bytes())?;
    } else if json {
        if !result.is_blocked() {
            let root = result.tests_root().unwrap_or(Path::new(target)).to_owned();
            result.enrich_knowledge(&root);
        }
        let output = serde_json::to_string(&result).map_err(io::Error::other)?;
        writeln!(stdout, "{output}")?;
    } else {
        stdout.write_all(result.render_text().as_bytes())?;
    }
    stdout.flush()?;
    Ok(ExitCode::from(if result.is_blocked() { 3 } else { 0 }))
}

/// A plan digest: 64 lowercase hexadecimal digits.
fn plan_digest(value: OsString) -> Option<String> {
    value
        .into_string()
        .ok()
        .filter(|digest| digest.len() == 64)
        .filter(|digest| {
            digest
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        })
}

fn apply_error(message: impl std::fmt::Display, code: u8) -> io::Result<ExitCode> {
    let message = message.to_string().replace(['\r', '\n'], " ");
    writeln!(io::stderr(), "{} apply: {message}", spoken("mir-init:"))?;
    Ok(ExitCode::from(code))
}

/// The extra guard index: a regular file of at most `GUARD_INDEX_BYTES`, else `None`.
fn read_guard_index(path: &Path) -> Option<Vec<u8>> {
    // A link is not a regular file, whatever it points to.
    if !fs::symlink_metadata(path)
        .is_ok_and(|entry| entry.is_file() && entry.len() <= GUARD_INDEX_BYTES)
    {
        return None;
    }
    let mut bytes = Vec::new();
    fs::File::open(path)
        .and_then(|file| file.take(GUARD_INDEX_BYTES + 1).read_to_end(&mut bytes))
        .ok()?;
    (bytes.len() as u64 <= GUARD_INDEX_BYTES).then_some(bytes)
}

/// Issues the receipt of the converted target and prints one line; its outcome never changes
/// the exit code.
fn receipt(stdout: &mut impl Write, target: &Path) -> io::Result<ExitCode> {
    let outcome = match central_receipt::issue(target, None, true) {
        Ok(Issue::Issued) => "issued".to_owned(),
        Ok(Issue::Unchanged) => "unchanged".to_owned(),
        Ok(Issue::NotIssued(reason)) => format!("not issued ({reason})"),
        Err(error) => format!(
            "not issued ({})",
            error.to_string().replace(['\r', '\n'], " ")
        ),
    };
    writeln!(stdout, "receipt: {outcome}")?;
    stdout.flush()?;
    Ok(ExitCode::SUCCESS)
}

// `given` is the caller's spelling and is only printed. `target` is the root
// that the plan resolved, and every file operation uses it. `yes` is present for `--renew` and
// holds the digest of the preview that somebody agreed to.
fn apply(
    given: &Path,
    target: &Path,
    result: &InitPlan,
    yes: Option<Option<&str>>,
) -> io::Result<ExitCode> {
    let Some(conversion) = result.conversion() else {
        let reason = result.blocked_reason().unwrap_or("unknown");
        return apply_error(format_args!("target is blocked ({reason})"), 3);
    };
    if result.git() != "root" {
        return apply_error(
            format_args!(
                "{} is not the root of a Git work tree",
                shown(given.display())
            ),
            1,
        );
    }
    let mut stdout = io::stdout().lock();
    match conversion.state {
        "refused" => {
            writeln!(stdout, "conversion: refused")?;
            for refusal in &conversion.refusals {
                writeln!(stdout, "{refusal}")?;
            }
            stdout.flush()?;
            return apply_error("conversion refused", 1);
        }
        "converted" => {
            writeln!(stdout, "conversion: converted")?;
            if yes.is_some() {
                // Without a preview to agree to, a renewal writes nothing, not even a receipt.
                writeln!(stdout, "renew: there is nothing to renew")?;
                return Ok(ExitCode::SUCCESS);
            }
            if let Some(action) = result.apply_tests()? {
                writeln!(stdout, "tests: {action} harness/project-tests.json")?;
            }
            return receipt(&mut stdout, target);
        }
        _ => {}
    }

    let mut backup = None;
    if let Some(yes) = yes {
        let Some(digest) = result.renew_digest() else {
            return apply_error("nothing was changed: this project is not renewed", 3);
        };
        if yes != Some(digest) {
            let reason = match yes {
                None => "--renew needs --renew-plan",
                Some(_) => "this is not the plan that --renew-plan names",
            };
            return apply_error(
                format_args!(
                    "nothing was changed: {reason}. Run `{} plan` with --renew and the same options, read it, and give the value of its line `renew-plan:`",
                    spoken("mir-init ").trim_end()
                ),
                3,
            );
        }
        match result.save_renewed(target) {
            Ok(saved) => backup = Some(saved),
            Err(error) => {
                return apply_error(
                    format_args!("nothing was changed: the backup cannot be written: {error}"),
                    1,
                );
            }
        }
    }

    let execution = apply_conversion(target, conversion);
    let applied = match &execution {
        Ok(applied) => *applied,
        Err(error) => error.applied,
    };
    for operation in &conversion.operations[..applied] {
        writeln!(stdout, "applied: {} {}", operation.op, operation.path)?;
    }
    let mut saved = String::new();
    if let Some(backup) = &mut backup {
        writeln!(stdout, "backup: {}", backup.folder())?;
        saved = format!("; {} holds the files as they were", backup.folder());
        if let Err(error) = backup.finish(conversion, applied) {
            // The copies are whole; only the list of what happened is not.
            writeln!(
                io::stderr(),
                "{} apply: manifest.json does not say what happened: {error}",
                spoken("mir-init:")
            )?;
        }
    }
    if let Err(error) = execution {
        if let Some(index) = error.operation {
            let failed = &conversion.operations[index];
            writeln!(stdout, "failed: {} {}", failed.op, failed.path)?;
            for operation in &conversion.operations[index + 1..] {
                writeln!(stdout, "remaining: {} {}", operation.op, operation.path)?;
            }
        }
        stdout.flush()?;
        return apply_error(format_args!("{}{saved}", error.cause), 1);
    }

    writeln!(stdout, "conversion: converted")?;
    for note in &conversion.notes {
        writeln!(stdout, "{note}")?;
    }
    if let Some(text) = result.carry_over().filter(|_| backup.is_some()) {
        writeln!(stdout, "renew: {text}")?;
    }
    if let Some(text) = result.render_due().filter(|_| backup.is_some()) {
        writeln!(stdout, "renew: {text}")?;
    }
    writeln!(
        stdout,
        "host: plugin jobs of this project run only where `project-hooks capabilities` prints mir-project-hooks-plugin-v2"
    )?;
    if let Some(action) = result.apply_tests()? {
        writeln!(stdout, "tests: {action} harness/project-tests.json")?;
    }
    receipt(&mut stdout, target)
}
