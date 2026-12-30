//! The line ends of a capture. The reference was Python, whose standard streams wrote CR LF on
//! Windows. The programs here end every line of their output with LF on every system, so the text of a
//! captured stream counts with LF, and no capture is changed for it. A file is no stream: what a test
//! says about its line ends stays exact.
#![allow(dead_code)]
use serde_json::Value;

pub fn lf(captured: &str) -> String {
    captured.replace("\r\n", "\n")
}

/// The records with both streams as the programs write them.
pub fn streams(mut records: Vec<Value>) -> Vec<Value> {
    for record in &mut records {
        for stream in ["stdout", "stderr"] {
            if let Some(text) = record[stream].as_str() {
                record[stream] = lf(text).into();
            }
        }
    }
    records
}

#[test]
fn only_the_line_ends_of_the_streams_change() {
    let record = |stdout: &str| serde_json::json!({"argv": ["a\r\n"], "stdout": stdout, "stderr": "\u{2014}\n", "file": "b\r\n"});
    let captured = vec![record("usage: mir\r\n\r\n\\r\\n and \r\r\n")];
    assert_eq!(streams(captured), [record("usage: mir\n\n\\r\\n and \r\n")]);
}
