#![cfg(unix)]
#![forbid(unsafe_code)]

#[path = "support/fact_vectors.rs"]
mod fact_vectors;
#[path = "support/memory_readers.rs"]
#[allow(dead_code)]
mod memory_readers;

use fact_vectors::{Service, answer, axis, configure, open, seed, vector};
use handoff_packet::mir_core::memory::store::MemoryMode;
use memory_readers::Case;
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{fs, sync::mpsc::channel};

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/move/g1.json")).unwrap()
}

/// The project in this state. An older vector lies on the first axis, where no text does.
fn case(state: &Value, service: &Service) -> Case {
    let data = fixture();
    let t = Case::new(&data, state, |_, _| ());
    configure(&t, &data, &service.url, "synthetic-v1");
    if let Some(ids) = state["vectors"].as_array() {
        let old = |id: &Value| (id.as_i64().unwrap(), vector(&[1.0]));
        seed(
            &t,
            &ids.iter().map(old).collect::<Vec<_>>(),
            &state["encoder"],
        );
    }
    if let Some(sql) = state["after"].as_str() {
        open(&t).conn.execute_batch(sql).unwrap();
    }
    t
}

fn argv(state: &Value, more: &[&str]) -> Value {
    let mut argv = vec![json!("memory"), json!("backfill-vec")];
    argv.extend(state["argv"].as_array().into_iter().flatten().cloned());
    argv.extend(more.iter().map(|arg| json!(arg)));
    json!(argv)
}

/// The recorded encoder, the facts with a vector, those of them with the vector of their
/// own text, and the stamped facts.
fn stored(t: &Case) -> Value {
    let c = open(t).conn;
    let text = |sql: &str| c.query_row(sql, [], |r| r.get::<_, Option<String>>(0));
    let encoder =
        text("SELECT max(value) FROM external_store_meta WHERE key='facts_embedding_fingerprint'");
    let ids = |sql: &str| {
        let mut statement = c.prepare(sql).unwrap();
        let rows = statement.query_map([], |r| r.get::<_, i64>(0)).unwrap();
        rows.collect::<Result<Vec<_>, _>>().unwrap()
    };
    let stamped = ids("SELECT id FROM facts WHERE vec_indexed_at IS NOT NULL ORDER BY id");
    if !c.table_exists(None, "facts_vec").unwrap() {
        return json!([encoder.unwrap(), null, null, stamped]);
    }
    let vectors = ids("SELECT rowid FROM facts_vec ORDER BY rowid");
    let mut own = vectors.clone();
    own.retain(|id| {
        let sql = "SELECT object_literal FROM facts WHERE id=?";
        let literal: String = c.query_row(sql, [id], |r| r.get(0)).unwrap();
        let sql = "SELECT vec_distance_l2(embedding,?) < 0.001 FROM facts_vec WHERE rowid=?";
        let axis = json!(axis(&literal)).to_string();
        c.query_row(sql, (axis, id), |r| r.get(0)).unwrap()
    });
    json!([encoder.unwrap(), vectors, own, stamped])
}

#[test]
fn backfill_preview_has_counts_and_no_requests() {
    let service = Service::plain();
    for state in fixture()["states"].as_array().unwrap() {
        let mut t = case(state, &service);
        let before = t.files();
        let out = t.run(&argv(state, &["--dry-run"]));
        assert_eq!(out, json!([0, state["preview"], ""]), "{}", state["id"]);
        assert!(t.files() == before, "{}: a preview wrote", state["id"]);
        assert_eq!(service.requests(), json!([]), "{}", state["id"]);
    }
}

#[test]
fn a_run_stores_what_its_preview_counts_and_the_next_one_only_the_rest() {
    let service = Service::plain();
    for state in fixture()["states"].as_array().unwrap() {
        let id = &state["id"];
        let t = case(state, &service);
        let out = t.run(&argv(state, &[]));
        assert_eq!(out, json!([0, state["line"], ""]), "{id}");
        assert_eq!(service.requests(), state["requests"], "{id}");
        assert_eq!(stored(&t), state["stored"], "{id}");
        if state["again"].is_null() {
            continue;
        }
        let out = t.run(&argv(state, &[]));
        assert_eq!(out, json!([0, state["again"]["line"], ""]), "{id}: again");
        assert_eq!(service.requests(), state["again"]["requests"], "{id}");
    }
}

#[test]
fn a_failed_batch_leaves_the_committed_ones() {
    for row in fixture()["faults"].as_array().unwrap() {
        let (id, at) = (&row["id"], row["at"].as_u64().unwrap() as usize);
        let fault = row["fault"].as_str().unwrap().to_owned();
        let service = Service::new(move |i, texts| {
            let fault = if i == at { fault.as_str() } else { "" };
            answer(fault, texts, axis)
        });
        let t = case(row, &service);
        let mut out = t.run(&argv(row, &["--batch-size", "1"]));
        out[2] = json!(out[2].as_str().unwrap().replace(&service.url, "@URL@"));
        assert_eq!(out, row["out"], "{id}");
        assert_eq!(stored(&t), row["stored"], "{id}");
        let out = t.run(&argv(row, &[]));
        assert_eq!(out, json!([0, row["again"], ""]), "{id}: again");
        assert_eq!(
            stored(&t),
            json!(["synthetic-v1", [1, 2, 3], [1, 2, 3], [1, 2, 3]])
        );
    }
}

/// The third fact cannot be stamped, so the whole batch fails after the replacement.
#[test]
fn a_batch_is_stored_whole_or_not_at_all() {
    let (data, service) = (fixture(), Service::plain());
    let row = &data["half"];
    let t = case(row, &service);
    assert_eq!(t.run(&argv(row, &[])), row["out"]);
    assert_eq!(stored(&t), row["stored"]);
}

/// While the service works, a reader and a writer finish, and a fact is retired.
#[test]
fn others_work_while_the_service_does() {
    let data = fixture();
    let (send, seen) = channel();
    let (give, take) = channel::<(Vec<std::process::Command>, std::path::PathBuf)>();
    let service = Service::new(move |i, texts| {
        if i == 1 {
            let (others, db) = take.recv().unwrap();
            for mut other in others {
                send.send(other.output().unwrap()).unwrap();
            }
            let retire = "UPDATE facts SET status='superseded' WHERE id=2";
            Connection::open(db).unwrap().execute_batch(retire).unwrap();
        }
        answer("", texts, axis)
    });
    let row = &data["others"];
    let t = case(row, &service);
    let others = row["others"].as_array().unwrap();
    let commands = others.iter().map(|other| t.mir(&other["argv"])).collect();
    give.send((commands, t.db.clone())).unwrap();
    let out = t.run(&argv(row, &[]));
    for (other, output) in others.iter().zip(seen.try_iter()) {
        assert_eq!(t.outcome(output), other["answer"]);
    }
    assert_eq!(out, json!([0, row["line"], ""]));
    assert_eq!(stored(&t), row["stored"]);
    assert_eq!(t.run(&argv(row, &[])), json!([0, row["again"], ""]));
}

/// The second run starts and ends while the first one waits for its service.
#[test]
fn a_second_run_is_not_undone_by_the_first() {
    let data = fixture();
    for row in data["two"].as_array().unwrap() {
        let id = &row["id"];
        let (send, seen) = channel();
        let (give, take) = channel::<Box<dyn FnOnce() -> std::process::Output + Send>>();
        let service = Service::new(move |i, texts| {
            if i == 1 {
                send.send(take.recv().unwrap()()).unwrap();
            }
            answer("", texts, axis)
        });
        let t = case(row, &service);
        let other = Service::plain();
        let encoder = row["other"].as_str().unwrap();
        let text = data["config"].as_str().unwrap();
        let text = text
            .replace("@URL@", &other.url)
            .replace("@ENCODER@", encoder);
        let (config, mut second) = (t.project().join("harness_a.toml"), t.mir(&argv(row, &[])));
        let run = move || {
            fs::write(config, text).unwrap();
            second.output().unwrap()
        };
        give.send(Box::new(run)).unwrap();
        let first = t.run(&argv(row, &[]));
        let second = t.outcome(seen.try_recv().unwrap());
        assert_eq!(second, json!([0, row["second"], ""]), "{id}");
        assert_eq!(first, row["first"], "{id}");
        assert_eq!(stored(&t), row["stored"], "{id}");
    }
}

#[test]
fn every_refusal_leaves_the_store_alone() {
    for row in fixture()["refusals"].as_array().unwrap() {
        let id = &row["id"];
        let service = Service::plain();
        let mut t = case(row, &service);
        if let Some(text) = row["config"].as_str() {
            fs::write(t.project().join("harness_a.toml"), text).unwrap();
        }
        let _lease = row["lease"].as_str().map(|mode| {
            let read = mode == "read";
            t.lock([MemoryMode::Write, MemoryMode::Read][usize::from(read)])
                .unwrap()
        });
        let before = t.files();
        let out = t.run(&argv(row, &[]));
        // The loader words these; the sync of the same project gives the same answer.
        let sync = (row["out"] == "context sync").then(|| t.run(&json!(["context", "sync"])));
        assert_eq!(out, *sync.as_ref().unwrap_or(&row["out"]), "{id}");
        assert!(t.files() == before, "{id}: a refused run wrote");
        let requests = service.requests().as_array().unwrap().len();
        assert_eq!(json!(requests), row["requests"], "{id}");
    }
}
