//! Files that only this account may open: the mode on Unix, the access list on Windows.
//!
//! On Windows the list has one entry, full access for the account, and nothing comes from the
//! folder above (ADR-91, 0.13.40). What is made in a closed folder later has the same entry.
use std::{io, path::Path};

/// Closes a folder of this account to every other one.
#[cfg(unix)]
pub(crate) fn close_folder(folder: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o700))
}

#[cfg(windows)]
pub(crate) use windows::close_folder;

#[cfg(windows)]
mod windows {
    use super::*;
    use std::{
        fs::{File, OpenOptions},
        mem::size_of,
        os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
        ptr::null_mut,
    };
    use windows_sys::Win32::{
        Foundation::HANDLE,
        Security::{
            ACCESS_ALLOWED_ACE, ACL, ACL_REVISION, AddAccessAllowedAceEx,
            Authorization::{SE_FILE_OBJECT, SetSecurityInfo},
            CONTAINER_INHERIT_ACE, DACL_SECURITY_INFORMATION, GetLengthSid, GetTokenInformation,
            InitializeAcl, OBJECT_INHERIT_ACE, PROTECTED_DACL_SECURITY_INFORMATION, PSID,
            TOKEN_USER, TokenUser,
        },
        Storage::FileSystem::{
            FILE_ALL_ACCESS, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
            READ_CONTROL, WRITE_DAC,
        },
    };

    fn checked(success: i32) -> io::Result<()> {
        if success == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// The account that runs this process, in the memory that holds its name.
    struct Account(Vec<usize>);

    impl Account {
        fn own() -> io::Result<Self> {
            // `GetCurrentProcessToken`: a constant that needs no close and reads only.
            const OWN: HANDLE = -4_isize as HANDLE;
            // TOKEN_USER and the longest name of an account, 68 bytes.
            let mut held = vec![0_usize; 32];
            let (size, mut used) = ((held.len() * size_of::<usize>()) as u32, 0);
            // SAFETY: a writable buffer of the stated size, aligned for a pointer.
            checked(unsafe {
                GetTokenInformation(OWN, TokenUser, held.as_mut_ptr().cast(), size, &mut used)
            })?;
            Ok(Self(held))
        }

        fn name(&self) -> PSID {
            // SAFETY: the buffer begins with a TOKEN_USER, whose pointer leads into the buffer.
            unsafe { (*self.0.as_ptr().cast::<TOKEN_USER>()).User.Sid }
        }
    }

    /// The folder itself, never what a link leads to.
    fn open(folder: &Path) -> io::Result<File> {
        OpenOptions::new()
            .access_mode(READ_CONTROL | WRITE_DAC)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(folder)
    }

    pub(crate) fn close_folder(folder: &Path) -> io::Result<()> {
        let folder = open(folder)?;
        let account = Account::own()?;
        // SAFETY: a valid name of an account from the token.
        let name = unsafe { GetLengthSid(account.name()) } as usize;
        let size = size_of::<ACL>() + size_of::<ACCESS_ALLOWED_ACE>() + name;
        let mut list = vec![0_usize; size.div_ceil(size_of::<usize>())];
        let bytes = (list.len() * size_of::<usize>()) as u32;
        let list: *mut ACL = list.as_mut_ptr().cast();
        let below = CONTAINER_INHERIT_ACE | OBJECT_INHERIT_ACE;
        // SAFETY: `list` is aligned and has the stated size, with room for its one entry.
        checked(unsafe { InitializeAcl(list, bytes, ACL_REVISION) })?;
        // SAFETY: an initialized list and a valid name, which the call copies.
        checked(unsafe {
            AddAccessAllowedAceEx(list, ACL_REVISION, below, FILE_ALL_ACCESS, account.name())
        })?;
        // SAFETY: a live handle with WRITE_DAC and a complete list; owner and group stay.
        let error = unsafe {
            SetSecurityInfo(
                folder.as_raw_handle(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                null_mut(),
                null_mut(),
                list,
                null_mut(),
            )
        };
        if error != 0 {
            return Err(io::Error::from_raw_os_error(error as i32));
        }
        Ok(())
    }
}
