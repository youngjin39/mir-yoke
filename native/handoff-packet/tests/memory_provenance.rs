//! How a fact was reached, asked of the built console on a synthetic project: an automatic
//! write never ends a stated fact, however often it runs.
#![cfg(unix)]
#![forbid(unsafe_code)]

#[path = "support/memory_readers.rs"]
#[allow(dead_code)]
mod memory_readers;

use handoff_packet::mir_core::memory::{
    distill::{Supersede, Triple, insert_triple, supersede_existing},
    provenance, store,
};
use memory_readers::Case;
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{
    fs,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const AUTOMATIC: [&str; 3] = ["extracted", "inferred", "imported"];

/// Fact 1 of the pair fruit and color is `red` and comes from a Markdown file.
fn case() -> Case {
    let data: Value = serde_json::from_str(include_str!("fixtures/move/h.json")).unwrap();
    Case::new(&data, &json!({"wal": "closed"}), |_, _| ())
}

fn write(command: &str, object: &str, more: &[&str]) -> Value {
    let pair = ["--subject", "fruit", "--predicate", "color", "--object"];
    json!([&["memory", command][..], &pair, &[object], more].concat())
}

fn ask(t: &Case, sql: &str) -> String {
    let c = Connection::open(&t.db).unwrap();
    c.query_row(sql, [], |r| r.get(0)).unwrap()
}

/// The active values of the pair.
fn active(t: &Case) -> String {
    let sql = "SELECT group_concat(id || ' ' || object_literal, ', ') FROM (SELECT * FROM facts
        WHERE predicate='color' AND status='active' AND valid_to IS NULL ORDER BY id)";
    ask(t, sql)
}

fn ok(line: &str) -> Value {
    json!([0, format!("{line}\n"), ""])
}

fn refused(method: &str, ids: &str) -> Value {
    let line = format!(
        "error: a value with the method {method} does not replace the stated fact {ids}: use \
         --method authored if a person or the source document said it, or keep both with \
         'mir memory insert'\n"
    );
    json!([2, "", line])
}

#[test]
fn an_automatic_write_never_replaces_a_stated_fact() {
    for method in AUTOMATIC {
        let mut t = case();
        let guess = write(
            "replace",
            "blue",
            &["--method", method, "--source", "run:1"],
        );
        // From a Markdown file.
        let before = t.files();
        for _ in 0..2 {
            assert_eq!(t.run(&guess), refused(method, "id=1"), "{method}");
            assert!(t.files() == before, "{method}: a refused call wrote");
        }
        // Without a method, then with each method that states a fact.
        assert_eq!(
            t.run(&write("replace", "pink", &[])),
            ok("fact id=8 superseded=1")
        );
        assert_eq!(t.run(&guess), refused(method, "id=8"));
        for (id, stated) in [(9, "authored"), (10, "measured")] {
            let argv = write("replace", stated, &["--method", stated]);
            assert_eq!(t.run(&argv), ok(&format!("fact id={id} superseded=1")));
            assert_eq!(t.run(&guess), refused(method, &format!("id={id}")));
        }
        // Beside an automatic one: both ids of the stated ones, and nothing is ended.
        for (id, more) in [
            (11, &["--method", method, "--source", "run:1"][..]),
            (12, &[]),
        ] {
            let argv = write("insert", &format!("v{id}"), more);
            assert_eq!(t.run(&argv), ok(&format!("fact id={id}")));
        }
        assert_eq!(t.run(&guess), refused(method, "id=10, id=12"));
        assert_eq!(active(&t), "10 measured, 11 v11, 12 v12");
    }
}

#[test]
fn an_automatic_value_ends_only_automatic_ones_and_a_stated_value_ends_both() {
    let t = case();
    let guess = |object, method| write("replace", object, &["--method", method, "--source", "s"]);
    assert_eq!(
        t.run(&json!([
            "memory",
            "retire",
            "--fact-id",
            "1",
            "--reason",
            "r"
        ]))[0],
        0
    );
    assert_eq!(
        t.run(&guess("blue", "inferred")),
        ok("fact id=8 superseded=0")
    );
    assert_eq!(t.run(&guess("blue", "imported")), ok("fact id=8 unchanged"));
    assert_eq!(
        t.run(&guess("teal", "extracted")),
        ok("fact id=9 superseded=1")
    );
    // The same text, now said by a person: the fact that was only extracted gives way.
    assert_eq!(
        t.run(&write("replace", "teal", &[])),
        ok("fact id=10 superseded=1")
    );
    assert_eq!(
        t.run(&write("replace", "teal", &[])),
        ok("fact id=10 unchanged")
    );
    assert_eq!(
        t.run(&guess("teal", "inferred")),
        ok("fact id=10 unchanged")
    );
    assert_eq!(
        t.run(&guess("blue", "inferred")),
        refused("inferred", "id=10")
    );
    assert_eq!(active(&t), "10 teal");
}

#[test]
fn a_method_adds_one_row_and_no_method_none() {
    let t = case();
    let origin = "SELECT (SELECT count(*) FROM content_items) || ' ' || coalesce((SELECT
        json_array(source, session_id, transcript_path, text_hash, byte_len, raw_text,
          occurred_at = ingested_at, metadata_json) FROM content_items c
        JOIN facts f ON f.created_from = c.id WHERE f.id = (SELECT max(id) FROM facts)), '-')";
    let row = |metadata: &str| {
        let row = json!(["fact_provenance", null, null, null, null, null, 1, metadata]);
        row.to_string()
    };
    for command in ["insert", "replace"] {
        let t = case();
        assert_eq!(t.run(&write(command, "a", &[]))[0], 0);
        assert_eq!(ask(&t, origin), "4 -", "{command}");
        let more = ["--method", "authored"];
        assert_eq!(t.run(&write(command, "b", &more))[0], 0);
        let want = row(r#"{"method": "authored", "source_ref": null}"#);
        assert_eq!(ask(&t, origin), format!("5 {want}"), "{command}");
        let more = [
            "--method=measured",
            "--source",
            "a \"b\" <secret>c</secret>",
        ];
        assert_eq!(t.run(&write(command, "c", &more))[0], 0);
        let want = row(r#"{"method": "measured", "source_ref": "a \"b\" [REDACTED]"}"#);
        assert_eq!(ask(&t, origin), format!("6 {want}"), "{command}");
    }
    // The row and its fact are written together or not at all.
    let c = Connection::open(&t.db).unwrap();
    let full = "CREATE TRIGGER full BEFORE INSERT ON facts BEGIN SELECT RAISE(ABORT,'no'); END;";
    c.execute_batch(full).unwrap();
    for command in ["insert", "replace"] {
        let argv = write(command, "red wine", &["--method", "measured"]);
        assert_eq!(t.run(&argv)[0], 1, "{command}");
    }
    assert_eq!(
        ask(&t, "SELECT CAST(count(*) AS TEXT) FROM content_items"),
        "4"
    );
}

#[test]
fn a_wrong_method_or_source_is_a_usage_error() {
    let mut t = case();
    let before = t.files();
    let needs = " needs --source, which says where the fact came from";
    let long = "a".repeat(301);
    let line = "must be one line without control characters: ";
    for command in ["insert", "replace"] {
        for (more, problem) in [
            (
                &["--method", "guessed", "--source", "s"][..],
                "argument --method: invalid choice: 'guessed' (choose from authored, extracted, \
                 measured, inferred, imported)"
                    .to_owned(),
            ),
            (
                &["--source", "s"],
                "argument --source: only together with --method".into(),
            ),
            (
                &["--method", "extracted"],
                format!("argument --method: extracted{needs}"),
            ),
            (
                &["--method", "inferred"],
                format!("argument --method: inferred{needs}"),
            ),
            (
                &["--method", "imported"],
                format!("argument --method: imported{needs}"),
            ),
            (
                &["--method", "inferred", "--source", " "],
                "argument --source: must not be blank".into(),
            ),
            (
                &["--method", "authored", "--source", "a\nb"],
                format!("argument --source: {line}'a\\nb'"),
            ),
            (
                &["--method", "authored", "--source", "a\u{1b}b"],
                format!("argument --source: {line}'a\\x1bb'"),
            ),
            (
                &["--method", "authored", "--source", &long],
                "argument --source: 301 characters, more than 300".into(),
            ),
        ] {
            let answer = t.run(&write(command, "x", more));
            let line = format!("\nmir memory {command}: error: {problem}\n");
            assert!(
                answer[0] == 2 && answer[2].as_str().unwrap().ends_with(&line),
                "{answer}, not {line}"
            );
        }
        // No abbreviation names them, so `--s` is still the subject.
        for short in ["--sour=s", "--m=measured"] {
            let answer = t.run(&write(command, "x", &["--method", "measured", short]));
            let line = format!("error: unrecognized arguments: {short}\n");
            assert!(answer[2].as_str().unwrap().ends_with(&line), "{answer}");
        }
    }
    assert!(t.files() == before, "a refused call wrote");
    let short = json!(["memory", "insert", "--s=fruit", "--p=color", "--o=x"]);
    assert_eq!(t.run(&short), ok("fact id=8"));
    // Characters and not bytes.
    let source = "\u{20ac}".repeat(300);
    let argv = write(
        "insert",
        "x",
        &["--method", "inferred", "--source", &source],
    );
    assert_eq!(t.run(&argv), ok("fact id=9"));
}

#[test]
fn an_answer_marks_only_an_automatic_fact() {
    let t = case();
    for more in [
        &["--method", "inferred", "--source", "docs/x.md"][..],
        &["--method", "measured", "--source", "probe:7"],
        &[],
    ] {
        assert_eq!(t.run(&write("insert", "plum", more))[0], 0);
    }
    let query = |more: &[&str]| t.run(&json!([&["memory", "query", "plum"], more].concat()));
    let lines = "  #8  [inferred]  fruit  color  plum\n  #9  fruit  color  plum\n  \
                 #10  fruit  color  plum";
    assert_eq!(query(&[]), ok(lines));
    let lines = "  #8  [active]  [inferred]  fruit  color  plum\n  #9  [active]  fruit  color  \
                 plum\n  #10  [active]  fruit  color  plum";
    assert_eq!(query(&["--history"]), ok(lines));
    let pull = |more: &[&str]| {
        let answer = t.run(&json!([&["context", "pull", "plum"], more].concat()));
        assert_eq!(answer[0], 0, "{answer}");
        answer[1].as_str().unwrap().to_owned()
    };
    let text = pull(&[]);
    let facts: Vec<&str> = text.lines().filter(|l| l.starts_with("[fact]")).collect();
    let want = [
        "[fact] #8 [active] [inferred] fruit color [sources:5] plum",
        "[fact] #9 [active] fruit color [sources:6] plum",
        "[fact] #10 [active] fruit color [sources:unknown] plum",
    ];
    assert_eq!(facts, want);
    let text = pull(&["--json"]);
    let last = r#""object": "plum", "source_content_ids": "#;
    for want in [
        format!(r#"{last}[5], "method": "inferred"}}"#),
        format!("{last}[6]}}"),
        format!("{last}[]}}"),
    ] {
        assert!(text.contains(&want), "{want} is not in {text}");
    }
    let source = |id: &str| {
        let answer = t.run(&json!(["memory", "inspect", "--fact-id", id]));
        let fact: Value = serde_json::from_str(answer[1].as_str().unwrap()).unwrap();
        fact["source"].clone()
    };
    let method = |method, source| json!({"kind": "method", "method": method, "source_ref": source});
    assert_eq!(source("8"), method("inferred", "docs/x.md"));
    assert_eq!(source("9"), method("measured", "probe:7"));
    assert_eq!(source("10"), json!({"kind": "manual"}));
}

/// The seed has sources that are broken on purpose; here only the good one stays.
fn whole_sources(t: &Case) {
    let c = Connection::open(&t.db).unwrap();
    let sql = "UPDATE facts SET created_from=1 WHERE created_from>1;
        DELETE FROM content_items WHERE id>1;";
    c.execute_batch(sql).unwrap();
}

/// The commands that go through the sources of facts answer as without the new rows.
#[test]
fn no_reader_takes_the_row_for_a_document() {
    let answers = |method: bool| {
        let t = case();
        whole_sources(&t);
        fs::create_dir(t.project().join("docs")).unwrap();
        fs::write(t.project().join("docs/fruit.md"), "text\n").unwrap();
        let more = ["--method", "inferred", "--source", "docs/gone.md"];
        let more = if method { &more[..] } else { &[] };
        assert_eq!(t.run(&write("insert", "plum", more)), ok("fact id=8"));
        [
            json!(["memory", "reconcile-missing"]),
            json!(["memory", "gc", "--apply", "--json"]),
            json!(["memory", "render", "--target", "memory-map"]),
            json!(["memory", "render", "--target", "lessons"]),
            json!(["memory", "doctor", "--json"]),
        ]
        .map(|argv| t.run(&argv))
    };
    let [with, without] = [true, false].map(answers);
    assert_eq!(with, without);
    assert_eq!(with[0], ok("expired=0"));
}

fn library() -> (tempfile::TempDir, store::Connection) {
    let folder = tempfile::tempdir().unwrap();
    let c = store::connect(&folder.path().join("memory.db"), None).unwrap();
    store::apply_migrations(&c.conn).unwrap();
    (folder, c)
}

fn at(second: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(second)
}

/// One write as an ingestion makes it: the new fact, then the end of the older ones.
fn write_at(c: &Connection, second: u64, object: &str, method: Option<&str>) -> (i64, Vec<i64>) {
    let mut triple = Triple::new("fruit", "color", object);
    let clock = || at(second);
    triple.source_content_id = method
        .map(|method| provenance::record(c, method, Some("run"), "ephemeral", at(second)).unwrap());
    let id = insert_triple(c, &triple, "ephemeral", clock).unwrap();
    let time: String = c
        .query_row("SELECT valid_from FROM facts WHERE id=?", [id], |r| {
            r.get(0)
        })
        .unwrap();
    let input = Supersede {
        subject_id: 1,
        predicate: "color",
        new_object: object,
        new_confidence: 1.0,
        new_valid_from: &time,
        new_fact_id: id,
        current_content_id: triple.source_content_id,
    };
    (id, supersede_existing(c, &input, clock).unwrap().1)
}

/// The rule holds for every writer that uses the core, whichever fact is the newer one.
#[test]
fn the_core_lets_no_automatic_fact_end_a_stated_one() {
    for method in AUTOMATIC {
        for stated in [None, Some("authored"), Some("measured")] {
            let (_folder, store) = library();
            let c = &store.conn;
            assert_eq!(write_at(c, 10, "red", stated), (1, vec![]));
            let first = "SELECT json_array(status, valid_to, object_literal) FROM facts WHERE id=1";
            let first = || c.query_row(first, [], |r| r.get::<_, String>(0)).unwrap();
            let before = first();
            // The same write twice, then another value, which ends what those two had left.
            assert_eq!(write_at(c, 20, "blue", Some(method)), (2, vec![]));
            assert_eq!(first(), before, "{method} {stated:?}: first run");
            assert_eq!(write_at(c, 21, "blue", Some(method)), (3, vec![]));
            assert_eq!(first(), before, "{method} {stated:?}: second run");
            assert_eq!(write_at(c, 30, "teal", Some(method)), (4, vec![2, 3]));
            assert_eq!(first(), before, "{method} {stated:?}: another value");
            // A stated value with an older time than an automatic one stays as well.
            assert_eq!(write_at(c, 25, "pink", stated), (5, vec![1]));
            // And a newer one ends all.
            assert_eq!(write_at(c, 40, "gold", stated), (6, vec![4, 5]));
        }
    }
}

/// What a document says is stated, also where an automatic fact had the same text before.
#[test]
fn a_document_states_its_value_beside_an_automatic_fact() {
    let t = case();
    whole_sources(&t);
    let (name, text) = (
        "docs/decisions/adr-1-pear.md",
        "---\nstatus: ripe\n---\nText\n",
    );
    fs::create_dir_all(t.project().join("docs/decisions")).unwrap();
    fs::write(t.project().join(name), text).unwrap();
    let write = |command, object| {
        let pair = [
            "--subject",
            "adr-1-pear",
            "--predicate",
            "status",
            "--object",
            object,
        ];
        let origin = ["--method", "inferred", "--source", "run"];
        t.run(&json!([&["memory", command][..], &pair, &origin].concat()))
    };
    assert_eq!(write("insert", "ripe"), ok("fact id=8"));
    let ingest = t.run(&json!(["memory", "ingest-md", name]));
    assert!(
        ingest[1]
            .as_str()
            .unwrap()
            .starts_with("ingested: facts+=1 "),
        "{ingest}"
    );
    assert_eq!(write("replace", "raw"), refused("inferred", "id=9"));
}
