//! A project home for the executor program: the Python sources of the bridge, a ledger, and a
//! provider that answers from this machine. Nothing here reaches a real provider or account.
#![allow(dead_code)]

use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::LazyLock,
    time::{Duration, Instant},
};

const SERVER: &str = include_str!("../../../../tests/fixtures/executor_execute_server.py");

/// The interpreter of the bridge, by its unresolved path.
pub static PYTHON: LazyLock<PathBuf> = LazyLock::new(|| {
    ["python3", "python"]
        .into_iter()
        .find_map(|name| {
            let output = Command::new(name)
                .args(["-c", "import sys; print(sys.executable)"])
                .output()
                .ok()?;
            let path = String::from_utf8(output.stdout).unwrap();
            output.status.success().then(|| path.trim().into())
        })
        .expect("Python is required for the real local bridge")
});

pub struct Home {
    _temp: tempfile::TempDir,
    pub root: PathBuf,
    pub launcher: PathBuf,
}

impl Home {
    /// A repository whose ledger has the change `fixture` with the category `unit`.
    pub fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let resolved = temp.path().canonicalize().unwrap();
        // Python prints no verbatim prefix on Windows.
        let resolved = resolved.to_str().unwrap();
        let root = Path::new(resolved.strip_prefix(r"\\?\").unwrap_or(resolved)).join("the home");
        let launcher = root.join(if cfg!(windows) {
            "fake-codex.cmd"
        } else {
            "fake-codex"
        });
        let home = Self {
            _temp: temp,
            root,
            launcher,
        };
        fs::create_dir(&home.root).unwrap();
        home.git(&["init", "--quiet"]);
        let sources = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/_archive/before-mir-central/tools/mir_executor");
        for source in fs::read_dir(sources).unwrap() {
            let source = source.unwrap().path();
            if source.extension().is_some_and(|kind| kind == "py")
                && source.file_name().is_some_and(|name| name != "local.py")
            {
                let name = source.file_name().unwrap().to_str().unwrap().to_owned();
                home.write(
                    &format!("tools/mir_executor/{name}"),
                    &fs::read_to_string(source).unwrap(),
                );
            }
        }
        home.write("offline-policy.json", "{}\n");
        home.write("prompt.txt", "offline fixture");
        home.write(
            "tasks/tdd.json",
            r#"{
  "changes": [
    {
      "id": "fixture",
      "preserved": "keep",
      "categories": {
        "unit": {
          "status": "planned",
          "verifier": "preserved-verifier",
          "notes": "initial"
        }
      }
    }
  ]
}
"#,
        );
        home.provider(SERVER);
        home
    }

    pub fn write(&self, name: &str, text: &str) {
        let file = self.root.join(name);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    }

    pub fn read(&self, name: &str) -> String {
        fs::read_to_string(self.root.join(name)).unwrap()
    }

    pub fn has(&self, name: &str) -> bool {
        self.root.join(name).exists()
    }

    /// The project hooks. The bridge imports this module.
    pub fn local(&self, source: &str) {
        self.write("tools/mir_executor/local.py", source);
    }

    pub fn configure(&self, config: Value) {
        self.write("config/mir-executor.local.json", &config.to_string());
    }

    /// Replace the program that stands for the provider.
    pub fn provider(&self, source: &str) {
        self.write("server.py", source);
        if cfg!(windows) {
            let server = self.root.join("server.py");
            let line = format!("@\"{}\" \"{}\" %*\n", PYTHON.display(), server.display());
            fs::write(&self.launcher, line).unwrap();
        } else {
            script(&self.launcher, &format!("#!/usr/bin/env python3\n{source}"));
        }
    }

    pub fn git(&self, args: &[&str]) {
        let status = Command::new("git")
            .arg("-C")
            .arg(&self.root)
            .args(args)
            .status();
        assert!(status.unwrap().success(), "{args:?}");
    }

    /// The program for this home, started in it, with no setting of the caller.
    pub fn program(&self, args: &[&str]) -> Command {
        self.program_of(&self.root, args)
    }

    /// The same for the program of another home, which works in this one.
    pub fn program_of(&self, owner: &Path, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_executor-query"));
        command
            .arg("--home-root")
            .arg(owner)
            .args(args)
            .current_dir(&self.root);
        for (name, _) in std::env::vars_os() {
            let text = name.to_string_lossy();
            if ["MIR_", "CLAUDE_", "CODEX_", "PYTHON"]
                .iter()
                .any(|prefix| text.starts_with(prefix))
            {
                command.env_remove(&name);
            }
        }
        command
            .env("PYTHONUTF8", "1")
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .env("MIR_CODEX_MAIN", "1")
            .env("MIR_EXECUTOR_PYTHON", &*PYTHON)
            .env(
                "MIR_SUB_AGENT_POLICY",
                self.root.join("offline-policy.json"),
            )
            .env("CODEX_BIN", &self.launcher)
            .env("EXECUTE_FIXTURE_ROOT", &self.root)
            .env("EXECUTE_FIXTURE_MODE", "success");
        command
    }

    /// Every row of the job registry, or none when the program made no registry.
    pub fn jobs(&self) -> Vec<Value> {
        let database = self.root.join("tasks/jobs.db");
        if !database.exists() {
            return Vec::new();
        }
        let connection = rusqlite::Connection::open(database).unwrap();
        let mut query = connection
            .prepare("SELECT * FROM jobs ORDER BY job_id")
            .unwrap();
        let names: Vec<_> = query
            .column_names()
            .into_iter()
            .map(str::to_owned)
            .collect();
        query
            .query_map([], |row| {
                names
                    .iter()
                    .map(|name| {
                        use rusqlite::types::Value as Cell;
                        let cell = match row.get(name.as_str())? {
                            Cell::Null => Value::Null,
                            Cell::Integer(number) => json!(number),
                            Cell::Real(number) => json!(number),
                            Cell::Text(text) => json!(text),
                            Cell::Blob(bytes) => json!(bytes),
                        };
                        Ok((name.clone(), cell))
                    })
                    .collect::<rusqlite::Result<serde_json::Map<_, _>>>()
                    .map(Value::Object)
            })
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }
}

/// A repository with one commit and the arguments of a delegated run that may change `code.txt`.
pub fn delegate(home: &Home) -> Vec<&'static str> {
    home.configure(json!({"verifiers": {"offline": [&*PYTHON, "-c", "pass"]}}));
    home.write("brief.json", r#"{"expanded_goal":"offline fixture"}"#);
    home.write(".gitignore", "*\n!code.txt\n!.gitignore\n");
    home.write("code.txt", "initial\n");
    home.git(&["config", "user.name", "Fixture"]);
    home.git(&["config", "user.email", "fixture@example.invalid"]);
    home.git(&["add", "code.txt", ".gitignore"]);
    home.git(&["commit", "-qm", "offline fixture"]);
    vec![
        "execute",
        "--dispatch",
        "--dispatch-brief",
        "brief.json",
        "--model",
        "offline-fixture",
        "--reasoning-effort",
        "medium",
        "--allow-path",
        "code.txt",
        "--verify-cmd",
        "offline",
        "--artifacts-dir",
        "artifacts",
    ]
}

/// What a program gave: standard output, standard error and the exit code.
pub fn answer(output: &Output) -> (String, String, i32) {
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).replace("\r\n", "\n");
    (
        text(&output.stdout),
        text(&output.stderr),
        output.status.code().unwrap_or(-1),
    )
}

/// Write a program of a test.
pub fn script(path: &Path, text: &str) {
    fs::write(path, text).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }
}

/// Wait until something is true. A run that hangs ends as a failure that names what it waited for.
pub fn wait(what: &str, mut ready: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(30);
    while !ready() {
        assert!(Instant::now() < end, "waited too long for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}
