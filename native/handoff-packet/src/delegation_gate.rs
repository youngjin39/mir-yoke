//! Standalone native delegation gate entrypoint.
#![forbid(unsafe_code)]
use handoff_packet::delegation_policy::{MALFORMED, PermissionSource, decide};
use std::{
    env,
    io::{self, Read, Write},
    path::Path,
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
    let (code, message) = if io::stdin().read_to_end(&mut input).is_ok() {
        decide(&input, Path::new(&project), PermissionSource::Direct).unwrap_or(MALFORMED)
    } else {
        MALFORMED
    };
    let code = if io::stderr().write_all(message.as_bytes()).is_err() {
        2
    } else {
        code
    };
    std::process::exit(i32::from(code));
}
