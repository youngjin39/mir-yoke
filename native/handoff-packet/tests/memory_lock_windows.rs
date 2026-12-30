//! The lock of the memory database on Windows; `move_b1` has the cases for Unix, with a peer of its own.
#![cfg(windows)]

use handoff_packet::{
    mir_core::memory::store::{self, MemoryLock, MemoryMode, MemoryMode::*},
    windows_path::canonical,
};
use std::{
    env, fs,
    io::{self, BufRead as _, BufReader},
    os::windows::fs::{symlink_dir, symlink_file},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

const NOW: Duration = Duration::ZERO;

struct World {
    _dir: tempfile::TempDir,
    base: PathBuf,
    locks: PathBuf,
    db: PathBuf,
}

fn world() -> World {
    let dir = tempfile::tempdir().unwrap();
    let base = canonical(dir.path()).unwrap();
    let (locks, folder) = (base.join("locks"), base.join("Project with space"));
    fs::create_dir(&locks).unwrap();
    fs::create_dir(&folder).unwrap();
    let db = folder.join("memory.db");
    fs::write(&db, []).unwrap();
    World {
        _dir: dir,
        base,
        locks,
        db,
    }
}

fn outcome<T>(result: io::Result<T>) -> String {
    match result {
        Ok(_) => "ok".into(),
        Err(error) => format!("{:?}", error.kind()),
    }
}

fn lock(db: &Path, locks: &Path, mode: MemoryMode) -> String {
    outcome(MemoryLock::open(db, locks, mode).and_then(|lock| lock.acquire(NOW)))
}

/// Another process with a lease, until it is dropped.
struct Peer(Child);
impl Drop for Peer {
    fn drop(&mut self) {
        self.0.kill().unwrap();
        self.0.wait().unwrap();
    }
}

fn peer(world: &World, mode: &str) -> Peer {
    let mut child = Command::new(env::current_exe().unwrap())
        .args(["--exact", "a_lease_of_another_process", "--nocapture"])
        .env("LOCK_DB", &world.db)
        .env("LOCK_ROOT", &world.locks)
        .env("LOCK_MODE", mode)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let said = BufReader::new(child.stdout.take().unwrap()).lines();
    let peer = Peer(child);
    let mut said = said.map_while(Result::ok);
    assert!(said.any(|line| line.contains("HELD")), "no lease");
    peer
}

/// No test of its own: what `peer` starts.
#[test]
fn a_lease_of_another_process() {
    let Some(db) = env::var_os("LOCK_DB") else {
        return;
    };
    let root = env::var_os("LOCK_ROOT").unwrap();
    let write = env::var("LOCK_MODE").unwrap() == "write";
    let mode = if write { Write } else { Read };
    let lock = MemoryLock::open(Path::new(&db), Path::new(&root), mode);
    let _lease = lock.unwrap().acquire(NOW).unwrap();
    println!("HELD");
    std::thread::sleep(Duration::from_secs(120));
}

#[test]
fn two_processes_exclude_each_other() {
    let world = world();
    let try_lock = |mode| lock(&world.db, &world.locks, mode);
    let reader = peer(&world, "read");
    assert_eq!(try_lock(Read), "ok");
    assert_eq!(try_lock(Write), "TimedOut");
    let pending = MemoryLock::open(&world.db, &world.locks, Write).unwrap();
    let (start, wait) = (Instant::now(), Duration::from_millis(50));
    assert_eq!(outcome(pending.acquire(wait)), "TimedOut");
    assert!((wait..Duration::from_secs(3)).contains(&start.elapsed()));
    // Its end frees the lock, also when nobody could clean up.
    drop(reader);
    let after = |mode| {
        let lock = MemoryLock::open(&world.db, &world.locks, mode).unwrap();
        lock.acquire(Duration::from_secs(5))
    };
    drop(after(Write).unwrap());
    let writer = peer(&world, "write");
    assert_eq!([try_lock(Read), try_lock(Write)], ["TimedOut", "TimedOut"]);
    drop(writer);
    let lease = after(Write).unwrap();
    assert_eq!(try_lock(Read), "TimedOut");
    drop(lease);
    assert_eq!(try_lock(Write), "ok");
    assert_eq!(fs::read_dir(&world.locks).unwrap().count(), 1);
    assert!(fs::read(&world.db).unwrap().is_empty());
}

/// The short name as `cmd` gives it, or the path itself on a drive without short names.
fn short(path: &Path) -> PathBuf {
    let ask = "for %I in (\"%LONG%\") do @echo %~sI";
    let mut command = Command::new("cmd");
    std::os::windows::process::CommandExt::raw_arg(&mut command, format!("/d /c {ask}"));
    let said = command.env("LONG", path).output().unwrap().stdout;
    String::from_utf8(said).unwrap().trim().into()
}

#[test]
fn every_spelling_of_the_database_takes_one_lock() {
    let world = world();
    let text = world.db.to_str().unwrap();
    symlink_dir(&world.base, world.base.join("alias")).unwrap();
    let _writer = peer(&world, "write");
    let spellings = [
        PathBuf::from(text.to_uppercase()),
        text.to_lowercase().into(),
        text.replace('\\', "/").into(),
        format!(r"\\?\{text}").into(),
        short(&world.db),
        world.base.join("alias/Project with space/memory.db"),
    ];
    println!("{spellings:?}");
    for db in &spellings {
        assert_eq!(lock(db, &world.locks, Read), "TimedOut", "{db:?}");
    }
    let roots = [short(&world.locks), world.base.join("alias/LOCKS")];
    for root in &roots {
        assert_eq!(lock(&world.db, root, Read), "TimedOut", "{root:?}");
    }
    assert_eq!(fs::read_dir(&world.locks).unwrap().count(), 1);
}

#[test]
fn a_missing_database_is_only_for_an_initialization() {
    let world = world();
    fs::remove_file(&world.db).unwrap();
    let try_lock = |mode| lock(&world.db, &world.locks, mode);
    assert_eq!([try_lock(Read), try_lock(Write)], ["NotFound", "NotFound"]);
    for end in ["/", "\\"] {
        let db = format!("{}{end}", world.db.display());
        let answer = lock(Path::new(&db), &world.locks, Initialize);
        assert_eq!(answer, "InvalidData");
    }
    assert_eq!(fs::read_dir(&world.locks).unwrap().count(), 0);
    assert_eq!(try_lock(Initialize), "ok");
    let pending = MemoryLock::open(&world.db, &world.locks, Initialize).unwrap();
    fs::write(&world.db, []).unwrap();
    assert_eq!(outcome(pending.acquire(NOW)), "InvalidData");
}

#[test]
fn links_and_exchanged_files_are_refused() {
    for id in [
        "locks behind a link",
        "folder behind a link",
        "database behind a link",
        "database with two names",
        "lock behind a link",
        "lock with two names",
        "lock is a folder",
        "database exchanged",
        "folder exchanged",
        "lock exchanged",
    ] {
        let world = world();
        assert_eq!(lock(&world.db, &world.locks, Write), "ok");
        let mut names = fs::read_dir(&world.locks).unwrap();
        let file = names.next().unwrap().unwrap().path();
        let folder = world.db.parent().unwrap();
        let old = world.base.join("old");
        let open = || MemoryLock::open(&world.db, &world.locks, Write);
        let pending = id.ends_with("exchanged").then(|| open().unwrap());
        let relink = |path: &Path| {
            fs::rename(path, &old).unwrap();
            if old.is_dir() {
                symlink_dir(&old, path).unwrap();
            } else {
                symlink_file(&old, path).unwrap();
            }
        };
        let exchange = |path: &Path| {
            fs::rename(path, &old).unwrap();
            fs::write(path, []).unwrap();
        };
        match id {
            "locks behind a link" => relink(&world.locks),
            "folder behind a link" => relink(folder),
            "database behind a link" => relink(&world.db),
            "database with two names" => fs::hard_link(&world.db, &old).unwrap(),
            "lock behind a link" => relink(&file),
            "lock with two names" => fs::hard_link(&file, &old).unwrap(),
            "lock is a folder" => {
                fs::rename(&file, &old).unwrap();
                fs::create_dir(&file).unwrap();
            }
            "database exchanged" => exchange(&world.db),
            "folder exchanged" => {
                fs::rename(folder, &old).unwrap();
                fs::create_dir(folder).unwrap();
                fs::rename(old.join("memory.db"), &world.db).unwrap();
            }
            _ => exchange(&file),
        }
        let result = pending.map_or_else(open, Ok).and_then(|v| v.acquire(NOW));
        assert_eq!(outcome(result), "InvalidData", "{id}");
    }
}

/// An ordinary command waits for the lock, and an upgrade is admitted in a folder that takes its
/// rights from the one above. Before, it ran without a lock, and the upgrade refused.
#[test]
fn commands_and_upgrades_take_the_lock() {
    let world = world();
    fs::remove_file(&world.db).unwrap();
    let first = rusqlite::Connection::open(&world.db).unwrap();
    store::apply_migrations(&first).unwrap();
    drop(first);
    let write = || {
        store::write(&world.db, &world.locks, Some(0.05), |c| {
            c.conn
                .execute_batch("INSERT INTO facts(status) VALUES ('active')")?;
            Ok(())
        })
    };
    let read = || store::read(&world.db, &world.locks, Some(0.05), |_| Ok(()));
    let admit = || store::admit_existing(&world.db, &world.locks).map(drop);
    write().unwrap();
    read().unwrap();
    admit().unwrap();
    let writer = peer(&world, "write");
    for refused in [write(), read(), admit()] {
        let text = refused.unwrap_err().to_string();
        println!("{text}");
    }
    drop(writer);
    let reader = peer(&world, "read");
    read().unwrap();
    assert!(write().is_err() && admit().is_err());
    drop(reader);
    // A temporary folder that is not there gives no lock, and work goes on.
    let gone = world.base.join("gone");
    store::write(&world.db, &gone, None, |_| Ok(())).unwrap();
    assert!(store::admit_existing(&world.db, &gone).is_err());
}
