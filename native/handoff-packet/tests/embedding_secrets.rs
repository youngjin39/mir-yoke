//! No message about the embedding service names its key, or a user, a password or a query of
//! an address.
#![cfg(unix)]
#![forbid(unsafe_code)]

#[path = "support/fact_vectors.rs"]
#[allow(dead_code)]
mod fact_vectors;
#[path = "support/memory_readers.rs"]
#[allow(dead_code)]
mod memory_readers;

use fact_vectors::{Service, answer, axis, configure, seed, vector};
use memory_readers::Case;
use serde_json::{Value, json};
use std::fs;

#[test]
fn no_command_shows_a_secret_of_the_service() {
    let data: Value =
        serde_json::from_str(include_str!("fixtures/embedding-secrets.json")).unwrap();
    let mut wrong = Vec::new();
    let rows = ["addresses", "keys"].map(|kind| data[kind].as_array().unwrap());
    for address in rows.into_iter().flatten() {
        let status = address["status"].as_str().map(str::to_owned);
        let service = Service::new(move |_, texts| {
            let (down, body) = answer("down", texts, axis);
            (status.clone().unwrap_or(down), body)
        });
        let t = Case::new(&data, &json!({}), |_, _| ());
        // One document and one fact without a vector, and one fact with one.
        assert_eq!(t.run(&json!(["context", "sync"]))[0], 0);
        seed(&t, &[(1, vector(&[1.0]))], &json!("synthetic-v1"));
        let query = address["query"].as_str().unwrap_or_default();
        let url = address["url"].as_str().map(str::to_owned);
        let url = url.unwrap_or_else(|| format!("{}{query}", service.url));
        configure(&t, &data, &url, "synthetic-v1");
        let reason = address["reason"].as_str().unwrap();
        let reason = reason.replace("@URL@", &service.url);
        // `doctor --json` writes the same text as a string of JSON.
        let quoted = json!(reason).to_string();
        let told = |text: &str| text.contains(&reason) || text.contains(quoted.trim_matches('"'));
        for (i, command) in data["commands"].as_array().unwrap().iter().enumerate() {
            // A sync asks for a text that is new to it.
            let new = t.project().join(format!("docs/new-{i}.md"));
            fs::write(new, format!("delta epsilon {i}\n")).unwrap();
            let mut mir = t.mir(&command["argv"]);
            if let Some(env) = address["env"].as_array() {
                mir.env(env[0].as_str().unwrap(), env[1].as_str().unwrap());
            }
            let out = t.outcome(mir.output().unwrap());
            let text = format!("{}{}", out[1].as_str().unwrap(), out[2].as_str().unwrap());
            let secrets = ["secret", "'ret", "somebody", "\\xe9"];
            let shown = secrets.iter().any(|secret| text.contains(secret));
            if shown || (command["reason"] == true && !told(&text)) {
                wrong.push(format!("{}: {}: {out}", address["id"], command["argv"]));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
