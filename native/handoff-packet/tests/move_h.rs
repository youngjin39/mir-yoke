#![forbid(unsafe_code)]

#[path = "support/memory_readers.rs"]
#[allow(dead_code)]
mod memory_readers;
#[path = "support/parent_help.rs"]
mod parent_help;

use handoff_packet::mir_core::{
    audit_log::AuditLog,
    memory::{
        store::{self, ConnectOptions, MemoryMode, VecLoading},
        vector_index,
    },
};
use memory_readers::{Case, mode};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    process::Child,
    time::{Duration, Instant},
};

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/move/h.json")).unwrap()
}

/// The seed in a closed WAL database: a command that writes nothing keeps all its bytes.
fn case(sql: &str) -> Case {
    Case::new(&fixture(), &json!({"wal": "closed", "sql": sql}), |_, _| ())
}

/// A time that the console wrote has six digits after the second; no seeded one has them.
fn now(text: &str) -> String {
    let time = regex::Regex::new(r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{6}\+00:00").unwrap();
    time.replace_all(text, "@NOW@").into_owned()
}

/// Opened for writing: a read-only connection leaves an empty WAL and its index behind.
fn ask(db: &Path, sql: &Value) -> Value {
    let c = Connection::open(db).unwrap();
    let text: String = c
        .query_row(sql.as_str().unwrap(), [], |r| r.get(0))
        .unwrap();
    json!(now(&text))
}

/// Facts and audit rows; the audit chain must hold in every state.
fn rows(t: &Case) -> [Value; 2] {
    let c = Connection::open(&t.db).unwrap();
    assert!(AuditLog::new(&c).audit_verify().unwrap().ok);
    ["facts", "audit"].map(|key| ask(&t.db, &fixture()[key]))
}

fn retire(ids: &[&str]) -> Value {
    let ids = ids.iter().flat_map(|id| ["--fact-id", *id]);
    json!([vec!["memory", "retire", "--reason", "r"], ids.collect()].concat())
}

fn replace(object: &str) -> Value {
    json!([
        "memory",
        "replace",
        "--subject",
        "fruit",
        "--predicate",
        "color",
        "--object",
        object
    ])
}

#[test]
fn mixed_id_list_changes_nothing() {
    let mut t = case("");
    let before = t.files();
    for refused in fixture()["mixed"].as_array().unwrap() {
        let ids = refused[0].as_array().unwrap().iter();
        let ids: Vec<_> = ids.map(|id| id.as_str().unwrap()).collect();
        assert_eq!(t.run(&retire(&ids)), json!([2, "", refused[1]]), "{ids:?}");
        assert!(t.files() == before, "{ids:?}: a refused call wrote");
    }
    // Each id that stood beside a refused one can be retired.
    assert_eq!(t.run(&retire(&["1", "4"])), json!([0, "retired=2\n", ""]));
}

/// Every case, at the current schema and at the two before.
#[test]
fn every_case_answers_and_leaves_its_rows() {
    let data = fixture();
    for schema in ["", "018", "017"].map(|version| data[version].as_str().unwrap_or("")) {
        for case_ in data["cases"].as_array().unwrap() {
            let mut t = case(&format!("{schema}{}", case_["sql"].as_str().unwrap_or("")));
            for step in case_["steps"].as_array().unwrap() {
                let id = format!("{}: {}", case_["id"], step["argv"]);
                let before = t.files();
                let mut answer = t.run(&step["argv"]);
                answer[1] = json!(now(answer[1].as_str().unwrap()));
                assert_eq!(answer, step["answer"], "{id}");
                if step["unchanged"] == true {
                    assert!(t.files() == before, "{id}: wrote");
                }
                let [facts, audit] = rows(&t);
                for (key, actual) in [("facts", facts), ("audit", audit)] {
                    if let Some(want) = step.get(key) {
                        assert_eq!(actual, *want, "{id}: {key}");
                    }
                }
            }
        }
    }
}

#[test]
fn a_new_value_starts_when_the_old_one_ends() {
    let t = case("");
    assert_eq!(t.run(&replace("yellow"))[0], 0);
    let same = "SELECT CAST((SELECT valid_to FROM facts WHERE id=1)
        = (SELECT valid_from FROM facts WHERE id=8) AS TEXT)";
    assert_eq!(ask(&t.db, &json!(same)), "1");
}

fn with_vectors(t: &Case) -> store::Connection {
    let options = ConnectOptions {
        timeout: None,
        vec_loading: VecLoading::Bundled,
    };
    store::connect(&t.db, options).unwrap()
}

/// The facts that a vector search can still find.
fn vectors(t: &Case) -> Vec<i64> {
    let vector = [vec![1.0], vec![0.0; 1023]].concat();
    let found = vector_index::knn(&with_vectors(t).conn, &vector, 9, "facts_vec").unwrap();
    let mut ids: Vec<i64> = found.into_iter().map(|(id, _)| id).collect();
    ids.sort_unstable();
    ids
}

fn seed_vectors(t: &Case) {
    let c = with_vectors(t);
    vector_index::ensure_vec_table(&c.conn, 1024, "facts_vec").unwrap();
    let vector = [vec![1.0], vec![0.0; 1023]].concat();
    for id in [1, 3, 4] {
        vector_index::upsert_vector(&c.conn, id, &vector, 1024, "facts_vec").unwrap();
    }
}

#[test]
fn an_ended_fact_loses_its_vector() {
    let t = case("");
    seed_vectors(&t);
    // Fact 5 never had one.
    assert_eq!(t.run(&retire(&["4", "5"])), json!([0, "retired=2\n", ""]));
    assert_eq!(vectors(&t), [1, 3]);
    let answer = json!([0, "fact id=8 superseded=1\n", ""]);
    assert_eq!(t.run(&replace("yellow")), answer);
    assert_eq!(vectors(&t), [3]);
}

#[test]
fn a_failing_audit_entry_changes_nothing() {
    // The second entry of a call that writes two, and the only one of the other.
    for (entries, argv) in [(1, retire(&["1", "4"])), (0, replace("yellow"))] {
        let t = case(&format!(
            "CREATE TRIGGER full BEFORE INSERT ON audit_log
             WHEN (SELECT count(*) FROM audit_log) = {entries}
             BEGIN SELECT RAISE(ABORT, 'audit refused'); END;"
        ));
        seed_vectors(&t);
        let before = rows(&t);
        let answer = json!([1, "", "IntegrityError: audit refused\n"]);
        assert_eq!(t.run(&argv), answer, "{argv}");
        assert_eq!(rows(&t), before, "{argv}");
        assert_eq!(vectors(&t), [1, 3, 4], "{argv}");
    }
}

/// How long a command waits for others before it says that the database is locked.
const PATIENCE: Duration = Duration::from_secs(5);

/// The answers of commands that run at the same time. A disk that stands still can make one wait longer than it
/// has patience: such a refusal must come after the whole wait and never before, and the command runs again when it is
/// alone. What the commands leave behind stays exact.
fn outcomes(t: &Case, running: Vec<Child>) -> Vec<Value> {
    let done = running.into_iter().map(|child| child.wait_with_output());
    done.map(|out| t.outcome(out.unwrap())).collect()
}

/// The answers of commands that start at the same time. Where the disk stands still, one can wait longer than it has
/// patience: such a refusal must come after the whole wait and never before, and the command runs again when it is
/// alone. What the commands leave behind stays exact.
fn together(t: &Case, commands: &[Value]) -> Vec<Value> {
    let running = commands.iter().map(|argv| {
        let (started, child) = (Instant::now(), t.mir(argv).spawn().unwrap());
        std::thread::spawn(move || (child.wait_with_output().unwrap(), started.elapsed()))
    });
    let running: Vec<_> = running.collect();
    let done: Vec<_> = running.into_iter().map(|one| one.join().unwrap()).collect();
    let answers = commands.iter().zip(done).map(|(argv, (out, waited))| {
        let answer = t.outcome(out);
        if answer != json!([1, "", "OperationalError: database is locked\n"]) {
            return answer;
        }
        println!("{argv}: refused after {waited:?}");
        assert!(waited >= PATIENCE, "{argv}: refused after {waited:?}");
        t.run(argv)
    });
    answers.collect()
}

/// With a lease, and in a lock directory that gives none.
#[test]
fn writers_at_the_same_time_leave_one_value() {
    for bits in [0o700, 0o777] {
        let t = case("");
        mode(&t.locks, bits);
        let mut commands = ["a", "b", "c", "d"].map(replace).to_vec();
        commands.extend([retire(&["4"]), retire(&["4"])]);
        let mut values = together(&t, &commands);
        let mut retired = values.split_off(4);
        for answer in values {
            let line = answer[1].as_str().unwrap();
            assert!(line.ends_with(" superseded=1\n"), "{bits:o}: {answer}");
        }
        retired.sort_by_key(|answer| answer[0].as_i64());
        let again = "error: fact id=4 is not active (rejected)\n";
        let want = [json!([0, "retired=1\n", ""]), json!([2, "", again])];
        assert_eq!(retired, want, "{bits:o}");
        let left = "SELECT count(*) FILTER (WHERE status='active') || ' active, '
            || count(*) FILTER (WHERE valid_to < valid_from) || ' end before their start, '
            || (SELECT count(*) FROM audit_log) || ' entries'
            FROM facts WHERE predicate='color'";
        let want = "1 active, 0 end before their start, 5 entries";
        assert_eq!(ask(&t.db, &json!(left)), want, "{bits:o}");
        rows(&t);
    }
}

/// Another program holds SQLite's write lock and no lease. What it commits counts: a check
/// that comes before the lock would still see fact 1 active.
#[test]
fn the_check_waits_for_the_write_lock() {
    for (argv, answer) in [
        (
            retire(&["1"]),
            json!([2, "", "error: fact id=1 is not active (superseded)\n"]),
        ),
        (replace("red"), json!([0, "fact id=8 superseded=0\n", ""])),
    ] {
        // A commit that itself takes longer than the command waits is another case: then once more.
        let (said, held) = (0..5)
            .map(|_| {
                let t = case("");
                let foreign = Connection::open(&t.db).unwrap();
                let change = "BEGIN IMMEDIATE; UPDATE facts SET status='superseded' WHERE id=1;";
                foreign.execute_batch(change).unwrap();
                let started = Instant::now();
                let child = t.mir(&argv).spawn().unwrap();
                std::thread::sleep(Duration::from_secs(2));
                foreign.execute_batch("COMMIT").unwrap();
                let held = started.elapsed();
                println!("{argv}: the lock was held for {held:?}");
                (t.outcome(child.wait_with_output().unwrap()), held)
            })
            .find(|(_, held)| *held < PATIENCE)
            .expect("each commit took longer than a command waits");
        assert_eq!(said, answer, "{argv}: the lock was held for {held:?}");
    }
}

#[test]
fn a_lease_a_ledger_or_an_absent_file_stops_a_command() {
    let data = fixture();
    let locked = &data["refusals"]["locked"]["line"];
    let inspect = json!(["memory", "inspect", "--fact-id", "2"]);
    let mut preview = retire(&["1"]);
    preview.as_array_mut().unwrap().push(json!("--dry-run"));

    let mut t = case("");
    let lease = t.lock(MemoryMode::Read).unwrap();
    t.check("shared lease", "locked");
    for reader in [&inspect, &preview] {
        assert_eq!(t.run(reader)[0], 0, "{reader}");
    }
    drop(lease);
    let lease = t.lock(MemoryMode::Write).unwrap();
    let readers = [&inspect, &preview].map(|argv| t.mir(argv).spawn().unwrap());
    assert_eq!(
        outcomes(&t, readers.into()),
        [locked.clone(), locked.clone()]
    );
    drop(lease);

    case("DELETE FROM schema_migrations WHERE version='014';").check("ledger", "unverified");
    let mut t = case("");
    fs::remove_file(&t.db).unwrap();
    t.check("no database", "absent");
    for reader in [&inspect, &preview] {
        assert_eq!(
            t.run(reader),
            data["refusals"]["absent"]["line"],
            "{reader}"
        );
    }
}

/// Nobody can open the database here, and a command that tried would wait for 5 s.
#[test]
fn arguments_are_checked_before_the_open() {
    let data = fixture();
    let mut t = case("");
    let _lease = t.lock(MemoryMode::Write).unwrap();
    let before = t.files();
    let check = |argv: &Value, answer: &Value| {
        let start = Instant::now();
        assert_eq!(t.run(argv), *answer, "{argv}");
        assert!(start.elapsed() < Duration::from_secs(5), "{argv}: waited");
    };
    for case in data["arguments"].as_array().unwrap() {
        let mut answer = case["answer"].clone();
        answer[1] = parent_help::stdout(answer[1].as_str().unwrap()).into();
        check(&case["argv"], &answer);
    }
    // Checks of `retire` that its parser leaves to the command.
    for case in data["cases"].as_array().unwrap() {
        for step in case["steps"].as_array().unwrap() {
            let line = step["answer"][2].as_str().unwrap();
            if line.starts_with("error: --reason") || line.starts_with("error: duplicate") {
                check(&step["argv"], &step["answer"]);
            }
        }
    }
    assert!(t.files() == before);
}

#[test]
fn an_object_has_at_most_65536_bytes() {
    let data = fixture();
    for size in data["sizes"].as_array().unwrap() {
        let mut t = case("");
        let count = size[1].as_u64().unwrap() as usize;
        // A command line of Windows holds 32,767 units; the sizes of the long letter fit.
        if cfg!(windows) && count > 32_000 {
            continue;
        }
        let object = size[0].as_str().unwrap().repeat(count);
        let before = t.files();
        let answer = t.run(&replace(&object));
        if let Some(bytes) = size[2].as_u64() {
            let line = format!("argument --object: {bytes} bytes, more than 65536\n");
            assert_eq!(answer[0], 2, "{size}");
            assert!(answer[2].as_str().unwrap().ends_with(&line), "{size}");
            assert!(t.files() == before, "{size}");
        } else {
            assert_eq!(answer, json!([0, "fact id=8 superseded=1\n", ""]), "{size}");
            let stored =
                "SELECT CAST(length(CAST(object_literal AS BLOB)) AS TEXT) FROM facts WHERE id=8";
            assert_eq!(ask(&t.db, &json!(stored)), object.len().to_string());
        }
    }
}

/// `memory insert` takes the strict check only from the policy of its project.
#[test]
fn insert_is_strict_only_where_the_policy_asks() {
    let insert = |subject: &str, predicate: &str, object: &str| {
        json!([
            "memory",
            "insert",
            "--subject",
            subject,
            "--predicate",
            predicate,
            "--object",
            object
        ])
    };
    // Few letters with many bytes, because a command line of Windows holds 32,767 of them.
    let loose = insert("Kiwi Fruit", "Uses", &"\u{20ac}".repeat(21_846));
    let good = insert("kiwi", "use", "sun");
    let family = |body: &str| format!(r#"{{"schema_version":1,"memory_write":{body}}}"#);
    let refused = "memory insert refused: harness/project-policy.json (memory_write): ";
    for (policy, answer) in [
        (None, Ok(true)),
        (
            Some(r#"{"schema_version":1,"later":{}}"#.to_owned()),
            Ok(true),
        ),
        (Some(family("{}")), Ok(true)),
        (Some(family(r#"{"arguments":"strict"}"#)), Ok(false)),
        (
            Some(family(r#"{"arguments":"loose"}"#)),
            Err("invalid arguments"),
        ),
        (Some(family(r#"{"later":1}"#)), Err("unknown key")),
        (Some("{".to_owned()), Err("invalid JSON object")),
    ] {
        let mut t = case("");
        if let Some(text) = &policy {
            let harness = t.project().join("harness");
            fs::create_dir(&harness).unwrap();
            fs::write(harness.join("project-policy.json"), text).unwrap();
        }
        let before = t.files();
        let first = t.run(&loose);
        match answer {
            Ok(true) => assert_eq!(first, json!([0, "fact id=8\n", ""]), "{policy:?}"),
            Ok(false) => {
                let line =
                    "mir memory insert: error: argument --object: 65538 bytes, more than 65536\n";
                assert_eq!(first[0], 2);
                assert!(first[2].as_str().unwrap().ends_with(line), "{first}");
                for bad in [insert("Kiwi", "use", "sun"), insert("kiwi", "uses", "sun")] {
                    let error = t.run(&bad);
                    assert_eq!(error[0], 2, "{bad}");
                    assert!(
                        error[2].as_str().unwrap().contains(": not canonical: "),
                        "{error}"
                    );
                }
                assert!(t.files() == before);
                assert_eq!(t.run(&good), json!([0, "fact id=8\n", ""]));
            }
            Err(reason) => {
                let line = format!("{refused}{reason}\n");
                assert_eq!(first, json!([2, line, ""]), "{policy:?}");
                assert_eq!(t.run(&good), json!([2, line, ""]), "{policy:?}");
                assert!(t.files() == before);
            }
        }
    }
}
