//! The one writer of a capability home. It holds the folder `.apply.lock` while it works, and the
//! Python program respects the same folder.
#![forbid(unsafe_code)]
use super::files::{folder, refused};
use super::reader::{GUARD, MARKER, Reader, elsewhere, found, identity};
use crate::executor_process_unix::{hold_interrupt, release_interrupt};
use crate::mir_cli::bootstrap::{Error, Host};
use crate::python_json::Value;
use std::{fs, io};

impl Reader {
    /// Is the home still the folder that was found at the start, without a link on the way?
    pub fn safe(&self) -> Result<(), Error> {
        if self.busy.is_some() {
            return Err(refused("capability home is busy"));
        }
        match folder(&self.home) {
            None => Err(refused("capability home is unsafe")),
            Some(false) => Err(refused("capability home is missing")),
            Some(true) if identity(&self.home) != self.identity => {
                Err(refused("capability home identity changed"))
            }
            Some(true) => Ok(()),
        }
    }
    /// Runs a writer below the guard folder. An interrupt waits until the guard is gone; then it
    /// ends the program by its signal.
    pub fn guarded<H: Host>(
        mut self,
        host: &mut H,
        body: impl FnOnce(&Self, &mut H) -> Result<Value, Error>,
    ) -> Result<Value, Error> {
        if self.identity.is_none() {
            fs::create_dir_all(&self.home).map_err(|_| elsewhere())?;
            self.identity = identity(&self.home);
        }
        self.safe()?;
        let guard = self.home.join(GUARD);
        let before = hold_interrupt();
        let result = match fs::create_dir(&guard) {
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                let guard = guard.display();
                Err(refused(format!(
                    "another capability apply is active: {guard}"
                )))
            }
            Err(_) => Err(elsewhere()),
            Ok(()) => {
                let own = identity(&guard);
                // Only the Python program writes a home with a generation marker.
                let plain = matches!(found(&self.home.join(MARKER)), Some(None));
                let result = if plain {
                    body(&self, host)
                } else {
                    Err(elsewhere())
                };
                // A home that is not the same any more is not ours to clean.
                let left = self
                    .safe()
                    .is_ok()
                    .then(|| identity(&guard) == own && fs::remove_dir(&guard).is_ok());
                if left == Some(false) && result.is_ok() {
                    Err(refused("guard changed"))
                } else {
                    result
                }
            }
        };
        release_interrupt(before);
        result
    }
}
