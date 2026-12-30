#![forbid(unsafe_code)]

#[path = "support/memory_readers.rs"]
#[allow(dead_code)]
mod memory_readers;

use handoff_packet::mir_core::memory::store::{MemoryLock, MemoryMode};
use memory_readers::{Case, mode, repository, symlink};
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead as _, BufReader, Read as _, Write as _},
    net::TcpListener,
    path::Path,
    process::{Child, Command},
    sync::mpsc::{RecvTimeoutError, Sender, channel},
    thread::JoinHandle,
    time::{Duration, Instant},
};

/// The case file, with the writers in the place where `Case` looks for its commands.
fn fixture() -> Value {
    let text = include_str!("fixtures/move/b6.json");
    let mut data: Value = serde_json::from_str(text).unwrap();
    data["readers"] = data["writers"].clone();
    data
}

fn case(state: &Value) -> Case {
    let mut data = fixture();
    if let Some(name) = state["without"].as_str() {
        data["readers"].as_object_mut().unwrap().remove(name);
    }
    Case::new(&data, state, |_, _| ())
}

fn ask(db: &Path, sql: &str) -> Value {
    let c = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let text: String = c.query_row(sql, [], |r| r.get(0)).unwrap();
    json!(text)
}

fn documents(db: &Path) -> i64 {
    let count = ask(db, "SELECT CAST(count(*) AS TEXT) FROM external_documents");
    count.as_str().unwrap().parse().unwrap()
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(60), "{what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn ingest_cannot_pass_shared_reader() {
    let data = fixture();
    let mut t = case(&json!({}));
    let ingest = &data["writers"]["ingest-md"];
    let reader = t.lock(MemoryMode::Read).unwrap();
    let (before, start) = (t.files(), Instant::now());
    assert_eq!(t.run(&ingest["argv"]), data["refusals"]["locked"]["line"]);
    assert!(start.elapsed() >= Duration::from_secs(5));
    assert!(t.files() == before, "a refused ingest wrote");
    drop(reader);
    assert_eq!(t.run(&ingest["argv"]), ingest["answer"]);
}

#[test]
fn every_state_is_written_or_left_alone() {
    let data = fixture();
    for state in data["states"].as_array().unwrap() {
        // Windows has no modes.
        let of_modes = ["0500", "0777", "group"].map(Some);
        if cfg!(windows) && of_modes.contains(&state["setup"].as_str()) {
            continue;
        }
        let [id, want] = ["id", "want"].map(|key| state[key].as_str().unwrap());
        let mut t = case(state);
        let mir = t.db.parent().unwrap().to_owned();
        let real = t.dir.path().canonicalize().unwrap().join("real.db");
        match state["setup"].as_str() {
            Some("absent") => fs::remove_dir(&t.locks).unwrap(),
            Some("0500") => mode(&t.locks, 0o500),
            Some("0777") => mode(&t.locks, 0o777),
            Some("group") => mode(&mir, 0o775),
            Some("linked") => {
                fs::rename(&t.db, &real).unwrap();
                symlink(&real, &t.db).unwrap();
                repository(t.project());
            }
            Some("hard-linked") => fs::hard_link(&t.db, &real).unwrap(),
            Some("no database") => fs::remove_file(&t.db).unwrap(),
            _ => (),
        }
        let _lease = state["lease"].as_str().map(|lease| {
            let read = lease == "read";
            let mode = [MemoryMode::Write, MemoryMode::Read][usize::from(read)];
            t.lock(mode).unwrap()
        });
        if want != "answer" {
            t.check(id, want);
            continue;
        }
        for name in data["order"].as_array().unwrap() {
            let writer = &data["writers"][name.as_str().unwrap()];
            let other = state["sync"].as_str().filter(|_| name == "sync");
            let answer = other.map_or(&writer["answer"], |key| &data[key]);
            assert_eq!(t.run(&writer["argv"]), *answer, "{id}: {name}");
            if other.is_none() {
                let mut sidecars = ["-wal", "-shm", "-journal"].iter();
                let open = sidecars.any(|s| mir.join(format!("memory.db{s}")).exists());
                assert_eq!(open, state["wal"] == "live", "{id}: {name}: sidecars");
            }
        }
        let key = ["answer", "facts only"][usize::from(state["sync"].is_string())];
        let effect = &data["effect"];
        let sql = effect["sql"].as_str().unwrap();
        assert_eq!(ask(&t.db, sql), effect[key], "{id}");
        if t.locks.exists() {
            mode(&t.locks, 0o700);
        }
    }
}

/// What a writer admitted before it waited is worth nothing after the wait.
#[test]
fn a_change_during_the_wait_is_refused() {
    let data = fixture();
    for (change, want) in [
        ("removed", "absent"),
        ("replaced", "untrusted"),
        ("hole", "ledger changed"),
    ] {
        let mut t = case(&json!({}));
        let other = case(&json!({"sql": "UPDATE facts SET confidence=0.5"}));
        let reader = t.lock(MemoryMode::Read).unwrap();
        let writers = data["writers"].as_object().unwrap();
        let waiting: Vec<_> = writers
            .iter()
            .map(|(name, writer)| (name, t.mir(&writer["argv"]).spawn().unwrap()))
            .collect();
        std::thread::sleep(Duration::from_secs(2));
        match change {
            "removed" => fs::remove_file(&t.db).unwrap(),
            "replaced" => fs::rename(&other.db, &t.db).unwrap(),
            _ => Connection::open(&t.db)
                .unwrap()
                .execute_batch("DELETE FROM schema_migrations WHERE version='014'")
                .unwrap(),
        }
        let before = t.files();
        drop(reader);
        for (name, child) in waiting {
            let refusal = &data["refusals"][want];
            let line = refusal.get(name).unwrap_or(&refusal["line"]);
            let actual = t.outcome(child.wait_with_output().unwrap());
            assert_eq!(actual, *line, "{change}: {name}");
        }
        assert!(t.files() == before, "{change}: a refused writer wrote");
    }
}

/// A foreign SQLite lock stops the writer after its admission, with the file open.
#[test]
fn another_file_after_the_admission_is_refused() {
    let data = fixture();
    for (change, want) in [("removed", "absent"), ("replaced", "untrusted")] {
        let mut t = case(&json!({}));
        let other = case(&json!({}));
        let foreign = Connection::open(&t.db).unwrap();
        foreign.execute_batch("BEGIN EXCLUSIVE").unwrap();
        let writer = &data["writers"]["insert"];
        let child = t.mir(&writer["argv"]).spawn().unwrap();
        until("no lease was taken", || t.lock(MemoryMode::Read).is_err());
        std::thread::sleep(Duration::from_millis(300));
        // Nobody removes or replaces an open database on Windows, so the writer goes on.
        if cfg!(windows) {
            assert!(fs::remove_file(&t.db).is_err() && fs::rename(&other.db, &t.db).is_err());
            foreign.execute_batch("ROLLBACK").unwrap();
            let actual = t.outcome(child.wait_with_output().unwrap());
            assert_eq!(actual, writer["answer"], "{change}");
            continue;
        }
        let first = t.dir.path().join("first.db");
        fs::hard_link(&t.db, &first).unwrap();
        fs::remove_file(&t.db).unwrap();
        if change == "replaced" {
            fs::rename(&other.db, &t.db).unwrap();
        }
        let before = t.files();
        foreign.execute_batch("ROLLBACK").unwrap();
        let actual = t.outcome(child.wait_with_output().unwrap());
        assert_eq!(actual, data["refusals"][want]["line"], "{change}");
        assert!(t.files() == before, "{change}: a refused writer wrote");
        assert_eq!(ask(&first, "SELECT max(id) || '' FROM facts"), "2");
    }
}

#[test]
fn every_spelling_of_the_database_takes_one_lock() {
    let data = fixture();
    let t = case(&json!({}));
    let base = t.dir.path().canonicalize().unwrap();
    symlink(&base, base.join("alias")).unwrap();
    symlink(&t.db, base.join("leaf.db")).unwrap();
    let _reader = t.lock(MemoryMode::Read).unwrap();
    let mut running: Vec<(String, Child)> = vec![];
    for db in ["alias/project/.mir/memory.db", "leaf.db"] {
        for (name, writer) in data["writers"].as_object().unwrap() {
            // The configuration of a project refuses a linked database file.
            if name != "sync" || db != "leaf.db" {
                let mut command = t.mir(&writer["argv"]);
                command.arg("--db").arg(base.join(db));
                running.push((format!("{db}: {name}"), command.spawn().unwrap()));
            }
        }
    }
    for (id, child) in running {
        let actual = t.outcome(child.wait_with_output().unwrap());
        assert_eq!(actual, data["refusals"]["locked"]["line"], "{id}");
    }
}

/// A project whose notes are `count` new documents, and its running sync.
fn long_sync(count: usize) -> (Case, Child) {
    let t = case(&json!({}));
    let notes = t.project().join("notes");
    for i in 1..count {
        let text = format!("# Note {i}\n\n{}", "apple note ".repeat(20));
        fs::write(notes.join(format!("n{i}.md")), text).unwrap();
    }
    let mut command = t.mir(&fixture()["writers"]["sync"]["argv"]);
    let child = command.spawn().unwrap();
    (t, child)
}

/// Asks for the lease until the sender is gone, and tells the longest time without an answer. Only
/// the sync takes it for itself, so that is how long one of its writes lasted. A flush of a page in
/// the same time tells whether the disk was slow.
fn watch(t: &Case) -> (Sender<()>, JoinHandle<String>) {
    let (db, locks) = (t.db.clone(), t.locks.clone());
    let (end, ended) = channel();
    let watch = std::thread::spawn(move || {
        let (mut longest, mut told) = (Duration::ZERO, "no time at all".to_owned());
        let (mut since, mut flush) = (Instant::now(), None);
        while ended.recv_timeout(Duration::from_millis(20)) == Err(RecvTimeoutError::Timeout) {
            let lease = MemoryLock::open(&db, &locks, MemoryMode::Read);
            let Err(why) = lease.and_then(|lease| lease.acquire(Duration::ZERO)) else {
                (since, flush) = (Instant::now(), None);
                continue;
            };
            if flush.is_none() && since.elapsed() > Duration::from_secs(1) {
                let start = Instant::now();
                let mut page = fs::File::create(locks.join("page")).unwrap();
                page.write_all(&[0; 4096]).unwrap();
                page.sync_all().unwrap();
                flush = Some(start.elapsed());
            }
            if since.elapsed() > longest {
                longest = since.elapsed();
                told = format!("{longest:?} ({:?}), flush of a page: {flush:?}", why.kind());
            }
        }
        told
    });
    (end, watch)
}

#[test]
fn readers_answer_during_a_sync_of_2000_documents() {
    let (t, mut child) = long_sync(2000);
    let query = json!(["memory", "query", "apple"]);
    let rows = "  #1  fruit  lesson  apple\n  #2  fruit  lesson  old apple\n";
    let (end, watch) = watch(&t);
    let mut during = 0;
    while child.try_wait().unwrap().is_none() {
        let started = documents(&t.db) > 0;
        let readers = [(); 4].map(|()| t.mir(&query).spawn().unwrap());
        let start = Instant::now();
        for reader in readers {
            let answer = t.outcome(reader.wait_with_output().unwrap());
            if answer != json!([0, rows, ""]) {
                let (waited, syncs) = (start.elapsed(), child.try_wait().unwrap().is_none());
                drop(end);
                let held = watch.join().unwrap();
                panic!("{answer} after {waited:?}; sync runs: {syncs}, held the lease for {held}");
            }
        }
        during += usize::from(started && documents(&t.db) < 2000);
    }
    drop(end);
    watch.join().unwrap();
    let line = "notes: inserted=2000 reindexed=0 unchanged=0 deleted=0\n";
    let out = t.outcome(child.wait_with_output().unwrap());
    assert_eq!(out, json!([0, line, ""]));
    // A lease over the whole scan would let nobody answer before its end.
    assert!(during > 0, "no reader answered in the middle of the sync");
}

#[test]
fn one_lost_lease_ends_the_sync() {
    let (t, mut child) = long_sync(2000);
    // With another connection the last one of the sync writes nothing into the database, so the
    // time below is one of waiting and not of the disk.
    let other = Connection::open_with_flags(&t.db, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let mut reader = None;
    until("no lease between two documents", || {
        let started = documents(&t.db) > 0;
        reader = started.then(|| t.lock(MemoryMode::Read).ok()).flatten();
        reader.is_some()
    });
    let count = "SELECT count(*) FROM external_documents";
    let count = || other.query_row(count, [], |r| r.get::<_, i64>(0)).unwrap();
    let (indexed, start) = (count(), Instant::now());
    // One wait lasts five seconds, and two last ten.
    while child.try_wait().unwrap().is_none() {
        assert!(start.elapsed() < Duration::from_secs(9), "a second wait");
        std::thread::sleep(Duration::from_millis(20));
    }
    let out = t.outcome(child.wait_with_output().unwrap());
    assert_eq!(out, fixture()["refusals"]["locked"]["line"]);
    assert_eq!(count(), indexed);
    drop(reader);
}

/// Answers each request with what `answer` makes of its number, starting at 1. The
/// caller waits as long as `answer` works.
fn service(t: &Case, mut answer: impl FnMut(usize) -> bool + Send + 'static) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = listener.local_addr().unwrap();
    let config = t.project().join("harness_a.toml");
    let text = fs::read_to_string(&config).unwrap().replace(
        "[memory]\n",
        &format!(
            "[memory]\nvector_mode='required'\n[memory.embedding]\nenabled=true\nrequired=true\ntimeout_sec=60\nfingerprint='synthetic-v1'\nbase_url='http://{url}/v1/'\nmodel='synthetic-model'\napi_key_env='SYNTHETIC_KEY'\n"
        ),
    );
    fs::write(config, text).unwrap();
    std::thread::spawn(move || {
        for (i, stream) in listener.incoming().enumerate() {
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
            let status = ["500 Down", "200 OK"][usize::from(answer(i + 1))];
            let vector = [vec![1.0], vec![0.0; 1023]].concat();
            let body = json!({"data": [{"embedding": vector}]}).to_string();
            let size = body.len();
            write!(
                stream.get_mut(),
                "HTTP/1.1 {status}\r\nContent-Length: {size}\r\nConnection: close\r\n\r\n{body}"
            )
            .unwrap();
        }
    });
}

const BACKFILL: &str = "--reindex-missing-vectors";

fn sync_with_service(t: &Case, flag: Option<&str>) -> Value {
    let mut command = t.mir(&fixture()["writers"]["sync"]["argv"]);
    command.args(flag).env("SYNTHETIC_KEY", "fake-only");
    t.outcome(command.output().unwrap())
}

fn note(t: &Case, name: &str, text: &str) {
    fs::write(t.project().join("notes").join(name), text).unwrap();
}

/// Documents, chunks and vectors.
const COUNTS: &str = "SELECT (SELECT count(*) FROM external_documents) || ' ' ||
    (SELECT count(*) FROM external_chunks) || ' ' ||
    (SELECT count(*) FROM external_chunks_vec_rowids)";

/// The service answers only after a reader and a writer have finished: for a missing
/// vector, a new document and a changed one.
#[test]
fn others_read_and_write_while_the_service_works() {
    let data = fixture();
    let t = case(&json!({}));
    assert_eq!(t.run(&data["writers"]["sync"]["argv"])[0], 0);
    let query = json!(["memory", "query", "apple"]);
    let argv = [&query, &data["writers"]["insert"]["argv"]];
    let mut others: Vec<Command> = argv.map(|argv| t.mir(argv)).into();
    let (send, seen) = channel();
    service(&t, move |_| {
        for other in &mut others {
            send.send(other.output().unwrap()).unwrap();
        }
        true
    });
    for (flag, pear, line, counts) in [
        (
            Some(BACKFILL),
            None,
            "vector_coverage=1/1 reindexed=1 unchanged=0",
            "1 1 1",
        ),
        (
            None,
            Some("# Pear\n\npear note\n"),
            "inserted=1 reindexed=0 unchanged=1 deleted=0",
            "2 2 2",
        ),
        (
            None,
            Some("# Pear\n\nother note\n"),
            "inserted=0 reindexed=1 unchanged=1 deleted=0",
            "2 2 2",
        ),
    ] {
        if let Some(text) = pear {
            note(&t, "pear.md", text);
        }
        let out = sync_with_service(&t, flag);
        let others: Vec<Value> = seen.try_iter().map(|out| t.outcome(out)).collect();
        let codes: Vec<_> = others.iter().map(|out| out[0].clone()).collect();
        assert_eq!(codes, [0, 0], "{line}: {others:?}");
        assert_eq!(out, json!([0, format!("notes: {line}\n"), ""]));
        assert_eq!(ask(&t.db, COUNTS), counts, "{line}");
    }
}

/// While the service works, another sync removes the document or stores a newer text. The
/// slow one leaves it to the next run and says so, and calls no vectors broken.
#[test]
fn what_another_sync_did_meanwhile_stays() {
    let data = fixture();
    let sync = &data["writers"]["sync"]["argv"];
    let state = "SELECT (SELECT count(*) FROM external_chunks_vec_rowids) || ' ' ||
        count(*) || ' ' || coalesce(group_concat(file_hash || text_hash), '')
        FROM external_chunks LEFT JOIN external_documents d ON d.id=document_id";
    let newer = Some("# Apple\n\nnewer note\n");
    let left = "another run changed it meanwhile; left for the next run";
    let backfill = "source changed; run 'mir context sync' before vector backfill";
    let known = [
        (None, None, format!("reindex: {left}")),
        (None, newer, format!("reindex: {left}")),
        (Some(BACKFILL), newer, backfill.into()),
    ];
    let known = known.map(|case| (true, case));
    let new = (false, (None, newer, format!("insert: {left}")));
    let cases = known.into_iter().chain([new]);
    for ((stored, (flag, newer, reason)), mode) in
        cases.flat_map(|case| ["required", "optional"].map(|mode| (case.clone(), mode)))
    {
        let t = case(&json!({}));
        if stored {
            assert_eq!(t.run(sync)[0], 0);
        }
        if flag.is_none() {
            note(&t, "apple.md", "# Apple\n\nedited note\n");
        }
        let config = t.project().join("harness_a.toml");
        let (plain, file) = (
            fs::read(&config).unwrap(),
            t.project().join("notes/apple.md"),
        );
        let (mut other, db, (send, seen)) = (t.mir(sync), t.db.clone(), channel());
        service(&t, move |_| {
            // Without the service, so that the other sync does not wait for it.
            fs::write(&config, &plain).unwrap();
            match newer {
                Some(text) => fs::write(&file, text).unwrap(),
                None => fs::remove_file(&file).unwrap(),
            }
            send.send((other.output().unwrap(), ask(&db, state)))
                .unwrap();
            true
        });
        let config = t.project().join("harness_a.toml");
        let text = fs::read_to_string(&config).unwrap();
        let text = text.replace("vector_mode='required'", &format!("vector_mode='{mode}'"));
        let required = format!("required={}", mode == "required");
        fs::write(&config, text.replace("required=true", &required)).unwrap();
        let out = sync_with_service(&t, flag);
        let (other, stored) = seen.recv().unwrap();
        let other = t.outcome(other);
        assert_eq!(other[0], 0, "{other}");
        let line = format!("  [failed] apple.md: {reason}\n");
        assert_eq!(out[0], 1, "{mode}: {out}");
        let text = out[1].as_str().unwrap();
        assert!(
            text.contains(&line) && !text.contains("[degraded]"),
            "{mode}: {out}"
        );
        assert_eq!(ask(&t.db, state), stored, "{reason}");
    }
}

#[test]
fn a_document_is_committed_with_its_vectors_or_not_at_all() {
    let t = case(&json!({}));
    note(&t, "pear.md", "# Pear\n\npear note\n");
    service(&t, |request| request == 1);
    let out = sync_with_service(&t, None);
    assert_eq!(out[0], 1, "{out}");
    assert_eq!(ask(&t.db, COUNTS), "1 1 1", "{out}");
}

#[test]
fn a_sync_ends_when_another_file_takes_the_place_of_its_database() {
    let t = case(&json!({}));
    let other = case(&json!({}));
    let (from, to) = (other.db.clone(), t.db.clone());
    let before = fs::read(&from).unwrap();
    note(&t, "pear.md", "# Pear\n\npear note\n");
    service(&t, move |request| {
        if request == 2 {
            assert_eq!(fs::rename(&from, &to).is_ok(), cfg!(unix));
        }
        true
    });
    let out = sync_with_service(&t, None);
    // Nobody replaces an open database on Windows, so the sync goes on to its end.
    if cfg!(windows) {
        assert_eq!((&out[0], documents(&t.db)), (&json!(0), 2), "{out}");
        return;
    }
    assert_eq!(out, fixture()["refusals"]["untrusted"]["line"]);
    assert!(fs::read(&t.db).unwrap() == before, "the other file changed");
    // The first document was committed before, into the WAL of the first file. SQLite
    // leaves that WAL at the path, so a reader finds it there.
    assert_eq!(documents(&t.db), 1);
}
