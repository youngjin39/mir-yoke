#![forbid(unsafe_code)]
use handoff_packet::{
    mir_cli::changes::snapshot_project,
    mir_core::memory::{
        external_store::{DEFAULT_EMBED_DIM, ExternalStore, Registration},
        store,
    },
};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::{BufRead, Read, Write},
    net::TcpListener,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

const FINGERPRINT: &str = "external_embedding_fingerprint";

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/move/k6.json")).unwrap()
}

fn connect(root: &Path, vec_loading: store::VecLoading) -> store::Connection {
    let options = store::ConnectOptions {
        timeout: None,
        vec_loading,
    };
    store::connect(&root.join(".mir/memory.db"), options).unwrap()
}

/// One synthetic encoder on a loopback port. It answers every request.
struct Backend {
    url: String,
    stop: Arc<AtomicBool>,
    thread: std::thread::JoinHandle<usize>,
}

impl Backend {
    fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}/v1/", listener.local_addr().unwrap());
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let thread = std::thread::spawn(move || {
            let mut calls = 0;
            loop {
                // A connection made before the client exited is still in the queue.
                let last = stopped.load(Ordering::SeqCst);
                match listener.accept() {
                    Ok((stream, _)) => {
                        calls += 1;
                        stream.set_nonblocking(false).unwrap();
                        answer(stream);
                    }
                    Err(_) if last => return calls,
                    Err(_) => std::thread::sleep(std::time::Duration::from_millis(5)),
                }
            }
        });
        Self { url, stop, thread }
    }

    fn calls(self) -> usize {
        self.stop.store(true, Ordering::SeqCst);
        self.thread.join().unwrap()
    }
}

fn answer(mut stream: std::net::TcpStream) {
    let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
    let mut size = 0;
    loop {
        let mut line = String::new();
        assert_ne!(reader.read_line(&mut line).unwrap(), 0);
        if line == "\r\n" {
            break;
        }
        if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
            size = n.trim().parse().unwrap();
        }
    }
    let mut body = vec![0; size];
    reader.read_exact(&mut body).unwrap();
    let request: Value = serde_json::from_slice(&body).unwrap();
    let mut vector = vec![0.; DEFAULT_EMBED_DIM];
    vector[0] = 1.;
    let data: Vec<_> = (0..request["input"].as_array().unwrap().len())
        .map(|i| json!({"index":i,"embedding":vector}))
        .collect();
    let body = json!({"data":data}).to_string();
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
}

struct Project {
    tmp: tempfile::TempDir,
}

impl Project {
    /// Two indexed archives under the template name, and one new file in the first.
    fn new(f: &Value, vectors: &str, recorded: &Value) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let p = Self { tmp };
        let root = &p.root();
        fs::create_dir(root.join(".mir")).unwrap();
        let profile = f["profile"].as_str().unwrap();
        fs::write(root.join(".mir/repo-profile.toml"), profile).unwrap();
        let c = connect(
            root,
            match vectors {
                "absent" | "plain" => store::VecLoading::Disabled,
                "empty" | "some" | "uncountable" => store::VecLoading::Bundled,
                other => panic!("unknown vectors {other}"),
            },
        );
        store::apply_migrations(&c.conn).unwrap();
        let es = ExternalStore::new(&c, &|| "fixed".into()).unwrap();
        let mut encode = |texts: &[String]| {
            let mut v = vec![0.; DEFAULT_EMBED_DIM];
            v[1] = 1.;
            Ok(vec![v; texts.len()])
        };
        for a in f["archives"].as_array().unwrap() {
            let dir = root.join(a[1].as_str().unwrap());
            fs::create_dir(&dir).unwrap();
            fs::write(dir.join("a.md"), "Sentinel.\n").unwrap();
            let id = es
                .register(&Registration {
                    slug: a[0].as_str().unwrap().into(),
                    root_path: dir.to_str().unwrap().into(),
                    mode: "indexed".into(),
                    owner: "family:your-harness".into(),
                    glob_include: vec!["**/*.md".into()],
                    glob_exclude: vec![],
                    historical_glob: vec![],
                    chunk_size: 800,
                    chunk_overlap: 100,
                })
                .unwrap();
            let scan = if ["some", "uncountable"].contains(&vectors) {
                es.scan_with_vectors(id, Some(&mut encode), Some("seed"), None)
            } else {
                es.scan(id, None)
            };
            assert!(scan.unwrap().failed.is_empty());
        }
        drop(c);
        let c = p.db();
        match vectors {
            "plain" => c
                .execute_batch("CREATE TABLE external_chunks_vec(embedding BLOB); INSERT INTO external_chunks_vec VALUES(x'00')")
                .unwrap(),
            "uncountable" => c
                .execute_batch("DROP TABLE external_chunks_vec_rowids")
                .unwrap(),
            _ => (),
        }
        c.execute("DELETE FROM external_store_meta WHERE key=?", [FINGERPRINT])
            .unwrap();
        if let Some(value) = recorded.as_str() {
            c.execute(
                "INSERT INTO external_store_meta VALUES(?,?)",
                [FINGERPRINT, value],
            )
            .unwrap();
        }
        fs::write(root.join("docs/new.md"), "New.\n").unwrap();
        p
    }

    fn root(&self) -> PathBuf {
        self.tmp.path().canonicalize().unwrap()
    }

    fn db(&self) -> Connection {
        Connection::open(self.root().join(".mir/memory.db")).unwrap()
    }

    fn files(&self) -> BTreeMap<String, String> {
        let mut files = snapshot_project(&self.root()).unwrap();
        files.retain(|name, _| name.starts_with(".mir/"));
        assert!(files.contains_key(".mir/memory.db"));
        files
    }

    /// `fields` are the extra members of the review.
    fn configure(&self, f: &Value, embedding: &Value, fields: &Value, url: &str) {
        let root = self.root();
        let mut approval = json!({"family":"cedar","archives":[]});
        let mut config = "[memory]\n".to_owned();
        let mut deliver = false;
        if !embedding.is_null() {
            let mut section = f["embedding"].clone();
            section
                .as_object_mut()
                .unwrap()
                .extend(embedding.as_object().unwrap().clone());
            if section["base_url"] == "@URL@" {
                section["base_url"] = url.into();
            }
            deliver = section["enabled"] == true;
            let mode = if section["required"] == true {
                "required"
            } else {
                "optional"
            };
            config.push_str(&format!("vector_mode='{mode}'\n[memory.embedding]\n"));
            for (key, value) in section.as_object().unwrap() {
                config.push_str(&format!("{key}={value}\n"));
            }
            approval["vector_mode"] = mode.into();
            approval["embedding"] = section;
        }
        for a in f["archives"].as_array().unwrap() {
            let (slug, dir) = (&a[0], &a[1]);
            config.push_str(&format!(
                "[[memory.external_archives]]\nslug={slug}\nroot={dir}\n"
            ));
            approval["archives"].as_array_mut().unwrap().push(
                json!({"classifier_id":"yoke-v1","deliver_documents":deliver,"archive":{
                    "slug":slug,"root":root.join(dir.as_str().unwrap()),"mode":"indexed",
                    "glob_include":["**/*.md"],"glob_exclude":[],"historical_glob":[],
                    "chunk_size":800,"chunk_overlap":100}}),
            );
        }
        fs::write(root.join("harness_a.toml"), config).unwrap();
        let mut review = json!({"root":root,"database":root.join(".mir/memory.db"),
            "slug":"cedar","approval":approval});
        review
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        fs::write(root.join("review.json"), review.to_string()).unwrap();
    }

    fn sync(&self, route: &str) -> Value {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_mir"));
        cmd.env_clear()
            // Windows opens no connection without the folder of the system.
            .envs(std::env::var_os("SystemRoot").map(|root| ("SystemRoot", root)))
            .env("TMPDIR", std::env::temp_dir())
            .env("NO_PROXY", "*")
            .current_dir(self.tmp.path())
            .args(["context", "sync"]);
        match route {
            "reviewed" => {
                cmd.args(["--scan-approval", "review.json"]);
            }
            "backfill" => {
                cmd.args(["--scan-approval", "review.json"])
                    .arg("--reindex-missing-vectors");
            }
            "daily" => (),
            other => panic!("unknown route {other}"),
        }
        let out = cmd.output().unwrap();
        json!([
            out.status.code(),
            String::from_utf8(out.stdout).unwrap(),
            String::from_utf8(out.stderr).unwrap()
        ])
    }

    fn state(&self) -> Value {
        let c = self.db();
        let lines = |sql: &str| {
            c.prepare(sql)
                .unwrap()
                .query_map([], |r| r.get(0))
                .unwrap()
                .collect::<rusqlite::Result<Vec<String>>>()
                .unwrap()
        };
        let docs = lines(
            "SELECT d.id||' '||a.slug||'/'||relative_path||' '||owner||' '||source_slug||' '||
             (vec_indexed_at IS NOT NULL)
             FROM external_documents d JOIN external_archives a ON a.id=d.archive_id ORDER BY d.id",
        );
        let meta =
            lines("SELECT rowid||' '||key||'='||value FROM external_store_meta ORDER BY rowid");
        let table = |name| c.table_exists(None, name).unwrap();
        let vectors = if table("external_chunks_vec_rowids") {
            json!(lines(
                "SELECT CAST(rowid AS TEXT) FROM external_chunks_vec_rowids ORDER BY rowid"
            ))
        } else {
            json!(table("external_chunks_vec"))
        };
        json!({"docs":docs,"meta":meta,"vectors":vectors})
    }
}

fn replay(route: &str) {
    let f = fixture();
    let mut failures = vec![];
    let cases = f[route].as_array().unwrap();
    assert!(!cases.is_empty());
    for case in cases {
        let columns: [&Value; 7] = std::array::from_fn(|i| &case[i]);
        let [name, vectors, recorded, fields, embedding, expected, state] = columns;
        assert_eq!(case.as_array().unwrap().len(), columns.len(), "{name}");
        let p = Project::new(&f, vectors.as_str().unwrap(), recorded);
        let expected = &f["outcomes"][expected.as_str().unwrap()];
        // Each run gets its own backend, so a repeated run has its own count.
        let run = || {
            let backend = Backend::new();
            p.configure(&f, embedding, fields, &backend.url);
            let before = p.files();
            let out = p.sync(route);
            json!({"out":out,"calls":backend.calls(),"same":p.files() == before})
        };
        let first = run();
        let after = p.state();
        let actual = json!({"first":first,"again":run()});
        eprintln!("{route} {name} {actual} {after}");
        for (actual, expected) in [
            (&actual, expected),
            (&after, &f["states"][state.as_str().unwrap()]),
        ] {
            if actual != expected {
                failures.push(json!([name, actual, expected]));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "case, actual, expected: {}",
        json!(failures)
    );
}

#[test]
fn daily_ignores_an_unrecorded_encoder() {
    replay("daily");
}

#[test]
fn reviewed_proves_the_encoder_first() {
    replay("reviewed");
}

#[test]
fn reviewed_backfill_proves_the_encoder_first() {
    replay("backfill");
}

#[test]
fn invalid_encoder_is_an_invalid_review() {
    let f = fixture();
    for form in f["invalid"].as_array().unwrap() {
        // The store records the same text, so only the grammar can refuse it.
        let recorded = json!(form.as_str().unwrap_or_default());
        let p = Project::new(&f, "some", &recorded);
        p.configure(&f, &Value::Null, &json!({"encoder":form}), "");
        let before = p.files();
        assert_eq!(
            p.sync("reviewed"),
            f["outcomes"]["refused"]["first"]["out"],
            "{form}"
        );
        assert_eq!(p.files(), before, "{form}");
    }
}

/// The reader that judges a live WAL moves its read mark in the -shm file. The other
/// refusals judged inside the database do the same. The database and the WAL stay.
#[test]
fn refusal_keeps_a_live_wal() {
    let f = fixture();
    let p = Project::new(&f, "some", &json!("synthetic"));
    p.configure(&f, &Value::Null, &json!({}), "");
    let c = p.db();
    c.pragma_update(None, "wal_autocheckpoint", 0).unwrap();
    c.execute("DELETE FROM external_store_meta WHERE key=?", [FINGERPRINT])
        .unwrap();
    let wal = p.root().join(".mir/memory.db-wal");
    assert!(wal.metadata().unwrap().len() > 32);
    let files = || {
        let mut files = p.files();
        assert!(files.remove(".mir/memory.db-shm").is_some());
        files
    };
    let before = files();
    assert_eq!(p.sync("reviewed"), f["outcomes"]["refused"]["first"]["out"]);
    assert_eq!(files(), before);
    drop(c);
}

#[test]
fn encoder_is_recorded_with_the_registrations() {
    let f = fixture();
    let p = Project::new(&f, "some", &Value::Null);
    p.configure(&f, &Value::Null, &json!({"encoder":"synthetic"}), "");
    p.db()
        .execute_batch(f["abort"]["sql"].as_str().unwrap())
        .unwrap();
    let before = p.state();
    assert_eq!(p.sync("reviewed"), f["abort"]["out"]);
    assert_eq!(p.state(), before);
}
