//! The records hold the modes that a umask of 022 gives, and a terminal of Ubuntu has 002. A test
//! program that names this module has 022 from its start, before any thread, and so have its children.
//! Windows has neither a umask nor these modes: there nothing happens.
#![allow(unsafe_code)]

#[cfg(unix)]
extern "C" fn as_recorded() {
    // SAFETY: umask takes a plain number, cannot fail, and no other thread runs yet.
    unsafe { libc::umask(0o022) };
}

#[cfg(unix)]
// SAFETY: both systems call each function of this section once before `main`.
#[used]
#[cfg_attr(target_os = "linux", unsafe(link_section = ".init_array"))]
#[cfg_attr(target_os = "macos", unsafe(link_section = "__DATA,__mod_init_func"))]
static BEFORE_MAIN: extern "C" fn() = as_recorded;

/// Git records no group rights: the files of a checkout have those of the umask that made it.
#[allow(dead_code)] // Few programs compare the modes of checked-out files.
pub fn of_checkout(mode: u32) -> u32 {
    mode & !0o022
}

/// The same for a copy of checked-out files.
#[allow(dead_code)]
pub fn settle(copy: &std::path::Path) {
    let mut chmod = std::process::Command::new("chmod");
    assert!(
        cfg!(windows)
            || chmod
                .args(["-R", "go-w"])
                .arg(copy)
                .status()
                .unwrap()
                .success()
    );
}
