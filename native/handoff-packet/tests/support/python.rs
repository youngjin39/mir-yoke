//! The Python of this computer, for the tests that need one.
use std::{path::PathBuf, process::Command};

/// The interpreter behind `python3`, else behind `python`.
///
/// An alias can succeed without printing a path, so an empty or undecodable answer is skipped and
/// the program that it names must run.
pub fn python() -> PathBuf {
    ["python3", "python"]
        .into_iter()
        .find_map(|name| {
            let out = Command::new(name)
                .args(["-c", "import sys; print(sys.executable)"])
                .output()
                .ok()?;
            let path = PathBuf::from(String::from_utf8(out.stdout).ok()?.trim());
            (out.status.success()
                && Command::new(&path)
                    .args(["-c", "pass"])
                    .output()
                    .is_ok_and(|check| check.status.success()))
            .then_some(path)
        })
        .expect("this test needs Python")
}
