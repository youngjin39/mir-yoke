//! What a restore needs while files of the project are broken. It lies on the storage of the
//! project, because the system may empty its temporary folder after a kill or a restart.
use super::{contract, files, prove::git, record};
use crate::{adoption_fs, invocation_log::unplain, plugin_pre_tool_entry::secret};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::{self, ErrorKind, Read},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

/// Its presence in a record says that files of the project may still be broken.
const PENDING: &str = "pending.json";
const PART: &str = "pending.tmp";
const NAME: &str = "mir-test-prove";
const RUNTIME: &str = ".mir/runtime/mir-test-prove";

/// Bytes and mode, None for a file that is not there.
pub(super) type Content = Option<(Vec<u8>, u32)>;

#[derive(Serialize, Deserialize)]
pub(super) struct Change {
    pub path: String,
    pub now: Content,
    pub broken: Content,
}

/// Git's own files, credentials and the declaration are never broken, so no record can name them.
pub(super) fn protected(path: &str) -> bool {
    let folded = path.to_ascii_lowercase();
    folded.split('/').any(|part| part == ".git")
        || folded.rsplit('/').next().is_some_and(secret)
        || [files::FILE, files::KIT].contains(&&*folded)
}

/// The Git folder of this work tree alone: a linked one and a submodule name theirs in a file.
/// It is found without the program, so that a later console with another PATH finds it too.
fn git_folder(root: &Path) -> Option<PathBuf> {
    root.ancestors().find_map(|dir| {
        let mut folder = dir.join(".git");
        if folder.is_file() {
            let link = fs::read_to_string(&folder).ok()?;
            folder = dir.join(
                link.strip_prefix("gitdir: ")?
                    .trim_end_matches(['\n', '\r']),
            );
        }
        let folder = folder.canonicalize().ok()?;
        let real = folder.join("HEAD").symlink_metadata().is_ok();
        real.then_some(folder)
    })
}

/// Git hides every file that a record can have.
fn ignored(root: &Path) -> bool {
    let files = [PART, PENDING, "saved-00"].map(|file| format!("{RUNTIME}/run/{file}"));
    let mut args = vec!["check-ignore", "--"];
    args.extend(files.iter().map(String::as_str));
    git(root, &args, &[])
        .is_some_and(|hidden| hidden.stdout.iter().filter(|b| **b == b'\n').count() == files.len())
}

/// A directory with one directory for each record. No link below `top` is followed.
pub(super) struct Place {
    top: PathBuf,
    base: PathBuf,
}

impl Place {
    fn new(top: &Path, base: &str) -> Self {
        let (top, base) = (top.to_owned(), top.join(base));
        Self { top, base }
    }

    /// Where a `prove` of this project saves the bytes before it breaks a file.
    pub fn choose(root: &Path, changes: &[Change]) -> Result<Self, &'static str> {
        let links = [(".mir", true), (".mir/runtime", true), (RUNTIME, true)];
        let plain = unplain(root, &links).is_none();
        let Some(folder) = git_folder(root) else {
            let place = plain.then(|| Self::new(root, RUNTIME));
            return place.ok_or("no-durable-record");
        };
        // The break itself could take away the rule that hides the record.
        let rule = |change: &Change| {
            let name = change.path.rsplit('/').next();
            name.is_some_and(|name| name.eq_ignore_ascii_case(".gitignore"))
        };
        if plain && !changes.iter().any(rule) && ignored(root) {
            return Ok(Self::new(root, RUNTIME));
        }
        Ok(Self::new(&folder, NAME))
    }

    /// Every place that `choose` can name. The rules may differ from those before a kill.
    pub fn all(root: &Path) -> Vec<Self> {
        let folder = git_folder(root).map(|folder| Self::new(&folder, NAME));
        [Self::new(root, RUNTIME)]
            .into_iter()
            .chain(folder)
            .collect()
    }

    /// The records of an older version, beside the logs of the runs.
    pub fn older(base: PathBuf) -> Self {
        let top = base.parent().unwrap_or(&base).to_owned();
        Self { top, base }
    }

    /// Only its owner can open it. A checkout of a repository makes no such directory.
    fn private(&self) -> bool {
        let entry = adoption_fs::parent(&self.top, &self.base);
        let real = entry.and_then(|entry| entry.object_identity(true));
        let mode = self.base.symlink_metadata().map(|m| m.mode() & 0o077);
        real.is_ok_and(|real| real.is_some()) && mode.is_ok_and(|others| others == 0)
    }

    /// The records of this checkout. Another one can share the place or be a copy of it.
    pub fn records(&self, root: &Path) -> Vec<(String, PathBuf, Vec<Change>)> {
        let read = |id: String| {
            let dir = self.base.join(&id);
            let mut bytes = Vec::new();
            let entry = adoption_fs::parent(&self.top, &dir.join(PENDING)).ok()?;
            entry.open_file().ok()?.read_to_end(&mut bytes).ok()?;
            let (of, changes) = serde_json::from_slice::<(String, Vec<Change>)>(&bytes).ok()?;
            let sound = |c: &Change| contract::relative(&c.path) && !protected(&c.path);
            (of == root.to_string_lossy() && changes.iter().all(sound))
                .then_some((id, dir, changes))
        };
        let ids = self.private().then(|| record::ids(&self.base).ok());
        ids.flatten()
            .unwrap_or_default()
            .into_iter()
            .filter_map(read)
            .collect()
    }

    /// Everything that a restore needs is on the disk before the first write to the project.
    pub fn store(&self, id: &str, root: &Path, changes: &[Change]) -> io::Result<Record> {
        let dir = self.base.join(id);
        let mut record = Record {
            dir: dir.clone(),
            made: vec![],
        };
        let mut path = self.top.clone();
        for part in adoption_fs::relative(&self.top, &dir)? {
            path.push(part);
            let ours = path.starts_with(&self.base);
            let mode = if ours { 0o700 } else { 0o777 };
            match adoption_fs::mkdir(&self.top, &path, mode) {
                Err(e) if e.kind() == ErrorKind::AlreadyExists && path != dir => {}
                made => {
                    made?;
                    record.made.push(path.clone());
                    sync(path.parent().unwrap_or(&path))?;
                }
            }
        }
        if !self.private() {
            return Err(ErrorKind::PermissionDenied.into());
        }
        let journal = serde_json::to_vec(&(root.to_string_lossy(), changes))?;
        let saved = keep(&dir.join(PART), &journal)
            .and_then(|()| fs::rename(dir.join(PART), dir.join(PENDING)))
            .and_then(|()| sync(&dir));
        if saved.is_err() {
            // Nothing is broken yet.
            let _ = fs::remove_file(dir.join(PART));
            settle(&dir);
        }
        saved.map(|()| record)
    }

    /// Leaves no empty directory of ours.
    pub fn tidy(&self) {
        let _ = fs::remove_dir(&self.base);
    }
}

fn sync(path: &Path) -> io::Result<()> {
    File::open(path)?.sync_all()
}

/// Writes a new file through to the disk.
pub(super) fn keep(path: &Path, bytes: &[u8]) -> io::Result<()> {
    record::write(path, bytes)?;
    sync(path)?;
    sync(path.parent().unwrap_or(path))
}

/// Says that no file is broken any more. A saved copy keeps its directory.
pub(super) fn settle(dir: &Path) {
    let _ = fs::remove_file(dir.join(PENDING));
    let _ = fs::remove_dir(dir);
}

/// The record of a `prove` that lives. The directories that it made go with it once they
/// are empty.
pub(super) struct Record {
    pub dir: PathBuf,
    made: Vec<PathBuf>,
}

impl Drop for Record {
    fn drop(&mut self) {
        for dir in self.made.iter().rev() {
            let _ = fs::remove_dir(dir);
        }
    }
}
