#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use handoff_packet::{LIMIT, handoff_hook, ontology_console};
use std::io::{self, Read, Write};
fn run() -> io::Result<i32> {
    let mut raw = Vec::new();
    io::stdin()
        .lock()
        .take((LIMIT + 1) as u64 * 4)
        .read_to_end(&mut raw)?;
    let answer = handoff_hook::answer(&raw, &ontology_console::pins)?;
    io::stderr().write_all(answer.stderr.as_bytes())?;
    io::stdout().write_all(answer.stdout.as_bytes())?;
    Ok(answer.status)
}
fn main() {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--mir-warmup")) {
        return;
    }
    std::process::exit(run().unwrap_or(0));
}
