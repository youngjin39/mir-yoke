//! An edited decision record becomes facts through the installed hook, where the project
//! asks for it.
#![cfg(unix)]
#![forbid(unsafe_code)]

#[path = "support/executable.rs"]
mod executable;
#[path = "support/shared_program.rs"]
mod shared_program;

use handoff_packet::mir_core::memory::store::{self, MemoryLock, MemoryMode};
use rusqlite::{Connection, types::Value as Cell};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::Write as _,
    os::unix::fs::{PermissionsExt as _, symlink},
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    time::{Duration, Instant},
};

const MIR: &str = env!("CARGO_BIN_EXE_mir");
const SERVICE: &str = "[memory]\nvector_mode='required'\n[memory.embedding]\nenabled=true\nrequired=true\ntimeout_sec=5\nfingerprint='synthetic-v1'\nbase_url='@URL@'\nmodel='synthetic-model'\napi_key_env='SYNTHETIC_KEY'\n";

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/move/d.json")).unwrap()
}

fn put(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn mode(path: &Path, bits: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(bits)).unwrap();
}

struct Project {
    _dir: tempfile::TempDir,
    base: PathBuf,
    root: PathBuf,
}

impl Project {
    /// A deployed project at 018 whose console is a script. It writes its arguments down
    /// and then does `then`.
    fn new(case: &Value, then: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let root = base.join("project");
        for name in ["project/.mir", "tmp", "home"] {
            fs::create_dir_all(base.join(name)).unwrap();
        }
        let mut config = fixture()["config"].as_str().unwrap().to_owned();
        config.push_str(case["globs"].as_str().unwrap_or(""));
        if let Some(url) = case["service"].as_str() {
            config = config.replace("[memory]\n", &SERVICE.replace("@URL@", url));
        }
        put(&root.join("harness_a.toml"), &config);
        put(
            &root.join("harness/project-hooks.json"),
            r#"{"schema_version":4,"delivery":"plugin","jobs":"all","except":[]}"#,
        );
        if case["policy"].is_object() {
            let policy = json!({"schema_version": 1, "post_edit_memory_sync": case["policy"]});
            put(
                &root.join("harness/project-policy.json"),
                &policy.to_string(),
            );
        }
        let db = root.join(".mir/memory.db");
        let store = store::connect(&db, None).unwrap();
        store::apply_migrations(&store.conn).unwrap();
        store
            .conn
            .execute_batch(case["sql"].as_str().unwrap_or(""))
            .unwrap();
        drop(store);
        if case["linked"] == true {
            fs::rename(&db, base.join("real.db")).unwrap();
            symlink(base.join("real.db"), &db).unwrap();
        }
        for (path, target) in case["links"].as_object().into_iter().flatten() {
            let path = root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            symlink(target.as_str().unwrap(), path).unwrap();
        }
        let project = Self {
            _dir: dir,
            base,
            root,
        };
        let calls = project.base.join("calls");
        let script = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\n{then}\n",
            calls.display()
        );
        fs::create_dir_all(project.console().parent().unwrap()).unwrap();
        executable::write(project.console(), &script).unwrap();
        mode(&project.console(), 0o755);
        let receipt = json!({
            "schema_version": 1, "mode": "central_form", "status": "ready",
            "console": {"executable": project.console()}
        });
        put(
            &project.root.join(".mir/bootstrap-receipt.json"),
            &receipt.to_string(),
        );
        project
    }

    fn deployed(case: &Value) -> Self {
        Self::new(case, &format!("exec '{MIR}' \"$@\""))
    }

    fn console(&self) -> PathBuf {
        self.base
            .join("capabilities/active/plugins/mir-lifecycle-hooks/bin/mir")
    }

    fn db(&self) -> PathBuf {
        self.root.join(".mir/memory.db")
    }

    fn command(&self, program: &str) -> Command {
        let mut command = Command::new(program);
        command
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", self.base.join("home"))
            .env("TMPDIR", self.base.join("tmp"))
            .env("MIR_CAPABILITY_HOME", self.base.join("capabilities"))
            .env("CLAUDE_PROJECT_DIR", &self.root)
            .env("SYNTHETIC_KEY", "fake-only")
            .current_dir(&self.root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    fn text(&self, bytes: &[u8]) -> String {
        let text = String::from_utf8(bytes.to_vec()).unwrap();
        text.replace(self.root.to_str().unwrap(), "@ROOT@")
    }

    fn outcome(&self, out: Output) -> Value {
        json!([
            out.status.code(),
            self.text(&out.stdout),
            self.text(&out.stderr)
        ])
    }

    /// The hook as the plugin registers it, or the direct job.
    fn hook(&self, event: &Value, plugin: bool) -> Value {
        let mut event = event.clone();
        event["hook_event_name"] = json!("PostToolUse");
        event["cwd"] = json!("@ROOT@");
        let event = event.to_string();
        let event = event.replace("@ROOT@", self.root.to_str().unwrap());
        let mut command = self.command(env!("CARGO_BIN_EXE_project-hooks"));
        command.args(plugin.then_some("plugin"));
        let mut child = command.arg("post-edit-memory-sync").spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        // A project without a configuration answers before it reads the event.
        let _ = stdin.write_all(event.as_bytes());
        drop(stdin);
        self.outcome(child.wait_with_output().unwrap())
    }

    fn by_hand(&self, args: &str, record: Option<&str>) -> Value {
        let mut command = self.command(MIR);
        command.args(args.split(' ')).args(record);
        command.arg("--db").arg(self.db());
        self.outcome(command.output().unwrap())
    }

    /// The console's calls since the last question.
    fn calls(&self) -> Vec<String> {
        let path = self.base.join("calls");
        let calls = self.text(&fs::read(&path).unwrap_or_default());
        let _ = fs::remove_file(path);
        calls.lines().map(str::to_owned).collect()
    }

    fn files(&self, step: &Value) {
        for (path, text) in step["files"].as_object().into_iter().flatten() {
            let path = self.root.join(path);
            match text.as_str() {
                Some(text) => put(&path, text),
                None => fs::remove_file(path).unwrap(),
            }
        }
        if let Some(path) = step["unreadable"].as_str() {
            mode(&self.root.join(path), 0);
        }
    }

    /// Every ordinary table, without times and with the project's path as @ROOT@.
    fn tables(&self) -> Vec<String> {
        let c = Connection::open(self.db()).unwrap();
        let mut names = c
            .prepare(
                "SELECT name FROM sqlite_schema WHERE type='table' AND sql NOT LIKE '%VIRTUAL%'
                 AND name NOT LIKE '%fts%' AND name NOT LIKE '%vec%' ORDER BY name",
            )
            .unwrap();
        let names = names.query_map([], |r| r.get::<_, String>(0)).unwrap();
        let mut lines = Vec::new();
        for table in names.map(Result::unwrap) {
            let mut all = c.prepare(&format!("SELECT * FROM {table}")).unwrap();
            let columns: Vec<_> = all.column_names().into_iter().map(str::to_owned).collect();
            let mut rows = all.query([]).unwrap();
            while let Some(row) = rows.next().unwrap() {
                let cells = columns.iter().enumerate().map(|(i, name)| {
                    let time = name.ends_with("_at") || name.starts_with("valid_");
                    let value: Cell = row.get(i).unwrap();
                    // The chain of the audit log contains its times.
                    match value {
                        Cell::Null => format!("{name}=NULL"),
                        _ if time || matches!(&**name, "ts" | "hash" | "prev_hash") => {
                            format!("{name}=@TIME@")
                        }
                        value => format!("{name}={value:?}"),
                    }
                });
                let line = format!("{table}: {}", cells.collect::<Vec<_>>().join(" "));
                lines.push(line.replace(self.root.to_str().unwrap(), "@ROOT@"));
            }
        }
        lines
    }

    fn stored(&self) -> String {
        Connection::open(self.db())
            .unwrap()
            .query_row(
                "SELECT coalesce((SELECT group_concat(line, '; ') FROM (SELECT slug || ' ' ||
                 predicate || '=' || object_literal || ' ' || status AS line FROM facts f
                 JOIN entities e ON e.id=subject_entity_id ORDER BY f.id)), '') || ' | links ' ||
                 (SELECT count(*) FROM fact_links) || ', documents ' ||
                 (SELECT count(*) FROM external_documents)",
                [],
                |r| r.get(0),
            )
            .unwrap()
    }

    /// The bytes of the database and, for an untouched one, the names beside it.
    fn state(&self) -> (Vec<u8>, BTreeMap<String, u64>) {
        let names = fs::read_dir(self.root.join(".mir")).unwrap().map(|entry| {
            let entry = entry.unwrap();
            let size = entry.metadata().unwrap().len();
            (entry.file_name().into_string().unwrap(), size)
        });
        (fs::read(self.db()).unwrap(), names.collect())
    }
}

fn record(title: &str) -> String {
    format!("---\ntitle: {title}\n---\n# {title}\n\nThe quillwort grows here.\n")
}

#[test]
fn an_edited_decision_becomes_facts_and_text() {
    let policy = json!({"policy": {"fact_scope": "adr_markdown"}});
    let path = "docs/decisions/adr-1.md";
    for event in [
        json!({"tool_name": "Write", "tool_input": {"file_path": format!("@ROOT@/{path}"), "content": record("Pear")}}),
        json!({"tool_name": "apply_patch", "tool_input": {"command": format!("*** Begin Patch\n*** Add File: {path}\n+x\n*** End Patch\n")}}),
    ] {
        let t = Project::deployed(&policy);
        // The real program, not the script that writes its calls down.
        shared_program::link(MIR, t.console());
        put(&t.root.join(path), &record("Pear"));
        let out = t.hook(&event, true);
        let stored = "adr-1 title=Pear active | links 0, documents 1";
        assert_eq!(t.stored(), stored, "{out}");
        assert_eq!(out, json!([0, "", ""]));
        let mut pull = t.command(MIR);
        let pull = t.outcome(
            pull.args(["context", "pull", "quillwort"])
                .output()
                .unwrap(),
        );
        let text = pull[1].as_str().unwrap();
        assert!(
            text.contains("decisions/adr-1.md") && text.contains("quillwort"),
            "{pull}"
        );
    }
}

#[test]
fn every_edit_does_what_a_person_does_by_hand() {
    let data = fixture();
    for case in data["cases"].as_array().unwrap() {
        let id = &case["id"];
        let [t, twin] = [(); 2].map(|()| Project::deployed(case));
        for step in case["steps"].as_array().unwrap() {
            t.files(step);
            twin.files(step);
            let before = t.state();
            let out = t.hook(&step["event"], case["direct"] != true);
            if step["untouched"] == true {
                let after = t.state();
                assert!(before.0 == after.0, "{id}: the database changed");
                if step["sync"] == false {
                    assert_eq!(before.1, after.1, "{id}");
                }
            }
            let (mut calls, mut said) = (Vec::new(), String::new());
            for record in step["records"].as_array().unwrap() {
                let record = record.as_str().unwrap();
                twin.by_hand("memory ingest-md", Some(record));
                calls.push(format!(
                    "memory ingest-md {record} --db @ROOT@/.mir/memory.db"
                ));
            }
            if step["sync"] != false {
                let sync = twin.by_hand("context sync", None);
                calls.push("context sync --db @ROOT@/.mir/memory.db".to_owned());
                let texts = [&sync[2], &sync[1]].map(|text| text.as_str().unwrap().trim());
                said = texts
                    .into_iter()
                    .find(|s| !s.is_empty())
                    .unwrap()
                    .to_owned();
            }
            let mut want = json!([0, "", ""]);
            if let Some(line) = step["want"].as_array() {
                want = json!(line);
                want[2] = json!(line[2].as_str().unwrap().replace("@SYNC@", &said));
            }
            assert_eq!(out, want, "{id}");
            assert_eq!(t.calls(), calls, "{id}");
            if let Some(stored) = step["stored"].as_str() {
                assert_eq!(t.stored(), stored, "{id}");
            }
            assert_eq!(t.tables(), twin.tables(), "{id}");
        }
    }
}

#[test]
fn an_invalid_fact_scope_starts_nothing() {
    let t = Project::deployed(&json!({}));
    let path = "docs/decisions/adr-1.md";
    put(&t.root.join(path), &record("Pear"));
    let event = json!({"tool_name": "Edit", "tool_input": {"file_path": path}});
    for case in fixture()["invalid"].as_array().unwrap() {
        let [family, reason] = [0, 1].map(|i| case[i].as_str().unwrap());
        put(
            &t.root.join("harness/project-policy.json"),
            &format!(r#"{{"schema_version":1,"post_edit_memory_sync":{family}}}"#),
        );
        let line = format!("harness/project-policy.json (post_edit_memory_sync): {reason}");
        let line = format!(
            "{{\"continue\": true, \"systemMessage\": {}}}\n",
            json!(line)
        );
        for plugin in [false, true] {
            assert_eq!(t.hook(&event, plugin), json!([0, line, ""]), "{family}");
        }
    }
    assert_eq!(t.calls(), [""; 0]);
    assert_eq!(t.stored(), " | links 0, documents 0");
}

/// One hook with the console `then`, the numbers of its records and its time.
fn timed(facts: &str, then: &str, records: usize, locked: bool) -> (Value, Vec<String>, Duration) {
    let case = json!({"policy": {"fact_scope": facts}});
    let t = Project::new(&case, then);
    let mut patch = String::new();
    for i in 1..=records {
        let path = format!("docs/decisions/adr-{i}.md");
        put(&t.root.join(&path), &record("Pear"));
        patch.push_str(&format!("*** Add File: {path}\n"));
    }
    let _lease = locked.then(|| {
        let lock = MemoryLock::open(&t.db(), &t.base.join("tmp"), MemoryMode::Write);
        lock.unwrap().acquire(Duration::ZERO).unwrap()
    });
    let start = Instant::now();
    let out = t.hook(
        &json!({"tool_name": "apply_patch", "tool_input": {"command": patch}}),
        true,
    );
    let calls = t.calls().into_iter().map(|call| {
        let name = call.split(" --db").next().unwrap();
        name.trim_start_matches("memory ingest-md docs/decisions/")
            .to_owned()
    });
    (out, calls.collect(), start.elapsed())
}

/// The hook has 30 seconds, and its children share 25 of them.
#[test]
fn one_deadline_covers_every_child_of_an_edit() {
    let slow =
        "case \"$*\" in *adr-1.md*) sleep 10; echo 'ingested: facts+=1' ;; *) sleep 60 ;; esac";
    let real = format!("exec '{MIR}' \"$@\"");
    let repeat = "; repeat the edit or run scripts/mir.sh memory ingest-md ";
    let [failed, not, sync] = ["facts failed", "facts not stored", "sync failed"]
        .map(|part| format!("[mir-memory] durable edit {part}: "));
    let killed = "Mir CLI timed out after 25 seconds";
    let over = "the 25 seconds of this edit are over";
    let locked = "database is locked";
    let cases = [
        (
            ("adr_markdown", slow, 4, false),
            format!(
                "{failed}{killed}{repeat}'docs/decisions/adr-2.md'\n\
                 {not}{over}{repeat}for each of 'docs/decisions/adr-3.md', 'docs/decisions/adr-4.md'\n\
                 {sync}not started, {over}\n"
            ),
            vec!["adr-1.md", "adr-2.md"],
            25,
        ),
        (
            ("adr_markdown", slow, 1, false),
            format!("{sync}{killed}\n"),
            vec!["adr-1.md", "context sync"],
            25,
        ),
        (
            ("off", slow, 1, false),
            format!("{sync}{killed}\n"),
            vec!["context sync"],
            25,
        ),
        (
            ("adr_markdown", real.as_str(), 1, true),
            format!(
                "{not}{locked}{repeat}for each of 'docs/decisions/adr-1.md'\n\
                 {sync}OperationalError: {locked}\n"
            ),
            vec!["context sync"],
            10,
        ),
    ];
    std::thread::scope(|scope| {
        let running: Vec<_> = cases
            .into_iter()
            .map(|((facts, then, records, locked), line, calls, least)| {
                scope.spawn(move || {
                    let (out, seen, time) = timed(facts, then, records, locked);
                    assert_eq!(out, json!([1, "", line]));
                    assert_eq!(seen, calls, "{line}");
                    let limit = Duration::from_secs(least)..Duration::from_secs(30);
                    assert!(limit.contains(&time), "{time:?}: {line}");
                })
            })
            .collect();
        for thread in running {
            thread.join().unwrap();
        }
    });
}
