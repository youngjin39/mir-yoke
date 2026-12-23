//! Fixed inputs use the same descriptor-relative walk as adoption.
use crate::adoption_fs::{self, Parent};
use std::{
    io::{self, ErrorKind, Read},
    path::Path,
};

pub(crate) const FILE: &str = "harness/project-tests.json";
/// The longest file that is read, except for the declaration.
pub(crate) const LIMIT: u64 = 1024 * 1024;
pub(crate) const KIT: &str = "harness/project-agent-kit.json";

pub(crate) fn entry(root: &Path, relative: &str) -> io::Result<Parent> {
    let mut path = root.to_owned();
    let mut parts = relative.split('/').peekable();
    while let Some(part) = parts.next() {
        path.push(part);
        let pinned = adoption_fs::parent(root, &path)?;
        // A different spelling could become a second declaration on another volume.
        #[cfg(unix)]
        let clean = adoption_fs::visit_directory::<io::Error>(&pinned.directory, |name| {
            Ok(name == part || !name.eq_ignore_ascii_case(part))
        })?;
        #[cfg(windows)]
        let clean = path
            .parent()
            .ok_or(ErrorKind::InvalidInput)?
            .read_dir()?
            .try_fold(true, |ok, item| {
                let name = item?.file_name();
                Ok::<_, io::Error>(ok && (name == part || !name.eq_ignore_ascii_case(part)))
            })?;
        if !clean {
            return Err(io::Error::other("path alias"));
        }
        if parts.peek().is_none() {
            return Ok(pinned);
        }
    }
    Err(ErrorKind::InvalidInput.into())
}

pub(crate) fn read(root: &Path, relative: &str) -> Result<Option<Vec<u8>>, &'static str> {
    let limit = if relative == FILE { 256 * 1024 } else { LIMIT };
    let pinned = match entry(root, relative).and_then(|p| Ok((p.identity()?, p))) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Ok((Some(_), p)) => p,
        _ => return Err("unsafe-path"),
    };
    let file = pinned.open_file().map_err(|_| "unsafe-path")?;
    let metadata = file.metadata().map_err(|_| "unreadable")?;
    if !metadata.is_file() || adoption_fs::reparse(&metadata) {
        return Err("unsafe-path");
    }
    #[cfg(unix)]
    if std::os::unix::fs::MetadataExt::nlink(&metadata) != 1 {
        return Err("unsafe-path");
    }
    #[cfg(windows)]
    if !adoption_fs::single_link(&file).map_err(|_| "unreadable")? {
        return Err("unsafe-path");
    }
    let mut bytes = Vec::new();
    (&file)
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "unreadable")?;
    if bytes.len() as u64 > limit {
        return Err("too-large");
    }
    pinned
        .verify_parent(root, &root.join(relative))
        .map_err(|_| "unsafe-path")?;
    if !adoption_fs::owns_file(&pinned, &pinned.name, &file) {
        return Err("unsafe-path");
    }
    Ok(Some(bytes))
}
