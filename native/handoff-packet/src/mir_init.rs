#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use handoff_packet::init_plan::plan;
use std::ffi::OsStr;
use std::io::{self, Write};
use std::path::Path;
use std::process::ExitCode;

const USAGE: &str =
    "usage: mir-init plan [<target>] [--provider-revision <40 or 64 hex>] [--json]\n";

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

fn run() -> io::Result<ExitCode> {
    let mut args = std::env::args_os().skip(1);
    match args.next().as_deref().and_then(OsStr::to_str) {
        Some("--help" | "-h") if args.next().is_none() => {
            io::stdout().write_all(USAGE.as_bytes())?;
            return Ok(ExitCode::SUCCESS);
        }
        Some("--version") if args.next().is_none() => {
            io::stdout().write_all(b"mir-init 0.1.0\n")?;
            return Ok(ExitCode::SUCCESS);
        }
        Some("plan") => {}
        _ => return usage_error(),
    }

    let mut target = None;
    let mut provider_revision = None;
    let mut json = false;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--json") if !json => json = true,
            Some("--provider-revision") if provider_revision.is_none() => {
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

    let target = target.as_deref().unwrap_or_else(|| OsStr::new("."));
    let result = plan(Path::new(target), provider_revision.as_deref());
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
