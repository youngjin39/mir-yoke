//! Worktree Git queries on a private, timestamp-preserving, locked index.
use std::{
    ffi::OsString,
    fs::{File, FileTimes},
    io::{self, Read},
    path::Path,
    process::{Command, Output, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

/// Runs one Git command; nothing when it is over its time, and then it is ended.
pub(crate) fn capture(mut command: Command, deadline: Instant) -> io::Result<Option<Output>> {
    if Instant::now() >= deadline {
        return Ok(None);
    }
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let reader = |pipe: Box<dyn Read + Send>| {
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let mut bytes = Vec::new();
            let mut pipe = pipe;
            let result = pipe.read_to_end(&mut bytes).map(|_| bytes);
            let _ = tx.send(result);
        });
        rx
    };
    let stdout = reader(Box::new(
        child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("missing git stdout"))?,
    ));
    let stderr = reader(Box::new(
        child
            .stderr
            .take()
            .ok_or_else(|| io::Error::other("missing git stderr"))?,
    ));
    let result = (|| {
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            if Instant::now() >= deadline {
                return Ok(None);
            }
            thread::sleep(Duration::from_millis(2));
        };
        let receive = |rx: mpsc::Receiver<io::Result<Vec<u8>>>| match rx
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        {
            Ok(result) => result.map(Some),
            Err(mpsc::RecvTimeoutError::Timeout) => Ok(None),
            Err(_) => Err(io::Error::other("git capture disconnected")),
        };
        let Some(stdout) = receive(stdout)? else {
            return Ok(None);
        };
        let Some(stderr) = receive(stderr)? else {
            return Ok(None);
        };
        Ok(Some(Output {
            status,
            stdout,
            stderr,
        }))
    })();
    if child.try_wait().ok().flatten().is_none() {
        let _ = child.kill();
    }
    let _ = child.wait();
    result
}

/// Discovery and copy share the query deadline; errors never use the real index.
pub fn run(
    root: &Path,
    args: &[impl AsRef<std::ffi::OsStr>],
    deadline: Instant,
) -> io::Result<Option<Output>> {
    run_with(root, args, deadline, || Command::new("git"))
}

fn run_with(
    root: &Path,
    args: &[impl AsRef<std::ffi::OsStr>],
    deadline: Instant,
    command: impl Fn() -> Command,
) -> io::Result<Option<Output>> {
    let mut discovery = command();
    discovery.current_dir(root).args([
        "rev-parse",
        "--path-format=absolute",
        "--git-path",
        "index",
    ]);
    let Some(output) = capture(discovery, deadline)? else {
        return Ok(None);
    };
    if !output.status.success() {
        return Ok(Some(output));
    }
    let mut raw = output.stdout;
    if raw.last() == Some(&b'\n') {
        raw.pop();
    }
    if raw.is_empty() {
        return Err(io::Error::other("git returned an empty index path"));
    }
    #[cfg(unix)]
    let source = {
        use std::os::unix::ffi::OsStringExt;
        OsString::from_vec(raw)
    };
    #[cfg(not(unix))]
    let source = OsString::from(String::from_utf8(raw).map_err(io::Error::other)?);
    let source = root.join(source);
    let directory = tempfile::Builder::new().prefix("mir-index-").tempdir()?;
    if directory
        .path()
        .canonicalize()?
        .starts_with(root.canonicalize()?)
    {
        return Err(io::Error::other(
            "private index directory must be outside worktree",
        ));
    }
    let target = directory.path().join("index");
    match File::open(source) {
        Ok(mut source) => {
            let metadata = source.metadata()?;
            let mut copied = File::create_new(&target)?;
            io::copy(&mut source, &mut copied)?;
            copied.set_times(FileTimes::new().set_modified(metadata.modified()?))?;
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    File::create_new(directory.path().join("index.lock"))?;
    let mut command = Command::new("git");
    command
        .current_dir(root)
        .args(args)
        .env("GIT_INDEX_FILE", target);
    let result = capture(command, deadline);
    drop(directory);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn git(root: &Path, args: &[&str]) -> Output {
        let out = Command::new("git")
            .current_dir(root)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
        out
    }
    fn fixture() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        git(root, &["init", "-q", "-b", "fixture"]);
        git(root, &["config", "core.hooksPath", "/dev/null"]);
        fs::write(root.join("file"), b"original\n").unwrap();
        git(root, &["add", "."]);
        git(
            root,
            &[
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-qm",
                "fixture",
            ],
        );
        dir
    }
    fn copy_index(source: &Path, target: &Path) {
        let mut source = File::open(source).unwrap();
        let metadata = source.metadata().unwrap();
        let mut copied = File::create(target).unwrap();
        io::copy(&mut source, &mut copied).unwrap();
        copied
            .set_times(FileTimes::new().set_modified(metadata.modified().unwrap()))
            .unwrap();
    }
    #[test]
    fn inherited_absent_and_racy_index_match_parent() {
        let dir = fixture();
        let root = dir.path();
        let original = root.join(".git/index");
        git(root, &["config", "core.trustctime", "false"]);
        git(root, &["config", "core.checkStat", "minimal"]);
        let stat = root.join("file").metadata().unwrap().modified().unwrap();
        // Make the index as old as its entry: equal stat data must still be
        // content-checked. A fresh copy timestamp would hide the same-size edit.
        File::options()
            .write(true)
            .open(&original)
            .unwrap()
            .set_times(FileTimes::new().set_modified(stat))
            .unwrap();
        let before = fs::read(&original).unwrap();
        let time = original.metadata().unwrap().modified().unwrap();
        fs::write(root.join("file"), b"modified\n").unwrap();
        File::options()
            .write(true)
            .open(root.join("file"))
            .unwrap()
            .set_times(FileTimes::new().set_modified(stat))
            .unwrap();
        for absent in [false, true] {
            for relative in [false, true] {
                // A final LF is part of the effective index filename on Unix.
                let name = if cfg!(unix) {
                    "alternate index\n"
                } else {
                    "alternate index"
                };
                let alternate = root.join(name);
                if !absent {
                    copy_index(&original, &alternate);
                }
                let env_index = if relative {
                    Path::new(name)
                } else {
                    &alternate
                };
                let factory = || {
                    let mut c = Command::new("git");
                    c.env("GIT_INDEX_FILE", env_index);
                    c
                };
                let baseline_dir = tempfile::tempdir().unwrap();
                let baseline_index = baseline_dir.path().join("index");
                if !absent {
                    copy_index(&alternate, &baseline_index);
                }
                let baseline = Command::new("git")
                    .current_dir(root)
                    .env("GIT_INDEX_FILE", &baseline_index)
                    .args(["diff", "--name-only", "HEAD"])
                    .output()
                    .unwrap();
                let actual = run_with(
                    root,
                    &["diff", "--name-only", "HEAD"],
                    Instant::now() + Duration::from_secs(10),
                    factory,
                )
                .unwrap()
                .unwrap();
                assert_eq!(baseline.stdout, b"file\n");
                assert_eq!(actual.stdout, baseline.stdout);
                assert_eq!(actual.status.code(), baseline.status.code());
                assert_eq!(fs::read(&original).unwrap(), before);
                assert_eq!(original.metadata().unwrap().modified().unwrap(), time);
                assert!(!root.join(".git/index.lock").exists());
                if absent {
                    assert!(!alternate.exists());
                } else {
                    fs::remove_file(&alternate).unwrap();
                }
            }
        }
    }
    #[test]
    #[cfg(unix)]
    fn timeout_reaps_child_before_private_directory_cleanup() {
        let dir = fixture();
        let root = dir.path();
        let before = fs::read(root.join(".git/index")).unwrap();
        fs::write(root.join("file"), b"edited\n").unwrap();
        let marker = root.join("marker");
        let script = root.join("slow-diff");
        fs::write(
            &script,
            b"#!/bin/sh\nprintf '%s' \"$GIT_INDEX_FILE\" > marker\nsleep 5\n",
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
        let actual = run(
            root,
            &["-c", "diff.external=./slow-diff", "diff"],
            // Long enough for a loaded host to start the external diff.
            Instant::now() + Duration::from_secs(2),
        )
        .unwrap();
        assert!(actual.is_none());
        let private = fs::read_to_string(marker).unwrap();
        assert!(!Path::new(&private).parent().unwrap().exists());
        assert_eq!(fs::read(root.join(".git/index")).unwrap(), before);
        assert!(!root.join(".git/index.lock").exists());
    }
    #[test]
    fn setup_error_never_falls_back_to_real_index() {
        let dir = fixture();
        let root = dir.path();
        let factory = || {
            let mut c = Command::new("git");
            c.env("GIT_INDEX_FILE", root);
            c
        };
        assert!(
            run_with(
                root,
                &["diff", "--name-only", "HEAD"],
                Instant::now() + Duration::from_secs(10),
                factory
            )
            .is_err()
        );
        assert!(!root.join(".git/index.lock").exists());
    }
}
