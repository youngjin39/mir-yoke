//! The lock on Windows: the same steps as on Unix, on handles that follow no link.
//!
//! Who else may write to a folder is not asked. A folder beside the home folder gives that right to
//! every account of the computer as a rule, and an upgrade must not refuse there.
use super::*;
use crate::{
    adoption_fs::{self, Identity},
    windows_path::canonical,
};
use std::{fs::File, io::ErrorKind, path::PathBuf};

fn require(valid: bool) -> io::Result<()> {
    if valid {
        return Ok(());
    }
    Err(ErrorKind::InvalidData.into())
}

/// A folder that is no link, with the names that the disk has for it: Windows finds it under
/// short names and other letter cases, too.
fn directory(path: &Path) -> io::Result<(PathBuf, Identity)> {
    let about = path.symlink_metadata()?;
    require(about.is_dir() && !adoption_fs::reparse(&about))?;
    let path = canonical(path)?;
    let identity = adoption_fs::directory_identity(&path)?;
    Ok((path, identity))
}

/// A file with one name, `None` when it is missing.
fn single_file(path: &Path) -> io::Result<Option<Identity>> {
    match path.symlink_metadata() {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        about => {
            let about = about?;
            require(about.is_file() && !adoption_fs::reparse(&about))?;
        }
    }
    let folder = path.parent().ok_or(ErrorKind::InvalidInput)?;
    let file = adoption_fs::parent(folder, path)?.open_file()?;
    require(adoption_fs::single_link(&file)?)?;
    adoption_fs::file_identity(&file).map(Some)
}

fn target(db: &Path, mode: MemoryMode) -> io::Result<Option<Identity>> {
    let found = single_file(db)?;
    if found.is_none() && mode != MemoryMode::Initialize {
        return Err(ErrorKind::NotFound.into());
    }
    Ok(found)
}

/// Two spellings of one file make one lock.
fn name(db: &Path) -> String {
    let key = crate::digest::sha256(db.to_string_lossy().to_lowercase().as_bytes());
    format!("mir-memory-{key}.lock")
}

pub struct MemoryLock {
    file: File,
    mode: MemoryMode,
    db: PathBuf,
    lock: PathBuf,
    parent: Identity,
    root: Identity,
    original: Option<Identity>,
}

impl MemoryLock {
    /// Supply the approved absolute temp directory. Never fall back to another directory
    /// or create database paths.
    pub fn open(db: &Path, root: &Path, mode: MemoryMode) -> io::Result<Self> {
        // An absent leaf cannot be canonicalized. Do not hash a directory spelling.
        require(!db.as_os_str().as_encoded_bytes().ends_with(b"/"))?;
        require(!db.as_os_str().as_encoded_bytes().ends_with(b"\\"))?;
        let db = std::path::absolute(db)?;
        let db = adoption_fs::database_path(&db);
        let folder = db.parent().ok_or(ErrorKind::InvalidInput)?;
        let (folder, parent) = directory(folder).map_err(unusable)?;
        let db = folder.join(db.file_name().ok_or(ErrorKind::InvalidInput)?);
        let original = target(&db, mode)?;
        // The names that the disk has; the last one can be a short name or in another case.
        let db = if original.is_some() {
            canonical(&db)?
        } else {
            db
        };
        let root = adoption_fs::resolve_ancestors(root);
        let (folder, root) = directory(&root).map_err(unusable)?;
        let lock = folder.join(name(&db));
        require(lock != db)?;
        let before = single_file(&lock)?;
        let slot = adoption_fs::parent(&folder, &lock).map_err(unusable)?;
        let file = slot.open_private(false).map_err(unusable)?;
        let opened = adoption_fs::file_identity(&file)?;
        require(adoption_fs::single_link(&file)?)?;
        require(before.is_none_or(|old| old == opened) && Some(&opened) != original.as_ref())?;
        Ok(Self {
            file,
            mode,
            db,
            lock,
            parent,
            root,
            original,
        })
    }

    /// A zero timeout makes one nonblocking attempt.
    pub fn acquire(self, timeout: Duration) -> io::Result<MemoryLease> {
        wait_for(&self.file, self.mode, timeout)?;
        self.verify()?;
        Ok(MemoryLease(self))
    }

    pub(super) fn database(&self) -> &Path {
        &self.db
    }

    pub(super) fn verify(&self) -> io::Result<()> {
        let folder = |path: &Path| directory(path.parent().ok_or(ErrorKind::InvalidInput)?);
        require(
            folder(&self.lock)?.1 == self.root
                && single_file(&self.lock)? == Some(adoption_fs::file_identity(&self.file)?)
                && folder(&self.db)?.1 == self.parent
                && target(&self.db, self.mode)? == self.original,
        )
    }
}

/// Windows frees the lock of a closed file at a time of its own.
impl Drop for MemoryLock {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}
