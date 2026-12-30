#[path = "quiet_git.rs"]
mod quiet_git;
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

/// Names that Git quotes. Windows has no tab, line end or quotation mark in a name.
const ODD: [&str; 3] = if cfg!(windows) {
    ["two  spaces", "quote'path", "caf\u{00e9}"]
} else {
    ["tab\tpath", "quote\"path", "caf\u{00e9}"]
};

pub fn stale_index_check(
    mut changed: impl FnMut(&Path, &str) -> Vec<String>,
    mut parent: impl FnMut(&Path, &str) -> Vec<String>,
) {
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
    quiet_git::quiet(&root.join(".git"));
    git(&["config", "core.hooksPath", "/dev/null"]);
    git(&["config", "core.fsmonitor", "false"]);
    git(&["config", "core.preloadIndex", "false"]);
    let files: Vec<_> = (0..1000)
        .map(|i| root.join(format!("tracked-{i:05}")))
        .collect();
    for file in &files {
        fs::write(
            file,
            if file.to_string_lossy().ends_with("0") {
                b"orig\0nal\n"
            } else {
                b"original\n"
            },
        )
        .unwrap();
    }
    fs::write(
        root.join(".gitattributes"),
        "tracked-*1 binary\ntracked-*2 -diff\n",
    )
    .unwrap();
    for name in ODD.iter().chain(&["unmerged", "old"]) {
        fs::write(root.join(name), b"original\n").unwrap();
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
    let mtime = fs::metadata(&index).unwrap().modified().unwrap();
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
            for file in &files[..3] {
                fs::write(file, b"edited content\n").unwrap();
            }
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
        let reference = tempfile::tempdir().unwrap();
        copy_tree(root, reference.path());
        let expected = parent(reference.path(), &base);
        let paths = changed(root, &base);
        stop.store(true, Ordering::Relaxed);
        watcher.join().unwrap();
        assert!(!seen.load(Ordering::Relaxed), "diff created index.lock");
        assert_eq!(fs::read(&index).unwrap(), before, "diff rewrote the index");
        assert_eq!(fs::metadata(&index).unwrap().modified().unwrap(), mtime);
        assert_eq!(paths, expected);
        assert_eq!(
            paths,
            if real_edit {
                vec!["tracked-00000", "tracked-00001", "tracked-00002"]
            } else {
                vec![]
            }
        );
    }
    for name in ODD {
        fs::write(root.join(name), b"edited\n").unwrap();
    }
    git(&["mv", "old", "new"]);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&files[4], fs::Permissions::from_mode(0o755)).unwrap();
    }
    // Install three stages for a real unmerged path.
    let blob = git(&["rev-parse", "HEAD:unmerged"]);
    let mut child = Command::new("git")
        .current_dir(root)
        .args(["update-index", "--index-info"])
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    use std::io::Write;
    writeln!(child.stdin.take().unwrap(), "0 {blob}\tunmerged\n100644 {blob} 1\tunmerged\n100644 {blob} 2\tunmerged\n100644 {blob} 3\tunmerged").unwrap();
    assert!(child.wait().unwrap().success());
    let before = fs::read(&index).unwrap();
    let mtime = fs::metadata(&index).unwrap().modified().unwrap();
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
    for renames in ["true", "false"] {
        for quoted in ["true", "false"] {
            git(&["config", "diff.renames", renames]);
            git(&["config", "core.quotePath", quoted]);
            let reference = tempfile::tempdir().unwrap();
            copy_tree(root, reference.path());
            assert_eq!(changed(root, &base), parent(reference.path(), &base));
            assert_eq!(fs::read(&index).unwrap(), before);
            assert_eq!(fs::metadata(&index).unwrap().modified().unwrap(), mtime);
            assert!(!root.join(".git/index.lock").exists());
        }
    }
    stop.store(true, Ordering::Relaxed);
    watcher.join().unwrap();
    assert!(
        !seen.load(Ordering::Relaxed),
        "matrix diff created index.lock"
    );
}

fn copy_tree(source: &Path, destination: &Path) {
    for item in fs::read_dir(source).unwrap() {
        let item = item.unwrap();
        let target = destination.join(item.file_name());
        if item.file_type().unwrap().is_dir() {
            fs::create_dir(&target).unwrap();
            copy_tree(&item.path(), &target);
        } else {
            let mut input = fs::File::open(item.path()).unwrap();
            let metadata = input.metadata().unwrap();
            let mut output = fs::File::create(&target).unwrap();
            std::io::copy(&mut input, &mut output).unwrap();
            output.set_permissions(metadata.permissions()).unwrap();
            output
                .set_times(fs::FileTimes::new().set_modified(metadata.modified().unwrap()))
                .unwrap();
        }
    }
}
