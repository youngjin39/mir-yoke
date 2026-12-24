//! What a person or an agent gets from `mir memory` for the name of a subject and for a
//! wrong argument, asked of the built console on a synthetic project.
#![cfg(unix)]
#![forbid(unsafe_code)]

#[path = "support/memory_readers.rs"]
#[allow(dead_code)]
mod memory_readers;

use memory_readers::Case;
use serde_json::{Value, json};

fn project(fixture: &str) -> (Value, Case) {
    let data: Value = serde_json::from_str(fixture).unwrap();
    let case = Case::new(&data, &json!({"wal": "closed"}), |_, _| ());
    (data, case)
}

fn none(failures: &[String]) {
    let count = failures.len();
    assert!(
        failures.is_empty(),
        "{count} wrong:\n{}",
        failures.join("\n")
    );
}

#[test]
fn a_fact_is_found_by_the_name_of_its_subject() {
    let (data, mut t) = project(include_str!("fixtures/memory-names.json"));
    let before = t.files();
    let mut failures = vec![];
    for case in data["cases"].as_array().unwrap() {
        let answer = t.run(&case["argv"]);
        if answer != case["answer"] {
            let (id, want) = (&case["id"], &case["answer"]);
            failures.push(format!("{id}: {answer}, not {want}"));
        }
    }
    none(&failures);
    assert!(t.files() == before, "a question wrote");
}

#[test]
fn an_argument_that_no_project_can_want_is_refused() {
    let (data, mut t) = project(include_str!("fixtures/memory-arguments.json"));
    let mut before = t.files();
    let mut failures = vec![];
    for case in data["refused"].as_array().unwrap() {
        let answer = t.run(&case[0]);
        let command = case[0][1].as_str().unwrap();
        let line = case[1].as_str().unwrap();
        let line = format!("\nmir memory {command}: error: argument {line}\n");
        let error = answer[2].as_str().unwrap();
        let usage = error.strip_suffix(&line);
        let usage = usage.is_some_and(|u| u.starts_with("usage: ") && !u.contains("error"));
        if answer[0] != 2 || answer[1] != "" || !usage {
            failures.push(format!("{}: {answer}, not {line:?}", case[0]));
        }
        let after = t.files();
        if after != before {
            failures.push(format!("{}: a refused command wrote", case[0]));
            before = after;
        }
    }
    none(&failures);
    for case in data["accepted"].as_array().unwrap() {
        assert_eq!(t.run(&case[0]), json!([0, case[1], ""]), "{}", case[0]);
    }
}
