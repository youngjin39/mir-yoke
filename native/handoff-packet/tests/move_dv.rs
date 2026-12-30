#![forbid(unsafe_code)]

#[path = "support/fact_vectors.rs"]
mod fact_vectors;
#[path = "support/memory_readers.rs"]
#[allow(dead_code)]
mod memory_readers;

use fact_vectors::{Service, answer, axis, configure, open, seed, vector};
use handoff_packet::mir_cli::memory;
use handoff_packet::mir_core::memory::{
    external_store::EMBEDDING_FINGERPRINT_KEY, vector_index as vi,
};
use memory_readers::Case;
use serde_json::{Value, json};
use std::{
    fs,
    net::{SocketAddr, TcpListener, TcpStream},
    sync::mpsc::channel,
    time::{Duration, SystemTime},
};

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/move/dv.json")).unwrap()
}

/// An address where nobody listens any more.
fn nobody() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap()
}

/// The address of the named service, and the service itself if it listens.
fn service(kind: &Value) -> (String, Option<Service>) {
    let kind = kind.as_str().unwrap_or_default().to_owned();
    if kind.is_empty() {
        return (String::new(), None);
    }
    if kind == "refused" {
        return (format!("http://{}/v1/", nobody()), None);
    }
    let service = Service::new(move |_, texts| {
        if kind == "slow" {
            std::thread::sleep(Duration::from_secs(2));
        }
        answer(&kind, texts, axis)
    });
    (service.url.clone(), Some(service))
}

/// Windows asks a port without a listener again and tells only after two seconds that it refuses.
const PATIENT: &str = "timeout_sec=5";

/// The project in this state. No address: the configuration enables no embedding.
fn case(state: &Value, url: &str) -> Case {
    let mut data = fixture();
    let t = Case::new(&data, state, |c, project| {
        let sql = "INSERT INTO external_archives
            (id,slug,root_path,mode,owner,created_at,last_scanned_at)
            VALUES (1,'docs',?,'indexed','family:docs','2030-01-01','2030-01-01')";
        let docs = project.join("docs");
        c.execute(sql, [docs.to_str().unwrap()]).unwrap();
    });
    let embedding = match url {
        "" => "enabled=false",
        _ => data["embedding"].as_str().unwrap(),
    };
    let config = data["config"].as_str().unwrap();
    let config = config
        .replace("@MODE@", state["mode"].as_str().unwrap_or("optional"))
        .replace("@EMBEDDING@", embedding)
        .replace(
            "timeout_sec=1",
            match &state["service"] {
                Value::String(kind) if cfg!(windows) && kind == "refused" => PATIENT,
                _ => "timeout_sec=1",
            },
        )
        .replace("@REQUIRED@", &(state["required"] == true).to_string());
    data["config"] = json!(config);
    configure(&t, &data, url, "synthetic-v1");
    let ids = |of: &Value| -> Vec<i64> { serde_json::from_value(of.clone()).unwrap_or_default() };
    let c = open(&t).conn;
    for id in ids(&state["marked"]) {
        let sql = "UPDATE external_documents SET vec_indexed_at='then' WHERE id=?";
        c.execute(sql, [id]).unwrap();
    }
    if state["chunks"].is_array() {
        let table = "external_chunks_vec";
        vi::ensure_vec_table(&c, 1024, table).unwrap();
        for id in ids(&state["chunks"]) {
            vi::upsert_vector(&c, id, &vector(&[1.0]), 1024, table).unwrap();
        }
        let sql = "INSERT INTO external_store_meta(key,value) VALUES (?,'synthetic-v1')";
        c.execute(sql, [EMBEDDING_FINGERPRINT_KEY]).unwrap();
    }
    drop(c);
    if state["facts"].is_object() {
        let rows = ids(&state["facts"]["vectors"]).into_iter();
        let rows: Vec<_> = rows.map(|id| (id, vector(&[1.0]))).collect();
        seed(&t, &rows, &state["facts"]["encoder"]);
    }
    t
}

fn doctor(form: &[&str]) -> Value {
    json!([&["memory", "doctor"], form].concat())
}

fn report(answer: &Value) -> Value {
    serde_json::from_str(answer[1].as_str().unwrap()).unwrap()
}

#[test]
fn every_state_has_the_provider_s_answer_and_keeps_its_files() {
    let refused = TcpStream::connect(nobody()).unwrap_err().raw_os_error();
    let refused = refused.unwrap();
    let refused = format!("[Errno {refused}] Connection refused");
    for state in fixture()["states"].as_array().unwrap() {
        let (id, fields) = (&state["id"], &state["fields"]);
        let (url, service) = service(&state["service"]);
        let mut t = case(state, &url);
        let want = state["python"].to_string();
        let want = want.replace("@URL@", &url).replace("@REFUSED@", &refused);
        let mut want: Value = serde_json::from_str(&want).unwrap();
        let mut text = want["text"].as_str().unwrap().to_owned();
        if fields.is_array() {
            want["vector"]["facts_missing_vectors"] = fields[0].clone();
            want["vector"]["fact_index"] = fields[1].clone();
            if fields[1] != "ready" {
                text += &format!("  facts: {}\n", fields[1].as_str().unwrap());
            }
            want["vector"]["chunk_index"] = json!("ready");
            want["vector"]["chunks_missing_vectors"] = fields[2].clone();
            if fields[2] != 0 {
                let line = "have no vector, run 'mir context backfill-vectors'";
                text += &format!("  chunks: {} {line}\n", fields[2]);
            }
        }
        let before = t.files();
        let answer = t.run(&doctor(&["--json"]));
        let report = report(&answer);
        assert_eq!(report["vector"], want["vector"], "{id}");
        assert_eq!(report["errors"], want["errors"], "{id}");
        assert_eq!(
            json!([answer[0], answer[2]]),
            json!([want["exit"], ""]),
            "{id}"
        );
        assert_eq!(t.run(&doctor(&[])), json!([want["exit"], text, ""]), "{id}");
        assert!(t.files() == before, "{id}: doctor wrote");
        // The slow service notes a request after its answer, so too late for this test.
        if let Some(service) = service.filter(|_| state["service"] != "slow") {
            let one = ["mir memory doctor"];
            assert_eq!(service.requests(), json!([one, one]), "{id}");
        }
    }
}

/// Where the provider would say `ready` or print a password.
#[test]
fn a_useless_vector_is_no_answer_and_no_password_is_printed() {
    for state in fixture()["new"].as_array().unwrap() {
        let id = &state["id"];
        let (address, _service) = service(&state["service"]);
        let query = state["query"].as_str().unwrap_or_default();
        let url = format!("{}{query}", state["url"].as_str().unwrap_or(&address));
        let t = case(state, &url);
        let run = |form: &[&str]| {
            let mut command = t.mir(&doctor(form));
            if let Some(env) = state["env"].as_array() {
                command.env(env[0].as_str().unwrap(), env[1].as_str().unwrap());
            }
            let answer = t.outcome(command.output().unwrap());
            assert!(!answer.to_string().contains("secret"), "{id}: {answer}");
            answer
        };
        let vector = &report(&run(&["--json"]))["vector"];
        let reason = state["reason"].as_str().unwrap().replace("@URL@", &address);
        assert_eq!(vector["embedding_reason"], reason, "{id}");
        assert_eq!(vector["status"], "unavailable", "{id}");
        assert_eq!(run(&[])[0], 0, "{id}");
    }
}

/// The service is asked once and without a lease; the inspection sees what came meanwhile.
#[test]
fn a_writer_works_while_the_service_does() {
    let (asked, wait) = channel();
    let (go, hold) = channel::<()>();
    let service = Service::new(move |_, texts| {
        asked.send(()).unwrap();
        hold.recv().unwrap();
        answer("", texts, axis)
    });
    let t = case(&json!({"wal": "live"}), &service.url);
    let config = t.project().join("harness_a.toml");
    let text = fs::read_to_string(&config).unwrap();
    fs::write(&config, text.replace("timeout_sec=1", "timeout_sec=60")).unwrap();
    let child = t.mir(&doctor(&["--json"])).spawn().unwrap();
    wait.recv_timeout(Duration::from_secs(30)).unwrap();
    let insert = "memory insert --subject kiwi --predicate note --object green";
    let insert: Vec<_> = insert.split(' ').collect();
    assert_eq!(t.run(&json!(insert)), json!([0, "fact id=1\n", ""]));
    go.send(()).unwrap();
    let answer = t.outcome(child.wait_with_output().unwrap());
    let vector = &report(&answer)["vector"];
    let actual = json!([answer[0], vector["status"], vector["facts_missing_vectors"]]);
    assert_eq!(actual, json!([0, "ready", 1]), "{answer}");
    assert_eq!(service.requests(), json!([["mir memory doctor"]]));
}

/// The sync refuses such an index, so the doctor says it, and the guide's way out works.
#[test]
fn document_vectors_of_another_encoder_are_named_and_can_be_rebuilt() {
    let service = Service::plain();
    let t = case(&json!({}), &service.url);
    let seeded = "DELETE FROM external_chunks_fts; DELETE FROM external_chunks;
        DELETE FROM external_documents; DELETE FROM external_archives;";
    open(&t).conn.execute_batch(seeded).unwrap();
    let sync = json!(["context", "sync"]);
    let index = || report(&t.run(&doctor(&["--json"])))["vector"]["chunk_index"].clone();
    let old = "the vectors are from an unknown or another encoder and 'mir context sync' refuses them; \
        sync once with embedding off and a glob_include that matches nothing, then with the real settings";
    let first = t.run(&sync);
    assert_eq!(first[0], 0, "{first}");
    assert_eq!(index(), "ready");
    for sql in [
        "UPDATE external_store_meta SET value='synthetic-v0' WHERE key=?",
        "DELETE FROM external_store_meta WHERE key=?",
    ] {
        open(&t)
            .conn
            .execute(sql, [EMBEDDING_FINGERPRINT_KEY])
            .unwrap();
        assert_eq!(index(), old, "{sql}");
        let text = t.run(&doctor(&[]))[1].to_string();
        assert!(text.contains(&format!("chunks: {old}")), "{text}");
        let refused = t.run(&sync);
        assert_ne!(refused[0], 0, "{sql}");
        assert!(
            refused.to_string().contains("encoder fingerprint"),
            "{refused}"
        );
    }
    let config = t.project().join("harness_a.toml");
    let real = fs::read_to_string(&config).unwrap();
    let off = real.replace(
        "enabled=true\nrequired=false",
        "enabled=false\nrequired=false",
    );
    assert_ne!(off, real);
    fs::write(&config, off + "glob_include=['no-such-file']\n").unwrap();
    let emptied = t.run(&sync);
    assert_eq!(emptied[0], 0, "{emptied}");
    fs::write(&config, real).unwrap();
    let filled = t.run(&sync);
    assert_eq!(filled[0], 0, "{filled}");
    let vector = report(&t.run(&doctor(&["--json"])))["vector"].clone();
    let actual = json!([vector["chunk_index"], vector["chunks_missing_vectors"]]);
    assert_eq!(actual, json!(["ready", 0]));
}

#[test]
fn the_library_asks_no_service_and_keeps_its_answer() {
    let service = Service::plain();
    let t = case(&json!({}), &service.url);
    let root = t.project();
    let found = memory::run_doctor(root, None, root, SystemTime::now, |_| Ok(open(&t)));
    let vector = json!({"embedding": "disabled", "mode": "optional", "sqlite_vec": "available",
        "status": "unavailable"});
    assert_eq!(found.unwrap().1["vector"], vector);
    assert_eq!(service.requests(), json!([]));
}
