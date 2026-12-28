#![cfg(unix)]
#![forbid(unsafe_code)]

#[path = "support/memory_readers.rs"]
mod memory_readers;

use handoff_packet::{
    mir_cli::memory,
    mir_core::memory::{external_store::*, store, vector_index},
};
use memory_readers::Case;
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead as _, BufReader, Read as _, Write as _},
    net::TcpListener,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, SystemTime},
};

fn fixture() -> Value {
    let mut data: Value = serde_json::from_str(include_str!("fixtures/move/b4.json")).unwrap();
    // The record of `status` without a database is an error of SQLite. Since 2026-12-24 the
    // answer is the line of `memory query`; the record stays.
    let line = "no memory.db at @PROJECT@/.mir/memory.db \u{2014} run `mir migrate up` first\n";
    data["refusals"]["absent"]["status"] = json!([2, line, ""]);
    data
}

fn clock() -> String {
    "2026-11-15T00:00:00Z".into()
}

/// One document's relations, and one archive without a vector table.
fn seed(c: &Connection, project: &Path) {
    let db = project.join(".mir/memory.db");
    let argv = ["ingest-md", "docs/decisions/adr-1.md"];
    let ingested = memory::main_with_clock(&argv, &db, project, SystemTime::now).unwrap();
    assert_eq!(ingested.0, 0, "{ingested:?}");
    let connection = store::connect(&db, None).unwrap();
    let archives = ExternalStore::new(&connection, &clock).unwrap();
    let notes = Registration {
        slug: "notes".into(),
        root_path: project.join("notes").to_str().unwrap().into(),
        mode: "indexed".into(),
        owner: "synthetic".into(),
        glob_include: vec![],
        glob_exclude: vec![],
        historical_glob: vec![],
        chunk_size: 800,
        chunk_overlap: 100,
    };
    let id = archives.register(&notes).unwrap();
    archives.scan(id, None).unwrap();
    drop(connection);
    // The others switched the file to WAL. This connection sees that only when it reads.
    c.execute_batch("SELECT count(*) FROM facts; PRAGMA journal_mode=DELETE")
        .unwrap();
    assert_eq!(fs::read(&db).unwrap()[18], 1, "not in rollback mode");
}

#[test]
fn status_does_not_initialize_missing_db() {
    for parent in ["present", "absent"] {
        let mut t = Case::new(&fixture(), &json!({}), seed);
        let mir = t.db.parent().unwrap().to_owned();
        fs::remove_dir_all(&mir).unwrap();
        if parent == "present" {
            fs::create_dir(&mir).unwrap();
        }
        let status = t.run(&json!(["migrate", "status"]));
        assert!(!t.db.exists(), "{parent}: status created the database");
        assert_eq!(status, fixture()["refusals"]["absent"]["status"]);
        t.check(parent, "absent");
        assert_eq!(mir.exists(), parent == "present");
        assert_eq!(fs::read_dir(&t.locks).unwrap().count(), 0, "{parent}");
    }
}

#[test]
fn every_state_keeps_its_answer_and_its_files() {
    Case::check_states(&fixture(), seed);
}

/// Answers with one vector. Another process must get the exclusive lease meanwhile, or
/// the answer is an error, which the console shows.
fn service(t: &Case, listener: TcpListener) -> Arc<AtomicUsize> {
    let requests = Arc::new(AtomicUsize::new(0));
    let (count, db, locks) = (requests.clone(), t.db.clone(), t.locks.clone());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = BufReader::new(stream.unwrap());
            let (mut size, mut line) = (0, String::new());
            while stream.read_line(&mut line).unwrap() > 2 {
                let header = line.to_ascii_lowercase();
                if let Some(value) = header.strip_prefix("content-length:") {
                    size = value.trim().parse().unwrap();
                }
                line.clear();
            }
            stream.read_exact(&mut vec![0; size]).unwrap();
            count.fetch_add(1, Ordering::SeqCst);
            let free = store::MemoryLock::open(&db, &locks, store::MemoryMode::Write)
                .and_then(|lock| lock.acquire(Duration::ZERO))
                .is_ok();
            let status = if free { "200 OK" } else { "503 Held" };
            let body = json!({"data": [{"embedding": vector()}]}).to_string();
            let size = body.len();
            write!(
                stream.get_mut(),
                "HTTP/1.1 {status}\r\nContent-Length: {size}\r\nConnection: close\r\n\r\n{body}"
            )
            .unwrap();
        }
    });
    requests
}

fn vector() -> Vec<f64> {
    [vec![1.0], vec![0.0; 1023]].concat()
}

#[test]
fn the_service_works_between_two_reads_and_only_for_vectors() {
    let data = fixture();
    let pull = &data["readers"]["pull"];
    for (vectors, answer) in [(1, &data["vector"]), (0, &pull["answer"])] {
        let mut t = Case::new(&data, &json!({}), seed);
        if vectors == 1 {
            let options = store::ConnectOptions {
                timeout: None,
                vec_loading: store::VecLoading::Bundled,
            };
            let c = store::connect(&t.db, options).unwrap();
            ExternalStore::new(&c, &clock).unwrap();
            vector_index::upsert_vector(&c.conn, 1, &vector(), 1024, "external_chunks_vec")
                .unwrap();
            c.conn
                .execute(
                    "INSERT INTO external_store_meta(key,value) VALUES (?,'synthetic-v1')",
                    [EMBEDDING_FINGERPRINT_KEY],
                )
                .unwrap();
        }
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let config = format!(
            "[memory]\nvector_mode='optional'\n[memory.embedding]\nenabled=true\nfingerprint='synthetic-v1'\nbase_url='http://{}/v1/'\nmodel='synthetic-model'\napi_key_env='SYNTHETIC_KEY'\n",
            listener.local_addr().unwrap()
        );
        fs::write(t.project().join("harness_a.toml"), config).unwrap();
        let requests = service(&t, listener);
        let before = t.files();
        let mut command = t.mir(&pull["argv"]);
        let out = command.env("SYNTHETIC_KEY", "fake-only").output().unwrap();
        let out = t.outcome(out);
        assert_eq!(out, *answer, "{vectors} vectors");
        assert_eq!(requests.load(Ordering::SeqCst), vectors);
        assert!(t.files() == before, "{vectors} vectors: pull wrote");
    }
}
