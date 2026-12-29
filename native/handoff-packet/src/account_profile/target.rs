//! Reads a file of the computer without following a link below the home folder.
use super::{Checked, FILE_BYTES, Refusal};
pub(super) use crate::adoption_fs::reparse;
use std::{
    fs::{self, File, Metadata},
    io::{self, Read},
    path::{Component, Path},
};

/// A file as it is on the computer.
#[derive(Clone, Debug)]
pub(super) struct Held {
    pub(super) bytes: Vec<u8>,
    /// `None` where the system has no modes.
    pub(super) mode: Option<u32>,
    pub(super) read_only: bool,
}

pub(super) enum Found {
    Missing,
    File(Held),
    Refused(&'static str),
}

#[cfg(unix)]
fn mode(about: &Metadata) -> Option<u32> {
    use std::os::unix::fs::PermissionsExt;
    Some(about.permissions().mode() & 0o777)
}

#[cfg(not(unix))]
fn mode(_: &Metadata) -> Option<u32> {
    None
}

/// A home folder is given with its real place, because everything below it is written there.
pub(super) fn check_home(name: &str, home: &Path) -> Checked<()> {
    let plain = home
        .components()
        .all(|part| !matches!(part, Component::ParentDir | Component::CurDir));
    if !home.is_absolute() || !plain || home.to_str().is_none() {
        return Err(Refusal::new(format!(
            "the {name} folder must be a complete path without .."
        )));
    }
    match fs::symlink_metadata(home) {
        Ok(about) if reparse(&about) => Err(Refusal::new(format!(
            "the {name} folder is a link; name the folder that it leads to"
        ))),
        Ok(about) if about.is_dir() => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        _ => Err(Refusal::new(format!(
            "the {name} folder is no folder that can be read"
        ))),
    }
}

pub(super) fn look(home: &Path, relative: &Path) -> Found {
    let mut path = home.to_path_buf();
    let mut parts = relative.components().peekable();
    while let Some(part) = parts.next() {
        path.push(part);
        let about = match fs::symlink_metadata(&path) {
            Ok(about) => about,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Found::Missing,
            Err(_) => return Found::Refused("unreadable"),
        };
        if reparse(&about) {
            return Found::Refused("a link");
        }
        if parts.peek().is_some() {
            if !about.is_dir() {
                return Found::Refused("below a file");
            }
            continue;
        }
        if !about.is_file() {
            return Found::Refused("no regular file");
        }
        if about.len() > FILE_BYTES {
            return Found::Refused("too large");
        }
        let mut bytes = Vec::new();
        let read =
            File::open(&path).and_then(|file| file.take(FILE_BYTES + 1).read_to_end(&mut bytes));
        return match read {
            Err(_) => Found::Refused("unreadable"),
            Ok(length) if length as u64 > FILE_BYTES => Found::Refused("too large"),
            Ok(_) => Found::File(Held {
                bytes,
                mode: mode(&about),
                read_only: about.permissions().readonly(),
            }),
        };
    }
    Found::Refused("no regular file")
}
