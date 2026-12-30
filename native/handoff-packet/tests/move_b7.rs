#![forbid(unsafe_code)]

#[path = "support/memory_readers.rs"]
#[allow(dead_code)]
mod memory_readers;

use handoff_packet::mir_core::memory::{external_store::*, store, vector_index};
use memory_readers::{Case, symlink};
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
};

const FORMS: [(&str, &[&str]); 2] = [("text", &[]), ("json", &["--json"])];

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/move/b7.json")).unwrap()
}

fn clock() -> String {
    "2026-11-15T00:00:00Z".into()
}

fn unit(axis: usize) -> Vec<f64> {
    let mut vector = vec![0.0; 1024];
    vector[axis] = 1.0;
    vector
}

/// One archive of two documents, each with one chunk and one vector.
fn seed(c: &Connection, project: &Path) {
    let db = project.join(".mir/memory.db");
    let options = store::ConnectOptions {
        timeout: None,
        vec_loading: store::VecLoading::Bundled,
    };
    let connection = store::connect(&db, options).unwrap();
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
    assert_eq!(archives.scan(id, None).unwrap().inserted, 2);
    for chunk in 0..2 {
        let (row, vector) = (chunk as i64 + 1, unit(chunk));
        vector_index::upsert_vector(&connection.conn, row, &vector, 1024, "external_chunks_vec")
            .unwrap();
    }
    let sql = "INSERT INTO external_store_meta(key,value) VALUES (?,'synthetic-v1')";
    connection
        .conn
        .execute(sql, [EMBEDDING_FINGERPRINT_KEY])
        .unwrap();
    drop(connection);
    // The others switched the file to WAL. This connection sees that only when it reads.
    c.execute_batch("SELECT count(*) FROM facts; PRAGMA journal_mode=DELETE")
        .unwrap();
}

/// Counts the requests of an embedding service that works, refuses or answers too little.
fn service(listener: TcpListener, kind: &'static str) -> Arc<AtomicUsize> {
    let requests = Arc::new(AtomicUsize::new(0));
    let count = requests.clone();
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
            let status = ["200 OK", "503 Refused"][usize::from(kind == "refuses")];
            let vector = unit(0)[..if kind == "short" { 2 } else { 1024 }].to_vec();
            let body = json!({"data": [{"embedding": vector}]}).to_string();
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

/// Points the project at a service of this kind.
fn configure(t: &Case, kind: &str) -> Arc<AtomicUsize> {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let config = format!(
        "[memory]\nvector_mode='optional'\n[memory.embedding]\nenabled={}\nfingerprint='synthetic-v1'\nbase_url='http://{}/v1/'\nmodel='synthetic-model'\napi_key_env='SYNTHETIC_KEY'\n",
        kind != "off",
        listener.local_addr().unwrap()
    );
    fs::write(t.project().join("harness_a.toml"), config).unwrap();
    match kind {
        "down" => Arc::default(),
        "refuses" => service(listener, "refuses"),
        "short" => service(listener, "short"),
        _ => service(listener, "works"),
    }
}

fn pull(t: &Case, form: &[&str]) -> Value {
    let argv = json!([&["context", "pull", "apple"][..], form].concat());
    let mut command = t.mir(&argv);
    let out = command.env("SYNTHETIC_KEY", "fake-only").output().unwrap();
    t.outcome(out)
}

/// Both forms of the pull give `want`, ask the service so many times and write nothing.
fn check(t: &mut Case, want: &Value, requests: (&AtomicUsize, usize), what: &str) {
    let before = t.files();
    for (form, args) in FORMS {
        let count = requests.0.load(Ordering::SeqCst);
        assert_eq!(pull(t, args), want[form], "{what}: {form}");
        let asked = requests.0.load(Ordering::SeqCst) - count;
        assert_eq!(asked, requests.1, "{what}: {form}: requests");
    }
    assert!(t.files() == before, "{what}: the pull wrote");
}

fn run(case: &Value) {
    let data = fixture();
    let id = case["id"].as_str().unwrap();
    let mut t = Case::new(&data, &json!({}), seed);
    let off = case["off"] == true;
    let (kind, twin) = [("works", "hybrid"), ("off", "text")][usize::from(off)];
    let mut requests = configure(&t, kind);
    let healthy = (&*requests, usize::from(!off));
    check(&mut t, &data["answers"][twin], healthy, "healthy twin");
    if let Some(kind) = case["service"].as_str() {
        requests = configure(&t, kind);
    }
    let c = Connection::open(&t.db).unwrap();
    c.execute_batch(case["sql"].as_str().unwrap_or("")).unwrap();
    drop(c);
    let want = match case["error"].as_str() {
        Some(error) => {
            let line = json!([1, "", format!("OperationalError: {error}\n")]);
            json!({"text": line, "json": line})
        }
        None => data["answers"][case["want"].as_str().unwrap()].clone(),
    };
    let asked = case["requests"].as_u64().unwrap() as usize;
    check(&mut t, &want, (&*requests, asked), id);
}

#[test]
fn fallback_does_not_hide_database_error() {
    let data = fixture();
    let cases = data["cases"].as_array().unwrap();
    run(cases.iter().find(|c| c["id"] == "no text index").unwrap());
}

#[test]
fn each_failure_names_the_part_that_failed() {
    for case in fixture()["cases"].as_array().unwrap() {
        run(case);
    }
}

/// The file behind each link has the bytes that the sync read, so only its place decides.
#[test]
fn a_hit_outside_its_archive_is_stale() {
    let data = fixture();
    for (id, want) in [
        ("untouched", "hybrid"),
        ("folder linked inside the archive", "hybrid"),
        ("archive moved behind a link", "hybrid"),
        ("folder linked to the outside", "stale"),
        ("file linked to the outside", "stale"),
        // A sync indexes no link, wherever it leads.
        ("file linked inside the archive", "stale"),
        ("changed", "stale"),
        ("removed", "stale"),
    ] {
        let mut t = Case::new(&data, &json!({}), seed);
        let requests = configure(&t, "works");
        let project = t.project().to_owned();
        let (notes, outside) = (project.join("notes"), project.join("outside"));
        let (folder, file) = (notes.join("sub"), notes.join("sub/pear.md"));
        let relink = |from: &Path, to: &Path| {
            fs::rename(from, to).unwrap();
            symlink(to, from).unwrap();
        };
        match id {
            "folder linked inside the archive" => relink(&folder, &notes.join("moved")),
            "archive moved behind a link" => relink(&notes, &outside),
            "folder linked to the outside" => relink(&folder, &outside),
            "file linked to the outside" => relink(&file, &outside),
            "file linked inside the archive" => relink(&file, &notes.join("moved")),
            "changed" => fs::write(&file, "apple pear fig\n").unwrap(),
            "removed" => fs::remove_file(&file).unwrap(),
            _ => (),
        }
        check(&mut t, &data["answers"][want], (&*requests, 1), id);
    }
}

/// Nobody can remove the working folder of a program on Windows.
#[cfg(unix)]
#[test]
fn a_pull_with_full_paths_needs_no_working_directory() {
    let data = fixture();
    let t = Case::new(&data, &json!({}), seed);
    let gone = t.dir.path().join("gone");
    fs::create_dir(&gone).unwrap();
    let out = std::process::Command::new("/bin/sh")
        .args([
            "-c",
            "rmdir ../gone && exec \"$0\" context pull apple --db \"$1\"",
        ])
        .args([Path::new(env!("CARGO_BIN_EXE_mir")), &t.db])
        .env_clear()
        .env("HOME", t.dir.path())
        .env("TMPDIR", &t.locks)
        .current_dir(&gone)
        .output()
        .unwrap();
    assert!(!gone.exists());
    assert_eq!(t.outcome(out), data["answers"]["text"]["text"]);
}
