use super::staging;
use std::{
    fs::{self, Permissions},
    io::{self, Write},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};
use tempfile::{NamedTempFile, TempDir};

pub(super) const PREFIX: &str = ".mir-derivatives-";

pub(super) fn stage_file(
    parent: &Path,
    bytes: &[u8],
    mode: Option<Permissions>,
) -> io::Result<NamedTempFile> {
    let mut file = tempfile::Builder::new()
        .prefix(PREFIX)
        .permissions(Permissions::from_mode(if mode.is_some() {
            0o600
        } else {
            0o666
        }))
        .tempfile_in(parent)?;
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
        tempfile::Builder::new()
            .prefix(PREFIX)
            .permissions(Permissions::from_mode(0o700))
            .tempdir_in(parent)
            .map(|temp| Self {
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
            fs::rename(destination, &old)?;
        }
        if replacement && let Err(error) = fs::rename(self.tree(), destination) {
            if current && let Err(rollback) = fs::rename(&old, destination) {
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
