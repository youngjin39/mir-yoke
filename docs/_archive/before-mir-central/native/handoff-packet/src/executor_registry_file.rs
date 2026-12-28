use rusqlite::{Connection, ffi};

pub(super) fn main_file_unmoved(db: &Connection) -> bool {
    // Ask the VFS about its open file. Closing a separate descriptor
    // for the same inode here would release the process's POSIX locks.
    let mut moved: std::ffi::c_int = 0;
    // SAFETY: db is live and HAS_MOVED takes a writable pointer to a C int.
    let result = unsafe {
        ffi::sqlite3_file_control(
            db.handle(),
            c"main".as_ptr(),
            ffi::SQLITE_FCNTL_HAS_MOVED,
            (&mut moved as *mut std::ffi::c_int).cast(),
        )
    };
    result == ffi::SQLITE_OK && moved == 0
}
