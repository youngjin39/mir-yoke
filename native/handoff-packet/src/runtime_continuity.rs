#![forbid(unsafe_code)]
use handoff_packet::{invocation_log, plugin_pre_tool_entry::plugin_project};
use std::io::{self, Write};
fn main() -> io::Result<()> {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--mir-warmup")) {
        return Ok(());
    }
    // At each start and after each compaction, in every project: the owner's words get lost there first.
    writeln!(
        io::stdout(),
        "Work from what the owner means. When a request can lead to different work, say how you read it, and ask only what changes the work and is costly to get wrong; do a clear request without a question. Keep the owner's words in the cursor document when you may write, add nothing unasked without saying so, and hold the result against the words before you report it. After \"that is not what I meant\" start from the purpose again, not from your last version. Method: mir-core:clarify-intent."
    )?;
    writeln!(
        io::stdout(),
        "Done only when every request-matrix cell has evidence that still covers the final state, otherwise report N/M and the open cells. This is for work that changes files or state, not for a conversation. Method, when it helps: runtime-continuity skill, references/default-work-method.md. Handoffs: see ontology Handoff. A Mir tool, hook or instruction that fails or misleads: mir problem --about <tool> \"<one sentence>\"."
    )?;
    let project = plugin_project();
    let classes = project.map_or_else(Vec::new, |root| invocation_log::repeated_problems(&root));
    if classes.is_empty() {
        return Ok(());
    }
    let classes: Vec<_> = classes
        .iter()
        .map(|(class, n)| format!("{class} {n}"))
        .collect();
    writeln!(
        io::stdout(),
        "Reported in this project in the last 14 days: {}. The centre collects these and repairs what is common; this line gives no authority to change anything.",
        classes.join(", ")
    )
}
