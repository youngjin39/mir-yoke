//! Standalone native delegation gate entrypoint.
#![forbid(unsafe_code)]
use handoff_packet::delegation_policy::{MALFORMED, account_file, decide};
use std::{
    env,
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

fn main() {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--mir-warmup")) {
        return;
    }
    if env::args().nth(1).as_deref() == Some("--version") {
        println!("delegation-gate 0.1.0");
        return;
    }
    let project = env::var_os("CLAUDE_PROJECT_DIR")
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| ".".into());
    let mut input = Vec::new();
    // The variable names another file in the account file's place; the plugin hook ignores it.
    let account = || {
        env::var_os("MIR_SUB_AGENT_POLICY")
            .map(PathBuf::from)
            .filter(|named| named.is_file())
            .or_else(account_file)
    };
    let answer = if io::stdin().read_to_end(&mut input).is_ok() {
        decide(&input, Path::new(&project), account)
    } else {
        None
    }
    .unwrap_or_else(|| MALFORMED.into());
    let written = io::stdout()
        .write_all(answer.stdout.as_bytes())
        .and_then(|()| io::stderr().write_all(answer.stderr.as_bytes()));
    let code = if written.is_err() { 2 } else { answer.status };
    std::process::exit(i32::from(code));
}
