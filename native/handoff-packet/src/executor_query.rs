//! The executor's commands and their routes. Exit 64 silently requests the Python reference.
#![forbid(unsafe_code)]
#![cfg_attr(
    not(test),
    deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)
)]

use std::ffi::OsString;
use std::io::{self, Write};
use std::path::Path;

mod executor_status;

fn emit_policy(result: Option<(String, String, i32)>) -> i32 {
    match result {
        Some((out, err, code)) => {
            #[cfg(windows)]
            let (out, err) = (out.replace('\n', "\r\n"), err.replace('\n', "\r\n"));
            if io::stdout().lock().write_all(out.as_bytes()).is_err()
                || io::stderr().lock().write_all(err.as_bytes()).is_err()
            {
                1
            } else {
                code
            }
        }
        None => {
            eprintln!("[mir policy] native policy environment unavailable; no routing result");
            2
        }
    }
}

#[cfg(unix)]
fn account_query(raw: &[OsString]) -> i32 {
    use handoff_packet::{account_executor, executor_policy_query};

    let [_, home, prefix, invoking, args @ ..] = raw else {
        return account_executor::scope_refusal();
    };
    if prefix != "--home-root" {
        return account_executor::scope_refusal();
    }
    if executor_status::command_word(args) == Some("sweep") {
        return handoff_packet::executor_sweep_cli::run_account(
            args,
            Path::new(home),
            Path::new(invoking),
        );
    }
    let child = args
        .first()
        .is_some_and(|arg| arg == account_executor::BACKGROUND_CHILD)
        && executor_status::command_word(&args[1..]) == Some("execute");
    if child {
        account_executor::verify_query_image(Path::new(home));
    }
    let Some(scope) = account_executor::Scope::from_prefix(Path::new(home), Path::new(invoking))
    else {
        return account_executor::scope_refusal();
    };
    let args = if child { &args[1..] } else { args };
    match executor_status::command_word(args) {
        Some("status" | "result" | "list-jobs" | "cancel") => {
            executor_status::run_account(args, &scope)
        }
        Some("policy-resolve") if executor_policy_query::account_streams_supported() => {
            emit_policy(Some(executor_policy_query::run_account(args, &scope)))
        }
        Some(action @ ("execute" | "resume")) => {
            handoff_packet::executor_process_unix::install_interrupts();
            let code = if action == "resume" {
                handoff_packet::executor_resume_cli::run_account(args, &scope)
            } else {
                handoff_packet::executor_execute::run_account(args, &scope, child)
            };
            let number = handoff_packet::executor_process_unix::interruption();
            if number != 0 { 128 + number } else { code }
        }
        Some("policy-resolve") => account_executor::compatibility("policy-resolve"),
        _ => {
            eprintln!("mir executor: expected a supported executor subcommand");
            2
        }
    }
}

fn main() {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--mir-warmup")) {
        return;
    }
    let raw: Vec<OsString> = std::env::args_os().skip(1).collect();
    #[cfg(unix)]
    if raw.first().is_some_and(|arg| arg == "--account-executor") {
        // Validate the invoking checkout and action scope even when a caller
        // passes this internal prefix directly.
        std::process::exit(account_query(&raw));
    }
    if raw.first().is_some_and(|value| value == "--home-root")
        && let Some(home) = raw.get(1)
        && executor_status::owns(&raw[2..])
    {
        let code = match std::env::current_dir() {
            Ok(cwd) => executor_status::run(&raw[2..], &cwd, Path::new(home)),
            Err(error) => executor_status::cwd_failure(error),
        };
        std::process::exit(code);
    }
    if raw.first().is_some_and(|value| value == "--home-root")
        && let Some(home) = raw.get(1)
        && handoff_packet::executor_execute::owns(&raw[2..])
    {
        #[cfg(unix)]
        handoff_packet::executor_process_unix::install_interrupts();
        let code = match std::env::current_dir() {
            Ok(cwd) => handoff_packet::executor_execute::run(&raw[2..], &cwd, Path::new(home)),
            Err(error) => executor_status::cwd_failure(error),
        };
        #[cfg(unix)]
        {
            let number = handoff_packet::executor_process_unix::interruption();
            if number != 0 {
                std::process::exit(128 + number);
            }
        }
        std::process::exit(code);
    }
    if raw.first().is_some_and(|value| value == "--home-root")
        && let Some(home) = raw.get(1)
    {
        let command = match raw.get(2).and_then(|s| s.to_str()) {
            Some("--jobs-db") => raw.get(4),
            Some(s) if s.starts_with("--jobs-db=") => raw.get(3),
            Some(s) if s.starts_with("--") && s.len() > 2 => {
                let (key, inline) = s.split_once('=').map_or((s, false), |(k, _)| (k, true));
                let command = raw.get(if inline { 3 } else { 4 });
                command.filter(|command| "--jobs-db".starts_with(key) && *command == "resume")
            }
            _ => raw.get(2),
        }
        .and_then(|s| s.to_str());
        if matches!(command, Some("execute" | "resume" | "sweep")) {
            let code = match std::env::current_dir() {
                Ok(cwd) => match command {
                    Some("execute") => {
                        handoff_packet::executor_execute::run(&raw[2..], &cwd, Path::new(home))
                    }
                    Some("resume") => {
                        handoff_packet::executor_resume_cli::run(&raw[2..], &cwd, Path::new(home))
                    }
                    Some("sweep") => {
                        handoff_packet::executor_sweep_cli::run(&raw[2..], &cwd, Path::new(home))
                    }
                    _ => handoff_packet::executor_protocol::decline("executor command routing"),
                },
                Err(_) => handoff_packet::executor_protocol::decline("executor cwd unavailable"),
            };
            std::process::exit(code);
        }
    }
    if raw.first().is_some_and(|s| s == "--home-root")
        && raw.get(2).is_some_and(|s| s == "policy-resolve")
    {
        let result = std::env::current_dir()
            .ok()
            .and_then(|cwd| handoff_packet::executor_policy_query::run(&raw[2..], &cwd));
        let code = emit_policy(result);
        std::process::exit(code);
    }
    // The queries and `cancel` went above: `owns` finds them behind every option.
    std::process::exit(handoff_packet::executor_protocol::decline(
        "query/cancel admission",
    ));
}
