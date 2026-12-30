//! A synthetic project in one state of its database, and the console's readers on it.
use handoff_packet::{
    mir_core::memory::store::{self, MemoryLock, MemoryMode},
    windows_path::{canonical, shown},
};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs,
    io::Read as _,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    time::Duration,
};

pub type Files = BTreeMap<OsString, (u64, u32, Vec<u8>)>;

pub struct Case {
    pub dir: tempfile::TempDir,
    pub db: PathBuf,
    /// The temporary folder of the console, which is its lock directory.
    pub locks: PathBuf,
    data: Value,
    _live: Option<Connection>,
    /// SQLite's own reader needs a WAL index as soon as the WAL holds data.
    wal_index: bool,
    // Closing another descriptor of a live database would drop its SQLite locks.
    held: Vec<fs::File>,
}

impl Case {
    pub fn new(data: &Value, state: &Value, seed: fn(&Connection, &Path)) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let base = canonical(dir.path()).unwrap();
        let (project, locks) = (base.join("project"), base.join("locks"));
        fs::create_dir_all(project.join(".mir")).unwrap();
        fs::create_dir(&locks).unwrap();
        for (path, text) in data["files"].as_object().unwrap() {
            let path = project.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text.as_str().unwrap()).unwrap();
        }
        let db = project.join(".mir/memory.db");
        let c = Connection::open(&db).unwrap();
        store::apply_migrations(&c).unwrap();
        seed(&c, &project);
        let wal = state["wal"].as_str();
        if wal.is_some() {
            c.execute_batch("PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0;")
                .unwrap();
        }
        for sql in [&data["seed"], &state["sql"]] {
            c.execute_batch(sql.as_str().unwrap_or("")).unwrap();
        }
        let mut live = Some(c);
        if wal == Some("leftover") {
            // As in a copied file set: committed frames, no index, no connection.
            let kept = [&db, &side(&db, "-wal")].map(|p| (p.clone(), fs::read(p).unwrap()));
            live = None;
            for (path, bytes) in kept {
                fs::write(path, bytes).unwrap();
            }
        } else if wal != Some("live") && state["keep"] != true {
            live = None;
        }
        for (suffix, body) in state["files"].as_object().into_iter().flatten() {
            fs::write(side(&db, suffix), body.as_str().unwrap()).unwrap();
        }
        if state["read_only"] == true {
            mode(&db, 0o444);
            mode(db.parent().unwrap(), 0o555);
        }
        Self {
            dir,
            db,
            locks,
            data: data.clone(),
            _live: live,
            wal_index: matches!(wal, Some("live" | "leftover")),
            held: Vec::new(),
        }
    }

    pub fn project(&self) -> &Path {
        self.db.parent().unwrap().parent().unwrap()
    }

    /// Identity, mode and bytes of the database, its sidecars and the project's files.
    pub fn files(&mut self) -> Files {
        let mut files = Files::new();
        for dir in [self.db.parent().unwrap(), self.project()].map(Path::to_owned) {
            for entry in fs::read_dir(dir).into_iter().flatten() {
                let path = entry.unwrap().path();
                // Windows lets nobody read the locked bytes of this file.
                let index = self.wal_index && path.ends_with("memory.db-shm");
                if path.is_file() && !index {
                    let mut file = fs::File::open(&path).unwrap();
                    let state = store::snapshot_handle_state(&file).unwrap();
                    let (rights, mut bytes) = (bits(&path), Vec::new());
                    file.read_to_end(&mut bytes).unwrap();
                    let name = path.file_name().unwrap().to_owned();
                    files.insert(name, (state.inode(), rights, bytes));
                    self.held.push(file);
                }
            }
        }
        files
    }

    pub fn mir(&self, args: &Value) -> Command {
        let args = args.as_array().unwrap().iter();
        let mut command = self.program(env!("CARGO_BIN_EXE_mir"));
        command.args(args.map(|a| a.as_str().unwrap()));
        command
    }

    /// A program in the project, with an environment that holds nothing of this account.
    pub fn program(&self, path: &str) -> Command {
        // No program of Windows starts without the first one, and none finds Git without the
        // second; the other systems look in `/usr/bin` by themselves.
        let system = ["SystemRoot", "PATH"].into_iter().filter(|_| cfg!(windows));
        let system = system.filter_map(|name| Some((name, std::env::var_os(name)?)));
        let mut command = Command::new(path);
        command
            .env_clear()
            .env("HOME", self.dir.path())
            .env("TMPDIR", &self.locks)
            .env("USERPROFILE", self.dir.path())
            .env("TEMP", &self.locks)
            .env("TMP", &self.locks)
            .envs(system)
            .current_dir(self.project())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    /// Exit code, standard output and standard error.
    pub fn outcome(&self, out: Output) -> Value {
        let project = shown(self.project().display());
        let [stdout, stderr] = [out.stdout, out.stderr].map(|text| {
            String::from_utf8(text)
                .unwrap()
                .replace(&project, "@PROJECT@")
        });
        json!([out.status.code(), stdout, stderr])
    }

    pub fn run(&self, args: &Value) -> Value {
        self.outcome(self.mir(args).output().unwrap())
    }

    /// Every reader at the same time: its own answer or its line for the refusal `want`.
    pub fn check(&mut self, id: &str, want: &str) {
        let data = self.data.clone();
        let before = self.files();
        let readers = data["readers"].as_object().unwrap();
        let running: Vec<_> = readers
            .iter()
            .map(|(name, reader)| (name, reader, self.mir(&reader["argv"]).spawn().unwrap()))
            .collect();
        for (name, reader, child) in running {
            let refusal = &data["refusals"][want];
            let want = match want {
                "answer" => &reader["answer"],
                _ => refusal.get(name).unwrap_or(&refusal["line"]),
            };
            let actual = self.outcome(child.wait_with_output().unwrap());
            assert_eq!(actual, *want, "{id}: {name}");
        }
        let after = self.files();
        let names = before.keys().chain(after.keys());
        let changed: Vec<_> = names
            .filter(|name| before.get(*name) != after.get(*name))
            .collect();
        assert!(changed.is_empty(), "{id}: a reader changed {changed:?}");
    }

    /// Every state of the case file.
    pub fn check_states(data: &Value, seed: fn(&Connection, &Path)) {
        for state in data["states"].as_array().unwrap() {
            let mut case = Self::new(data, state, seed);
            let [id, want] = ["id", "want"].map(|key| state[key].as_str().unwrap());
            if state["no_locks"] == true {
                fs::remove_dir(&case.locks).unwrap();
            }
            let _lease = state["lease"].as_str().map(|mode| {
                let write = mode == "write";
                let mode = if write {
                    MemoryMode::Write
                } else {
                    MemoryMode::Read
                };
                case.lock(mode).unwrap()
            });
            case.check(id, want);
            mode(case.db.parent().unwrap(), 0o755);
        }
    }

    pub fn lock(&self, mode: MemoryMode) -> std::io::Result<store::MemoryLease> {
        MemoryLock::open(&self.db, &self.locks, mode)?.acquire(Duration::ZERO)
    }
}

/// A Git repository that tracks nothing: there the console follows a linked database.
#[allow(dead_code)]
pub fn repository(root: &Path) {
    let git = Command::new("git")
        .args(["init", "-q"])
        .current_dir(root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap();
    assert!(git.status.success(), "{git:?}");
}

fn side(db: &Path, suffix: &str) -> PathBuf {
    let mut name = db.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}

/// Windows knows two kinds of links, and an account needs a right to make them.
#[allow(dead_code)]
pub fn symlink(target: impl AsRef<Path>, link: impl AsRef<Path>) -> std::io::Result<()> {
    #[cfg(unix)]
    return std::os::unix::fs::symlink(target, link);
    #[cfg(windows)]
    if target.as_ref().is_dir() {
        std::os::windows::fs::symlink_dir(target, link)
    } else {
        std::os::windows::fs::symlink_file(target, link)
    }
}

/// On Windows a file is read-only or not.
pub fn mode(path: &Path, bits: u32) {
    let mut rights = fs::metadata(path).unwrap().permissions();
    #[cfg(unix)]
    std::os::unix::fs::PermissionsExt::set_mode(&mut rights, bits);
    #[cfg(windows)]
    rights.set_readonly(bits & 0o200 == 0);
    fs::set_permissions(path, rights).unwrap();
}

#[allow(dead_code)]
pub fn bits(path: &Path) -> u32 {
    let about = fs::metadata(path).unwrap();
    #[cfg(unix)]
    return std::os::unix::fs::MetadataExt::mode(&about);
    #[cfg(windows)]
    return u32::from(about.permissions().readonly());
}
