#![forbid(unsafe_code)]
use std::io::{self, Write};
fn main() -> io::Result<()> {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--mir-warmup")) {
        return Ok(());
    }
    let eol = if cfg!(windows) { "\r\n" } else { "\n" };
    write!(
        io::stdout(),
        "Done only when every request-matrix cell has evidence that still covers the final state, otherwise report N/M and the open cells. Method, when it helps: runtime-continuity skill, references/default-work-method.md. Handoffs: see ontology Handoff. A Mir tool, hook or instruction that fails or misleads: mir problem --about <tool> \"<one sentence>\".{eol}"
    )
}
