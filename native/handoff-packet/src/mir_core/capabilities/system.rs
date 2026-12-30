//! What the account installer asks the system, in the one place where Windows answers in another way
//! than macOS and Linux: which folder a path means, whose a file is, and an interrupt that waits.
#![forbid(unsafe_code)]
use super::files::object;
use crate::adoption_fs;
use crate::private_access;
use crate::python_json::{Number, Value};
use std::{
    fs,
    io::{self, Write},
    path::Path,
};

/// The disk and the number of a file or a folder there.
pub type Identity = (u64, u128);

/// The identity of what stands at the path itself; `info` is what was read of it.
pub fn identified(path: &Path, info: &fs::Metadata) -> Option<Identity> {
    #[cfg(unix)]
    let found = {
        let _ = path;
        adoption_fs::metadata_identity(info)
    };
    #[cfg(windows)]
    let found = {
        let _ = info;
        let entry = adoption_fs::open_entry(path).ok()?;
        adoption_fs::file_identity(&entry).ok()?
    };
    Some(found.numbers())
}
/// An identity as a document has it.
pub fn shown((device, inode): Identity) -> Value {
    let number = |token| Value::Number(Number { token });
    object([
        ("device", number(device.to_string())),
        ("inode", number(inode.to_string())),
    ])
}

/// The identity of what a path leads to, also over a link.
pub fn reached(path: &Path) -> io::Result<Identity> {
    let info = fs::metadata(path)?;
    let end = if cfg!(windows) {
        path.canonicalize()?
    } else {
        path.into()
    };
    identified(&end, &info).ok_or_else(|| io::ErrorKind::PermissionDenied.into())
}

/// A regular file that was opened without following a link.
pub struct Opened {
    file: fs::File,
    pub bytes: Vec<u8>,
}
impl Opened {
    /// The outer `None` is a fault, the inner one a file that is not there.
    pub fn read(path: &Path) -> Option<Option<Self>> {
        let mut options = fs::OpenOptions::new();
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::custom_flags(
            &mut options,
            libc::O_NOFOLLOW | libc::O_NONBLOCK,
        );
        #[cfg(windows)]
        std::os::windows::fs::OpenOptionsExt::custom_flags(&mut options, 0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
        let file = match options.read(true).open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Some(None),
            Err(_) => return None,
        };
        file.metadata().ok().filter(fs::Metadata::is_file)?;
        let mut bytes = Vec::new();
        io::Read::read_to_end(&mut &file, &mut bytes).ok()?;
        Some(Some(Self { file, bytes }))
    }
    pub fn identity(&self) -> Option<Identity> {
        let found = adoption_fs::file_identity(&self.file).ok()?;
        Some(found.numbers())
    }
    /// May only the account open it?
    pub fn is_private(&self) -> bool {
        private_access::is_private(&self.file)
    }
    /// Does the file belong to the account, and has it this one name?
    pub fn is_own(&self) -> bool {
        #[cfg(unix)]
        let one = self
            .file
            .metadata()
            .map(|info| std::os::unix::fs::MetadataExt::nlink(&info) == 1);
        #[cfg(windows)]
        let one = adoption_fs::single_link(&self.file);
        one.unwrap_or(false) && private_access::is_own(&self.file)
    }
}
/// Does the folder at the path belong to the account?
pub fn own_folder(path: &Path, info: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        let _ = path;
        private_access::owned(info)
    }
    #[cfg(windows)]
    {
        let _ = info;
        private_access::open_rights(path).is_ok_and(|folder| private_access::is_own(&folder))
    }
}

/// Who may do what with a file: its mode, or on Windows whether it is closed to every other account.
#[cfg(unix)]
mod access {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    pub type Access = u32;
    /// What a file has that the installer makes in a project.
    pub const NEW: Access = 0o600;
    /// Only the account may open it.
    pub const PRIVATE: Access = 0o600;
    pub fn access(_: &Path, info: &fs::Metadata) -> Access {
        info.permissions().mode() & 0o7777
    }
    /// Writes a new file, which only the account can open until it has its access.
    pub fn fill(_: &Path, mut file: &fs::File, body: &[u8], access: Access) -> io::Result<()> {
        file.write_all(body)?;
        file.set_permissions(fs::Permissions::from_mode(access))
    }
}
#[cfg(windows)]
mod access {
    use super::*;

    pub type Access = bool;
    /// A new file has the rights of its folder.
    pub const NEW: Access = false;
    pub const PRIVATE: Access = true;
    pub fn access(path: &Path, _: &fs::Metadata) -> Access {
        private_access::open_rights(path).is_ok_and(|file| private_access::is_private(&file))
    }
    /// Writes a new file. It has the rights of its folder, so a private one is closed before.
    pub fn fill(path: &Path, mut file: &fs::File, body: &[u8], access: Access) -> io::Result<()> {
        if access {
            private_access::close_folder(path)?;
        }
        file.write_all(body)
    }
}
pub use access::{Access, NEW, PRIVATE, access, fill};

/// Removes what stands at the path itself, with everything below it. A link to a folder counts as a
/// folder on Windows.
pub fn remove(path: &Path, info: &fs::Metadata) -> io::Result<()> {
    #[cfg(windows)]
    if std::os::windows::fs::FileTypeExt::is_symlink_dir(&info.file_type()) {
        return fs::remove_dir(path);
    }
    if info.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
}

/// Ctrl-C while files change hands: it is noted, and acts when they are in order again.
pub struct Interrupt(#[cfg(unix)] libc::sighandler_t);
impl Interrupt {
    pub fn hold() -> Self {
        #[cfg(windows)]
        crate::console_interrupt::hold();
        Self(
            #[cfg(unix)]
            crate::executor_process_unix::hold_interrupt(),
        )
    }
    pub fn came() -> bool {
        #[cfg(unix)]
        {
            crate::executor_process_unix::interruption() != 0
        }
        #[cfg(windows)]
        {
            crate::console_interrupt::came()
        }
    }
    /// One that came acts now, unless the program has more to tell than that.
    pub fn release(self, act: bool) {
        #[cfg(unix)]
        crate::executor_process_unix::release_interrupt(self.0, act);
        #[cfg(windows)]
        crate::console_interrupt::release(act);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::super::files::private_folder;
    use super::*;

    #[test]
    fn a_place_is_known_again_under_another_name() {
        let tree = tempfile::tempdir().unwrap();
        let [folder, moved, file] = ["one", "two", "file"].map(|name| tree.path().join(name));
        let at = |path: &Path| identified(path, &path.symlink_metadata().unwrap()).unwrap();
        fs::create_dir(&folder).unwrap();
        fs::write(&file, "text").unwrap();
        let before = at(&folder);
        fs::rename(&folder, &moved).unwrap();
        fs::create_dir(&folder).unwrap();
        assert_eq!(at(&moved), before);
        assert_ne!(at(&folder), before);
        assert_eq!(reached(&moved).unwrap(), before);
        let opened = Opened::read(&file).unwrap().unwrap();
        assert_eq!(
            (opened.identity(), &opened.bytes[..]),
            (Some(at(&file)), &b"text"[..])
        );
        let gone = reached(&tree.path().join("none")).unwrap_err();
        assert_eq!(gone.kind(), io::ErrorKind::NotFound);
        assert_eq!(
            shown((3, 1 << 70))["inode"].py_str(),
            "1180591620717411303424"
        );
    }
    #[test]
    fn only_a_file_of_the_account_is_read() {
        let tree = tempfile::tempdir().unwrap();
        let [file, second, none] = ["file", "second", "none"].map(|name| tree.path().join(name));
        fs::write(&file, "text").unwrap();
        assert!(Opened::read(&none).unwrap().is_none());
        assert!(Opened::read(tree.path()).is_none());
        let folder = tree.path().symlink_metadata().unwrap();
        assert!(own_folder(tree.path(), &folder));
        let read = || Opened::read(&file).unwrap().unwrap();
        assert!(read().is_own());
        fs::hard_link(&file, &second).unwrap();
        assert!(!read().is_own());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&file, &none).unwrap();
            assert!(Opened::read(&none).is_none());
        }
    }
    #[test]
    fn a_private_file_is_closed_to_others() {
        let tree = tempfile::tempdir().unwrap();
        let path = tree.path().join("file");
        let file = fs::File::create_new(&path).unwrap();
        let read = || Opened::read(&path).unwrap().unwrap();
        let held = || access(&path, &path.symlink_metadata().unwrap());
        assert!(!read().is_private());
        assert_ne!(held(), PRIVATE);
        fill(&path, &file, b"text", PRIVATE).unwrap();
        assert_eq!(read().bytes, b"text");
        assert!(read().is_private());
        assert_eq!(held(), PRIVATE);
        let private = private_folder("a-", tree.path()).unwrap();
        assert!(private_access::is_closed(private.path()));
    }
}
