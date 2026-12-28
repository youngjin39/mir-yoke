#![cfg(unix)]
#![forbid(unsafe_code)]

#[path = "support/fact_vectors.rs"]
#[allow(dead_code)]
mod fact_vectors;
#[path = "support/memory_readers.rs"]
#[allow(dead_code)]
mod memory_readers;

use fact_vectors::{Service, answer, configure, open, seed, vector};
use handoff_packet::mir_core::memory::store::MemoryMode;
use memory_readers::Case;
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs, sync::mpsc::channel};

const FLAGS: [&str; 2] = ["semantic", "hybrid"];

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/move/g2.json")).unwrap()
}

/// The vector of each text of the case file.
fn heads() -> BTreeMap<String, Vec<f64>> {
    serde_json::from_value(fixture()["heads"].clone()).unwrap()
}

/// A service that knows the texts of the case file. The named fault is in every answer.
fn service(fault: &str) -> Service {
    let (heads, fault) = (heads(), fault.to_owned());
    Service::new(move |_, texts| answer(&fault, texts, |text| vector(&heads[text])))
}

/// The project in this state. Every fact with a text has its vector, a retired one too.
fn case(state: &Value, service: &Service) -> Case {
    let (data, heads) = (fixture(), heads());
    let t = Case::new(&data, state, |_, _| ());
    configure(&t, &data, &service.url, "synthetic-v1");
    let c = Connection::open(&t.db).unwrap();
    let rows: Vec<(i64, Vec<f64>)> = c
        .prepare("SELECT id,object_literal FROM facts WHERE object_literal IS NOT NULL")
        .unwrap()
        .query_map([], |r| {
            Ok((r.get(0)?, vector(&heads[&r.get::<_, String>(1)?])))
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    drop(c);
    let encoder = state.get("encoder").cloned();
    seed(&t, &rows, &encoder.unwrap_or(json!("synthetic-v1")));
    if let Some(sql) = state["after"].as_str() {
        open(&t).conn.execute_batch(sql).unwrap();
    }
    t
}

/// Named exemption: the captures took every limit, and one outside 1 to 1000 is refused now.
/// `-1` was no limit, so its captures are asked with the highest one.
const REFUSED: &str = "usage: mir memory query [-h] [--limit LIMIT] [--history] [--db DB]
                        [--semantic | --hybrid]
                        keyword
mir memory query: error: argument --limit: must be from 1 to 1000\n";

/// The captures of `--limit 0` and of a limit that SQLite cannot hold.
fn refused(args: &Value) -> bool {
    let args = args.as_array().unwrap();
    args.contains(&json!("0")) || args.contains(&json!("9223372036854775808"))
}

fn argv(args: &Value, flag: &str) -> Value {
    let mut argv = vec![json!("memory"), json!("query")];
    let highest = |arg: &Value| {
        if arg == "-1" {
            json!("1000")
        } else {
            arg.clone()
        }
    };
    argv.extend(args.as_array().unwrap().iter().map(highest));
    argv.push(json!(format!("--{flag}")));
    json!(argv)
}

/// A dozen retired facts are nearer than every current one, more than the vector side of
/// the merge takes.
#[test]
fn retired_nearest_neighbour_does_not_hide_current() {
    let (data, service) = (fixture(), service(""));
    let t = case(&data["retired"], &service);
    for row in data["retired"]["rows"].as_array().unwrap() {
        for flag in FLAGS {
            let out = t.run(&argv(&row["argv"], flag));
            assert_eq!(out, json!([0, row[flag], ""]), "{flag} {}", row["argv"]);
        }
    }
}

#[test]
fn every_query_has_its_answer_and_changes_nothing() {
    let (data, service) = (fixture(), service(""));
    for state in data["states"].as_array().unwrap() {
        let mut t = case(state, &service);
        let before = t.files();
        for row in data["rows"].as_array().unwrap() {
            for flag in FLAGS {
                let id = format!("{}: {flag} {}", state["id"], row["argv"]);
                let out = t.run(&argv(&row["argv"], flag));
                let (want, asked) = if refused(&row["argv"]) {
                    (json!([2, "", REFUSED]), json!([]))
                } else {
                    (json!([0, row[flag], ""]), json!([[row["argv"][0]]]))
                };
                assert_eq!(out, want, "{id}");
                assert_eq!(service.requests(), asked, "{id}");
            }
        }
        assert!(t.files() == before, "{}: a query wrote", state["id"]);
    }
}

#[test]
fn without_a_vector_side_the_text_answers_with_one_notice() {
    let data = fixture();
    for row in data["notices"].as_array().unwrap() {
        let id = &row["id"];
        let service = service(row["fault"].as_str().unwrap_or(""));
        let t = case(row, &service);
        if let Some(text) = row["config"].as_str() {
            fs::write(t.project().join("harness_a.toml"), text).unwrap();
        }
        let notice = json!(format!(
            "vector search unavailable: {}\n",
            row["reason"].as_str().unwrap()
        ));
        for (flag, want) in FLAGS
            .iter()
            .zip([json!([1, "", notice]), json!([0, data["text"], notice])])
        {
            let mut out = t.run(&argv(&json!(["apple"]), flag));
            out[2] = json!(out[2].as_str().unwrap().replace(&service.url, "@URL@"));
            assert_eq!(out, want, "{id}: {flag}");
            let requests = service.requests().as_array().unwrap().len();
            assert_eq!(json!(requests), row["requests"], "{id}: {flag}");
        }
    }
}

/// The text of the notice is the text of the plain query, byte for byte.
#[test]
fn the_text_without_vectors_is_the_plain_query() {
    let (data, service) = (fixture(), service("down"));
    let t = case(&data["plain"], &service);
    for args in data["plain"]["queries"].as_array().unwrap() {
        let mut plain = argv(args, "hybrid");
        plain.as_array_mut().unwrap().pop();
        let (plain, hybrid) = (t.run(&plain), t.run(&argv(args, "hybrid")));
        let want = if refused(args) {
            json!([2, REFUSED])
        } else {
            json!([0, ""])
        };
        assert_eq!(json!([plain[0], plain[2]]), want, "{args}");
        assert_eq!([&hybrid[0], &hybrid[1]], [&plain[0], &plain[1]], "{args}");
    }
}

#[test]
fn an_error_of_the_database_is_no_missing_vector_side() {
    for row in fixture()["errors"].as_array().unwrap() {
        let service = service("");
        let t = case(row, &service);
        let _lease = (row["lease"] == "write").then(|| t.lock(MemoryMode::Write).unwrap());
        for flag in FLAGS {
            let out = t.run(&argv(&json!(["apple"]), flag));
            let error = out[2].as_str().unwrap();
            assert_eq!(
                [&out[0], &out[1]],
                [&json!(1), &json!("")],
                "{}: {out}",
                row["id"]
            );
            let start = row["error"].as_str().unwrap();
            assert!(error.starts_with(start), "{}: {flag}: {error}", row["id"]);
        }
    }
}

/// While the service works, a backfill of another encoder ends, or a fact is retired.
#[test]
fn the_answer_follows_the_store_after_the_service() {
    let data = fixture();
    for row in data["meanwhile"].as_array().unwrap() {
        let (heads, sql) = (heads(), row["sql"].as_str().unwrap().to_owned());
        let (give, take) = channel::<std::path::PathBuf>();
        let service = Service::new(move |_, texts| {
            let c = Connection::open(take.recv().unwrap()).unwrap();
            c.execute_batch(&sql).unwrap();
            answer("", texts, |text| vector(&heads[text]))
        });
        for flag in FLAGS {
            let t = case(&json!({}), &service);
            give.send(t.db.clone()).unwrap();
            let out = t.run(&argv(&row["argv"], flag));
            assert_eq!(out, row[flag], "{}: {flag}", row["id"]);
        }
    }
}

#[test]
fn every_refusal_comes_before_the_service() {
    for row in fixture()["refusals"].as_array().unwrap() {
        let service = service("");
        let t = case(&json!({}), &service);
        if let Some(text) = row["config"].as_str() {
            fs::write(t.project().join("harness_a.toml"), text).unwrap();
        }
        let out = t.run(&row["argv"]);
        // The loader words these; the sync of the same project gives the same answer.
        let sync = (row["out"] == "context sync").then(|| t.run(&json!(["context", "sync"])));
        let sync = sync.or(refused(&row["argv"]).then(|| json!([2, "", REFUSED])));
        assert_eq!(
            out,
            *sync.as_ref().unwrap_or(&row["out"]),
            "{}",
            row["argv"]
        );
        assert_eq!(service.requests(), json!([]), "{}", row["argv"]);
    }
}
