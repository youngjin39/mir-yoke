//! A synthetic embedding service, and the fact vectors of a synthetic project.
use super::memory_readers::Case;
use handoff_packet::mir_core::memory::store;
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead as _, BufReader, Read as _, Write as _},
    net::TcpListener,
    sync::mpsc::{Receiver, channel},
};

/// 1,024 numbers that begin with `head`, at length one.
pub fn vector(head: &[f64]) -> Vec<f64> {
    let length = head.iter().map(|x| x * x).sum::<f64>().sqrt();
    let mut vector: Vec<_> = head.iter().map(|x| x / length).collect();
    vector.resize(1024, 0.0);
    vector
}

/// The vector of a text in these tests: one axis for each length.
pub fn axis(text: &str) -> Vec<f64> {
    vector(&[vec![0.0; text.len()], vec![1.0]].concat())
}

/// Status line and body for one vector per text, or for the named fault.
pub fn answer(fault: &str, texts: &[String], of: impl Fn(&str) -> Vec<f64>) -> (String, String) {
    let mut rows: Vec<_> = texts.iter().map(|t| json!({"embedding": of(t)})).collect();
    match fault {
        "count" => drop(rows.pop()),
        "size" => rows[0] = json!({"embedding": [1.0, 0.0, 0.0]}),
        "nan" => rows[0]["embedding"][0] = json!("NaN"),
        _ => (),
    }
    let body = json!({"data": rows}).to_string().replace("\"NaN\"", "NaN");
    let status = if fault == "down" {
        "500 Down"
    } else {
        "200 OK"
    };
    (status.into(), body)
}

pub struct Service {
    pub url: String,
    texts: Receiver<Vec<String>>,
    /// The authorization header of each request, or an empty text.
    #[allow(dead_code)]
    pub keys: Receiver<String>,
}

impl Service {
    /// `reply` gets the number of the request, from 1, and its texts. The caller waits as
    /// long as `reply` works.
    pub fn new(
        mut reply: impl FnMut(usize, &[String]) -> (String, String) + Send + 'static,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1/", listener.local_addr().unwrap());
        let (send, texts) = channel();
        let (send_key, keys) = channel();
        std::thread::spawn(move || {
            for (i, stream) in listener.incoming().enumerate() {
                let mut stream = BufReader::new(stream.unwrap());
                let (mut size, mut line) = (0, String::new());
                let mut key = String::new();
                while stream.read_line(&mut line).unwrap() > 2 {
                    let header = line.to_ascii_lowercase();
                    if let Some(value) = header.strip_prefix("content-length:") {
                        size = value.trim().parse().unwrap();
                    } else if header.starts_with("authorization:") {
                        key = line[14..].trim().to_owned();
                    }
                    line.clear();
                }
                let mut body = vec![0; size];
                stream.read_exact(&mut body).unwrap();
                // A client that refuses its own header connects and says nothing.
                let Ok(body) = serde_json::from_slice::<Value>(&body) else {
                    continue;
                };
                let input: Vec<String> = serde_json::from_value(body["input"].clone()).unwrap();
                let (status, body) = reply(i + 1, &input);
                let _ = (send.send(input), send_key.send(key));
                let size = body.len();
                write!(
                    stream.get_mut(),
                    "HTTP/1.1 {status}\r\nContent-Length: {size}\r\nConnection: close\r\n\r\n{body}"
                )
                .unwrap();
            }
        });
        Self { url, texts, keys }
    }

    /// One working service that knows each text by `axis`.
    pub fn plain() -> Self {
        Self::new(|_, texts| answer("", texts, axis))
    }

    /// The texts of the requests since the last call.
    pub fn requests(&self) -> Value {
        json!(self.texts.try_iter().collect::<Vec<_>>())
    }
}

/// Writes the configuration of the case file for this service and encoder.
pub fn configure(t: &Case, data: &Value, url: &str, encoder: &str) {
    let text = data["config"].as_str().unwrap();
    let text = text.replace("@URL@", url).replace("@ENCODER@", encoder);
    fs::write(t.project().join("harness_a.toml"), text).unwrap();
}

/// A connection that can read and write vectors, as an older program had it.
pub fn open(t: &Case) -> store::Connection {
    let options = store::ConnectOptions {
        timeout: None,
        vec_loading: store::VecLoading::Bundled,
    };
    store::connect(&t.db, options).unwrap()
}

/// Stores vectors for `rows` of fact id and vector, and their encoder if it was recorded.
pub fn seed(t: &Case, rows: &[(i64, Vec<f64>)], encoder: &Value) {
    let c = open(t).conn;
    c.execute_batch(
        "CREATE VIRTUAL TABLE IF NOT EXISTS facts_vec USING vec0(embedding float[1024])",
    )
    .unwrap();
    for (id, vector) in rows {
        c.execute(
            "INSERT INTO facts_vec(rowid,embedding) VALUES (?,?)",
            (id, json!(vector).to_string()),
        )
        .unwrap();
        c.execute("UPDATE facts SET vec_indexed_at='then' WHERE id=?", [id])
            .unwrap();
    }
    if let Some(encoder) = encoder.as_str() {
        c.execute(
            "INSERT INTO external_store_meta(key,value) VALUES ('facts_embedding_fingerprint',?)",
            [encoder],
        )
        .unwrap();
    }
}
