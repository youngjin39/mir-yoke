use crate::{console_captures, executable, external_replay::rows, shared_program};
use handoff_packet::mir_core::memory::store;
use handoff_packet::user_runtime_install::sha256_bytes;
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
};

fn text(v: &Value) -> &str {
    v.as_str().unwrap()
}

pub fn mode(path: &Path, bits: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(bits)).unwrap();
}

pub fn expected(case: &Value) -> Value {
    json!([case["exit"], case["stdout"], case["stderr"]])
}

pub struct Package {
    _temp: tempfile::TempDir,
    pub home: PathBuf,
    pub mir: PathBuf,
    pub j2: Value,
    pub a: Value,
    pub poison: PathBuf,
}
impl Package {
    pub fn new() -> Self {
        let mut j2: Value = serde_json::from_str(include_str!("../fixtures/move/j2.json")).unwrap();
        let a: Value =
            serde_json::from_str(include_str!("../fixtures/memory-console.json")).unwrap();
        // This limit is refused now, with the line of `console_captures`.
        let errors = j2["errors"].as_object_mut().unwrap();
        errors.remove("query.overflow").unwrap();
        let a = console_captures::current(a);
        let wrapper =
            include_bytes!("../../../../recipes/project-agent-kit/central/scripts/mir.sh");
        // The record is of the wrapper before the one that also runs on Windows; the present one
        // must give the same answers.
        let recorded = include_bytes!("../fixtures/kit-record/account-wrapper-1.sh");
        assert_eq!(j2["wrapper_sha256"], sha256_bytes(recorded));
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().canonicalize().unwrap();
        let mir = home.join("cap/active/plugins/mir-lifecycle-hooks/bin/mir");
        fs::create_dir_all(mir.parent().unwrap()).unwrap();
        fs::write(home.join("mir.sh"), wrapper).unwrap();
        fs::create_dir_all(home.join(".local/state/mir")).unwrap();
        fs::write(
            home.join(".local/state/mir/capability-home"),
            format!("{}/decoy\n", home.display()),
        )
        .unwrap();
        let poison = home.join("decoy/active/plugins/mir-lifecycle-hooks/bin/mir");
        fs::create_dir_all(poison.parent().unwrap()).unwrap();
        executable::write(&poison, b"#!/bin/sh\nexit 99\n").unwrap();
        mode(&poison, 0o755);
        Self {
            _temp: temp,
            home,
            mir,
            j2,
            a,
            poison,
        }
    }
    pub fn command(&self, cwd: &Path) -> Command {
        let mut cmd = Command::new("/bin/sh");
        cmd.current_dir(cwd)
            .env_clear()
            .env("HOME", &self.home)
            .env("PATH", self.poison.parent().unwrap())
            .env("MIR_CAPABILITY_HOME", self.home.join("cap"))
            .env("TMPDIR", &self.home)
            .arg(self.home.join("mir.sh"))
            .arg("memory");
        cmd
    }
    pub fn run(&self, cwd: &Path, case: &Value) -> Value {
        let argv = case["argv"].as_array().unwrap().iter().map(text);
        let out = self.command(cwd).args(argv).output().unwrap();
        let stdout = String::from_utf8(out.stdout).unwrap();
        let stderr = String::from_utf8(out.stderr).unwrap();
        json!([out.status.code(), stdout, stderr])
    }
    pub fn stage(&self) {
        shared_program::link(env!("CARGO_BIN_EXE_mir"), &self.mir);
        self.verify();
    }
    pub fn verify(&self) {
        assert_eq!(fs::read_dir(self.mir.parent().unwrap()).unwrap().count(), 1);
        assert!(self.mir.symlink_metadata().unwrap().is_file());
        assert!(fs::read(&self.mir).unwrap() == fs::read(env!("CARGO_BIN_EXE_mir")).unwrap());
    }
    pub fn setup(&self, root: &Path, setup: &Value) {
        fs::create_dir_all(root).unwrap();
        for (file, body) in setup["files"].as_object().unwrap() {
            let path = root.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text(body)).unwrap();
        }
        if let Some(db) = setup["db"].as_str() {
            let path = root.join(db);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            let conn = Connection::open(path).unwrap();
            store::apply_migrations(&conn).unwrap();
            conn.pragma_update(None, "journal_mode", text(&setup["mode"]))
                .unwrap();
            if setup["seed"] == true {
                conn.execute_batch(text(&self.a["seed"])).unwrap();
            }
            if let Some(sql) = setup["sql"].as_str() {
                conn.execute_batch(sql).unwrap();
            }
        }
    }
    fn snapshot(&self, path: &Path, root: &Path) -> Value {
        let conn = Connection::open(path).unwrap();
        let mut state = json!({"mode":rows(&conn,"PRAGMA journal_mode")[0][0]});
        let tables = self.a["tables"].as_array().unwrap().iter().map(text);
        for table in tables.chain(["fact_documents"]) {
            state[table] = rows(&conn, &format!("SELECT * FROM {table} ORDER BY rowid"));
        }
        for (table, cols) in [("facts", [6, 7]), ("content_items", [4, 5])] {
            for col in cols {
                for row in state[table].as_array_mut().unwrap() {
                    let s = row[col].as_str().unwrap_or_default();
                    if s.contains('T') && s.ends_with("+00:00") {
                        row[col] = json!("<UTC>");
                    }
                }
            }
        }
        if let Some(metadata) = state["content_items"][0][9].as_str() {
            state["content_items"][0][9] = json!(metadata.replace(root.to_str().unwrap(), "<tmp>"));
        }
        state
    }
    pub fn replay(&self, name: &str, case: &Value) {
        let root = self.home.join(name);
        let setup = &case["setup"];
        self.setup(&root, setup);
        let db = setup["db"].as_str().map(|p| root.join(p));
        let effects = &case["effects"];
        // Only writes may replace DB bytes. DELETE previews and empty.db stay identical (D-014).
        let write = effects.get("facts").is_some();
        let mut files = inventory(&root);
        let mut state = Value::Null;
        if write {
            let path = db.as_ref().unwrap();
            state = self.snapshot(path, &root);
            files.remove(path);
        }
        for (k, v) in effects.as_object().unwrap() {
            if k.ends_with(".md") {
                if let Some((dir, _)) = k.rsplit_once('/') {
                    files.insert(root.join(dir), None);
                }
                files.insert(root.join(k), Some(text(v).as_bytes().to_vec()));
            } else if write {
                state[k] = v.clone();
            }
        }
        let mut want = expected(case);
        want[1] = json!(text(&want[1]).replace("<cwd>", root.to_str().unwrap()));
        let key = name.strip_suffix(".invalid").map_or(name, |_| "invalid");
        if let Some(err) = self.j2["errors"].get(key) {
            want[2] = err.clone();
        }
        let locked = match name {
            "render.locked" => Some(root.join("locked")),
            "query.default" => {
                mode(db.as_ref().unwrap(), 0o444);
                Some(root.join(".mir"))
            }
            _ => None,
        };
        if let Some(dir) = &locked {
            mode(dir, 0o555);
            if name == "render.locked" && fs::create_dir(dir.join("probe")).is_ok() {
                mode(dir, 0o755);
                eprintln!("skipped {name}: privileged runner can write through 0555");
                return;
            }
        }
        let modified = || {
            locked
                .as_ref()
                .map(|d| d.metadata().unwrap().modified().unwrap())
        };
        let before = modified();
        let out = self.run(&root, case);
        assert_eq!(before, modified(), "{name}: directory entries changed");
        if let Some(dir) = &locked {
            mode(dir, 0o755);
        }
        assert_eq!(out, want, "{name}");
        // Check sidecars before opening SQLite again.
        let mut after = inventory(&root);
        if write {
            let path = db.unwrap();
            assert!(after.remove(&path).is_some(), "{name}");
            assert_eq!(self.snapshot(&path, &root), state, "{name}");
        }
        assert!(
            files == after,
            "{name} unexpected bytes or files: {:?}",
            after.keys()
        );
        println!("passed {name}");
    }
}
pub fn inventory(dir: &Path) -> std::collections::BTreeMap<PathBuf, Option<Vec<u8>>> {
    let mut files = std::collections::BTreeMap::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let meta = path.symlink_metadata().unwrap();
        if meta.is_dir() {
            files.extend(inventory(&path));
            files.insert(path, None);
        } else {
            assert!(meta.is_file());
            files.insert(path.clone(), Some(fs::read(path).unwrap()));
        }
    }
    files
}
