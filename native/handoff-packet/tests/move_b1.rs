#![cfg(unix)]
#![forbid(unsafe_code)]

use handoff_packet::mir_core::memory::store::{MemoryLock, MemoryMode::*};
use serde_json::Value;
use std::{
    ffi::OsStr,
    fs,
    io::{self, BufRead, BufReader, Read as _},
    os::unix::{
        ffi::OsStrExt,
        fs::{MetadataExt, PermissionsExt, symlink},
        process::ExitStatusExt,
    },
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

const NOW: Duration = Duration::ZERO;

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/move/b1.json")).unwrap()
}

fn case(data: &Value) -> (tempfile::TempDir, PathBuf, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let root = base.join("locks");
    let parent = base.join(data["folder"].as_str().unwrap());
    let name: Vec<u8> = serde_json::from_value(data["basename_bytes"].clone()).unwrap();
    let db = parent.join(OsStr::from_bytes(&name));
    fs::create_dir(&root).unwrap();
    fs::create_dir(parent).unwrap();
    fs::write(&db, []).unwrap();
    (dir, root, db)
}

fn outcome<T>(result: io::Result<T>) -> String {
    match result {
        Ok(_) => "ok".into(),
        Err(e) => format!("{:?}", e.kind()),
    }
}

struct Peer(Child);
impl Drop for Peer {
    fn drop(&mut self) {
        self.0.kill().unwrap();
        assert_eq!(self.0.wait().unwrap().signal(), Some(libc::SIGKILL));
        assert_eq!(self.0.stderr.take().unwrap().read(&mut [0]).unwrap(), 0);
    }
}

// Independent Hub protocol witness. The pipe is ready only after flock succeeds.
fn peer(db: &Path, root: &Path, mode: &str) -> (Peer, PathBuf) {
    let script = r#"
import fcntl, hashlib, os, pathlib, sys
db, root, mode = sys.argv[1:]
key = hashlib.sha256(os.fsencode(str(pathlib.Path(db).resolve()))).hexdigest()
name = f"mir-memory-{key}.lock"
fd = os.open(os.path.join(root, name), os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW, 0o600)
op = fcntl.LOCK_SH if mode == "shared" else fcntl.LOCK_EX
fcntl.flock(fd, op | fcntl.LOCK_NB)
print(name, flush=True)
sys.stdin.read(1)
"#;
    let mut child = Command::new("python3")
        .args(["-I", "-B", "-c", script])
        .args([db, root])
        .arg(mode)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut name = String::new();
    let mut pipe = BufReader::new(child.stdout.take().unwrap());
    pipe.read_line(&mut name).unwrap();
    (Peer(child), root.join(name.strip_suffix('\n').unwrap()))
}

#[test]
fn exclusive_waits_for_shared_reader() {
    let data = fixture();
    let (_dir, root, db) = case(&data);
    let (reader, lock) = peer(&db, &root, "shared");
    let ino = lock.metadata().unwrap().ino();
    let open = |mode| MemoryLock::open(&db, &root, mode).unwrap();
    assert_eq!(outcome(open(Read).acquire(NOW)), data["shared"]["read"]);
    let wait = Duration::from_millis(data["wait_ms"].as_u64().unwrap());
    let pending = open(Write);
    let start = Instant::now();
    assert_eq!(outcome(pending.acquire(wait)), data["shared"]["write"]);
    assert!((wait..Duration::from_secs(2)).contains(&start.elapsed()));
    drop(reader);
    assert_eq!(outcome(open(Write).acquire(NOW)), data["after_crash"]);
    assert_eq!(lock.metadata().unwrap().ino(), ino);
    assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
    assert_eq!(fs::read_dir(db.parent().unwrap()).unwrap().count(), 1);
    assert!(fs::read(db).unwrap().is_empty());
}

#[test]
fn exclusive_peer_and_descriptor_lifetime() {
    let data = fixture();
    let (_dir, root, db) = case(&data);
    let (writer, _) = peer(&db, &root, "exclusive");
    let open = |mode| MemoryLock::open(&db, &root, mode).unwrap();
    let lock = |mode| open(mode).acquire(NOW);
    // Another test of this file may start a process just then, and until its exec that process
    // holds a copy of each descriptor, also of a lock that is closed here.
    let released = |mode| open(mode).acquire(Duration::from_secs(5));
    assert_eq!(outcome(lock(Read)), data["exclusive"]["read"]);
    assert_eq!(outcome(lock(Write)), data["exclusive"]["write"]);
    drop(writer);
    let lease = released(Write).unwrap();
    assert_eq!(outcome(lock(Read)), data["held"]);
    drop(lease);
    assert_eq!(outcome(released(Read)), data["after_drop"]);
}

#[test]
fn missing_is_only_allowed_for_initialization() {
    let data = fixture();
    let (_dir, root, db) = case(&data);
    fs::remove_file(&db).unwrap();
    let lock = |mode| MemoryLock::open(&db, &root, mode).and_then(|l| l.acquire(NOW));
    for mode in [Read, Write] {
        assert_eq!(outcome(lock(mode)), data["missing"]);
    }
    let alias = MemoryLock::open(&db.join(""), &root, Initialize);
    assert_eq!(outcome(alias), data["trailing_separator"]);
    assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
    assert_eq!(outcome(lock(Initialize)), data["initialize"]);
    assert_eq!(fs::read_dir(db.parent().unwrap()).unwrap().count(), 0);
    let files: Vec<_> = fs::read_dir(&root).unwrap().collect();
    assert_eq!(files.len(), 1);
    let stat = files[0].as_ref().unwrap().metadata().unwrap();
    assert!(stat.is_file());
    assert_eq!(
        (stat.mode() & 0o777, stat.nlink(), stat.len()),
        (0o600, 1, 0)
    );
    let (_, expected) = peer(&db, &root, "exclusive");
    assert_eq!(stat.ino(), expected.metadata().unwrap().ino());
    let pending = MemoryLock::open(&db, &root, Initialize).unwrap();
    fs::write(&db, []).unwrap();
    assert_eq!(outcome(pending.acquire(NOW)), data["appeared_during_init"]);
}

#[test]
fn reject_aliases_and_replacement() {
    let data = fixture();
    for group in ["invalid", "replaced"] {
        for input in data[group].as_array().unwrap() {
            let (dir, root, db) = case(&data);
            let (reader, lock) = peer(&db, &root, "shared");
            let open = || MemoryLock::open(&db, &root, Write);
            let pending = (group == "replaced").then(|| open().unwrap());
            let old = dir.path().join("old");
            let parent = db.parent().unwrap();
            let link = |p: &Path| {
                fs::rename(p, &old).unwrap();
                symlink(&old, p).unwrap();
            };
            match input.as_str().unwrap() {
                "bad-root" => {
                    fs::set_permissions(&root, fs::Permissions::from_mode(0o777)).unwrap()
                }
                "root-link" => link(&root),
                "parent-link" => link(parent),
                "target-link" => link(&db),
                "lock-link" => link(&lock),
                "target-hardlink" => fs::hard_link(&db, &old).unwrap(),
                "lock-hardlink" => fs::hard_link(&lock, &old).unwrap(),
                "lock-directory" => {
                    fs::rename(&lock, &old).unwrap();
                    fs::create_dir(&lock).unwrap();
                }
                "target" | "lock" => {
                    let p = if input == "target" { &db } else { &lock };
                    fs::rename(p, &old).unwrap();
                    fs::write(p, []).unwrap();
                }
                "parent" | "root" => {
                    let (p, file) = if input == "parent" {
                        (parent, &db)
                    } else {
                        (root.as_path(), &lock)
                    };
                    fs::rename(p, &old).unwrap();
                    fs::create_dir(p).unwrap();
                    fs::rename(old.join(file.file_name().unwrap()), file).unwrap();
                }
                _ => panic!("{input}"),
            }
            drop(reader);
            let result = pending.map_or_else(open, Ok).and_then(|l| l.acquire(NOW));
            assert_eq!(outcome(result), data["refusal"], "{input}");
            assert!(lock.exists() && db.exists());
        }
    }
}

#[test]
fn alias_above_database_parent_and_lock_directory_shares_lock() {
    let (_dir, locks, db) = case(&fixture());
    let base = locks.parent().unwrap();
    let alias = base.join("alias");
    symlink(base, &alias).unwrap();
    let via = alias.join(db.strip_prefix(base).unwrap());
    let (peer, _) = peer(&db, &locks, "exclusive");
    let acquire = |path: &Path, root: &Path| {
        outcome(MemoryLock::open(path, root, Write).unwrap().acquire(NOW))
    };
    let expected = acquire(&db, &locks);
    assert_eq!(expected, "TimedOut");
    assert_eq!(acquire(&via, &locks), expected);
    assert_eq!(acquire(&db, &alias.join("locks")), expected);
    drop(peer);
    assert_eq!(acquire(&via, &alias.join("locks")), "ok");
    assert_eq!(fs::read_dir(locks).unwrap().count(), 1);
}
