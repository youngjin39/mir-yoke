//! Checks of the merge gate that take a ceiling. The binary passes the constants below; tests
//! pass short ceilings.
use crate::pre_merge_child::{ChildRun, run_child};
use std::{ffi::OsStr, path::Path, process::Command, time::Duration};

/// Ceiling of the consistency command.
pub(crate) const CONSISTENCY_CEILING: Duration = Duration::from_secs(20);
/// Ceiling of the `git diff` of the review notice.
pub(crate) const DIFF_CEILING: Duration = Duration::from_secs(3);
const DIFF_CAP: usize = 1 << 20;
const CODE_SUFFIXES: &[&str] = &[
    ".py", ".ts", ".tsx", ".js", ".jsx", ".rs", ".go", ".rb", ".java", ".kt", ".swift", ".c",
    ".cc", ".cpp", ".h", ".hpp", ".sql",
];

/// Step 6. True when `config/harness-consistency.json` under `root` is not a regular file (a
/// link to one counts; nothing runs then) or when Bash with `-c <command>` in `root` exits 0
/// within `ceiling`. A nonzero exit, a signal, a spawn failure or a timeout is false.
pub(crate) fn consistency_passes(root: &Path, command: &OsStr, ceiling: Duration) -> bool {
    if !root.join("config/harness-consistency.json").is_file() {
        return true;
    }
    let mut shell = Command::new(handoff_packet::hook_shell::bash());
    shell.arg("-c").arg(command).current_dir(root);
    match run_child(&mut shell, None, ceiling) {
        ChildRun::Exited { status, .. } => status.success(),
        ChildRun::TimedOut | ChildRun::SpawnFailed => false,
    }
}

/// Step 7. True when `<git> diff --name-only origin/main..HEAD` in `root` lists a line that ends
/// with one of `CODE_SUFFIXES` (stdout captured up to 1 MiB, counted even after a nonzero exit).
/// A timeout or a spawn failure is false. The binary passes `git`.
pub(crate) fn code_files_differ(root: &Path, git: &OsStr, ceiling: Duration) -> bool {
    let mut diff = Command::new(git);
    diff.args(["diff", "--name-only", "origin/main..HEAD"])
        .current_dir(root);
    match run_child(&mut diff, Some(DIFF_CAP), ceiling) {
        ChildRun::Exited { stdout, .. } => stdout.split(|&byte| byte == b'\n').any(|line| {
            CODE_SUFFIXES
                .iter()
                .any(|suffix| line.ends_with(suffix.as_bytes()))
        }),
        ChildRun::TimedOut | ChildRun::SpawnFailed => false,
    }
}
