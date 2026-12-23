//! A database behind a link.
use super::Error;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

/// The file behind `db` if that is a link in the `.mir` of a project, else `None`. Asked before
/// a store is opened: a clone can bring a link to another project's store, but no untracked one.
pub fn admit(db: &Path) -> Result<Option<PathBuf>, Error> {
    let db = std::path::absolute(db)?;
    // A path outside `.mir`, or one that goes up again, is an operator's own choice.
    let up = db.components().any(|part| part == Component::ParentDir);
    let mir = |f: &&Path| !up && f.file_name() == Some(".mir".as_ref());
    let root = db.ancestors().skip(1).find(mir).and_then(Path::parent);
    let Some(root) = root.filter(|_| db.is_symlink()) else {
        return Ok(None);
    };
    followed(root, &db).map(Some).ok_or(Error::Snapshot(concat!(
        "memory.db is a link and is not followed: it must lie in the real .mir of its project, ",
        "lead to a regular file of the same owner, and be unknown to the Git repository of the ",
        "project"
    )))
}

fn followed(root: &Path, db: &Path) -> Option<PathBuf> {
    let (path, folder) = (db.strip_prefix(root).ok()?, db.parent()?);
    let real = root.canonicalize().ok()?.join(path.parent()?);
    let target = db.canonicalize().ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        let own = db.symlink_metadata().ok()?.uid();
        target.metadata().ok().filter(|file| file.uid() == own)?;
    }
    let mut git = Command::new("git");
    let vars = std::env::vars_os().map(|(name, _)| name);
    vars.filter(|name| name.as_encoded_bytes().starts_with(b"GIT_"))
        .for_each(|name| _ = git.env_remove(name));
    // The index can spell a tracked link in other letters than this disk asks for.
    let path = path.to_str()?.replace(std::path::MAIN_SEPARATOR, "/");
    let git = git
        .args(["-c", "core.fsmonitor=false", "ls-files", "--error-unmatch"])
        .args(["--", &format!(":(literal,icase){path}")])
        .current_dir(root)
        .stdin(Stdio::null());
    // 1 says that no tracked file matches; no repository and any other error have their own.
    let unknown = git.output().ok()?.status.code() == Some(1);
    (folder.canonicalize().ok()? == real && target.is_file() && unknown).then_some(target)
}
