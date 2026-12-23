#![cfg(unix)]
#![forbid(unsafe_code)]

#[path = "support/memory_readers.rs"]
#[allow(dead_code)]
mod memory_readers;

use handoff_packet::mir_core::memory::{external_store::ExternalStore, store, vector_index};
use memory_readers::Case;
use serde_json::{Value, json};

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/move/n.json")).unwrap()
}

/// The old provider's answers on a store whose facts have empty columns.
#[test]
fn a_fact_without_text_is_answered_as_before() {
    Case::check_states(&fixture(), |_, _| ());
}

/// The console opens the store with its linked sqlite-vec, also when it has vectors.
#[test]
fn doctor_reports_the_extension_of_the_opened_store() {
    let mut t = Case::new(&fixture(), &json!({}), |_, _| ());
    let options = store::ConnectOptions {
        timeout: None,
        vec_loading: store::VecLoading::Bundled,
    };
    let c = store::connect(&t.db, options).unwrap();
    ExternalStore::new(&c, &|| "2026-11-15T00:00:00Z".into()).unwrap();
    vector_index::upsert_vector(&c.conn, 1, &[0.5; 1024], 1024, "external_chunks_vec").unwrap();
    drop(c);
    let before = t.files();
    let answer = t.run(&json!(["memory", "doctor", "--json"]));
    let report: Value = serde_json::from_str(answer[1].as_str().unwrap()).unwrap();
    let extension = &report["vector"]["sqlite_vec"];
    let integrity = &report["memory"]["integrity"];
    let actual = json!([answer[0], answer[2], extension, integrity]);
    assert_eq!(actual, json!([1, "", "available", "ok"]), "{report}");
    assert!(t.files() == before, "doctor changed a file");
}
