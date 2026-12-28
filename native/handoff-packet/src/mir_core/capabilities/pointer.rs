//! `~/.local/state/mir/capability-home`: where the console of the account is, for a shell that does
//! not know the capability home. A throwaway home never writes the one of the account.
#![forbid(unsafe_code)]
use super::files::{object, random, text};
use crate::adoption_fs::{StagedFile, mkdir, parent};
use crate::python_json::Value;
use std::{
    fs,
    io::{self, Read, Write},
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::Path,
};

const FOLDERS: [&str; 3] = [".local", ".local/state", ".local/state/mir"];
const NAME: &str = "capability-home";
/// The longest path that the shell wrapper reads.
const LONGEST: usize = 2047;

/// What happened to the file, for the result of an apply. A fault is no reason to undo one.
pub fn publish(user: &Path, home: &Path) -> Value {
    let account = crate::account_home::get();
    let account = account.and_then(|home| home.canonicalize().ok());
    let outcome = match account {
        None => Err("account-home-unavailable"),
        Some(account) if account != user => Err("different-user-home"),
        Some(_) if !console(home) => Err("console-unavailable"),
        Some(account) => write(&account, home),
    };
    match outcome {
        Ok(status) => object([("status", text(status))]),
        Err(reason) => object([("status", text("skipped")), ("reason", text(reason))]),
    }
}
fn console(home: &Path) -> bool {
    let path = home.join("active/plugins/mir-lifecycle-hooks/bin/mir");
    fs::symlink_metadata(&path).is_ok_and(|info| info.is_file())
        && path.canonicalize().is_ok_and(|real| real == path)
        && crate::adoption_fs::is_executable(&path)
}
fn write(account: &Path, home: &Path) -> Result<&'static str, &'static str> {
    let bytes = home.as_os_str().as_bytes();
    let plain = |part: &[u8]| !matches!(part, b"" | b"." | b"..");
    let parts = bytes.strip_prefix(b"/");
    if bytes.len() > LONGEST
        || bytes.iter().any(u8::is_ascii_control)
        || !parts.is_some_and(|parts| parts.split(|b| *b == b'/').all(plain))
    {
        return Err("invalid-capability-home");
    }
    let body = [bytes, b"\n"].concat();
    let replace = || -> io::Result<&'static str> {
        for folder in FOLDERS {
            match mkdir(account, &account.join(folder), 0o700) {
                Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(error),
                _ => (),
            }
        }
        let folder = account.join(FOLDERS[2]);
        let path = folder.join(NAME);
        let own = |info: &fs::Metadata| {
            let user = crate::guard_record_identity::uids().map(|(real, _)| real);
            let other = || io::Error::from(io::ErrorKind::PermissionDenied);
            (Some(info.uid()) == user).then_some(()).ok_or_else(other)
        };
        let held = parent(account, &path)?;
        own(&held.directory.metadata()?)?;
        match held.open_file() {
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            file => {
                let file = file?;
                let info = file.metadata()?;
                own(&info)?;
                if !info.is_file() {
                    return Err(io::ErrorKind::InvalidInput.into());
                }
                let mut found = Vec::new();
                file.take(LONGEST as u64 + 2).read_to_end(&mut found)?;
                if found == body {
                    return Ok("unchanged");
                }
            }
        }
        let name = random(8).map_err(|error| io::Error::other(error.message))?;
        let mut staged = StagedFile::create(account, &folder.join(format!(".{NAME}.{name}")))?;
        staged.file.write_all(&body)?;
        staged.file.sync_all()?;
        staged.publish(account, &path)?;
        Ok("published")
    };
    replace().map_err(|_| "pointer-unwritable")
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::PathBuf;

    struct Account {
        _folder: tempfile::TempDir,
        user: PathBuf,
        home: PathBuf,
    }
    impl Account {
        /// An account of its own with a console in its capability home.
        fn new() -> Self {
            let folder = tempfile::tempdir().unwrap();
            let root = folder.path().canonicalize().unwrap();
            let (user, home) = (root.join("user"), root.join("a volume/home"));
            let bin = home.join("active/plugins/mir-lifecycle-hooks/bin");
            fs::create_dir_all(&bin).unwrap();
            fs::create_dir(&user).unwrap();
            fs::write(bin.join("mir"), "").unwrap();
            fs::set_permissions(bin.join("mir"), fs::Permissions::from_mode(0o755)).unwrap();
            crate::account_home::FIXTURE_HOME.set(Some(user.clone()));
            let _folder = folder;
            Self {
                _folder,
                user,
                home,
            }
        }
        fn publish(&self) -> String {
            let value = publish(&self.user, &self.home);
            let shown = value["reason"].as_str().or(value["status"].as_str());
            shown.unwrap().to_owned()
        }
        fn pointer(&self) -> PathBuf {
            self.user.join(FOLDERS[2]).join(NAME)
        }
    }
    impl Drop for Account {
        fn drop(&mut self) {
            crate::account_home::FIXTURE_HOME.set(None);
        }
    }
    fn mode(path: &Path) -> u32 {
        fs::metadata(path).unwrap().mode() & 0o777
    }

    #[test]
    fn a_console_is_published_once() {
        let account = Account::new();
        assert_eq!(account.publish(), "published");
        let pointer = account.pointer();
        let line = format!("{}\n", account.home.display());
        assert_eq!(fs::read_to_string(&pointer).unwrap(), line);
        assert_eq!(
            (mode(&pointer), mode(pointer.parent().unwrap())),
            (0o600, 0o700)
        );
        let place = fs::metadata(&pointer).unwrap().ino();
        assert_eq!(account.publish(), "unchanged");
        assert_eq!(fs::metadata(&pointer).unwrap().ino(), place);
        // Another home of the account takes its place, and nothing is left beside it.
        fs::write(&pointer, "/before\n").unwrap();
        assert_eq!(account.publish(), "published");
        assert_eq!(fs::read_to_string(&pointer).unwrap(), line);
        assert_eq!(fs::read_dir(pointer.parent().unwrap()).unwrap().count(), 1);
    }
    #[test]
    fn a_throwaway_home_or_none_is_not_published() {
        let account = Account::new();
        let console = account
            .home
            .join("active/plugins/mir-lifecycle-hooks/bin/mir");
        let value = publish(&account.home, &account.home);
        assert_eq!(value["reason"].as_str(), Some("different-user-home"));
        fs::set_permissions(&console, fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(account.publish(), "console-unavailable");
        fs::rename(&console, account.home.join("mir")).unwrap();
        assert_eq!(account.publish(), "console-unavailable");
        symlink(account.home.join("mir"), &console).unwrap();
        fs::set_permissions(account.home.join("mir"), fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(account.publish(), "console-unavailable");
        crate::account_home::FIXTURE_HOME.set(Some(account.user.join("nowhere")));
        assert_eq!(account.publish(), "account-home-unavailable");
        assert!(!account.user.join(".local").exists());
    }
    #[test]
    fn a_home_that_the_shell_cannot_read_is_not_published() {
        let account = Account::new();
        let long = "x".repeat(LONGEST);
        for home in [
            "/a\nb",
            "/a\u{7f}",
            "relative",
            "/a//b",
            "/a/../b",
            "/",
            &format!("/{long}"),
        ] {
            let outcome = write(&account.user, Path::new(home));
            assert_eq!(outcome, Err("invalid-capability-home"), "{home:?}");
        }
        let longest = format!("/{}", &long[1..]);
        assert_eq!(write(&account.user, Path::new(&longest)), Ok("published"));
        assert_eq!(write(&account.user, Path::new(&longest)), Ok("unchanged"));
    }
    #[test]
    fn a_link_on_the_way_is_not_followed() {
        for linked in [FOLDERS[1], FOLDERS[2], ".local/state/mir/capability-home"] {
            let account = Account::new();
            let outside = account.home.join("outside");
            let link = account.user.join(linked);
            fs::create_dir_all(link.parent().unwrap()).unwrap();
            if link.ends_with(NAME) {
                fs::write(&outside, "own\n").unwrap();
            } else {
                fs::create_dir(&outside).unwrap();
            }
            symlink(&outside, &link).unwrap();
            assert_eq!(account.publish(), "pointer-unwritable", "{linked}");
            if link.ends_with(NAME) {
                assert_eq!(fs::read_to_string(&outside).unwrap(), "own\n");
            } else {
                assert_eq!(fs::read_dir(&outside).unwrap().count(), 0, "{linked}");
            }
        }
    }
    #[test]
    fn a_folder_that_refuses_keeps_the_record() {
        let account = Account::new();
        let pointer = account.pointer();
        let folder = pointer.parent().unwrap();
        fs::create_dir_all(folder).unwrap();
        fs::write(&pointer, "/before\n").unwrap();
        fs::set_permissions(folder, fs::Permissions::from_mode(0o500)).unwrap();
        assert_eq!(account.publish(), "pointer-unwritable");
        fs::set_permissions(folder, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(fs::read_to_string(&pointer).unwrap(), "/before\n");
        fs::remove_file(&pointer).unwrap();
        fs::create_dir(&pointer).unwrap();
        assert_eq!(account.publish(), "pointer-unwritable");
    }
}
