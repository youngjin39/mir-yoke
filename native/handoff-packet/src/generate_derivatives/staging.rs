use std::{
    collections::BTreeMap,
    fs::{self, OpenOptions, Permissions},
    io::{self, Write},
    path::{Path, PathBuf},
};

pub(super) enum Entry {
    Directory(Option<Permissions>),
    File(Vec<u8>, Option<Permissions>),
    Link {
        target: PathBuf,
        #[cfg(windows)]
        directory: bool,
    },
}

pub(super) fn write_file(path: &Path, bytes: &[u8], mode: Option<Permissions>) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let mut file = options.open(path)?;
    file.write_all(bytes)?;
    if let Some(mode) = mode {
        file.set_permissions(mode)?;
    }
    Ok(())
}

#[cfg(unix)]
pub(super) fn link(target: &Path, path: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(target, path)
}

/// Windows follows only a relative target with `\`, and an ordinary account may make no link.
#[cfg(windows)]
pub(super) fn link(target: &Path, directory: bool, path: &Path) -> io::Result<()> {
    use std::os::windows::fs::{symlink_dir, symlink_file};
    use windows_sys::Win32::Foundation::ERROR_PRIVILEGE_NOT_HELD;
    let target: PathBuf = target.components().collect();
    let made = if directory {
        symlink_dir(target, path)
    } else {
        symlink_file(target, path)
    };
    made.map_err(|error| {
        if error.raw_os_error() == Some(ERROR_PRIVILEGE_NOT_HELD as i32) {
            io::Error::other(
                "Windows lets this account make no link: turn on the Developer Mode of Windows, or choose the delivery `file-copy` for skills",
            )
        } else {
            error
        }
    })
}

pub(super) fn stage(entries: BTreeMap<PathBuf, Entry>, root: &Path) -> io::Result<()> {
    stage_with(entries, root, write_file)
}

pub(super) fn stage_with(
    mut entries: BTreeMap<PathBuf, Entry>,
    root: &Path,
    write: impl Fn(&Path, &[u8], Option<Permissions>) -> io::Result<()>,
) -> io::Result<()> {
    let directories: Vec<_> = entries
        .keys()
        .flat_map(|path| path.ancestors().skip(1))
        .filter(|parent| !parent.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .collect();
    for directory in directories {
        let entry = entries.entry(directory).or_insert(Entry::Directory(None));
        if !matches!(entry, Entry::Directory(_)) {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "destination is also required as a directory",
            ));
        }
    }

    fs::create_dir(root)?;
    // Build all directories before any link is placed. Each distinct spelling
    // must create a new directory or the destination volume aliases it.
    for (path, entry) in &entries {
        if matches!(entry, Entry::Directory(_)) {
            fs::create_dir(root.join(path))?;
        }
    }

    let mut modes = Vec::new();
    for (path, entry) in entries {
        let path = root.join(path);
        match entry {
            Entry::Directory(mode) => {
                if let Some(mode) = mode {
                    modes.push((path, mode));
                }
            }
            Entry::File(bytes, mode) => write(&path, &bytes, mode)?,
            #[cfg(unix)]
            Entry::Link { target } => link(&target, &path)?,
            #[cfg(windows)]
            Entry::Link { target, directory } => link(&target, directory, &path)?,
        }
    }
    for (path, mode) in modes.into_iter().rev() {
        fs::set_permissions(path, mode)?;
    }
    Ok(())
}

pub(super) fn make_removable(path: &Path) {
    let Ok(info) = fs::symlink_metadata(path) else {
        return;
    };
    #[cfg(unix)]
    if info.is_dir() {
        use std::os::unix::fs::PermissionsExt;
        let mut mode = info.permissions();
        mode.set_mode(mode.mode() | 0o700);
        let _ = fs::set_permissions(path, mode);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if info.file_attributes() & 0x400 != 0 {
            return;
        }
        let mut mode = info.permissions();
        // Windows-only: clears the read-only attribute; the lint is about Unix mode bits.
        #[allow(clippy::permissions_set_readonly_false)]
        mode.set_readonly(false);
        let _ = fs::set_permissions(path, mode);
    }
    if info.is_dir()
        && let Ok(children) = fs::read_dir(path)
    {
        for child in children.flatten() {
            make_removable(&child.path());
        }
    }
}
