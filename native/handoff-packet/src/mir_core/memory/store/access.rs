//! Hub-compatible advisory locks, separate from SQLite's own file locks.
use std::{io, path::Path, time::Duration};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum MemoryMode {
    Read,
    Write,
    /// Exclusive access allowing a missing file under an existing trusted parent.
    Initialize,
}

#[must_use = "keep the lease alive throughout the database operation"]
pub struct MemoryLease(MemoryLock);

impl MemoryLease {
    /// The resolved path that the lock name covers. Open exactly this spelling.
    pub fn database(&self) -> &Path {
        self.0.database()
    }

    /// Fails once the path, its directory or the lock file is not the locked one.
    /// An `Initialize` lease of an absent file therefore ends with its creation.
    pub fn verify(&self) -> io::Result<()> {
        self.0.verify()
    }
}

/// Marks a directory that gives no trusted lease: a lock directory that is absent, not
/// writable or open to others, or a database directory open to others, as a umask of 002
/// makes it where the group is shared. An ordinary read goes on without a lease; an upgrade refuses. A linked
/// database, a foreign lock file and contention stay unmarked.
#[derive(Debug)]
struct Unusable(io::Error);

impl std::fmt::Display for Unusable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl std::error::Error for Unusable {}

/// Also true for `Unsupported`: a platform or a file system without these locks.
pub(super) fn directory_is_unusable(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::Unsupported
        || error.get_ref().is_some_and(|inner| inner.is::<Unusable>())
}

#[cfg(not(unix))]
pub struct MemoryLock(std::convert::Infallible);

#[cfg(not(unix))]
impl MemoryLock {
    pub fn open(_: &Path, _: &Path, _: MemoryMode) -> io::Result<Self> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub fn acquire(self, _: Duration) -> io::Result<MemoryLease> {
        match self.0 {}
    }

    fn database(&self) -> &Path {
        match self.0 {}
    }

    fn verify(&self) -> io::Result<()> {
        match self.0 {}
    }
}

#[cfg(unix)]
pub use unix::MemoryLock;

#[cfg(unix)]
mod unix {
    use super::*;
    use std::{
        ffi::CString,
        fs::{File, Metadata, TryLockError},
        os::unix::{
            ffi::OsStrExt,
            fs::{MetadataExt, OpenOptionsExt},
            io::{AsRawFd, FromRawFd},
        },
        path::PathBuf,
        time::Instant,
    };

    type Id = (u64, u64);

    fn id(m: &Metadata) -> Id {
        (m.dev(), m.ino())
    }

    fn require(valid: bool) -> io::Result<()> {
        if valid {
            Ok(())
        } else {
            Err(io::ErrorKind::InvalidData.into())
        }
    }

    fn unusable(error: io::Error) -> io::Error {
        io::Error::new(error.kind(), Unusable(error))
    }

    #[allow(unsafe_code)]
    fn uid() -> u32 {
        // SAFETY: geteuid takes no arguments and cannot fail.
        unsafe { libc::geteuid() }
    }

    fn directory(path: &Path) -> io::Result<Id> {
        let path = path.components().as_path();
        let m = path.symlink_metadata()?;
        require(
            m.is_dir()
                && (m.uid() == uid() || m.uid() == 0)
                && (m.mode() & 0o1000 != 0 || !crate::own_group::others_may_write(path, &m))
                && path.canonicalize()?.as_os_str() == path.as_os_str(),
        )?;
        Ok(id(&m))
    }

    fn target(db: &Path, mode: MemoryMode) -> io::Result<Option<Id>> {
        match db.symlink_metadata() {
            Ok(m) => {
                require(
                    m.is_file()
                        && m.nlink() == 1
                        && db.canonicalize()?.as_os_str() == db.as_os_str(),
                )?;
                Ok(Some(id(&m)))
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound && mode == MemoryMode::Initialize => {
                Ok(None)
            }
            Err(e) => Err(e),
        }
    }

    fn lock_id(m: &Metadata) -> io::Result<Id> {
        require(m.is_file() && m.nlink() == 1 && m.uid() == uid())?;
        Ok(id(m))
    }

    fn name(db: &Path) -> String {
        let key = crate::digest::sha256(db.as_os_str().as_bytes());
        format!("mir-memory-{key}.lock")
    }

    // Pin the validated directory so a rename cannot redirect O_CREAT.
    #[allow(unsafe_code)]
    fn open_at(dir: &File, name: &str) -> io::Result<File> {
        let name = CString::new(name)?;
        let flags =
            libc::O_RDWR | libc::O_CREAT | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK;
        // SAFETY: live directory descriptor, terminated basename and promoted creation mode.
        let fd =
            unsafe { libc::openat(dir.as_raw_fd(), name.as_ptr(), flags, 0o600 as libc::c_uint) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: this successful openat returned a new descriptor owned only here.
        Ok(unsafe { File::from_raw_fd(fd) })
    }

    pub struct MemoryLock {
        file: File,
        mode: MemoryMode,
        db: PathBuf,
        lock: PathBuf,
        parent: Id,
        root: Id,
        original: Option<Id>,
    }

    impl MemoryLock {
        /// Supply the approved absolute host temp directory shared with Hub.
        /// Never fall back to another directory or create database paths.
        pub fn open(db: &Path, root: &Path, mode: MemoryMode) -> io::Result<Self> {
            // An absent leaf cannot be canonicalized. Do not hash a directory spelling.
            require(!db.as_os_str().as_bytes().ends_with(b"/"))?;
            let db = std::path::absolute(db)?;
            let db = crate::adoption_fs::database_path(&db).into_owned();
            let root = crate::adoption_fs::resolve_ancestors(root);
            let parent = db.parent().ok_or(io::ErrorKind::InvalidInput)?;
            let parent = directory(parent).map_err(unusable)?;
            let original = target(&db, mode)?;
            let root_id = directory(&root).map_err(unusable)?;
            let dir = File::options()
                .read(true)
                .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
                .open(&root)
                .map_err(unusable)?;
            require(id(&dir.metadata()?) == root_id)?;
            let name = name(&db);
            let lock = root.join(&name);
            require(lock != db)?;
            let before = match lock.symlink_metadata() {
                Ok(m) => Some(lock_id(&m)?),
                Err(e) if e.kind() == io::ErrorKind::NotFound => None,
                Err(e) => return Err(unusable(e)),
            };
            let mut file = open_at(&dir, &name);
            // macOS answers NotFound to an O_CREAT that races with the first one.
            for _ in 0..3 {
                if matches!(&file, Err(e) if e.kind() == io::ErrorKind::NotFound) {
                    file = open_at(&dir, &name);
                }
            }
            let file = file.map_err(|e| match e.kind() {
                io::ErrorKind::NotFound
                | io::ErrorKind::PermissionDenied
                | io::ErrorKind::ReadOnlyFilesystem
                | io::ErrorKind::StorageFull
                | io::ErrorKind::QuotaExceeded => unusable(e),
                _ => e,
            })?;
            let opened = lock_id(&file.metadata()?)?;
            require(before.is_none_or(|old| old == opened) && Some(opened) != original)?;
            Ok(Self {
                file,
                mode,
                db,
                lock,
                parent,
                root: root_id,
                original,
            })
        }

        /// A zero timeout makes one nonblocking attempt. Closing the lease releases flock.
        pub fn acquire(self, timeout: Duration) -> io::Result<MemoryLease> {
            let deadline = Instant::now() + timeout.min(Duration::from_secs(5));
            // A writer needs a moment without any reader, and such moments are short.
            let pause = if matches!(self.mode, MemoryMode::Read) {
                10
            } else {
                1
            };
            loop {
                let result = match self.mode {
                    MemoryMode::Read => self.file.try_lock_shared(),
                    MemoryMode::Write | MemoryMode::Initialize => self.file.try_lock(),
                };
                match result {
                    Ok(()) => break,
                    Err(TryLockError::Error(e)) => return Err(e),
                    Err(TryLockError::WouldBlock) => {}
                }
                let remaining = deadline.saturating_duration_since(Instant::now());
                std::thread::sleep(remaining.min(Duration::from_millis(pause)));
                if Instant::now() >= deadline {
                    return Err(io::ErrorKind::TimedOut.into());
                }
            }
            self.verify()?;
            Ok(MemoryLease(self))
        }

        pub(super) fn database(&self) -> &Path {
            &self.db
        }

        pub(super) fn verify(&self) -> io::Result<()> {
            require(
                directory(self.lock.parent().ok_or(io::ErrorKind::InvalidInput)?)? == self.root
                    && lock_id(&self.lock.symlink_metadata()?)? == lock_id(&self.file.metadata()?)?
                    && directory(self.db.parent().ok_or(io::ErrorKind::InvalidInput)?)?
                        == self.parent
                    && target(&self.db, self.mode)? == self.original,
            )
        }
    }

    #[test]
    fn raw_key() {
        let db = Path::new(std::ffi::OsStr::from_bytes(b"/project with space/\xff.db"));
        let data: serde_json::Value =
            serde_json::from_str(include_str!("../../../../tests/fixtures/move/b1.json")).unwrap();
        assert_eq!(name(db), data["raw_key_vector"]);
    }
}
