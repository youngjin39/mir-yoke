//! The changes that a writer makes to a disk, one at a time. Each one is told to the host before it
//! happens, so a test can stop the program between any two of them.
#![forbid(unsafe_code)]
use super::files::{new_folder, random, refused};
use super::reader::found;
use super::runtime;
use super::system::{Access, Interrupt, PRIVATE, access, fill, remove};
use crate::adoption_fs;
use crate::executor_brief_profile::python_os_error_message as told;
use crate::mir_cli::bootstrap::{Error, Host};
use crate::python_json::Value;
use std::{
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    time::Duration,
};

pub const INTERRUPT: &str = "KeyboardInterrupt";
/// How the name of a provider begins that has to go and cannot yet. The next apply removes it.
pub const STALE: &str = ".active.stale-";
pub fn stale(home: &Path) -> Result<PathBuf, Error> {
    Ok(home.join(format!("{STALE}{}", random(8)?)))
}

pub struct Disk<'a, H> {
    pub host: &'a mut H,
    /// Does an interrupt stop the work? Not during an undo, and not after the last file.
    pub stoppable: bool,
}
impl<H: Host> Disk<'_, H> {
    fn change(&mut self, verb: &str, path: &Path, to: Option<&Path>) -> Result<(), Error> {
        self.host.before_change(verb, path, to)?;
        self.go_on()
    }
    /// An error after an interrupt, while that one counts.
    pub fn go_on(&self) -> Result<(), Error> {
        if self.stoppable && Interrupt::came() {
            let mut error = Error::new(INTERRUPT, "");
            error.mro = vec![INTERRUPT.into()];
            return Err(error);
        }
        Ok(())
    }
    pub fn folder(&mut self, path: &Path) -> Result<(), Error> {
        if path.is_dir() {
            return Ok(());
        }
        self.change("make", path, None)?;
        fs::create_dir_all(path).map_err(|e| refused(told(&e, path)))
    }
    /// The folder that only one writer can make.
    pub fn guard(&mut self, path: &Path) -> Result<(), Error> {
        self.change("make", path, None)?;
        fs::create_dir(path).map_err(|error| match error.kind() {
            io::ErrorKind::AlreadyExists => {
                let guard = path.display();
                refused(format!("another capability apply is active: {guard}"))
            }
            _ => refused(told(&error, path)),
        })
    }
    pub fn remove_empty(&mut self, path: &Path) -> Result<(), Error> {
        self.change("remove", path, None)?;
        fs::remove_dir(path).map_err(|e| refused(told(&e, path)))
    }
    /// A folder with a name of its own; it stays when nobody removes it.
    pub fn temporary(&mut self, parent: &Path, prefix: &str) -> Result<PathBuf, Error> {
        self.change("make", &parent.join(format!("{prefix}00000000")), None)?;
        let folder = new_folder(prefix, parent);
        let folder = folder.map_err(|e| refused(told(&e, parent)))?;
        Ok(folder.keep())
    }
    pub fn rename(&mut self, from: &Path, to: &Path) -> Result<(), Error> {
        self.change("move", from, Some(to))?;
        adoption_fs::rename(from, to).map_err(|error| {
            let to = crate::executor_execute::repr(&to.to_string_lossy());
            refused(format!("{} -> {to}", told(&error, from)))
        })
    }
    /// Removes a file, a link or a whole tree. What is not there is done.
    pub fn remove(&mut self, path: &Path) -> Result<(), Error> {
        let failed = |error: io::Error| refused(told(&error, path));
        let info = match fs::symlink_metadata(path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            info => info.map_err(failed)?,
        };
        self.change("remove", path, None)?;
        remove(path, &info).map_err(failed)
    }
    /// Removes a provider from its place in the home, and says whether nothing of it is left.
    /// Windows keeps the file of a running program, and a removal that stops there has taken others
    /// already. So the folder gets another name there first: no half of it can pass for the whole
    /// one, and a folder that cannot leave is whole.
    pub fn clear(&mut self, provider: &Path, home: &Path) -> Result<bool, Error> {
        if cfg!(not(windows)) || !provider.exists() {
            return self.remove(provider).map(|()| true);
        }
        self.change("remove", provider, None)?;
        let aside = stale(home)?;
        adoption_fs::rename(provider, &aside).map_err(|e| refused(told(&e, provider)))?;
        Ok(fs::remove_dir_all(aside).is_ok())
    }
    /// Replaces a file at once.
    pub fn write(&mut self, path: &Path, body: &[u8], access: Access) -> Result<(), Error> {
        self.change("write", path, None)?;
        let parent = path.parent().unwrap_or(Path::new("."));
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let write = || {
            fs::create_dir_all(parent)?;
            let file = tempfile::Builder::new();
            let file = { file }
                .prefix(&format!(".{name}."))
                .rand_bytes(8)
                .tempfile_in(parent)?;
            fill(file.path(), file.as_file(), body, access)?;
            file.as_file().sync_all()?;
            adoption_fs::replace(file.into_temp_path(), path)
        };
        write().map_err(|e| refused(told(&e, path)))
    }
    pub fn document(&mut self, path: &Path, document: &Value) -> Result<(), Error> {
        self.change("write", path, None)?;
        let written = self.host.atomic_write_json(path, document);
        written.map_err(|error| refused(error.message))
    }
    /// The document that only the account may open.
    pub fn ledger(&mut self, path: &Path, document: &Value) -> Result<(), Error> {
        if cfg!(windows) {
            let body = document.json_sorted(true) + "\n";
            return self.write(path, body.as_bytes(), PRIVATE);
        }
        self.document(path, document)
    }
    /// The script of the project that derives its files.
    pub fn script(&mut self, path: &Path) -> Result<(), Error> {
        self.change("run", path, None)
    }
    /// Runs a program; an interrupt that came meanwhile counts as soon as it is done.
    pub fn run(
        &mut self,
        program: &Path,
        words: &[&str],
        cwd: &Path,
    ) -> Result<(i32, String, String), Error> {
        self.within(None, program, words, cwd)
    }
    /// The same, with an end for a program that hangs.
    pub fn within(
        &mut self,
        limit: Option<Duration>,
        program: &Path,
        words: &[&str],
        cwd: &Path,
    ) -> Result<(i32, String, String), Error> {
        let program = program
            .to_str()
            .ok_or_else(|| refused("the name of a program is no text"))?;
        let outcome = runtime::run(self.host, program, words, cwd, &[], limit);
        self.go_on()?;
        outcome.map_err(|error| refused(error.message))
    }
}

/// What a file was before an apply: absent, or its bytes and who may open it.
#[derive(PartialEq)]
pub struct Before {
    pub path: PathBuf,
    held: Option<(Vec<u8>, Access)>,
}
impl Before {
    pub fn read(path: &Path) -> Result<Self, Error> {
        let failed = |error| refused(told(&error, path));
        let held = match found(path) {
            Some(None) => None,
            Some(Some(info)) if info.is_file() => {
                let mut bytes = Vec::new();
                let mut file = fs::File::open(path).map_err(failed)?;
                file.read_to_end(&mut bytes).map_err(failed)?;
                Some((bytes, access(path, &info)))
            }
            _ => {
                let path = path.display();
                return Err(refused(format!("not a regular file: {path}")));
            }
        };
        let path = path.into();
        Ok(Self { path, held })
    }
    pub fn bytes(&self) -> Option<&[u8]> {
        self.held.as_ref().map(|held| &held.0[..])
    }
    /// Gives the file back and reads it again.
    pub fn restore(&self, disk: &mut Disk<impl Host>) -> Result<(), Error> {
        if Self::read(&self.path).is_ok_and(|now| now == *self) {
            return Ok(());
        }
        match &self.held {
            None => disk.remove(&self.path)?,
            Some((bytes, access)) => disk.write(&self.path, bytes, *access)?,
        }
        if Self::read(&self.path)? == *self {
            return Ok(());
        }
        Err(refused("the file is not what it was"))
    }
}
