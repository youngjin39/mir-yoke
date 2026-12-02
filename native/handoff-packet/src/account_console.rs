//! Resolve the same account-managed console as the Kit shell wrapper.
use std::path::PathBuf;
#[cfg(unix)]
use std::{
    ffi::OsStr,
    fs::{self, File},
    io::Read,
    os::unix::ffi::OsStrExt,
    path::Path,
};

/// Return the executable account console, if this host can resolve it.
pub fn resolve() -> Option<PathBuf> {
    #[cfg(unix)]
    {
        resolve_from_process(crate::account_home::get)
    }
    #[cfg(not(unix))]
    {
        None
    }
}

#[cfg(unix)]
fn resolve_from_process(account_home: impl FnOnce() -> Option<PathBuf>) -> Option<PathBuf> {
    let override_home = std::env::var_os("MIR_CAPABILITY_HOME").filter(|home| !home.is_empty());
    let account_home = override_home.is_none().then(account_home).flatten();
    resolve_with(account_home.as_deref(), override_home.as_deref())
}

#[cfg(unix)]
const MAX_HOME_BYTES: usize = 2047;

#[cfg(unix)]
fn resolve_with(account_home: Option<&Path>, override_home: Option<&OsStr>) -> Option<PathBuf> {
    let mut recorded = Vec::new();
    let home = if let Some(home) = override_home.filter(|home| !home.is_empty()) {
        home
    } else {
        let account = valid_home(account_home?.as_os_str())?;
        let parent = account.join(".local/state/mir");
        if !real_directory(&parent) {
            return None;
        }
        let record = parent.join("capability-home");
        if !fs::symlink_metadata(&record).ok()?.is_file() {
            return None;
        }
        File::open(record)
            .ok()?
            .take((MAX_HOME_BYTES + 2) as u64)
            .read_to_end(&mut recorded)
            .ok()?;
        OsStr::from_bytes(recorded.strip_suffix(b"\n")?)
    };

    let bin = valid_home(home)?.join("active/plugins/mir-lifecycle-hooks/bin");
    if !real_directory(&bin) {
        return None;
    }
    let console = bin.join("mir");
    (fs::symlink_metadata(&console).ok()?.is_file()
        && crate::executor_process_unix::path_access(&console, libc::X_OK))
    .then_some(console)
}

#[cfg(unix)]
fn valid_home(home: &OsStr) -> Option<&Path> {
    let bytes = home.as_bytes();
    let components = bytes.strip_prefix(b"/")?;
    (bytes.len() <= MAX_HOME_BYTES
        && !bytes.iter().any(u8::is_ascii_control)
        && components
            .split(|&byte| byte == b'/')
            .all(|part| !matches!(part, b"" | b"." | b"..")))
    .then(|| Path::new(home))
}

#[cfg(unix)]
pub(crate) fn real_directory(path: &Path) -> bool {
    let mut prefix = PathBuf::new();
    path.components().all(|component| {
        prefix.push(component);
        fs::symlink_metadata(&prefix).is_ok_and(|metadata| metadata.is_dir())
    })
}

#[cfg(all(test, unix))]
#[path = "account_console_tests.rs"]
mod tests;
