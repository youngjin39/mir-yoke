use std::{
    fs,
    path::Path,
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, SystemTime},
};

pub fn stale_index_check(mut changed: impl FnMut(&Path, &str) -> Vec<String>) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .current_dir(root)
            .env_remove("GIT_OPTIONAL_LOCKS")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    git(&["init", "-q"]);
    git(&["config", "core.hooksPath", "/dev/null"]);
    git(&["config", "core.fsmonitor", "false"]);
    git(&["config", "core.preloadIndex", "false"]);
    let files: Vec<_> = (0..10000)
        .map(|i| root.join(format!("tracked-{i:05}")))
        .collect();
    for file in &files {
        fs::write(file, b"original\n").unwrap();
    }
    git(&["add", "."]);
    let base = git(&["write-tree"]);
    // A local synthetic commit provides HEAD for the TDD fallback, without hooks.
    git(&[
        "-c",
        "user.name=Fixture",
        "-c",
        "user.email=fixture@example.invalid",
        "-c",
        "commit.gpgsign=false",
        "commit",
        "-qm",
        "fixture",
    ]);
    let index = root.join(".git/index");
    let before = fs::read(&index).unwrap();
    for real_edit in [false, true] {
        let later = SystemTime::now() + Duration::from_secs(2);
        for file in &files {
            fs::File::options()
                .write(true)
                .open(file)
                .unwrap()
                .set_times(fs::FileTimes::new().set_modified(later))
                .unwrap();
        }
        if real_edit {
            fs::write(&files[0], b"edited content\n").unwrap();
        }
        let stop = Arc::new(AtomicBool::new(false));
        let seen = Arc::new(AtomicBool::new(false));
        let watcher = {
            let stop = stop.clone();
            let seen = seen.clone();
            let lock = root.join(".git/index.lock");
            thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    if lock.exists() {
                        seen.store(true, Ordering::Relaxed);
                    }
                    thread::sleep(Duration::from_micros(100));
                }
            })
        };
        let paths = changed(root, &base);
        stop.store(true, Ordering::Relaxed);
        watcher.join().unwrap();
        assert!(!seen.load(Ordering::Relaxed), "diff created index.lock");
        assert_eq!(fs::read(&index).unwrap(), before, "diff rewrote the index");
        assert_eq!(
            paths,
            if real_edit {
                vec!["tracked-00000"]
            } else {
                vec![]
            }
        );
    }
}
