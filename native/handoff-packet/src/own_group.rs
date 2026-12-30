//! Who besides the owner may write into a folder by its mode.
//!
//! Debian and Ubuntu give each account a group of its own and the umask 002, so that every folder of
//! such an account is group-writable and still nobody else's. That one case passes on Linux, on
//! evidence; every other write bit of a group or of the world is somebody else's. The local account
//! files are the evidence: an account or a member that only a directory service knows is not seen.

use std::{fs::Metadata, os::unix::fs::MetadataExt, path::Path};

/// `metadata` is that of `path` itself, which is no link.
pub(crate) fn others_may_write(path: &Path, metadata: &Metadata) -> bool {
    match metadata.mode() & 0o022 {
        0 => false,
        0o020 => !group_of_the_owner(path, metadata),
        _ => true,
    }
}

#[cfg(target_os = "linux")]
fn group_of_the_owner(path: &Path, metadata: &Metadata) -> bool {
    let read = |file| std::fs::read(file).unwrap_or_default();
    let (accounts, groups) = (read("/etc/passwd"), read("/etc/group"));
    // With an access list the group bits are its mask, and the list can name anybody.
    alone(metadata.uid(), metadata.gid(), &accounts, &groups) && no_access_list(path)
}

#[cfg(not(target_os = "linux"))]
fn group_of_the_owner(_: &Path, _: &Metadata) -> bool {
    false
}

/// Whether `gid` is the first group of the account `uid` and of no other one, and has no other member.
#[cfg(any(target_os = "linux", test))]
fn alone(uid: u32, gid: u32, accounts: &[u8], groups: &[u8]) -> bool {
    let number = |field: Option<&&[u8]>| std::str::from_utf8(field?).ok()?.parse::<u32>().ok();
    let rows = |text| -> Vec<Vec<&[u8]>> {
        <[u8]>::split(text, |byte| *byte == b'\n')
            .map(|line| line.split(|byte| *byte == b':').collect())
            .collect()
    };
    let (accounts, groups) = (rows(accounts), rows(groups));
    let mut first = accounts
        .iter()
        .filter(|row| number(row.get(3)) == Some(gid));
    let mut named = groups.iter().filter(|row| number(row.get(2)) == Some(gid));
    let (Some(account), None, Some(group), None) =
        (first.next(), first.next(), named.next(), named.next())
    else {
        return false;
    };
    number(account.get(2)) == Some(uid)
        && group.get(3).is_some_and(|members| {
            members
                .split(|byte| *byte == b',')
                .all(|member| member.is_empty() || member == account[0])
        })
}

#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
fn no_access_list(path: &Path) -> bool {
    use std::{io, os::unix::ffi::OsStrExt};
    let Ok(path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: both names are terminated and live; without a buffer only the size is asked for.
    let size = unsafe {
        libc::lgetxattr(
            path.as_ptr(),
            c"system.posix_acl_access".as_ptr(),
            std::ptr::null_mut(),
            0,
        )
    };
    let none = [libc::ENODATA, libc::EOPNOTSUPP];
    size < 0
        && io::Error::last_os_error()
            .raw_os_error()
            .is_some_and(|code| none.contains(&code))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt};

    const ACCOUNTS: &[u8] =
        b"root:x:0:0::/root:/bin/sh\nann:x:1000:1000::/a:/bin/sh\nben:x:1001:1001::/b:/bin/sh\n";

    #[test]
    fn only_a_group_without_anybody_else_is_the_owners() {
        let groups = |members: &str| format!("root:x:0:\nann:x:1000:{members}\nben:x:1001:\n");
        assert!(alone(1000, 1000, ACCOUNTS, groups("").as_bytes()));
        assert!(alone(1000, 1000, ACCOUNTS, groups("ann").as_bytes()));
        assert!(!alone(1000, 1000, ACCOUNTS, groups("ben").as_bytes()));
        assert!(!alone(1000, 1000, ACCOUNTS, groups("ann,ben").as_bytes()));
        // The group of somebody else, one without a name here, and no files at all.
        assert!(!alone(1000, 1001, ACCOUNTS, groups("").as_bytes()));
        assert!(!alone(1000, 1000, ACCOUNTS, b"root:x:0:\n"));
        assert!(!alone(1000, 1000, b"", b""));
        // A shared first group, as `staff` and `users` are, and a number that stands twice.
        let shared = [ACCOUNTS, b"cat:x:1002:1000::/c:/bin/sh\n"].concat();
        assert!(!alone(1000, 1000, &shared, groups("").as_bytes()));
        let twice = groups("") + "more:x:1000:ben\n";
        assert!(!alone(1000, 1000, ACCOUNTS, twice.as_bytes()));
    }

    #[test]
    fn the_mode_of_a_folder_decides_first() {
        let folder = tempfile::tempdir().unwrap();
        let answer = |mode| {
            fs::set_permissions(folder.path(), fs::Permissions::from_mode(mode)).unwrap();
            others_may_write(folder.path(), &fs::symlink_metadata(folder.path()).unwrap())
        };
        assert!(!answer(0o755));
        assert!(answer(0o757));
        assert!(answer(0o777));
        if !cfg!(target_os = "linux") {
            assert!(answer(0o775));
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn an_access_list_ends_the_exception() {
        let folder = tempfile::tempdir().unwrap();
        assert!(no_access_list(folder.path()));
        // Version 2; owner rwx, user 65534 rwx, group r-x, mask rwx, others r-x.
        let none = u32::MAX;
        let rows = [
            (1u16, 7u16, none),
            (2, 7, 65534),
            (4, 5, none),
            (16, 7, none),
            (32, 5, none),
        ];
        let mut list = 2u32.to_le_bytes().to_vec();
        for (tag, rights, id) in rows {
            list.extend(tag.to_le_bytes());
            list.extend(rights.to_le_bytes());
            list.extend(id.to_le_bytes());
        }
        use std::os::unix::ffi::OsStrExt;
        let path = std::ffi::CString::new(folder.path().as_os_str().as_bytes()).unwrap();
        // SAFETY: both names are terminated, and the value has the length that is given.
        #[allow(unsafe_code)]
        let set = unsafe {
            let name = c"system.posix_acl_access";
            libc::setxattr(
                path.as_ptr(),
                name.as_ptr(),
                list.as_ptr().cast(),
                list.len(),
                0,
            )
        };
        if set != 0 {
            let error = std::io::Error::last_os_error();
            assert_eq!(error.raw_os_error(), Some(libc::EOPNOTSUPP), "{error}");
            return; // This file system keeps no access lists.
        }
        let metadata = fs::symlink_metadata(folder.path()).unwrap();
        assert_eq!(metadata.mode() & 0o777, 0o775);
        assert!(others_may_write(folder.path(), &metadata));
    }
}
