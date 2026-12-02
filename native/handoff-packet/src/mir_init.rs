#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use handoff_packet::account_console;
use handoff_packet::init_plan::{apply_conversion, plan_for_host};
use handoff_packet::plugin_declaration::PLUGIN_JOBS;
use std::ffi::OsStr;
use std::io::{self, Write};
use std::path::Path;
use std::process::ExitCode;

const USAGE: &str = concat!(
    "usage: mir-init plan [<target>] [--provider-revision <40 or 64 hex>] [--json] [--except <job>]...\n",
    "       mir-init apply <target> [--except <job>]...\n",
);

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(error) => {
            let _ = writeln!(io::stderr(), "mir-init: {error}");
            ExitCode::FAILURE
        }
    }
}

fn usage_error() -> io::Result<ExitCode> {
    io::stderr().write_all(USAGE.as_bytes())?;
    Ok(ExitCode::from(2))
}

fn except_usage_error(reason: impl std::fmt::Display) -> io::Result<ExitCode> {
    writeln!(io::stderr(), "mir-init: --except: {reason}")?;
    usage_error()
}

fn run() -> io::Result<ExitCode> {
    let mut args = std::env::args_os().skip(1);
    let applying = match args.next().as_deref().and_then(OsStr::to_str) {
        Some("--help" | "-h") if args.next().is_none() => {
            io::stdout().write_all(USAGE.as_bytes())?;
            return Ok(ExitCode::SUCCESS);
        }
        Some("--version") if args.next().is_none() => {
            io::stdout().write_all(b"mir-init 0.1.0\n")?;
            return Ok(ExitCode::SUCCESS);
        }
        Some("apply") => true,
        Some("plan") => false,
        _ => return usage_error(),
    };

    let mut target = None;
    let mut provider_revision = None;
    let mut json = false;
    let mut except = Vec::new();
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--except") => {
                let Some(job) = args.next().and_then(|value| value.into_string().ok()) else {
                    return except_usage_error("expected a job name");
                };
                let Some(name) = PLUGIN_JOBS.into_iter().find(|&name| name == job) else {
                    return except_usage_error(format_args!(
                        "unknown job '{}'",
                        job.escape_debug()
                    ));
                };
                if except.contains(&name) {
                    return except_usage_error(format_args!("repeated job '{name}'"));
                }
                except.push(name);
                if except.len() == PLUGIN_JOBS.len() {
                    return except_usage_error("cannot except all jobs");
                }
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

    if applying {
        let Some(target) = target.as_deref() else {
            return usage_error();
        };
        return apply(Path::new(target), &except);
    }
    let target = target.as_deref().unwrap_or_else(|| OsStr::new("."));
    let result = plan_for_host(
        Path::new(target),
        provider_revision.as_deref(),
        &except,
        account_console::resolve().is_some(),
    );
    let mut stdout = io::stdout().lock();
    if json {
        let output = serde_json::to_string(&result).map_err(io::Error::other)?;
        writeln!(stdout, "{output}")?;
    } else {
        stdout.write_all(result.render_text().as_bytes())?;
    }
    stdout.flush()?;
    Ok(ExitCode::from(if result.is_blocked() { 3 } else { 0 }))
}

fn apply_error(message: impl std::fmt::Display, code: u8) -> io::Result<ExitCode> {
    let message = message.to_string().replace(['\r', '\n'], " ");
    writeln!(io::stderr(), "mir-init: apply: {message}")?;
    Ok(ExitCode::from(code))
}

fn apply(target: &Path, except: &[&str]) -> io::Result<ExitCode> {
    let result = plan_for_host(target, None, except, account_console::resolve().is_some());
    let Some(conversion) = result.conversion() else {
        let reason = result.blocked_reason().unwrap_or("unknown");
        return apply_error(format_args!("target is blocked ({reason})"), 3);
    };
    if result.git() != "root" {
        return apply_error(
            format_args!("{} is not the root of a Git work tree", target.display()),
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
            stdout.flush()?;
            return Ok(ExitCode::SUCCESS);
        }
        _ => {}
    }

    let execution = apply_conversion(target, conversion);
    let applied = match &execution {
        Ok(applied) => *applied,
        Err(error) => error.applied,
    };
    for operation in &conversion.operations[..applied] {
        writeln!(stdout, "applied: {} {}", operation.op, operation.path)?;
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
        return apply_error(error.cause, 1);
    }

    writeln!(stdout, "conversion: converted")?;
    for note in &conversion.notes {
        writeln!(stdout, "{note}")?;
    }
    writeln!(
        stdout,
        "host: plugin jobs of this project run only where `project-hooks capabilities` prints mir-project-hooks-plugin-v2"
    )?;
    stdout.flush()?;
    Ok(ExitCode::SUCCESS)
}
