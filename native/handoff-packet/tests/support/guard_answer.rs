//! What a guard answers and logs beyond the frozen records, which are older. A record keeps its
//! bytes: its reader takes the additions off before it compares. `invocation_log.rs` tests them.
#![allow(dead_code)] // Not every reader has a log and an answer.

/// The last line of a refusal of the policy.
pub const HINT: &str = "If this refusal is wrong: mir problem --last-refusal \"<why>\"\n";

pub fn without_hint(stderr: &str) -> &str {
    stderr.strip_suffix(HINT).unwrap_or(stderr)
}

/// Lines of the hook log without the keys `use` and `reason`.
pub fn without_keys(rows: &str) -> String {
    static KEYS: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r#"("duration_ms":[0-9]+)(,"use":\["[a-z0-9:_",-]+"\])?(,"reason":"[a-z0-9-]{1,40}")?\}"#,
        )
        .unwrap()
    });
    KEYS.replace_all(rows, "$1}").into_owned()
}
