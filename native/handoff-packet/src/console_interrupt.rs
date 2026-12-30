//! Ctrl-C on Windows, as `executor_process_unix` has it for the other systems. The system calls the
//! handler on a thread of its own, and the program goes on.
use std::{
    io,
    sync::atomic::{AtomicBool, Ordering},
};
use windows_sys::{
    Win32::{
        Foundation::STATUS_CONTROL_C_EXIT,
        System::Console::{CTRL_C_EVENT, SetConsoleCtrlHandler},
    },
    core::BOOL,
};

static CAME: AtomicBool = AtomicBool::new(false);

/// Every other event, such as the end of the window, keeps its own way.
unsafe extern "system" fn note(event: u32) -> BOOL {
    let ours = event == CTRL_C_EVENT;
    CAME.fetch_or(ours, Ordering::SeqCst);
    ours.into()
}
fn listen(on: bool) -> io::Result<()> {
    // SAFETY: the handler only writes a lock-free atomic and has the ABI of the system.
    if unsafe { SetConsoleCtrlHandler(Some(note), on.into()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
/// Notes an interrupt instead of ending, until `release`. A program that was started with
/// interrupts ignored keeps ignoring them. Without a handler an interrupt ends the program at once.
pub(crate) fn hold() {
    let _ = listen(true);
}
pub(crate) fn came() -> bool {
    CAME.load(Ordering::SeqCst)
}
/// Gives the interrupt its action back. One that came meanwhile acts now, unless the program has
/// more to tell than that it was interrupted.
pub(crate) fn release(act: bool) {
    let _ = listen(false);
    if act && came() {
        std::process::exit(STATUS_CONTROL_C_EXIT);
    }
}
