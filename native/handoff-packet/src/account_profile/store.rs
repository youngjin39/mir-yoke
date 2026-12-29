//! The writes: a private backup first, then each file whole, and everything back when one fails.
use super::{
    Checked, Home, Homes, Plan, Refusal, receipt,
    target::{Found, check_home, look},
};
use crate::digest::sha256;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    fs::{self, File},
    io::{self, Write},
    path::{Component, Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

const ROOT: &str = "account-profile";
const BACKUPS: &str = "account-profile/backups";
const MANIFEST: &str = "manifest.json";
const SCHEMA: &str = "mir.account-profile-backup@1";
const PRIVATE_FILE: u32 = 0o600;

type Bytes = (Vec<u8>, Option<u32>);

/// One file before and after; `None` means that it is missing.
#[derive(Debug)]
pub(super) struct Change {
    pub(super) id: String,
    pub(super) path: PathBuf,
    pub(super) before: Option<Bytes>,
    pub(super) after: Option<Bytes>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Apply,
    Restore,
    /// A write failed and everything was put back at once.
    Undone,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    schema: String,
    kind: Kind,
    created: String,
    files: Vec<Saved>,
    /// Folders that did not exist before, the outer ones first.
    folders: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    id: String,
    path: String,
    before: Former,
    /// `None` when the write removed the file.
    after_sha256: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Former {
    WasMissing,
    /// The name of the copy inside the backup.
    Copy {
        file: String,
        sha256: String,
        mode: Option<u32>,
    },
}

/// What an apply did.
#[derive(Debug)]
pub struct Applied {
    /// `None` when there was nothing to write.
    pub backup: Option<String>,
    pub files: usize,
}

pub fn apply(plan: &Plan) -> Checked<Applied> {
    apply_with(plan, |_| Ok(()))
}

/// `before_write` runs before each file is written; an error there is a failed write.
pub fn apply_with(
    plan: &Plan,
    before_write: impl FnMut(&Path) -> io::Result<()>,
) -> Checked<Applied> {
    if plan.changes.is_empty() {
        return Ok(Applied {
            backup: None,
            files: 0,
        });
    }
    let state = &plan.request.homes.state;
    let backup = commit(state, Kind::Apply, &plan.changes, before_write)?;
    let files = plan.changes.iter();
    Ok(Applied {
        backup: Some(backup),
        files: files.filter(|change| change.id != receipt::ID).count(),
    })
}

fn commit(
    state: &Path,
    kind: Kind,
    changes: &[Change],
    mut before_write: impl FnMut(&Path) -> io::Result<()>,
) -> Checked<String> {
    let no_backup = |error: io::Error| {
        Refusal::new(format!(
            "nothing was written, because the backup cannot be made: {error}"
        ))
    };
    let (name, folder) = new_backup(state)?;
    let mut manifest = Manifest {
        schema: SCHEMA.to_owned(),
        kind,
        created: name.clone(),
        files: Vec::new(),
        folders: missing_folders(changes),
    };
    for (index, change) in changes.iter().enumerate() {
        let before = match &change.before {
            None => Former::WasMissing,
            Some((bytes, mode)) => {
                let file = format!("{:04}", index + 1);
                put(&folder.join(&file), bytes, Some(PRIVATE_FILE), true).map_err(no_backup)?;
                Former::Copy {
                    file,
                    sha256: sha256(bytes),
                    mode: *mode,
                }
            }
        };
        manifest.files.push(Saved {
            id: change.id.clone(),
            path: change.path.to_string_lossy().into_owned(),
            before,
            after_sha256: change.after.as_ref().map(|(bytes, _)| sha256(bytes)),
        });
    }
    write_manifest(&folder, &manifest).map_err(no_backup)?;

    for (index, change) in changes.iter().enumerate() {
        let Err(error) = before_write(&change.path)
            .and_then(|()| publish(&change.path, change.before.as_ref(), change.after.as_ref()))
        else {
            continue;
        };
        let mut stuck = Vec::new();
        for done in changes[..index].iter().rev() {
            if publish(&done.path, done.after.as_ref(), done.before.as_ref()).is_err() {
                stuck.push(done.id.as_str());
            }
        }
        remove_folders(&manifest.folders);
        let failed = format!("{} was not written: {error}", change.id);
        if !stuck.is_empty() {
            return Err(Refusal::new(format!(
                "{failed}; not put back: {}; see `{} {name}`",
                stuck.join(", "),
                crate::mir_front::spoken("mir-init account restore")
            )));
        }
        manifest.kind = Kind::Undone;
        let note = match write_manifest(&folder, &manifest) {
            Ok(()) => "",
            Err(_) => "; the backup could not be marked as undone",
        };
        return Err(Refusal::new(format!(
            "{failed}; every file written before it was put back{note}"
        )));
    }
    Ok(name)
}

/// The folders that `changes` will make, the outer ones first.
fn missing_folders(changes: &[Change]) -> Vec<String> {
    let mut missing = BTreeSet::new();
    for change in changes.iter().filter(|change| change.after.is_some()) {
        let folders = change.path.ancestors().skip(1);
        missing.extend(folders.take_while(|folder| fs::symlink_metadata(folder).is_err()));
    }
    // A set of paths is sorted, so a folder comes before what it holds.
    (missing.into_iter())
        .map(|folder| folder.to_string_lossy().into_owned())
        .collect()
}

/// Only empty ones go: `remove_dir` leaves a folder that holds something of somebody else.
fn remove_folders(folders: &[String]) {
    for folder in folders.iter().rev() {
        let _ = fs::remove_dir(folder);
    }
}

/// Replaces one file, if it still is what the plan read.
fn publish(path: &Path, before: Option<&Bytes>, after: Option<&Bytes>) -> io::Result<()> {
    let now = match fs::symlink_metadata(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
        Ok(about) if about.is_file() => Some(fs::read(path)?),
        Ok(_) => return Err(io::Error::other("it is no regular file any more")),
    };
    if now.as_deref() != before.map(|(bytes, _)| bytes.as_slice()) {
        return Err(io::Error::other("it was changed in the meantime"));
    }
    match after {
        Some((bytes, mode)) => {
            if let Some(folder) = path.parent() {
                fs::create_dir_all(folder)?;
            }
            put(path, bytes, *mode, before.is_none())
        }
        None if now.is_some() => fs::remove_file(path),
        None => Ok(()),
    }
}

/// The file appears whole or not at all.
fn put(path: &Path, bytes: &[u8], mode: Option<u32>, new: bool) -> io::Result<()> {
    let folder = path.parent().unwrap_or(path);
    let mut staged = tempfile::Builder::new()
        .prefix(".mir-account-")
        .tempfile_in(folder)?;
    staged.write_all(bytes)?;
    if let Some(mode) = mode.filter(|_| cfg!(unix)) {
        crate::adoption_fs::set_mode(staged.as_file(), mode)?;
    }
    staged.as_file().sync_all()?;
    let placed: Result<File, _> = if new {
        staged.persist_noclobber(path)
    } else {
        staged.persist(path)
    };
    placed.map(|_| ()).map_err(|error| error.error)
}

fn write_manifest(folder: &Path, manifest: &Manifest) -> io::Result<()> {
    let mut bytes = serde_json::to_vec_pretty(manifest)?;
    bytes.push(b'\n');
    put(&folder.join(MANIFEST), &bytes, Some(PRIVATE_FILE), false)
}

#[cfg(unix)]
fn make_private(folder: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(folder, fs::Permissions::from_mode(0o700))
}

#[cfg(not(unix))]
fn make_private(_: &Path) -> io::Result<()> {
    Ok(())
}

/// A folder that is no link; it is made and closed to other accounts when it is missing.
fn private_folder(folder: &Path) -> io::Result<()> {
    match fs::symlink_metadata(folder) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            fs::create_dir(folder)?;
            make_private(folder)
        }
        Err(error) => Err(error),
        Ok(about) if about.is_dir() => Ok(()),
        Ok(_) => Err(io::Error::other("the state folder holds a link or a file")),
    }
}

fn new_backup(state: &Path) -> Checked<(String, PathBuf)> {
    let make = || -> io::Result<(String, PathBuf)> {
        fs::create_dir_all(state)?;
        private_folder(&state.join(ROOT))?;
        let backups = state.join(BACKUPS);
        private_folder(&backups)?;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(io::Error::other)?;
        let stamp = stamp(now.as_secs());
        for count in 1..100 {
            let name = match count {
                1 => stamp.clone(),
                _ => format!("{stamp}-{count:02}"),
            };
            let folder = backups.join(&name);
            match fs::create_dir(&folder) {
                Ok(()) => {
                    make_private(&folder)?;
                    return Ok((name, folder));
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
        Err(io::Error::other("too many backups in one second"))
    };
    make().map_err(|error| {
        Refusal::new(format!(
            "nothing was written, because the backup folder cannot be made: {error}"
        ))
    })
}

/// `20260102T030405Z` for seconds since 1970.
fn stamp(seconds: u64) -> String {
    let (days, second) = (seconds / 86_400, seconds % 86_400);
    // Counted in years that begin in March, so that a leap day is the last day of its year.
    let days = days + 719_468;
    let (era, day) = (days / 146_097, days % 146_097);
    let year = (day - day / 1_460 + day / 36_524 - day / 146_096) / 365;
    let day = day - (365 * year + year / 4 - year / 100);
    let month = (5 * day + 2) / 153;
    let day = day - (153 * month + 2) / 5 + 1;
    let (year, month) = if month < 10 {
        (year + era * 400, month + 3)
    } else {
        (year + era * 400 + 1, month - 9)
    };
    let (hour, minute, second) = (second / 3_600, second / 60 % 60, second % 60);
    format!("{year:04}{month:02}{day:02}T{hour:02}{minute:02}{second:02}Z")
}

/// What a restore is made from.
#[derive(Debug)]
pub struct Restore {
    pub homes: Homes,
    /// `None` for the last apply.
    pub backup: Option<String>,
    pub take: BTreeSet<String>,
    pub apply: bool,
}

/// What a restore did, or would do.
#[derive(Debug)]
pub struct Restored {
    pub backup: String,
    /// The id, what happens to it, and its path.
    pub files: Vec<(String, &'static str, String)>,
    /// Files that were changed since and stay.
    pub kept: usize,
    /// The backup of what the restore replaced.
    pub saved: Option<String>,
}

pub fn restore(request: &Restore) -> Checked<Restored> {
    let homes = &request.homes;
    for (name, home) in [
        ("Claude", &homes.claude),
        ("Codex", &homes.codex),
        ("Mir", &homes.mir),
        ("state", &homes.state),
    ] {
        check_home(name, home)?;
    }
    let (name, manifest) = match &request.backup {
        Some(name) => (name.clone(), read_manifest(&homes.state, name)?),
        None => last_apply(&homes.state)?,
    };
    let mut restored = Restored {
        backup: name.clone(),
        files: Vec::new(),
        kept: 0,
        saved: None,
    };
    let mut changes = Vec::new();
    for saved in &manifest.files {
        let (home, relative) = place(homes, saved)?;
        let now = match look(home, &relative) {
            Found::Missing => None,
            Found::File(held) => Some((held.bytes, held.mode)),
            Found::Refused(reason) => {
                return Err(Refusal::new(format!(
                    "{} cannot be put back: it is {reason}",
                    saved.id
                )));
            }
        };
        let before = former(&homes.state, &name, saved)?;
        let digest = |bytes: &Option<Bytes>| bytes.as_ref().map(|(bytes, _)| sha256(bytes));
        let is_receipt = saved.id == receipt::ID;
        let taken = request.take.contains(&saved.id);
        let action = if digest(&now) == digest(&before) {
            "as before"
        } else if digest(&now) != saved.after_sha256 && is_receipt {
            return Err(Refusal::new(format!(
                "a later apply was made after {name}; restore that one first"
            )));
        } else if digest(&now) != saved.after_sha256 && !taken {
            restored.kept += 1;
            "changed since"
        } else if before.is_some() {
            "put back"
        } else {
            "remove"
        };
        if !is_receipt {
            let path = saved.path.clone();
            restored.files.push((saved.id.clone(), action, path));
        }
        if matches!(action, "put back" | "remove") {
            changes.push(Change {
                id: saved.id.clone(),
                path: home.join(&relative),
                before: now,
                after: before,
            });
        }
    }
    let known = |id: &String| restored.files.iter().any(|(file, ..)| file == id);
    if let Some(id) = request.take.iter().find(|id| !known(id)) {
        return Err(Refusal::new(format!(
            "--take {}: the backup has no such file",
            id.escape_debug()
        )));
    }
    if request.apply && !changes.is_empty() {
        restored.saved = Some(commit(&homes.state, Kind::Restore, &changes, |_| Ok(()))?);
        remove_folders(&manifest.folders);
    }
    Ok(restored)
}

/// A backup writes only below the folders of this call, whatever its manifest says.
fn place<'a>(homes: &'a Homes, saved: &Saved) -> Checked<(&'a Path, PathBuf)> {
    if saved.id == receipt::ID {
        return Ok((&homes.state, receipt::FILE.into()));
    }
    Home::ALL
        .into_iter()
        .find_map(|home| {
            let home = homes.of(home);
            let relative = Path::new(&saved.path).strip_prefix(home).ok()?;
            let plain = (relative.components()).all(|part| matches!(part, Component::Normal(_)));
            (plain && relative.components().next().is_some()).then(|| (home, relative.to_owned()))
        })
        .ok_or_else(|| {
            Refusal::new(format!(
                "{} was written in another home folder; name the same folders as at the apply",
                saved.id
            ))
        })
}

fn former(state: &Path, backup: &str, saved: &Saved) -> Checked<Option<Bytes>> {
    let Former::Copy { file, sha256, mode } = &saved.before else {
        return Ok(None);
    };
    let damaged = || Refusal::new(format!("the copy of {} in {backup} is damaged", saved.id));
    if !file.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(damaged());
    }
    match look(state, &Path::new(BACKUPS).join(backup).join(file)) {
        Found::File(held) if self::sha256(&held.bytes) == *sha256 => Ok(Some((held.bytes, *mode))),
        _ => Err(damaged()),
    }
}

fn is_backup(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'T' | b'Z' | b'-'))
}

fn read_manifest(state: &Path, name: &str) -> Checked<Manifest> {
    let unknown = || Refusal::new(format!("there is no backup {}", name.escape_debug()));
    if !is_backup(name) {
        return Err(unknown());
    }
    let relative = Path::new(BACKUPS).join(name).join(MANIFEST);
    let Found::File(held) = look(state, &relative) else {
        return Err(unknown());
    };
    serde_json::from_slice::<Manifest>(&held.bytes)
        .ok()
        .filter(|manifest| manifest.schema == SCHEMA)
        .ok_or_else(|| Refusal::new(format!("the backup {name} is damaged")))
}

fn last_apply(state: &Path) -> Checked<(String, Manifest)> {
    let none = || Refusal::new("there is no backup of an apply");
    let entries = fs::read_dir(state.join(BACKUPS)).map_err(|_| none())?;
    let mut names: Vec<_> = entries
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter(|name| is_backup(name))
        .collect();
    names.sort_unstable();
    for name in names.into_iter().rev() {
        // The manifest comes before the first write, so a folder without one changed nothing.
        let file = Path::new(BACKUPS).join(&name).join(MANIFEST);
        if matches!(look(state, &file), Found::Missing) {
            continue;
        }
        let manifest = read_manifest(state, &name)?;
        if manifest.kind == Kind::Apply {
            return Ok((name, manifest));
        }
    }
    Err(none())
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_stamp_is_the_utc_date() {
        for (seconds, expected) in [
            (0, "19700101T000000Z"),
            (951_782_400, "20000229T000000Z"),
            (1_767_323_045, "20260102T030405Z"),
            (4_107_542_399, "21000228T235959Z"),
        ] {
            assert_eq!(super::stamp(seconds), expected);
        }
    }
}
