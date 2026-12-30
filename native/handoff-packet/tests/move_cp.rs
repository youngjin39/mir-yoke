//! Repairs of the memory commands: a pull that names no path, vectors that a sync takes
//! away, the size of a request, and the key of the service from a file.
#![forbid(unsafe_code)]

#[path = "support/fact_vectors.rs"]
#[allow(dead_code)]
mod fact_vectors;
#[path = "support/memory_readers.rs"]
#[allow(dead_code)]
mod memory_readers;

use fact_vectors::{Service, answer, axis, open};
use handoff_packet::{user_runtime_install::sha256_bytes, windows_path::shown};
use memory_readers::Case;
use serde_json::{Value, json};
use std::{
    fs,
    io::Write as _,
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/move/cp.json")).unwrap()
}

const OUTSIDE: &str = "context pull refused: --path is '../escape', it must name a file or folder inside the project, relative to its root and without '..'\n";
const EMPTY: &str = "[degraded] no document matches inside the requested path scope (docs/plan.md) \u{2014} retry without --path, or with --history\n";

const NONE: &str = "[none] no match in 4 indexed documents and the facts \u{2014} try other words or the language of the documents; 'mir context sync' adds new documents, --history shows replaced ones\n";

/// Exempt since 2026-12-24, six answers; the case file keeps those of before. A path outside
/// the project is refused, it was left out with an advisory. A path without a match says so,
/// and since 2026-12-27 a search without one. Since then one of the words is enough, too.
fn wanted(name: &str, step: usize, before: &Value) -> Value {
    match (name, step) {
        ("a path outside", 3..=7) => json!([2, OUTSIDE, ""]),
        ("pull", 4) => json!([0, format!("{}{EMPTY}", before[1].as_str().unwrap()), ""]),
        ("only outdated hits", 5) => json!([0, NONE, ""]),
        ("pull", 3) => {
            let hit = |path, from, to, score, text| {
                format!(
                    "{{\"archive_slug\": \"notes\", \"relative_path\": \"{path}\", \"byte_start\": {from}, \"byte_end\": {to}, \"score\": {score}, \"status\": \"active\", \"snippet\": \"{text}\"}}"
                )
            };
            let others = [
                hit(
                    "apple.md",
                    0,
                    20,
                    0.01639344262295082,
                    "# Apple\\n\\napple note\\n",
                ),
                hit(
                    "long.md",
                    0,
                    30,
                    0.016129032258064516,
                    "First part of the long note.\\n\\n",
                ),
                hit(
                    "long.md",
                    30,
                    61,
                    0.016129032258064516,
                    "Second part of the long note.\\n\\n",
                ),
                hit(
                    "long.md",
                    61,
                    90,
                    0.016129032258064516,
                    "Third part of the long note.\\n",
                ),
            ];
            let one = before[1].as_str().unwrap().strip_suffix("]}\n").unwrap();
            json!([0, format!("{one}, {}]}}\n", others.join(", ")), ""])
        }
        _ => before.clone(),
    }
}

/// A project of the case file and two services. The second one must never be asked.
struct Project {
    data: Value,
    case: Case,
    service: Service,
    /// What is wrong with the first service: nothing, "down", "slow" or "moved".
    fault: Arc<Mutex<String>>,
    other: Service,
}

impl Project {
    fn new() -> Self {
        let data = fixture();
        let case = Case::new(&data, &json!({}), |_, _| ());
        let other = Service::plain();
        let (fault, elsewhere) = (Arc::new(Mutex::new(String::new())), other.url.clone());
        let now = fault.clone();
        let service = Service::new(move |_, texts| {
            let fault = now.lock().unwrap().clone();
            if fault == "slow" {
                std::thread::sleep(Duration::from_millis(1500));
            }
            let (status, body) = answer(&fault, texts, axis);
            let moved = format!("307 Moved\r\nLocation: {elsewhere}embeddings");
            (if fault == "moved" { moved } else { status }, body)
        });
        Self {
            data,
            case,
            service,
            fault,
            other,
        }
    }

    /// The configuration of the case file with this section, or without one.
    fn configure(&self, embedding: Option<&str>) {
        let text = self.data["files"]["harness_a.toml"].as_str().unwrap();
        let section = embedding.map_or(String::new(), |e| self.place(e));
        fs::write(
            self.case.project().join("harness_a.toml"),
            text.replacen("[memory]\n", &format!("[memory]\n{section}"), 1),
        )
        .unwrap();
    }

    fn place(&self, text: &str) -> String {
        let port = self.service.url.trim_end_matches("/v1/");
        let port = port.rsplit(':').next().unwrap();
        text.replace("@URL@", &self.service.url)
            .replace("@OTHER@", &self.other.url)
            .replace("@PORT@", port)
            .replace("@BASE@", &self.base())
    }

    fn base(&self) -> String {
        shown(self.case.project().parent().unwrap().display())
    }

    fn outcome(&self, out: std::process::Output) -> Value {
        let text = self.case.outcome(out).to_string();
        let text = text.replace(&self.service.url, "@URL@");
        serde_json::from_str(&text.replace(&self.base(), "@BASE@")).unwrap()
    }

    fn write(&self, files: &Value) {
        for (path, text) in files.as_object().into_iter().flatten() {
            let path = self.case.project().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            match text {
                // A long text: this many paragraphs, each of them one piece.
                Value::Number(_) | Value::Array(_) => {
                    let word = text[0].as_str().unwrap_or("Paragraph");
                    let count = text.as_u64().or(text[1].as_u64()).unwrap();
                    let part = |i| format!("{word} {i:03} of a long and quite even document.");
                    let parts: Vec<_> = (0..count).map(part).collect();
                    fs::write(path, parts.join("\n\n")).unwrap();
                }
                Value::Null => fs::remove_file(path).unwrap(),
                text => fs::write(path, text.as_str().unwrap()).unwrap(),
            }
        }
    }

    /// The edit hook of both programs, for an edit of this file.
    fn hook(&self, path: &str) -> Value {
        let mir = env!("CARGO_BIN_EXE_mir");
        let sum = sha256_bytes(&fs::read(mir).unwrap());
        let receipt = json!({"cli": {"executable": mir, "sha256": sum}});
        let project = self.case.project();
        fs::write(
            project.join(".mir/bootstrap-receipt.json"),
            receipt.to_string(),
        )
        .unwrap();
        let mut child = self
            .case
            .program(env!("CARGO_BIN_EXE_project-hooks"))
            .arg("post-edit-memory-sync")
            .env("CLAUDE_PROJECT_DIR", project)
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let event = json!({"tool_input": {"file_path": path}}).to_string();
        let mut input = child.stdin.take().unwrap();
        input.write_all(event.as_bytes()).unwrap();
        drop(input);
        self.outcome(child.wait_with_output().unwrap())
    }

    /// Runs the steps of one case, as the recipe of the case file says.
    fn play(&self, name: &str) {
        for (i, step) in self.data["steps"][name]
            .as_array()
            .unwrap()
            .iter()
            .enumerate()
        {
            let id = format!("{name}, step {}", i + 1);
            if let Some(settings) = step.get("settings") {
                let settings = self.data["settings"][settings.as_str().unwrap()].as_str();
                self.configure(Some(settings.unwrap()));
            }
            self.write(&step["write"]);
            if let Some(sql) = step["sql"].as_str() {
                open(&self.case).conn.execute_batch(sql).unwrap();
            }
            *self.fault.lock().unwrap() = step["fault"].as_str().unwrap_or("").into();
            let out = match step["hook"].as_str() {
                Some(path) => self.hook(path),
                None => {
                    let folder = step["cwd"].as_str().unwrap_or(".");
                    let mut mir = self.case.mir(&step["argv"]);
                    mir.current_dir(self.case.project().join(folder));
                    self.outcome(mir.output().unwrap())
                }
            };
            assert_eq!(out, wanted(name, i + 1, &step["out"]), "{id}");
            let sent = self.service.requests();
            let requests = sent.as_array().unwrap().iter();
            let sizes: Vec<_> = requests.map(|r| r.as_array().unwrap().len()).collect();
            if let Some(wanted) = step.get("sent") {
                assert_eq!(sent, *wanted, "{id}: texts");
            }
            if let Some(wanted) = step.get("requests") {
                assert_eq!(json!(sizes), *wanted, "{id}: requests");
            }
            if let Some(wanted) = step.get("vectors") {
                assert_eq!(self.vectors(), *wanted, "{id}: vectors");
            }
        }
    }

    /// Path, stored vectors and pieces of each document.
    fn vectors(&self) -> Value {
        let c = open(&self.case).conn;
        let sql = self.data["vectors"].as_str().unwrap();
        c.query_row(sql, [], |r| r.get::<_, String>(0))
            .unwrap()
            .into()
    }
}

#[test]
fn a_pull_without_a_path_asks_every_archive() {
    Project::new().play("pull");
}

#[test]
fn a_sync_names_the_documents_that_lose_their_vectors() {
    for name in [
        "service down",
        "service slow",
        "switched off",
        "many documents",
        "required",
    ] {
        Project::new().play(name);
    }
}

#[test]
fn a_piece_keeps_its_vector_until_its_text_changes() {
    Project::new().play("vectors stay");
}

#[test]
fn a_folder_stored_as_a_relative_path_is_the_same_folder() {
    Project::new().play("relative folders");
}

#[test]
fn the_hits_of_the_named_path_come_first() {
    Project::new().play("own hits first");
    Project::new().play("own vectors first");
}

#[test]
fn a_pull_keeps_the_limits_of_its_project() {
    Project::new().play("limits");
    Project::new().play("answer size");
}

#[test]
fn a_pull_says_that_every_hit_is_outdated() {
    Project::new().play("only outdated hits");
}

#[test]
fn a_path_outside_the_project_is_refused() {
    Project::new().play("a path outside");
}

#[test]
fn the_edit_hook_passes_the_line_on() {
    Project::new().play("edit hook");
}

#[test]
fn a_request_holds_at_most_32_texts() {
    Project::new().play("request size");
    // The size of a request changes no stored byte.
    let [all, parts] = ["100", "7"].map(|size| {
        let p = Project::new();
        p.configure(p.data["settings"]["on"].as_str());
        p.write(&json!({"notes/long.md": 70}));
        let argv = json!(["context", "sync", "--embed-batch-size", size]);
        assert_eq!(p.case.run(&argv)[0], 0);
        let c = open(&p.case).conn;
        let sql = "SELECT group_concat(hex(embedding)) FROM external_chunks_vec";
        c.query_row(sql, [], |r| r.get::<_, String>(0)).unwrap()
    });
    assert!(all.len() > 70 * 1024 && all == parts);
}

#[test]
fn the_key_comes_from_a_file_only_under_its_rules() {
    let p = Project::new();
    let sync = json!(["context", "sync"]);
    // From here on one changed document is one request.
    assert_eq!(p.case.run(&sync)[0], 0);
    let data = &p.data["key"];
    let secret = data["secret"].as_str().unwrap();
    for (i, case) in data["cases"].as_array().unwrap().iter().enumerate() {
        let id = case["id"].as_str().unwrap();
        // Windows: the path has no drive there, and nothing asks for the owner.
        if cfg!(windows) && id == "a file of another account" {
            continue;
        }
        let mut settings = data["settings"].as_str().unwrap().to_owned();
        for (from, to) in case["settings"].as_object().into_iter().flatten() {
            assert!(settings.contains(from.as_str()), "{id}: {from}");
            settings = settings.replace(from.as_str(), to.as_str().unwrap());
        }
        p.configure(Some(&settings));
        let file = p.case.dir.path().join("settings.json");
        let _ = fs::remove_file(&file);
        let text = case["file"]
            .as_str()
            .unwrap_or(data["file"].as_str().unwrap());
        let text = match case["pad"].as_u64() {
            Some(size) => format!("{text}{}", " ".repeat(size as usize - text.len())),
            None => text.to_owned(),
        };
        match case["kind"].as_str() {
            Some("absent") => (),
            Some("folder") => fs::create_dir(&file).unwrap(),
            Some("link") => {
                let target = p.case.dir.path().join("target.json");
                fs::write(&target, text).unwrap();
                memory_readers::symlink(target, &file).unwrap();
            }
            _ => fs::write(&file, text).unwrap(),
        }
        *p.fault.lock().unwrap() = case["fault"].as_str().unwrap_or("").into();
        p.write(&json!({"notes/apple.md": format!("apple {i}")}));
        let run = |argv: &Value| {
            let mut command = p.case.mir(argv);
            for (name, value) in case["env"].as_object().into_iter().flatten() {
                command.env(name, p.place(value.as_str().unwrap()));
            }
            p.outcome(command.output().unwrap())
        };
        let out = run(&sync);
        assert_eq!(out[0], case["exit"].as_i64().unwrap_or(0), "{id}: {out}");
        let keys: Vec<_> = p.service.keys.try_iter().collect();
        assert_eq!(json!(keys), case["sent"], "{id}: {out}");
        let said = out[1].as_str().unwrap();
        let rule = case["rule"].as_str();
        match rule {
            Some(rule) => assert!(
                said.contains(&format!("memory.embedding.api_key_settings_path: {rule}\n")),
                "{id}: {out}"
            ),
            None => assert!(!said.contains("api_key_settings_path"), "{id}: {out}"),
        }
        assert!(!out.to_string().contains(secret), "{id}: {out}");
        assert_eq!(p.other.requests(), json!([]), "{id}: another service");
        // A pull that goes on without the service names the same rule.
        if let Some(rule) = rule.filter(|_| case["exit"] != 1) {
            let out = run(&json!(["context", "pull", "apple"]));
            let said = [&out[1], &out[2]].map(|s| s.as_str().unwrap()).concat();
            assert!(said.contains(rule), "{id}: {out}");
        }
        if file.is_dir() {
            fs::remove_dir(&file).unwrap();
        }
    }
}

/// The value may name any file; nothing reads it before the service is asked.
#[test]
fn the_setting_is_checked_with_the_others() {
    let p = Project::new();
    for (value, wanted) in p.data["key"]["values"].as_object().unwrap() {
        // A full path of Windows begins with its drive.
        let value = &value.replace("'/srv", if cfg!(windows) { "'C:/srv" } else { "'/srv" });
        p.configure(Some(&format!(
            "vector_mode='off'\n[memory.embedding]\napi_key_settings_path={value}\n"
        )));
        let out = p.outcome(p.case.mir(&json!(["context", "sync"])).output().unwrap());
        assert_eq!(out[0], wanted[0], "{value}: {out}");
        let said = [&out[1], &out[2]].map(|s| s.as_str().unwrap()).concat();
        assert!(said.contains(wanted[1].as_str().unwrap()), "{value}: {out}");
    }
}
