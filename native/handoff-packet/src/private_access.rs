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

/// Makes a folder that is closed from its first moment.
#[cfg(unix)]
pub(crate) fn make_closed(folder: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new().mode(0o700).create(folder)
}

/// Whether no other account may open the folder. On Unix a folder of another one fails its first
/// use instead.
#[cfg(unix)]
pub(crate) fn is_closed(folder: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    folder
        .symlink_metadata()
        .is_ok_and(|found| found.mode() & 0o077 == 0)
}

/// Whether only the account of its owner may open the file.
#[cfg(unix)]
pub(crate) fn is_private(file: &std::fs::File) -> bool {
    use std::os::unix::fs::MetadataExt;
    file.metadata()
        .is_ok_and(|info| info.mode() & 0o7777 == 0o600)
}

/// Whether the file belongs to this account.
#[cfg(unix)]
pub(crate) fn is_own(file: &std::fs::File) -> bool {
    file.metadata().is_ok_and(|info| owned(&info))
}
#[cfg(unix)]
pub(crate) fn owned(info: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    crate::guard_record_identity::uids().is_some_and(|(real, _)| info.uid() == real)
}

/// Is a file private with these rights? The control bits have to say that a list is there and that
/// nothing comes from the folder above. An entry is its kind, and whether it is for the account, the
/// system or the administrators.
#[cfg(any(windows, test))]
fn private(control: u16, entries: Option<&[(u8, bool)]>) -> bool {
    const PRESENT_AND_PROTECTED: u16 = 0x0004 | 0x1000;
    const ALLOWED: u8 = 0;
    let sound = |&(kind, trusted): &(u8, bool)| kind == ALLOWED && trusted;
    control & PRESENT_AND_PROTECTED == PRESENT_AND_PROTECTED
        && entries.is_some_and(|entries| entries.iter().all(sound))
}

#[cfg(windows)]
pub(crate) use windows::{close_folder, is_closed, is_own, is_private, make_closed, open_rights};

#[cfg(windows)]
mod windows {
    use super::*;
    use std::{
        fs::{File, OpenOptions},
        mem::{size_of, zeroed},
        os::windows::{ffi::OsStrExt, fs::OpenOptionsExt, io::AsRawHandle},
        ptr::{from_ref, null_mut},
    };
    use windows_sys::Win32::{
        Foundation::{HANDLE, LocalFree},
        Security::{
            ACCESS_ALLOWED_ACE, ACL, ACL_REVISION, AddAccessAllowedAceEx,
            Authorization::{GetSecurityInfo, SE_FILE_OBJECT, SetSecurityInfo},
            CONTAINER_INHERIT_ACE, DACL_SECURITY_INFORMATION, EqualSid, GetAce, GetLengthSid,
            GetSecurityDescriptorControl, GetTokenInformation, InitializeAcl,
            InitializeSecurityDescriptor, IsWellKnownSid, OBJECT_INHERIT_ACE,
            OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, PSID,
            SE_DACL_PROTECTED, SECURITY_ATTRIBUTES, SECURITY_DESCRIPTOR,
            SetSecurityDescriptorControl, SetSecurityDescriptorDacl, TOKEN_USER, TokenUser,
            WinBuiltinAdministratorsSid, WinLocalSystemSid,
        },
        Storage::FileSystem::{
            CreateDirectoryW, FILE_ALL_ACCESS, FILE_FLAG_BACKUP_SEMANTICS,
            FILE_FLAG_OPEN_REPARSE_POINT, READ_CONTROL, WRITE_DAC,
        },
        System::SystemServices::{ACCESS_ALLOWED_ACE_TYPE, SECURITY_DESCRIPTOR_REVISION},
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

    /// The access list with the one entry of the account, in the memory that holds it.
    fn own_list(account: &Account) -> io::Result<Vec<usize>> {
        // SAFETY: a valid name of an account from the token.
        let name = unsafe { GetLengthSid(account.name()) } as usize;
        let size = size_of::<ACL>() + size_of::<ACCESS_ALLOWED_ACE>() + name;
        let mut held = vec![0_usize; size.div_ceil(size_of::<usize>())];
        let bytes = (held.len() * size_of::<usize>()) as u32;
        let list: *mut ACL = held.as_mut_ptr().cast();
        let below = CONTAINER_INHERIT_ACE | OBJECT_INHERIT_ACE;
        // SAFETY: `list` is aligned and has the stated size, with room for its one entry.
        checked(unsafe { InitializeAcl(list, bytes, ACL_REVISION) })?;
        // SAFETY: an initialized list and a valid name, which the call copies.
        checked(unsafe {
            AddAccessAllowedAceEx(list, ACL_REVISION, below, FILE_ALL_ACCESS, account.name())
        })?;
        Ok(held)
    }

    /// The folder itself, never what a link leads to.
    fn open(folder: &Path, access: u32) -> io::Result<File> {
        OpenOptions::new()
            .access_mode(access)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(folder)
    }

    pub(crate) fn close_folder(folder: &Path) -> io::Result<()> {
        let folder = open(folder, READ_CONTROL | WRITE_DAC)?;
        let list = own_list(&Account::own()?)?;
        // SAFETY: a live handle with WRITE_DAC and a complete list; owner and group stay.
        let error = unsafe {
            SetSecurityInfo(
                folder.as_raw_handle(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                null_mut(),
                null_mut(),
                list.as_ptr().cast(),
                null_mut(),
            )
        };
        if error != 0 {
            return Err(io::Error::from_raw_os_error(error as i32));
        }
        Ok(())
    }

    pub(crate) fn make_closed(folder: &Path) -> io::Result<()> {
        let mut list = own_list(&Account::own()?)?;
        // SAFETY: a structure of numbers and pointers, for which zero is a valid value.
        let mut rights: SECURITY_DESCRIPTOR = unsafe { zeroed() };
        let held = (&raw mut rights).cast();
        // SAFETY: a writable descriptor of the size that the call expects.
        checked(unsafe { InitializeSecurityDescriptor(held, SECURITY_DESCRIPTOR_REVISION) })?;
        // SAFETY: an initialized descriptor and a complete list that outlives it.
        checked(unsafe { SetSecurityDescriptorDacl(held, 1, list.as_mut_ptr().cast(), 0) })?;
        // SAFETY: the same descriptor. Nothing comes from the folder above.
        checked(unsafe {
            SetSecurityDescriptorControl(held, SE_DACL_PROTECTED, SE_DACL_PROTECTED)
        })?;
        let attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: held,
            bInheritHandle: 0,
        };
        let name: Vec<u16> = folder.as_os_str().encode_wide().chain([0]).collect();
        // SAFETY: a name that ends with zero and attributes that live during the call.
        checked(unsafe { CreateDirectoryW(name.as_ptr(), from_ref(&attributes)) })
    }

    /// The owner may always change the list, so it has to be this account or the administrators,
    /// who own what an elevated account makes.
    pub(crate) fn is_closed(folder: &Path) -> bool {
        let rights = open_rights(folder).ok().and_then(|folder| rights(&folder));
        rights.is_some_and(|rights| rights.own && rights.alone)
    }
    /// The file or folder itself, only to ask whose it is and who may open it.
    pub(crate) fn open_rights(path: &Path) -> io::Result<File> {
        open(path, READ_CONTROL)
    }
    /// An older program let the system and the administrators in as well.
    pub(crate) fn is_private(file: &File) -> bool {
        rights(file).is_some_and(|rights| rights.own && rights.private)
    }
    pub(crate) fn is_own(file: &File) -> bool {
        rights(file).is_some_and(|rights| rights.own)
    }

    struct Rights {
        /// The account is the owner.
        own: bool,
        /// The list has one entry, which lets the account in.
        alone: bool,
        /// See `private`.
        private: bool,
    }
    fn rights(file: &File) -> Option<Rights> {
        let account = Account::own().ok()?;
        let (mut owner, mut list, mut held) = (null_mut(), null_mut(), null_mut());
        // SAFETY: a live handle with READ_CONTROL and places for the three answers.
        let error = unsafe {
            GetSecurityInfo(
                file.as_raw_handle(),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                &mut owner,
                null_mut(),
                &mut list,
                null_mut(),
                &mut held,
            )
        };
        if error != 0 {
            return None;
        }
        // SAFETY: owner and list lead into `held`, which lives until the end of the block. An
        // absent list, which lets everybody in, is not read, and the name in an entry is read only
        // after its kind was compared.
        unsafe {
            let own = EqualSid(owner, account.name()) != 0
                || IsWellKnownSid(owner, WinBuiltinAdministratorsSid) != 0;
            let (mut control, mut revision) = (0, 0);
            let known = GetSecurityDescriptorControl(held, &mut control, &mut revision) != 0;
            let (mut entries, mut ours) = (Vec::new(), 0);
            let count = if list.is_null() { 0 } else { (*list).AceCount };
            for at in 0..u32::from(count) {
                let mut entry = null_mut();
                if GetAce(list, at, &mut entry) == 0 {
                    break;
                }
                let entry: *const ACCESS_ALLOWED_ACE = entry.cast();
                let kind = (*entry).Header.AceType;
                let name = (&raw const (*entry).SidStart).cast_mut().cast();
                let allows = u32::from(kind) == ACCESS_ALLOWED_ACE_TYPE;
                let account = allows && EqualSid(name, account.name()) != 0;
                let system = || {
                    [WinLocalSystemSid, WinBuiltinAdministratorsSid]
                        .iter()
                        .any(|known| IsWellKnownSid(name, *known) != 0)
                };
                ours += usize::from(account);
                entries.push((kind, account || allows && system()));
            }
            LocalFree(held);
            let whole = known && entries.len() == usize::from(count);
            Some(Rights {
                own,
                alone: whole && entries.len() == 1 && ours == 1,
                private: whole && private(control, (!list.is_null()).then_some(&entries[..])),
            })
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::path::PathBuf;

        #[test]
        fn a_folder_is_closed_from_its_first_moment() {
            let tree = tempfile::tempdir().unwrap();
            let [made, open] = ["made", "open"].map(|name| tree.path().join(name));
            make_closed(&made).unwrap();
            assert!(is_closed(&made));
            // What is made in it later has the same rights.
            let below = made.join("below");
            std::fs::create_dir(&below).unwrap();
            assert!(is_closed(&below));
            let again = make_closed(&made).unwrap_err();
            assert_eq!(again.kind(), io::ErrorKind::AlreadyExists);
            std::fs::create_dir(&open).unwrap();
            assert!(!is_closed(&open));
            close_folder(&open).unwrap();
            assert!(is_closed(&open));
        }

        /// A folder that is held for a change is open for little more than the way through it.
        #[test]
        fn a_held_folder_and_its_file_tell_whose_they_are() {
            let tree = tempfile::tempdir().unwrap();
            std::fs::write(tree.path().join("file"), "").unwrap();
            let held = crate::adoption_fs::parent(tree.path(), &tree.path().join("file"));
            let held = held.unwrap();
            assert!(is_own(&held.rights().unwrap()));
            assert!(is_own(&held.open_file().unwrap()));
            // This one belongs to the installer of the system.
            let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap());
            let held = crate::adoption_fs::parent(&system, &system.join("explorer.exe"));
            let held = held.unwrap();
            assert!(!is_own(&held.rights().unwrap()));
            assert!(!is_own(&held.open_file().unwrap()));
        }

        /// The lists are made by a tool of Windows, so that this program does not judge its own.
        #[test]
        fn a_file_is_private_with_the_account_the_system_and_the_administrators() {
            let tree = tempfile::tempdir().unwrap();
            let own = format!("{}:F", std::env::var("USERNAME").unwrap());
            let [system, administrators] = ["*S-1-5-18:F", "*S-1-5-32-544:F"];
            let icacls = |path: &Path, words: &[&str]| {
                let mut icacls = std::process::Command::new("icacls");
                let output = icacls.arg(path).args(words).output().unwrap();
                assert!(output.status.success(), "{words:?}: {output:?}");
                String::from_utf8_lossy(&output.stdout).into_owned()
            };
            let mut wrong = String::new();
            for (at, (words, expected, alone)) in [
                (vec!["/grant:r", &own], true, true),
                (vec!["/grant:r", &own, "/grant:r", system], true, false),
                (vec!["/grant:r", &own, system, administrators], true, false),
                (vec!["/grant:r", &own, "*S-1-1-0:R"], false, false),
                (vec!["/grant:r", &own, "*S-1-5-32-545:R"], false, false),
                (
                    vec!["/grant:r", &own, "/deny", "*S-1-5-32-546:R"],
                    false,
                    false,
                ),
                (vec![], false, false),
            ]
            .into_iter()
            .enumerate()
            {
                let path = tree.path().join(at.to_string());
                drop(File::create_new(&path).unwrap());
                let before = icacls(&path, &[]);
                if !words.is_empty() {
                    // Some machines give a new file entries of its own for these two.
                    icacls(&path, &["/inheritance:r", "/grant:r", &own]);
                    icacls(&path, &["/remove:g", "*S-1-5-18", "*S-1-5-32-544"]);
                    icacls(&path, &words);
                }
                let file = File::open(&path).unwrap();
                let answer = (is_private(&file), is_closed(&path));
                if answer != (expected, alone) {
                    let after = icacls(&path, &[]);
                    wrong += &format!("{words:?}: {answer:?}\nbefore: {before}after: {after}");
                }
                close_folder(&path).unwrap();
                assert!(is_private(&file) && is_closed(&path), "{words:?}");
            }
            assert!(wrong.is_empty(), "{wrong}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::private;

    /// What the Python program answered; `true` is the account, the system or the administrators.
    #[test]
    fn a_private_file_is_that_of_python() {
        let account = [(0, true)];
        for (control, entries, expected) in [
            (0x9004, Some(&account[..]), true),
            (0x1004, Some(&account), true),
            (0x8004, Some(&account), false),
            (0x9000, Some(&account), false),
            (0x0004, Some(&account), false),
            (0x9004, None, false),
            (0x9004, Some(&[]), true),
            (0x9004, Some(&[(0, true), (0, true), (0, true)]), true),
            (0x9004, Some(&[(0, true), (0, false)]), false),
            (0x9004, Some(&[(1, false), (0, true)]), false),
            (0x9004, Some(&[(1, true)]), false),
            (0x9004, Some(&[(5, true)]), false),
            (0x9004, Some(&[(9, true)]), false),
        ] {
            assert_eq!(
                private(control, entries),
                expected,
                "{control:x} {entries:?}"
            );
        }
    }
}
