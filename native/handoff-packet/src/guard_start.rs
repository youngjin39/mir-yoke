//! Whether the guard beside this program starts. A hook whose program is missing or broken lets every
//! call pass without a word, on every system, so the start of a session says it.
use std::{
    env::consts::EXE_SUFFIX,
    io,
    path::Path,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

/// The longest wait for the answer to `--mir-warmup`, which starts no worker and reads nothing.
const LIMIT: Duration = Duration::from_secs(2);

/// What a person does about a guard that does not start or gives no answer.
pub const REMEDY: &str = "Remedy: reinstall the pinned mir-lifecycle-hooks release.";

/// The line for a session of a project whose declaration `served`s the guard, or `None` when the
/// guard starts, or when this program does not know where it lies.
pub fn session_notice(served: bool) -> Option<String> {
    if !served {
        return None;
    }
    let own = std::env::current_exe().ok()?.canonicalize().ok()?;
    let fault = fault(
        &own.with_file_name(format!("guard-launcher{EXE_SUFFIX}")),
        LIMIT,
    )?;
    Some(format!(
        "[mir] central guard not working: guard-launcher {fault}; tool calls run without the central guard. {REMEDY}"
    ))
}

fn fault(launcher: &Path, limit: Duration) -> Option<String> {
    if !launcher.symlink_metadata().is_ok_and(|meta| meta.is_file()) {
        return Some("is missing in the mir-lifecycle-hooks plugin".into());
    }
    let mut warm_up = Command::new(launcher);
    warm_up
        .arg("--mir-warmup")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = match warm_up.spawn() {
        Ok(child) => child,
        Err(error) => return Some(format!("cannot be started ({})", kind(&error))),
    };
    let end = Instant::now() + limit;
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return None,
            Ok(Some(status)) => return Some(format!("ends with {status}")),
            Ok(None) if Instant::now() < end => thread::sleep(Duration::from_millis(2)),
            _ => break,
        }
    }
    let _ = child.kill();
    let _ = child.try_wait();
    Some(format!("gives no answer in {} s", limit.as_secs()))
}

/// The number of the system, whose text has the language of the user.
fn kind(error: &io::Error) -> String {
    error
        .raw_os_error()
        .map_or_else(|| error.kind().to_string(), |code| format!("error {code}"))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt};

    #[test]
    fn a_guard_that_does_not_start_is_said() {
        let folder = tempfile::tempdir().unwrap();
        let place = |name: &str, text: &str, mode: u32| {
            let path = folder.path().join(name);
            fs::write(&path, text).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
            path
        };
        let whole = "#!/bin/sh\n[ \"$*\" = --mir-warmup ]\n";
        let limit = Duration::from_secs(1);
        assert_eq!(fault(&place("whole", whole, 0o755), limit), None);
        for (path, said) in [
            (folder.path().join("gone"), "is missing"),
            (
                place("no-right", whole, 0o644),
                "cannot be started (error 13)",
            ),
            (
                place("broken", "#!/bin/sh\nexit 3\n", 0o755),
                "ends with exit status: 3",
            ),
            (
                place("hangs", "#!/bin/sh\nexec sleep 9\n", 0o755),
                "gives no answer in 1 s",
            ),
        ] {
            let found = fault(&path, limit).unwrap();
            assert!(found.starts_with(said), "{path:?}: {found}");
        }
        assert_eq!(session_notice(false), None);
    }
}
