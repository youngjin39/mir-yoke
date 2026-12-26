//! The one writer of a capability home. It holds the folder `.apply.lock` while it works, and every
//! older program respects the same folder.
#![forbid(unsafe_code)]
use super::apply::INCOMPLETE;
use super::disk::Disk;
use super::files::{failed, folder, refused};
use super::reader::{GUARD, MARKER, Reader, identity};
use crate::executor_process_unix::{hold_interrupt, release_interrupt};
use crate::mir_cli::bootstrap::{Error, Host};
use crate::python_json::Value;
use std::{io::ErrorKind, path::PathBuf};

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
    /// ends the program by its signal, unless something is left that has to be told.
    pub fn guarded<H: Host>(
        mut self,
        host: &mut H,
        body: impl FnOnce(&Self, &mut H) -> Result<Value, Error>,
    ) -> Result<Value, Error> {
        self.unmarked()?;
        let before = hold_interrupt();
        let mut disk = Disk {
            host,
            stoppable: true,
        };
        let mut left_over = false;
        let result = self.enter(&mut disk).and_then(|guard| {
            let own = identity(&guard);
            let result = self.unmarked().and_then(|()| body(&self, disk.host));
            disk.stoppable = false;
            // A home that is not the same any more is not ours to clean.
            let left = self.safe().map_or(Ok(()), |()| {
                if identity(&guard) != own {
                    return Err(refused("guard changed"));
                }
                disk.remove_empty(&guard).map_err(|error| {
                    let guard = guard.display();
                    refused(format!("the work is done, but {guard} is left: {error}"))
                })
            });
            left_over = left.is_err();
            // The error of the work says more than the one of the guard.
            result.and_then(|result| left.map(|()| result))
        });
        let told = result.as_ref().err();
        let act = !left_over && !told.is_some_and(|error| error.message.contains(INCOMPLETE));
        release_interrupt(before, act);
        result
    }
    fn enter(&mut self, disk: &mut Disk<impl Host>) -> Result<PathBuf, Error> {
        if self.identity.is_none() {
            disk.folder(&self.home)?;
            self.identity = identity(&self.home);
        }
        self.safe()?;
        let guard = self.home.join(GUARD);
        disk.guard(&guard)?;
        Ok(guard)
    }
    /// An older program wrote a marker with the hashes of its state files beside them. A write
    /// without it makes that one wrong, so a home that has one is only read.
    pub fn unmarked(&self) -> Result<(), Error> {
        let marker = self.home.join(MARKER);
        match std::fs::symlink_metadata(&marker) {
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(failed(&marker, &error)),
            Ok(_) => (),
        }
        let marker = marker.display();
        Err(refused(format!(
            "a capability home with a generation marker is only read: {marker}; when no older \
            Mir uses this home, move that file away and run the command again"
        )))
    }
}
