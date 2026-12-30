use super::staging::{self, Entry};
use crate::{
    adoption_fs::{self, rename},
    project_path::canonical,
};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    fmt::Display,
    fs::{self, Metadata, Permissions},
    io::{self, Read},
    path::{Component, Path, PathBuf},
};

const MAX_INPUT: u64 = 1024 * 1024;

pub(super) struct Failure {
    pub(super) code: i32,
    pub(super) message: String,
}

/// A path of the project has `/` in every message.
fn shown(path: &Path) -> String {
    let text = path.display().to_string();
    if cfg!(windows) && path.is_relative() {
        return text.replace('\\', "/");
    }
    text
}

pub(super) fn failure(code: i32, path: &Path, detail: impl Display) -> Failure {
    let line = format!("ERROR: {}: {detail}", shown(path)).replace(['\n', '\r'], " ");
    Failure {
        code,
        message: line + "\n",
    }
}

pub(super) fn metadata(path: &Path, code: i32) -> Result<Option<Metadata>, Failure> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(error) if adoption_fs::missing_metadata(&error) => Ok(None),
        Err(error) => Err(failure(code, path, error)),
    }
}

fn reject_link(path: &Path, metadata: Option<Metadata>) -> Result<Option<Metadata>, Failure> {
    if metadata.as_ref().is_some_and(adoption_fs::reparse) {
        return Err(failure(3, path, "symlink or reparse point"));
    }
    Ok(metadata)
}

pub(super) fn lexical_absolute(path: &Path) -> Result<PathBuf, Failure> {
    let absolute = std::path::absolute(path).map_err(|e| failure(3, path, e))?;
    let mut clean = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::ParentDir => {
                clean.pop();
            }
            Component::CurDir => {}
            component => clean.push(component.as_os_str()),
        }
    }
    Ok(clean)
}

pub(super) fn inside(path: &Path, project: &Path) -> Result<bool, Failure> {
    let path = std::path::absolute(path).map_err(|e| failure(3, path, e))?;
    // Resolve the longest existing prefix for containment only. The separate
    // safe path check still refuses every link outside the project.
    let Some((prefix, canonical)) = path
        .ancestors()
        .find_map(|prefix| canonical(prefix).ok().map(|canonical| (prefix, canonical)))
    else {
        return Ok(false);
    };
    let suffix = path
        .strip_prefix(prefix)
        .map_err(|e| failure(3, &path, e))?;
    let resolved = lexical_absolute(&canonical.join(suffix))?;
    if resolved.starts_with(project) {
        return Ok(true);
    }
    // Match alternate spellings on case-insensitive volumes.
    Ok(
        adoption_fs::directory_identity(project).is_ok_and(|project_id| {
            resolved.ancestors().any(|ancestor| {
                adoption_fs::directory_identity(ancestor).is_ok_and(|id| id == project_id)
            })
        }),
    )
}

pub(super) fn absolute(path: &Path) -> Result<PathBuf, Failure> {
    let input = std::path::absolute(path).map_err(|e| failure(3, path, e))?;
    let mut resolved = PathBuf::new();
    for part in input.components() {
        match part {
            Component::ParentDir => {
                resolved.pop();
            }
            Component::CurDir => {}
            Component::Normal(name) => {
                resolved.push(name);
                if reject_link(&resolved, metadata(&resolved, 3)?)?.is_some() {
                    resolved = canonical(&resolved).map_err(|e| failure(3, &resolved, e))?;
                }
            }
            part => resolved.push(part.as_os_str()),
        }
    }
    Ok(resolved)
}

pub(super) fn empty_output(path: &Path) -> Result<Option<Permissions>, Failure> {
    let Some(info) = reject_link(path, metadata(path, 3)?)? else {
        return Ok(None);
    };
    if !info.is_dir()
        || fs::read_dir(path)
            .map_err(|e| failure(3, path, e))?
            .next()
            .is_some()
    {
        return Err(failure(3, path, "output root must be an empty directory"));
    }
    Ok(Some(info.permissions()))
}

pub(super) fn posix(path: &Path) -> Result<String, Failure> {
    let text = path
        .to_str()
        .ok_or_else(|| failure(1, path, "path is not UTF-8"))?;
    #[cfg(windows)]
    return Ok(text.replace('\\', "/"));
    #[cfg(not(windows))]
    Ok(text.into())
}

pub(super) fn sort_sources(paths: Vec<PathBuf>) -> Result<Vec<PathBuf>, Failure> {
    let mut keyed = paths
        .into_iter()
        .map(|path| Ok((posix(&path)?, path)))
        .collect::<Result<Vec<_>, Failure>>()?;
    keyed.sort_by(|(left, _), (right, _)| left.cmp(right));
    Ok(keyed.into_iter().map(|(_, path)| path).collect())
}

pub(super) fn catalog_path(input: &str) -> Option<PathBuf> {
    if input.is_empty() {
        return None;
    }
    // Pathlib drops repeated separators and single dot components, retaining "..".
    let path = Path::new(input);
    let mut normalized = PathBuf::new();
    for component in path.components() {
        if component != Component::CurDir {
            normalized.push(component.as_os_str());
        }
    }
    Some(normalized)
}

pub(super) type InputFiles = RefCell<BTreeMap<adoption_fs::Identity, PathBuf>>;

pub(super) struct Inputs<'a> {
    pub(super) root: &'a Path,
    pub(super) files: Option<&'a InputFiles>,
}

impl<'a> Inputs<'a> {
    pub(super) fn new(root: &'a Path) -> Self {
        Self { root, files: None }
    }

    fn lookup(&self, input: &Path) -> Result<(PathBuf, Option<Metadata>), Failure> {
        let relative = if input.is_absolute() {
            input
                .strip_prefix(self.root)
                .map_err(|_| failure(3, input, "input path is outside the project"))?
        } else {
            input
        };
        let mut path = self.root.to_path_buf();
        let mut info: Option<Metadata> = None;
        let mut missing = false;
        for component in relative.components() {
            if info.as_ref().is_some_and(|info| !info.is_dir()) {
                return Err(failure(1, input, "Not a directory"));
            }
            match component {
                Component::Normal(name) => path.push(name),
                Component::ParentDir if path != self.root => {
                    path.pop();
                }
                _ => return Err(failure(3, relative, "input path is outside the project")),
            }
            if !missing {
                info = reject_link(&path, metadata(&path, 1)?)?;
                missing = info.is_none();
            }
        }
        Ok((path, info))
    }

    pub(super) fn is_file(&self, relative: &Path) -> Result<bool, Failure> {
        Ok(self.lookup(relative)?.1.is_some_and(|info| info.is_file()))
    }

    pub(super) fn is_dir(&self, relative: &Path) -> Result<bool, Failure> {
        Ok(self.lookup(relative)?.1.is_some_and(|info| info.is_dir()))
    }

    pub(super) fn child_is_dir(&self, relative: &Path) -> Result<bool, Failure> {
        Ok(metadata(&self.root.join(relative), 1)?
            .is_some_and(|info| info.is_dir() && !adoption_fs::reparse(&info)))
    }

    pub(super) fn children(&self, relative: &Path) -> Result<Vec<PathBuf>, Failure> {
        let (path, _) = self.lookup(relative)?;
        let listing = fs::read_dir(path).map_err(|e| failure(1, relative, e))?;
        listing
            .map(|e| {
                e.map(|entry| relative.join(entry.file_name()))
                    .map_err(|e| failure(1, relative, e))
            })
            .collect()
    }

    pub(super) fn bytes(&self, relative: &Path) -> Result<(Vec<u8>, Permissions), Failure> {
        let (path, info) = self.lookup(relative)?;
        let info = info
            .filter(Metadata::is_file)
            .ok_or_else(|| failure(1, relative, "expected a regular input file"))?;
        if info.len() > MAX_INPUT {
            return Err(failure(3, relative, "input exceeds 1 MiB"));
        }
        let file = adoption_fs::parent(self.root, &path)
            .and_then(|parent| parent.open_file())
            .map_err(|e| failure(1, relative, e))?;
        let actual = file.metadata().map_err(|e| failure(1, relative, e))?;
        if !actual.is_file() {
            return Err(failure(3, relative, "input file changed type"));
        }
        if let Some(files) = self.files {
            let identity = adoption_fs::file_identity(&file);
            files
                .borrow_mut()
                .entry(identity.map_err(|e| failure(1, relative, e))?)
                .or_insert_with(|| relative.to_path_buf());
        }
        let mut data = Vec::new();
        file.take(MAX_INPUT + 1)
            .read_to_end(&mut data)
            .map_err(|e| failure(1, relative, e))?;
        if data.len() as u64 > MAX_INPUT {
            return Err(failure(3, relative, "input exceeds 1 MiB"));
        }
        Ok((data, actual.permissions()))
    }

    pub(super) fn text(&self, relative: &Path) -> Result<String, Failure> {
        String::from_utf8(self.bytes(relative)?.0).map_err(|e| failure(1, relative, e))
    }

    pub(super) fn copy_library(
        &self,
        source: &Path,
        target: &Path,
        tree: &mut Tree,
        preserve: &[PathBuf],
    ) -> Result<(), Failure> {
        let mut pending = vec![(source.to_path_buf(), target.to_path_buf())];
        while let Some((source, target)) = pending.pop() {
            if super::composition::preserved(preserve, &target) {
                continue;
            }
            let path = self.root.join(&source);
            let info = metadata(&path, 1)?
                .ok_or_else(|| failure(1, &source, "library entry disappeared"))?;
            // Copy ordinary permissions. Inherited mode bits beyond the
            // permissions and link modes are not carried.
            let entry = if info.is_symlink() {
                // copytree(symlinks=True) copies the link record without reading its target.
                Entry::Link {
                    target: fs::read_link(&path).map_err(|e| failure(1, &source, e))?,
                    #[cfg(windows)]
                    directory: {
                        use std::os::windows::fs::FileTypeExt;
                        info.file_type().is_symlink_dir()
                    },
                }
            } else if adoption_fs::reparse(&info) {
                return Err(failure(3, &source, "unsupported reparse point"));
            } else if info.is_dir() {
                for child in self.children(&source)? {
                    if let Some(name) = child.file_name() {
                        let destination = target.join(name);
                        pending.push((child, destination));
                    }
                }
                Entry::Directory(Some(info.permissions()))
            } else {
                let (bytes, mode) = self.bytes(&source)?;
                Entry::File(bytes, Some(mode))
            };
            tree.insert(target, entry)?;
        }
        Ok(())
    }
}

fn publication_error(output: &Path, error: io::Error) -> Failure {
    match error.kind() {
        io::ErrorKind::PermissionDenied => failure(3, output, "permission denied"),
        io::ErrorKind::AlreadyExists => failure(3, output, "destination path already exists"),
        _ => failure(3, output, error),
    }
}

#[derive(Default)]
pub(super) struct Tree(pub(super) BTreeMap<PathBuf, Entry>);

impl Tree {
    pub(super) fn insert(&mut self, target: PathBuf, entry: Entry) -> Result<(), Failure> {
        match self.0.entry(target) {
            std::collections::btree_map::Entry::Vacant(slot) => {
                slot.insert(entry);
                Ok(())
            }
            std::collections::btree_map::Entry::Occupied(slot) => {
                Err(failure(3, slot.key(), "duplicate destination"))
            }
        }
    }

    pub(super) fn directory(&mut self, target: impl Into<PathBuf>) -> Result<(), Failure> {
        self.insert(target.into(), Entry::Directory(None))
    }

    pub(super) fn text(
        &mut self,
        target: impl Into<PathBuf>,
        text: impl Into<String>,
    ) -> Result<(), Failure> {
        self.insert(target.into(), Entry::File(text.into().into_bytes(), None))
    }

    pub(super) fn publish(
        self,
        output: &Path,
        existing: Option<Permissions>,
    ) -> Result<(), Failure> {
        let parent = output
            .parent()
            .ok_or_else(|| failure(3, output, "output has no parent"))?;
        let mut missing = Vec::new();
        for ancestor in parent.ancestors() {
            if ancestor.is_dir() {
                break;
            }
            missing.push(ancestor);
        }
        let mut created = Vec::new();
        let map = |error| publication_error(output, error);
        let result = (|| {
            for directory in missing.into_iter().rev() {
                fs::create_dir(directory).map_err(map)?;
                created.push(directory);
            }
            // Sibling staging is authorized and keeps the rename on the same volume.
            let mut builder = tempfile::Builder::new();
            builder.prefix(".mir-derivatives-");
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                builder.permissions(Permissions::from_mode(0o700));
            }
            let stage = builder.tempdir_in(parent).map_err(map)?;
            let tree = stage.path().join("tree");
            let published = self.publish_staged(&tree, output, existing);
            if published.is_err() {
                staging::make_removable(&tree);
                let _ = stage.close();
            }
            published
        })();
        if result.is_err() {
            for directory in created.into_iter().rev() {
                let _ = fs::remove_dir(directory);
            }
        }
        result
    }

    fn publish_staged(
        self,
        tree: &Path,
        output: &Path,
        existing: Option<Permissions>,
    ) -> Result<(), Failure> {
        let map = |error| publication_error(output, error);
        staging::stage(self.0, tree).map_err(map)?;
        super::role_ownership::stage_record(tree)?;
        // The invoking user is the trust boundary. A concurrent process of that
        // user can already write both trees and can change paths before the rename.
        if absolute(output)? != output {
            return Err(failure(3, output, "output path changed before publication"));
        }
        let current = empty_output(output)?;
        if current.is_some() != existing.is_some() {
            return Err(failure(3, output, "output root changed before publication"));
        }
        if let Some(mode) = &existing {
            fs::set_permissions(tree, mode.clone()).map_err(map)?;
        }
        #[cfg(windows)]
        if let Some(mode) = existing {
            fs::remove_dir(output).map_err(map)?;
            return rename(tree, output).map_err(|error| {
                // Windows needs the destination absent. Restoring it is best effort.
                if fs::create_dir(output).is_ok() {
                    let _ = fs::set_permissions(output, mode);
                }
                map(error)
            });
        }
        rename(tree, output).map_err(map)
    }
}
