use super::staging;
use crate::adoption_fs::rename;
use std::{
    fs::{self, Permissions},
    io::{self, Write},
    path::{Path, PathBuf},
};
use tempfile::{NamedTempFile, TempDir};

pub(super) const PREFIX: &str = ".mir-derivatives-";

/// Names and, where the system has them, permissions of a temporary entry.
fn builder(mode: u32) -> tempfile::Builder<'static, 'static> {
    let mut builder = tempfile::Builder::new();
    builder.prefix(PREFIX);
    #[cfg(unix)]
    builder.permissions(std::os::unix::fs::PermissionsExt::from_mode(mode));
    #[cfg(windows)]
    let _ = mode;
    builder
}

pub(super) fn stage_file(
    parent: &Path,
    bytes: &[u8],
    mode: Option<Permissions>,
) -> io::Result<NamedTempFile> {
    let private = if mode.is_some() { 0o600 } else { 0o666 };
    let mut file = builder(private).tempfile_in(parent)?;
    file.write_all(bytes)?;
    if let Some(mode) = mode {
        file.as_file().set_permissions(mode)?;
    }
    Ok(file)
}

pub(super) fn parent(path: &Path) -> io::Result<&Path> {
    path.parent()
        .ok_or_else(|| io::Error::other("destination has no parent"))
}

pub(super) struct TreeStage {
    temp: TempDir,
    clean_on_drop: bool,
}

impl TreeStage {
    pub(super) fn new(parent: &Path) -> io::Result<Self> {
        builder(0o700).tempdir_in(parent).map(|temp| Self {
            temp,
            clean_on_drop: true,
        })
    }

    pub(super) fn tree(&self) -> PathBuf {
        self.temp.path().join("tree")
    }

    pub(super) fn publish(
        mut self,
        destination: &Path,
        current: bool,
        replacement: bool,
    ) -> io::Result<()> {
        let old = self.temp.path().join("old");
        if current {
            rename(destination, &old)?;
        }
        if replacement && let Err(error) = rename(self.tree(), destination) {
            if current && let Err(rollback) = rename(&old, destination) {
                self.disable_cleanup();
                return Err(io::Error::other(format!(
                    "{error}; restoring old tree failed ({rollback}); old tree kept at {}",
                    old.display()
                )));
            }
            return Err(error);
        }
        // The old entry lives under the stage until the replacement is installed.
        self.disable_cleanup();
        staging::make_removable(self.temp.path());
        fs::remove_dir_all(self.temp.path())
    }

    fn disable_cleanup(&mut self) {
        self.temp.disable_cleanup(true);
        self.clean_on_drop = false;
    }
}

impl Drop for TreeStage {
    fn drop(&mut self) {
        if self.clean_on_drop {
            staging::make_removable(self.temp.path());
        }
    }
}

/// Originals stay owned by this journal until every publication has succeeded.
#[derive(Default)]
pub(super) struct Transaction {
    entries: Vec<Published>,
}

struct Published {
    destination: PathBuf,
    stage: TreeStage,
    current: bool,
    installed: bool,
}

impl Transaction {
    pub(super) fn replace(
        &mut self,
        stage: TreeStage,
        destination: &Path,
        current: bool,
        replacement: bool,
    ) -> io::Result<()> {
        if current {
            rename(destination, stage.temp.path().join("old"))?;
        }
        // Journal the moved original before attempting its replacement.
        let index = self.entries.len();
        self.entries.push(Published {
            destination: destination.into(),
            stage,
            current,
            installed: false,
        });
        let entry = &mut self.entries[index];
        if replacement {
            rename(entry.stage.tree(), destination)?;
            entry.installed = true;
        }
        Ok(())
    }

    pub(super) fn rollback(
        mut self,
        observe: &mut impl FnMut(&str, &Path) -> io::Result<()>,
    ) -> String {
        let mut errors = Vec::new();
        for mut entry in self.entries.drain(..).rev() {
            let old = entry.stage.temp.path().join("old");
            let mut restore = || -> io::Result<()> {
                observe("restore", &entry.destination)?;
                if entry.installed {
                    let info = fs::symlink_metadata(&entry.destination)?;
                    if info.is_dir() {
                        staging::make_removable(&entry.destination);
                        fs::remove_dir_all(&entry.destination)?;
                    } else if let Err(error) = fs::remove_file(&entry.destination) {
                        // For Windows a link to a folder is a folder.
                        if !cfg!(windows) || !info.is_symlink() {
                            return Err(error);
                        }
                        fs::remove_dir(&entry.destination)?;
                    }
                }
                if entry.current {
                    rename(&old, &entry.destination)?;
                }
                Ok(())
            };
            if let Err(error) = restore() {
                // Never let TempDir's destructor remove an unrecovered original.
                entry.stage.disable_cleanup();
                let retained = if entry.current {
                    old
                } else {
                    entry.stage.temp.path().into()
                };
                errors.push(format!(
                    "restoring {} failed ({error}); recovery entry kept at {}",
                    entry.destination.display(),
                    retained.display()
                ));
            }
        }
        if errors.is_empty() {
            String::new()
        } else {
            format!("; {}", errors.join("; "))
        }
    }
}
