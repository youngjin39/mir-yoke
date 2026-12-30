//! Modes, links and copies of folders for a test that runs on Unix and Windows.
#![allow(dead_code)] // Not every test needs each of them.
use std::{
    fs::{self, Metadata},
    io,
    path::Path,
};

/// The permission bits, and 0 on Windows, which has none.
pub fn mode(info: &Metadata) -> u32 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        info.permissions().mode() & 0o7777
    }
    #[cfg(windows)]
    {
        let _ = info;
        0
    }
}

/// What `mode` gives for an entry with these bits.
pub fn bits(mode: u32) -> u32 {
    if cfg!(unix) { mode } else { 0 }
}

/// Windows has a link to a folder and one to a file, and takes no `/` in a relative target.
pub fn symlink(target: impl AsRef<Path>, link: impl AsRef<Path>) -> io::Result<()> {
    let (target, link) = (target.as_ref(), link.as_ref());
    #[cfg(unix)]
    return std::os::unix::fs::symlink(target, link);
    #[cfg(windows)]
    {
        use std::os::windows::fs::{symlink_dir, symlink_file};
        let target: std::path::PathBuf = target.components().collect();
        if link.parent().unwrap().join(&target).is_dir() {
            symlink_dir(target, link)
        } else {
            symlink_file(target, link)
        }
    }
}

/// Removes a link, also one to a folder, or a file.
pub fn unlink(path: impl AsRef<Path>) -> io::Result<()> {
    let path = path.as_ref();
    fs::remove_file(path).or_else(|error| {
        if cfg!(windows) && path.is_symlink() {
            fs::remove_dir(path)
        } else {
            Err(error)
        }
    })
}

/// A copy of a folder without links in it, with its modes.
pub fn copy(from: &Path, to: &Path) {
    fs::create_dir(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
    fs::set_permissions(to, fs::metadata(from).unwrap().permissions()).unwrap();
}
