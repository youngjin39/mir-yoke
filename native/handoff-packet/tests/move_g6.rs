//! The vectors of text chunks: the size of a repair, a repair in parts, and the texts of
//! one request.
#![cfg(unix)]
#![forbid(unsafe_code)]

#[path = "support/memory_readers.rs"]
#[allow(dead_code)]
mod memory_readers;

use handoff_packet::mir_core::memory::store::{self, MemoryMode};
use memory_readers::Case;
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead as _, BufReader, Read as _, Write as _},
    net::TcpListener,
    path::Path,
    sync::{
        Arc, Mutex,
        mpsc::{Receiver, channel},
    },
};

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/move/g6.json")).unwrap()
}

/// An embedding service on 127.0.0.1. It tells the texts of each request and gives every
/// text a vector of its own.
struct Service {
    url: String,
    seen: Receiver<Vec<String>>,
    /// It fails while a request has a text with this word.
    down: Arc<Mutex<Option<String>>>,
}

impl Service {
    fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (send, seen) = channel();
        let down = Arc::new(Mutex::new(None::<String>));
        let word = down.clone();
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
                let mut body = vec![0; size];
                stream.read_exact(&mut body).unwrap();
                let request: Value = serde_json::from_slice(&body).unwrap();
                let texts: Vec<String> = serde_json::from_value(request["input"].clone()).unwrap();
                let word = word.lock().unwrap().clone();
                let fails = word.is_some_and(|w| texts.iter().any(|t| t.contains(&w)));
                let vectors: Vec<_> = texts.iter().map(|text| vector(text)).collect();
                let _ = send.send(texts);
                let status = ["200 OK", "500 Down"][usize::from(fails)];
                let body = json!({ "data": vectors }).to_string();
                let size = body.len();
                write!(
                    stream.get_mut(),
                    "HTTP/1.1 {status}\r\nContent-Length: {size}\r\nConnection: close\r\n\r\n{body}"
                )
                .unwrap();
            }
        });
        Self { url, seen, down }
    }

    /// The texts of each request since the last call.
    fn requests(&self) -> Vec<Vec<String>> {
        self.seen.try_iter().collect()
    }
}

fn vector(text: &str) -> Value {
    let mut vector = vec![0.0; 1024];
    vector[text.bytes().map(usize::from).sum::<usize>() % 1024] = 1.0;
    json!({ "embedding": vector })
}

struct Project {
    case: Case,
    service: Service,
}

impl Project {
    /// The files after a sync without a service, then with it. `without` leaves out one of
    /// "synced", "service" and "archives".
    fn new(files: Value, without: &str) -> Self {
        let mut data = fixture();
        if files.is_object() {
            files.as_object().unwrap().iter().for_each(|(path, text)| {
                data["files"][path] = text.clone();
            });
        }
        let case = Case::new(&data, &json!({}), |_, _| ());
        let service = Service::new();
        let project = Self { case, service };
        if without != "synced" {
            assert_eq!(project.mir(&json!(["sync"]))[0], 0);
        }
        let config = project.case.project().join("harness_a.toml");
        let mut text = fs::read_to_string(&config).unwrap();
        if without == "archives" {
            text.truncate(text.find("[[").unwrap());
        }
        let url = &project.service.url;
        let embedding = format!(
            "[memory]\nvector_mode='required'\n[memory.embedding]\nenabled=true\nrequired=true\nfingerprint='synthetic-v1'\nbase_url='{url}/v1/'\nmodel='synthetic-model'\n"
        );
        if without != "service" {
            fs::write(config, text.replace("[memory]\n", &embedding)).unwrap();
        }
        project
    }

    fn mir(&self, argv: &Value) -> Value {
        let mut command = self.case.mir(&json!(["context"]));
        command.args(argv.as_array().unwrap().iter().map(|a| a.as_str().unwrap()));
        let out = self.case.outcome(command.output().unwrap());
        let text = out.to_string().replace(&self.service.url, "@URL@");
        serde_json::from_str(&text).unwrap()
    }

    /// A normal close leaves no sidecar, so a later reader starts from a closed database.
    fn database(&self) -> store::Connection {
        let options = store::ConnectOptions {
            timeout: None,
            vec_loading: store::VecLoading::Bundled,
        };
        store::connect(&self.case.db, options).unwrap()
    }

    fn rows(&self, sql: &str) -> Vec<Value> {
        let db = self.database();
        let mut query = db.conn.prepare(sql).unwrap();
        let rows = query.query_map([], |r| r.get::<_, String>(0)).unwrap();
        rows.map(|row| json!(row.unwrap())).collect()
    }

    fn write(&self, path: &str, text: &Value) {
        let path = self.case.project().join(path);
        match text.as_str() {
            Some(text) => fs::write(path, text).unwrap(),
            None if path.is_dir() => fs::remove_dir(path).unwrap(),
            None => fs::remove_file(path).unwrap(),
        }
    }
}

/// Runs the steps of one case, as the case file's recipe says.
fn play(name: &str) {
    let data = fixture();
    let without = data["without"][name].as_str().unwrap_or_default();
    let mut p = Project::new(Value::Null, without);
    for (i, step) in data["cases"][name].as_array().unwrap().iter().enumerate() {
        let id = format!("{name}, step {}", i + 1);
        for (path, text) in step["write"].as_object().into_iter().flatten().rev() {
            p.write(path, text);
        }
        if let Some(sql) = step["sql"].as_str() {
            p.database().conn.execute_batch(sql).unwrap();
        }
        *p.service.down.lock().unwrap() = step["down"].as_str().map(str::to_owned);
        let before = p.case.files();
        assert_eq!(p.mir(&step["argv"]), step["out"], "{id}");
        let sizes: Vec<_> = p.service.requests().iter().map(Vec::len).collect();
        let wanted = step["requests"].as_array().cloned().unwrap_or_default();
        assert_eq!(json!(sizes), json!(wanted), "{id}: requests");
        let argv = step["argv"].as_array().unwrap();
        let reads = argv.contains(&json!("--dry-run")) || step["out"][0] == 2;
        if reads && step["may_write"] != true {
            assert!(p.case.files() == before, "{id}: something was written");
        }
        if step["vectors"].is_string() {
            let sql = data["vectors"].as_str().unwrap();
            assert_eq!(p.rows(sql), [step["vectors"].clone()], "{id}: vectors");
        }
    }
}

#[test]
fn backfill_plan_counts_and_asks_nothing() {
    play("plan");
    play("nothing to do");
}

#[test]
fn a_repair_and_its_plan_mean_the_same_holes() {
    play("holes");
    play("no vector table");
}

#[test]
fn a_limit_takes_the_next_documents() {
    play("limit");
    play("one limit for all archives");
    play("a failed document counts for the limit");
}

#[test]
fn a_failed_request_leaves_its_document_as_it_was() {
    play("the service fails");
}

#[test]
fn without_a_service_everything_is_refused() {
    play("no service");
}

#[test]
fn the_dry_run_refuses_what_the_repair_refuses() {
    for name in [
        "never synced",
        "no archives",
        "017",
        "a hole in the ledger",
        "the root of an archive is gone",
    ] {
        play(name);
    }
}

#[test]
fn other_readers_and_writers_change_no_answer() {
    let data = fixture();
    let mut p = Project::new(Value::Null, "");
    let out = &data["cases"]["plan"][0]["out"];
    let mut command = p
        .case
        .mir(&json!(["context", "backfill-vectors", "--dry-run", "--db"]));
    command.arg(&p.case.db).current_dir("/");
    // A writer would wait for this lease and give up.
    let reader = p.case.lock(MemoryMode::Read).unwrap();
    assert_eq!(p.case.outcome(command.output().unwrap()), *out);
    drop(reader);
    // Committed in the WAL only: SQLite's own reader sees it, an immutable one would not.
    let live = p.database();
    let gone = "DELETE FROM external_documents WHERE relative_path='plum.md'";
    live.conn.execute_batch(gone).unwrap();
    let before = p.case.files();
    let out = p.mir(&json!(["backfill-vectors", "--dry-run"]));
    let lines = "notes: documents=3 chunks=5 changed=0\nplans: documents=0 chunks=0 changed=0\n";
    assert_eq!(out, json!([0, lines, ""]));
    let mut after = p.case.files();
    // SQLite marks the readers of a live WAL in its index.
    let index = Path::new("memory.db-shm").as_os_str();
    after.insert(index.to_owned(), before[index].clone());
    assert!(after == before, "a dry run wrote");
}

#[test]
fn a_request_holds_no_more_texts_than_asked() {
    let part = |i| format!("Paragraph {i:02} of the long note.");
    let long = |n| (1..=n).map(part).collect::<Vec<_>>().join("\n\n");
    let files = json!({"notes/long.md": long(20)});
    let vectors = "SELECT text_hash || hex(embedding) FROM external_chunks c
        JOIN external_chunks_vec v ON v.rowid=c.id JOIN external_documents d ON d.id=document_id
        WHERE relative_path='long.md' ORDER BY chunk_index";
    let repair = "--reindex-missing-vectors";
    let mut stored = Vec::new();
    for (argv, sizes) in [
        (json!(["backfill-vectors"]), vec![20]),
        (
            json!(["backfill-vectors", "--batch-size", "1"]),
            vec![1; 20],
        ),
        (
            json!(["backfill-vectors", "--batch-size", "16"]),
            vec![16, 4],
        ),
        (json!(["sync", repair]), vec![20]),
        (json!(["sync", repair, "--embed-batch-size=1"]), vec![1; 20]),
        (
            json!(["sync", "--embed-batch-size", "16", repair]),
            vec![16, 4],
        ),
    ] {
        let p = Project::new(files.clone(), "");
        assert_eq!(p.mir(&argv)[0], 0, "{argv}");
        let requests = p.service.requests();
        // One text each: apple.md before the long document, pear.md and plum.md after it.
        let seen: Vec<_> = requests.iter().map(Vec::len).collect();
        assert_eq!(seen, [vec![1], sizes, vec![1, 1]].concat(), "{argv}");
        stored.push(p.rows(vectors));
    }
    assert_eq!(stored[0].len(), 20);
    assert!(stored.iter().all(|s| *s == stored[0]), "a vector moved");

    // An ordinary sync of a new document and of a changed one.
    let p = Project::new(Value::Null, "");
    for (name, n, argv, sizes) in [
        ("new.md", 20, json!(["sync"]), vec![20]),
        (
            "next.md",
            20,
            json!(["sync", "--embed-batch-size", "16"]),
            vec![16, 4],
        ),
        // Its last piece ends in another way now, and the rest keeps its vectors.
        ("new.md", 21, json!(["sync"]), vec![2]),
        (
            "next.md",
            37,
            json!(["sync", "--embed-batch-size", "16"]),
            vec![16, 2],
        ),
    ] {
        p.write(&format!("notes/{name}"), &json!(long(n)));
        assert_eq!(p.mir(&argv)[0], 0, "{name}: {argv}");
        let seen: Vec<_> = p.service.requests().iter().map(Vec::len).collect();
        assert_eq!(seen, sizes, "{name}: {argv}");
    }
}

/// 50 characters are more bytes here, and the cut falls inside a word.
#[test]
fn chunks_cut_inside_a_word_keep_their_byte_offsets() {
    let text = "Übermäßig süße Äpfel fielen über naïve Flöße dürrer Flüsse, während große Körbe müde weiterrollten 𝛼𝛽𝛾𝛿 bis öde Gärten";
    let p = Project::new(json!({"notes/words.md": text}), "");
    let offsets = "SELECT byte_start || ' ' || byte_end || ' ' || text_hash FROM external_chunks
        JOIN external_documents d ON d.id=document_id WHERE relative_path='words.md'
        ORDER BY chunk_index";
    let before = p.rows(offsets);
    let argv = json!(["backfill-vectors", "--batch-size", "2"]);
    assert_eq!(p.mir(&argv)[0], 0);
    assert_eq!(p.rows(offsets), before);
    let requests = p.service.requests().concat();
    let sent: Vec<_> = requests.iter().filter(|t| text.contains(*t)).collect();
    let slices: Vec<_> = before
        .iter()
        .map(|row| {
            let mut numbers = row.as_str().unwrap().split(' ').map(str::parse::<usize>);
            let (start, end) = (numbers.next().unwrap(), numbers.next().unwrap());
            &text[start.unwrap()..end.unwrap()]
        })
        .collect();
    assert_eq!(sent, slices);
    assert_eq!(slices.concat(), text);
    let cut =
        |s: &&str| s.chars().count() == 50 && s.len() > 50 && s.ends_with(char::is_alphabetic);
    assert!(
        slices.len() == 3 && slices[..2].iter().all(cut),
        "{slices:?}"
    );
    assert!(slices[1].starts_with(char::is_alphabetic), "{slices:?}");
}

#[test]
fn other_numbers_are_usage_errors() {
    let data = fixture();
    let mut p = Project::new(Value::Null, "");
    let before = p.case.files();
    let (help, sync) = (&data["help"], data["sync usage"].as_str().unwrap());
    let usage = help.as_str().unwrap().split_inclusive('\n').take(2);
    let usage = usage.collect::<String>();
    for flag in ["-h", "--help"] {
        let out = p.mir(&json!(["backfill-vectors", flag]));
        assert_eq!(out, json!([0, help, ""]));
    }
    for row in data["usage"].as_array().unwrap() {
        let (argv, message) = (&row[0], row[1].as_str().unwrap());
        let command = argv[0].as_str().unwrap();
        let usage = if command == "sync" { sync } else { &usage };
        let error = format!("{usage}mir context {command}: error: {message}\n");
        assert_eq!(p.mir(argv), json!([2, "", error]));
    }
    // An abbreviation of the new option stays unknown, as in the released `sync`.
    let error = "usage: mir context [-h] {pull,sync,backfill-vectors} ...\nmir context: error: unrecognized arguments: --embed 4\n";
    let short = json!(["sync", "--embed", "4"]);
    assert_eq!(p.mir(&short), json!([2, "", error]));
    assert!(p.service.requests().is_empty() && p.case.files() == before);
}
