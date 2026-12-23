//! No message about the embedding service names a user, a password or a key of an address.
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
fn no_command_shows_the_secrets_of_an_address() {
    let data: Value =
        serde_json::from_str(include_str!("fixtures/embedding-secrets.json")).unwrap();
    let mut wrong = Vec::new();
    for address in data["addresses"].as_array().unwrap() {
        let service = Service::new(|_, texts| answer("down", texts, axis));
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
            let shown = text.contains("secret") || text.contains("somebody");
            if shown || (command["reason"] == true && !text.contains(&reason)) {
                wrong.push(format!("{}: {}: {out}", address["id"], command["argv"]));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
