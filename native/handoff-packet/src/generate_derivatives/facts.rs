//! What the disk says of an entry, in one form for Unix and Windows. A link is not followed.
use crate::adoption_fs::{self, Identity};
use std::{
    fs::{Metadata, Permissions},
    io,
    path::Path,
};

/// Which entry it is, and on which volume.
pub(super) fn identity(path: &Path, info: &Metadata) -> io::Result<Identity> {
    #[cfg(unix)]
    {
        let _ = path;
        Ok(adoption_fs::metadata_identity(info))
    }
    #[cfg(windows)]
    {
        let _ = info;
        adoption_fs::file_identity(&adoption_fs::open_entry(path)?)
    }
}

/// Whether a file has more names than this one.
pub(super) fn shared(path: &Path, info: &Metadata) -> io::Result<bool> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let _ = path;
        Ok(info.nlink() > 1)
    }
    #[cfg(windows)]
    {
        let _ = info;
        Ok(!adoption_fs::single_link(&adoption_fs::open_entry(path)?)?)
    }
}

/// The permissions as a record has them. Windows has none, so each file counts as an ordinary one:
/// a project gets the same record on every computer.
pub(super) fn mode(permissions: &Permissions) -> u32 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        permissions.mode() & 0o7777
    }
    #[cfg(windows)]
    {
        let _ = permissions;
        0o644
    }
}
