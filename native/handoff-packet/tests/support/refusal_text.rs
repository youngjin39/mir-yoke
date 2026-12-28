//! The records of `force_codex` hold the refusal of their day. Its second half named a dispatch of
//! `mir executor`, which has left the program: the refusal ends with the direct start of Codex.

const LEFT: &str = " or use 'mir executor execute --dispatch --dispatch-brief <brief.json> --background' (codex app-server)";

/// Whether a recorded hint is the command that left.
#[allow(dead_code)] // Only one of the readers has hints.
pub fn left(hint: &str) -> bool {
    LEFT.contains(hint)
}

/// The record as the refusal reads today. Only the clause that left is taken out.
pub fn current(record: &str) -> String {
    assert!(record.contains(LEFT), "the record names no dispatch");
    record.replace(LEFT, "")
}
