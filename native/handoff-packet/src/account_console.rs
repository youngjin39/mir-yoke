//! Resolve the same account-managed console as the Kit shell wrapper.
use std::{
    env,
    ffi::OsStr,
    fs::{self, File},
    io::Read,
    path::{Component, Path, PathBuf},
};

/// Return the executable account console, if this host can resolve it.
pub fn resolve() -> Option<PathBuf> {
    resolve_from_process(crate::account_profile::cli::account_home)
}

fn resolve_from_process(account_home: impl FnOnce() -> Option<PathBuf>) -> Option<PathBuf> {
    let override_home = env::var_os("MIR_CAPABILITY_HOME").filter(|home| !home.is_empty());
    let account_home = override_home.is_none().then(account_home).flatten();
    resolve_with(account_home.as_deref(), override_home.as_deref())
}

/// The console below a capability home.
pub(crate) fn below(home: &Path) -> PathBuf {
    let folder = ["active", "plugins", "mir-lifecycle-hooks", "bin"];
    let folder: PathBuf = folder.iter().collect();
    home.join(folder)
        .join(format!("mir{}", env::consts::EXE_SUFFIX))
}
/// The longest home that the shell wrapper reads.
pub(crate) const MAX_HOME_BYTES: usize = 2047;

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
        named(recorded.strip_suffix(b"\n")?)?
    };

    let console = below(valid_home(home)?);
    (real_directory(console.parent()?)
        && fs::symlink_metadata(&console).ok()?.is_file()
        && runs(&console))
    .then_some(console)
}
#[cfg(unix)]
fn named(home: &[u8]) -> Option<&OsStr> {
    Some(std::os::unix::ffi::OsStrExt::from_bytes(home))
}
#[cfg(unix)]
fn runs(console: &Path) -> bool {
    crate::executor_process_unix::path_access(console, libc::X_OK)
}
#[cfg(windows)]
fn named(home: &[u8]) -> Option<&OsStr> {
    std::str::from_utf8(home).ok().map(OsStr::new)
}
#[cfg(windows)]
fn runs(_: &Path) -> bool {
    true
}

pub(crate) fn valid_home(home: &OsStr) -> Option<&Path> {
    let valid = if cfg!(windows) {
        home.to_str().is_some_and(is_drive_path)
    } else {
        let below = home.as_encoded_bytes().strip_prefix(b"/");
        below.is_some_and(|below| is_plain(below, b'/'))
    };
    (valid && home.len() <= MAX_HOME_BYTES).then(|| Path::new(home))
}
/// A path of a local drive as Windows writes it, which every program of the account reads the same.
fn is_drive_path(home: &str) -> bool {
    let (drive, below) = home.as_bytes().split_at(home.len().min(3));
    matches!(drive, [letter, b':', b'\\'] if letter.is_ascii_alphabetic())
        && !below.iter().any(|byte| b"/:*?\"<>|".contains(byte))
        && is_plain(below, b'\\')
}
fn is_plain(below: &[u8], separator: u8) -> bool {
    !below.iter().any(u8::is_ascii_control)
        && below
            .split(|&byte| byte == separator)
            .all(|part| !matches!(part, b"" | b"." | b".."))
}

/// Is this a folder without a link on the way?
pub(crate) fn real_directory(path: &Path) -> bool {
    let mut prefix = PathBuf::new();
    path.components().all(|component| {
        prefix.push(component);
        // `C:` alone is the folder in which the program works on that drive.
        matches!(component, Component::Prefix(_))
            || fs::symlink_metadata(&prefix).is_ok_and(|metadata| metadata.is_dir())
    })
}

#[cfg(all(test, unix))]
#[path = "account_console_tests.rs"]
mod tests;

#[cfg(test)]
mod windows_tests {
    use super::is_drive_path;

    #[test]
    fn a_home_on_windows_is_a_plain_path_of_a_drive() {
        for home in [r"C:\cap", "d:\\A Person\\caf\u{e9} & (b)\\Mir"] {
            assert!(is_drive_path(home), "{home}");
        }
        for home in [
            "",
            "C",
            r"C:",
            r"C:\",
            r"C:cap",
            r"\cap",
            "/cap",
            "C:/cap",
            r"C:\a/b",
            r"C:\a\\b",
            r"C:\a\",
            r"C:\a\..\b",
            r"C:\.\b",
            "C:\\a\nb",
            "C:\\a\r",
            r"C:\a:b",
            r"\\?\C:\cap",
            r"\\server\share\cap",
            "\u{e9}:\\cap",
        ] {
            assert!(!is_drive_path(home), "{home:?}");
        }
    }
}
