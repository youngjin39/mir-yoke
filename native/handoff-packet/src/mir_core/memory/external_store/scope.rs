//! The path by which a repository names a document of an archive.
use std::path::{Component, Path};

/// The folder of the archive comes before the path that is stored. It is computed for each
/// search, because a sync stores the folder as an absolute path and an older program stored it
/// as the configuration names it. A folder outside the project adds nothing.
pub(super) fn repository_path(project: &Path, archive_root: &str, rel: &str) -> String {
    let root = Path::new(archive_root);
    let folder = root.strip_prefix(project).unwrap_or(root);
    let mut path = String::new();
    for part in folder.components() {
        match part {
            Component::Normal(name) => path += &format!("{}/", name.to_string_lossy()),
            Component::CurDir => (),
            _ => return rel.into(),
        }
    }
    path + rel
}
