//! The hook before a commit starts a login shell, and that reads `/etc/profile` of the machine.

/// Without the errors of those files: they miss programs that the PATH of a test does not hold,
/// and which ones differs from machine to machine. No text of ours starts like that.
pub fn without_start_files(stderr: &str) -> String {
    stderr
        .split_inclusive('\n')
        .filter(|line| !line.starts_with("/etc/profile"))
        .collect()
}
