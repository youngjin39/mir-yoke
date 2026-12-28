//! Codex reads the `AGENTS.md` of a folder also when its `CLAUDE.md` has been deleted.
#![cfg(unix)]
#![forbid(unsafe_code)]

use handoff_packet::user_runtime_install::sha256_bytes;
use serde_json::{Value, json};
use std::{fs, path::Path, process::Command};

fn write(root: &Path, files: &Value) {
    for (name, text) in files.as_object().into_iter().flatten() {
        let at = root.join(name);
        fs::create_dir_all(at.parent().unwrap()).unwrap();
        if let Some(target) = text["link"].as_str() {
            std::os::unix::fs::symlink(target, at).unwrap();
        } else if let Some(text) = text.as_str() {
            fs::write(at, text).unwrap();
        } else {
            fs::remove_file(at).unwrap();
        }
    }
}

/// The record that a project writes for its own derivatives.
fn record(case: &Value) -> Value {
    let mut record = json!({
        "derivatives": {
            "agents": { "instructions": "full-body" },
            "nested": case["nested"],
            "permissions": { "digest": sha256_bytes(b""), "keys": [], "mode": "frozen" },
            "preserve": [],
        },
        "renderer_contract": 1,
        "repository": "kettle",
        "schema": "mir.derivatives@1",
    });
    record["digest"] = json!(sha256_bytes(record.to_string().as_bytes()));
    json!({
        "config/mir-derivatives.json": record.to_string(),
        ".codex/config.toml": "",
        ".mir/repo-profile.toml":
            "[repo]\nslug = \"kettle\"\noverlay_archetype = \"product_adopter\"\n",
    })
}

#[test]
fn the_check_names_instructions_whose_source_is_gone() {
    let fixture = include_str!("fixtures/leftover-contracts.json");
    let fixture: Value = serde_json::from_str(fixture).unwrap();
    let cases = fixture["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 6);
    let mut wrong = Vec::new();
    for case in cases {
        let folder = tempfile::tempdir().unwrap();
        // The generator refuses a project that is reached through a link.
        let root = folder.path().canonicalize().unwrap();
        write(&root, &json!({ "CLAUDE.md": "# Kettle\n" }));
        write(&root, &case["files"]);
        let mut options = vec!["generate-derivatives", "--project-root", "."];
        if case["nested"].is_string() {
            write(&root, &record(case));
            options.push("--composition");
        }
        let git = |argv: &[&str]| {
            let mut git = Command::new("git");
            git.args(argv).current_dir(&root);
            git.env("GIT_CONFIG_GLOBAL", "/dev/null");
            assert!(git.status().unwrap().success(), "{argv:?}");
        };
        git(&["init", "-q"]);
        git(&["add", "-A"]);
        for (step, run) in case["runs"].as_array().unwrap().iter().enumerate() {
            write(&root, &run["change"]);
            let argv = run["argv"].as_array().unwrap().iter();
            let output = Command::new(env!("CARGO_BIN_EXE_mir"))
                .args(&options)
                .args(argv.map(|word| word.as_str().unwrap()))
                .current_dir(&root)
                .output()
                .unwrap();
            // A write leaves its files to Git, as a person does.
            git(&["add", "-A"]);
            let text = |bytes| String::from_utf8(bytes).unwrap();
            let got = json!([
                output.status.code(),
                text(output.stdout),
                text(output.stderr)
            ]);
            if got != run["want"] {
                wrong.push(format!(
                    "{} {step}\n  got {got}\n want {}",
                    case["id"], run["want"]
                ));
                break;
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
