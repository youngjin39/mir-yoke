//! A store behind a link: one rule for every command, and one lock for both paths.
#![cfg(unix)]
#![forbid(unsafe_code)]

#[path = "support/memory_readers.rs"]
#[allow(dead_code)]
mod memory_readers;

use handoff_packet::mir_core::memory::store::{MemoryLock, MemoryMode};
use memory_readers::Case;
use serde_json::{Value, json};
use std::{
    fs,
    io::Write as _,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    time::Duration,
};

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/move/cp.json")).unwrap()
}

fn git(root: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(args)
        .current_dir(root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap();
    assert!(out.status.success(), "{args:?}: {out:?}");
}

/// A synced project whose database lies in another folder, and the link to it.
struct Linked {
    case: Case,
    data: Value,
    target: PathBuf,
}

impl Linked {
    fn new(setup: &str) -> Self {
        let data = fixture();
        let case = Case::new(&data, &json!({}), |_, _| ());
        let project = case.project().to_owned();
        assert_eq!(case.run(&json!(["context", "sync"]))[0], 0);
        let (mir, base) = (project.join(".mir"), project.parent().unwrap());
        let folder = match setup {
            "in the folder" => mir.join("store"),
            _ => base.join("store"),
        };
        let target = folder.join("notes.db");
        fs::create_dir(&folder).unwrap();
        if setup != "no link" {
            fs::rename(&case.db, &target).unwrap();
            symlink(&target, &case.db).unwrap();
        }
        match setup {
            "a missing target" => fs::remove_file(&target).unwrap(),
            "a folder as target" => {
                fs::remove_file(&target).unwrap();
                fs::create_dir(&target).unwrap();
            }
            "a linked folder" => {
                fs::rename(&mir, base.join(".mir")).unwrap();
                symlink(base.join(".mir"), &mir).unwrap();
            }
            _ => (),
        }
        match setup {
            "no repository" => (),
            // The repository above the project knows nothing of the store of this one.
            "a repository above" => git(base, &["init", "-q"]),
            _ => git(&project, &["init", "-q"]),
        }
        match setup {
            "tracked" => git(&project, &["add", "-f", ".mir/memory.db"]),
            "tracked in capitals" => {
                let id = Command::new("git")
                    .args(["hash-object", "-w", "--stdin"])
                    .current_dir(&project)
                    .stdin(Stdio::null())
                    .output()
                    .unwrap();
                let id = String::from_utf8(id.stdout).unwrap();
                let entry = format!("120000,{},.mir/MEMORY.DB", id.trim());
                git(&project, &["update-index", "--add", "--cacheinfo", &entry]);
            }
            _ => (),
        }
        Self { case, data, target }
    }

    fn answers(&self) -> Vec<Value> {
        let commands = self.data["links"]["commands"].to_string();
        let commands = commands.replace("@LOCKS@", self.case.locks.to_str().unwrap());
        let commands: Vec<Value> = serde_json::from_str(&commands).unwrap();
        let mut answers: Vec<_> = commands.iter().map(|argv| self.case.run(argv)).collect();
        answers.push(self.hook());
        // `memory doctor` names the file itself.
        let file = self.target.to_str().unwrap();
        let inside = file.replace(self.case.project().to_str().unwrap(), "");
        let plain = |out: Value| {
            let text = out.to_string().replace(file, ".mir/memory.db");
            let text = text.replace(inside.trim_start_matches('/'), ".mir/memory.db");
            serde_json::from_str(&text).unwrap()
        };
        answers.into_iter().map(plain).collect()
    }

    /// An edited decision record, which also becomes a fact.
    fn hook(&self) -> Value {
        let project = self.case.project();
        let record = "docs/decisions/adr-1.md";
        let mir = env!("CARGO_BIN_EXE_mir");
        let sum = Command::new("shasum").args(["-a", "256", mir]).output();
        let sum = String::from_utf8(sum.unwrap().stdout).unwrap();
        let receipt = json!({"cli": {"executable": mir, "sha256": &sum[..64]}});
        let policy = json!({"schema_version": 1,
            "post_edit_memory_sync": {"fact_scope": "adr_markdown"}});
        let text = "---\ntitle: Pear\nstatus: accepted\n---\n# Pear\n\npear text\n";
        for (path, text) in [
            (".mir/bootstrap-receipt.json", receipt.to_string()),
            ("harness/project-policy.json", policy.to_string()),
            (record, text.into()),
        ] {
            let path = project.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        let mut child = Command::new(env!("CARGO_BIN_EXE_project-hooks"))
            .arg("post-edit-memory-sync")
            .env_clear()
            .env("HOME", self.case.dir.path())
            .env("TMPDIR", &self.case.locks)
            .env("CLAUDE_PROJECT_DIR", project)
            .current_dir(project)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let event = json!({"tool_name": "Write", "tool_input": {"file_path": record}});
        let mut input = child.stdin.take().unwrap();
        input.write_all(event.to_string().as_bytes()).unwrap();
        drop(input);
        self.case.outcome(child.wait_with_output().unwrap())
    }

    fn insert(&self) -> Output {
        let argv = json!([
            "memory",
            "insert",
            "--subject",
            "kiwi",
            "--predicate",
            "note",
            "--object",
            "green"
        ]);
        self.case.mir(&argv).output().unwrap()
    }
}

#[test]
fn every_command_follows_an_admitted_link() {
    let plain = Linked::new("no link").answers();
    assert!(plain.iter().all(|out| out[0] == 0), "{plain:?}");
    let links = fixture()["links"].clone();
    for setup in links["followed"].as_array().unwrap() {
        let linked = Linked::new(setup.as_str().unwrap());
        assert_eq!(linked.answers(), plain, "{setup}");
        assert!(linked.case.db.is_symlink(), "{setup}");
    }
}

#[test]
fn every_command_refuses_the_other_links_by_one_rule() {
    let links = fixture()["links"].clone();
    let rule = links["rule"].as_str().unwrap();
    for setup in links["refused"].as_array().unwrap() {
        let linked = Linked::new(setup.as_str().unwrap());
        let before = fs::read(&linked.target).ok();
        for (i, out) in linked.answers().iter().enumerate() {
            assert_ne!(out[0], 0, "{setup}, {i}: {out}");
            // Without a file behind the link most commands find no database at all.
            if before.is_some() {
                assert!(out.to_string().contains(rule), "{setup}, {i}: {out}");
            }
        }
        assert_eq!(fs::read(&linked.target).ok(), before, "{setup}");
    }
}

/// The rule speaks about the store of a project. An operator names any other file.
#[test]
fn a_link_outside_the_folder_is_followed_as_before() {
    let linked = Linked::new("no repository");
    let link = linked.case.project().join("leaf.db");
    symlink(&linked.target, &link).unwrap();
    for case in linked.data["links"]["outside"].as_array().unwrap() {
        let out = linked.case.run(&case["argv"]);
        assert_eq!(out, case["out"], "{}", case["argv"]);
    }
    assert!(link.is_symlink());
}

#[test]
fn both_paths_of_a_store_exclude_each_other() {
    let linked = Linked::new("untracked");
    let (target, locks) = (&linked.target, &linked.case.locks);
    let lock = |mode| {
        MemoryLock::open(target, locks, mode)
            .unwrap()
            .acquire(Duration::ZERO)
    };
    // Held under the name of the target: a command that has the link waits and gives up.
    for (mode, argv) in [
        (MemoryMode::Read, json!(["context", "sync"])),
        (MemoryMode::Write, json!(["memory", "query", "plum"])),
    ] {
        let held = lock(mode).unwrap();
        let out = linked.case.run(&argv);
        assert_eq!(out[0], 1, "{out}");
        assert!(out.to_string().contains("locked"), "{out}");
        drop(held);
        assert_eq!(linked.case.run(&argv)[0], 0);
    }
    // The other way round: the WAL of a writer through the link lies beside the target.
    let reader = rusqlite::Connection::open(target).unwrap();
    reader
        .execute_batch("PRAGMA journal_mode=WAL; BEGIN; SELECT * FROM facts;")
        .unwrap();
    assert!(linked.insert().status.success());
    let size = |path: PathBuf| fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    assert!(size(target.with_extension("db-wal")) > 0);
    for suffix in ["db-wal", "db-shm"] {
        assert!(!linked.case.db.with_extension(suffix).exists(), "{suffix}");
    }
    reader.execute_batch("COMMIT").unwrap();
    let facts = "SELECT count(*) FROM facts WHERE object_literal='green'";
    assert_eq!(
        reader.query_row(facts, [], |r| r.get::<_, i64>(0)).unwrap(),
        1
    );
}
