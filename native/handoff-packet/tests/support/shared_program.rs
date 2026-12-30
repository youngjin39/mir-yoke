//! Few program files for many cases. macOS checks every new program file at its first start (0.1
//! to 0.7 s), so a case gets a link and not a copy.
//!
//! A LINK SHARES THE FILE. A case that changes the bytes or the mode of its program, or whose
//! subject is the file itself (inode, number of links), makes a copy of its own with `fs::copy`,
//! or removes the name first and writes a new file.
//!
//! Tests that run at the same time never share a file. A new or removed link makes macOS check
//! the file again, by any one of its names: when another test has just removed that name, macOS
//! kills the program that is starting (SIGKILL; "Terminating process due to Malware rejection").
#![allow(clippy::expect_used)] // A program that cannot be installed is a setup failure.
use std::{
    cell::RefCell,
    env, fs,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicUsize, Ordering},
    },
};

// Many tests include that module themselves.
#[allow(clippy::duplicate_mod)]
#[path = "executable.rs"]
mod executable;

/// The process number follows. `tests/e02a_binary.py` uses the same name.
const PREFIX: &str = "mir-test-programs-";

/// Size, mode and time of the last change. A write through a link changes one of them.
type State = (u64, u32, i64, i64);

fn state(program: &Path) -> State {
    let meta = fs::metadata(program).expect("shared test program");
    (meta.len(), meta.mode(), meta.mtime(), meta.mtime_nsec())
}

/// A private copy of a program that Cargo built.
struct Program {
    source: PathBuf,
    parent: PathBuf,
    copy: PathBuf,
    made: State,
}

static IDLE: Mutex<Vec<Program>> = Mutex::new(Vec::new());

/// The copies of the running test. Its thread ends after its folders are gone; then the next test
/// takes them over.
#[derive(Default)]
struct Held(Vec<Program>);

impl Drop for Held {
    fn drop(&mut self) {
        let mut idle = IDLE.lock().unwrap_or_else(PoisonError::into_inner);
        idle.append(&mut self.0);
    }
}

thread_local! {
    static HELD: RefCell<Held> = RefCell::default();
}

/// Installs `source` at `target` as a hard link to a private copy, never to the file that Cargo
/// built. The copy lies in the temporary folder; for a case that works beside the Cargo artifacts,
/// on what may be another disk, it lies in Cargo's folder.
pub fn link(source: impl AsRef<Path>, target: impl AsRef<Path>) {
    let (source, target) = (source.as_ref(), target.as_ref());
    let disk = |folder: &Path| fs::metadata(folder).expect("program folder").dev();
    let own = disk(target.parent().expect("a program lies in a folder"));
    let _ = fs::remove_file(target);
    let Some(parent) = [env::temp_dir(), env!("CARGO_TARGET_TMPDIR").into()]
        .into_iter()
        .find(|parent| disk(parent) == own)
    else {
        executable::copy(source, target).expect("copy a program to another disk");
        return;
    };
    let same = |p: &Program| p.source == source && p.parent == parent;
    HELD.with_borrow_mut(|Held(held)| {
        let index = held.iter().position(same).unwrap_or_else(|| {
            let mut idle = IDLE.lock().unwrap_or_else(PoisonError::into_inner);
            let known = idle.iter().position(same).map(|i| idle.swap_remove(i));
            drop(idle);
            held.push(known.unwrap_or_else(|| copy(source, &parent)));
            held.len() - 1
        });
        let program = &held[index];
        assert_eq!(
            state(&program.copy),
            program.made,
            "a case wrote through its link into the shared {}",
            source.display()
        );
        fs::hard_link(&program.copy, target).expect("link a test program");
    });
}

fn copy(source: &Path, parent: &Path) -> Program {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    clear(parent);
    let number = NEXT.fetch_add(1, Ordering::Relaxed);
    let folder = parent.join(format!("{PREFIX}{}-{number}", std::process::id()));
    let _ = fs::remove_dir_all(&folder); // An ended process may have had this number.
    fs::create_dir(&folder).expect("folder for a shared test program");
    let copy = folder.join(source.file_name().expect("program name"));
    executable::copy(source, &copy).expect("copy a test program");
    // The cases give their link this mode; what Cargo built has the umask of the build.
    fs::set_permissions(&copy, fs::Permissions::from_mode(0o755)).expect("mode of a test program");
    Program {
        source: source.into(),
        parent: parent.into(),
        made: state(&copy),
        copy,
    }
}

/// Removes the copies of ended processes. A test binary has no place where it could remove its
/// own at its end, so the last one leaves its copies behind until the next one starts.
fn clear(parent: &Path) {
    for entry in fs::read_dir(parent).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let Some((pid, _)) = name
            .to_str()
            .and_then(|name| name.strip_prefix(PREFIX)?.split_once('-'))
        else {
            continue;
        };
        let alive = Command::new("/bin/kill")
            .args(["-0", pid])
            .stderr(Stdio::null())
            .status();
        if alive.is_ok_and(|status| !status.success()) {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}
