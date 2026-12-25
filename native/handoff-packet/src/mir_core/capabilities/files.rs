//! What the account installer reads: a state document, and a folder as one tree in memory.
#![forbid(unsafe_code)]
use crate::digest::{Sha256, sha256};
use crate::mir_cli::{bootstrap::Error, bootstrap_adoption::decode};
use crate::python_json::{self, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Path, PathBuf},
};

/// A refusal of the installer. It ends the command with exit 1 and this one line.
pub fn refused(message: impl Into<String>) -> Error {
    Error::new("CapabilityError", message)
}
pub(super) fn failed(path: &Path, error: &io::Error) -> Error {
    let message = crate::executor_brief_profile::python_os_error_message(error, path);
    Error::new("OSError", message)
}

/// Python's `==`: the order of keys has no meaning, and 1, 1.0 and True are equal.
pub fn same(left: &Value, right: &Value) -> bool {
    let number = |value: &Value| match value {
        Value::Bool(value) => Some(f64::from(u8::from(*value))),
        Value::Number(value) => value.token.parse().ok(),
        _ => None,
    };
    match (left, right) {
        (Value::Object(a), Value::Object(b)) => {
            let held = |key| b.iter().find(|(other, _)| *other == key);
            a.len() == b.len()
                && a.iter()
                    .all(|(key, value)| held(key).is_some_and(|(_, other)| same(value, other)))
        }
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same(a, b))
        }
        (Value::Bool(_) | Value::Number(_), Value::Bool(_) | Value::Number(_)) => {
            number(left) == number(right)
        }
        _ => left == right,
    }
}

/// A state document, or none when the path is no file.
pub fn read_json(path: &Path) -> Result<Option<Value>, Error> {
    if !path.is_file() {
        return Ok(None);
    }
    let bytes = fs::read(path)
        .map_err(|_| refused(format!("invalid JSON state file: {}", path.display())))?;
    document(path, bytes).map(Some)
}
fn document(path: &Path, bytes: Vec<u8>) -> Result<Value, Error> {
    let text = decode(bytes).map_err(|e| Error::new(e.class(), e.to_string()))?;
    match python_json::parse(&text) {
        Ok(value) if value.is_object() => Ok(value),
        Ok(_) => Err(refused(format!(
            "JSON state file must contain an object: {}",
            path.display()
        ))),
        Err(_) => Err(refused(format!(
            "invalid JSON state file: {}",
            path.display()
        ))),
    }
}
pub fn file_digest(path: &Path) -> Result<String, Error> {
    if path.is_symlink() || !path.is_file() {
        return Err(refused(format!(
            "capability file is missing or linked: {}",
            path.display()
        )));
    }
    let bytes = fs::read(path).map_err(|e| failed(path, &e))?;
    Ok(sha256(&bytes))
}

pub enum Entry {
    Folder,
    File { bytes: Vec<u8>, executable: bool },
    Link,
    Special,
}
/// Every entry below a folder, in the order of the path parts. Links are never followed.
pub struct Tree {
    pub root: PathBuf,
    pub entries: BTreeMap<PathBuf, Entry>,
}
impl Tree {
    pub fn read(root: &Path) -> Result<Self, Error> {
        if root.is_symlink() || !root.is_dir() {
            return Err(refused(format!(
                "capability tree is not a real directory: {}",
                root.display()
            )));
        }
        let mut entries = BTreeMap::new();
        let mut folders = vec![PathBuf::new()];
        while let Some(folder) = folders.pop() {
            let path = root.join(&folder);
            for found in fs::read_dir(&path).map_err(|e| failed(&path, &e))? {
                let found = found.map_err(|e| failed(&path, &e))?;
                let path = found.path();
                let info = fs::symlink_metadata(&path).map_err(|e| failed(&path, &e))?;
                let relative = folder.join(found.file_name());
                let entry = if info.is_symlink() {
                    Entry::Link
                } else if info.is_dir() {
                    folders.push(relative.clone());
                    Entry::Folder
                } else if info.is_file() {
                    Entry::File {
                        bytes: fs::read(&path).map_err(|e| failed(&path, &e))?,
                        executable: executable(&info),
                    }
                } else {
                    Entry::Special
                };
                entries.insert(relative, entry);
            }
        }
        Ok(Self {
            root: root.into(),
            entries,
        })
    }
    /// The names directly below a folder of the tree.
    pub fn names(&self, folder: &str) -> BTreeSet<String> {
        let below = |path: &&PathBuf| path.parent() == Some(Path::new(folder));
        let paths = self.entries.keys().filter(below);
        paths
            .filter_map(|path| Some(path.file_name()?.to_string_lossy().into_owned()))
            .collect()
    }
    pub fn file(&self, path: &str) -> Option<&[u8]> {
        match self.entries.get(Path::new(path))? {
            Entry::File { bytes, .. } => Some(bytes),
            _ => None,
        }
    }
    pub fn json(&self, path: &str) -> Result<Option<Value>, Error> {
        let read = |bytes: &[u8]| document(&self.root.join(path), bytes.to_vec());
        self.file(path).map(read).transpose()
    }
    /// The identity of a package: every name, and the bytes of every file. Python caches are left
    /// out; a link or an executable file is refused, also in a cache.
    pub fn digest(&self) -> Result<String, Error> {
        let mut digest = Sha256::new();
        for (relative, entry) in &self.entries {
            let refuse = |what: &str| {
                let path = self.root.join(relative);
                refused(format!(
                    "capability tree contains {what}: {}",
                    path.display()
                ))
            };
            let bytes: &[u8] = match entry {
                Entry::Link => return Err(refuse("a symlink")),
                Entry::File {
                    executable: true, ..
                } => return Err(refuse("executable content")),
                Entry::File { bytes, .. } => bytes,
                Entry::Folder | Entry::Special => &[],
            };
            let name = relative
                .to_str()
                .ok_or_else(|| Error::new("UnicodeEncodeError", "surrogates not allowed"))?;
            if transient(relative) {
                continue;
            }
            digest.update(name.as_bytes());
            digest.update(b"\0");
            digest.update(bytes);
            digest.update(b"\0");
        }
        Ok(digest.finish())
    }
}
fn executable(info: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        info.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        let _ = info;
        false
    }
}
fn transient(relative: &Path) -> bool {
    let folder = |part| {
        ["__pycache__", ".pytest_cache", ".ruff_cache"]
            .iter()
            .any(|name| part == std::path::Component::Normal(name.as_ref()))
    };
    let suffix = relative.extension();
    relative.components().any(folder) || suffix.is_some_and(|s| s == "pyc" || s == "pyo")
}
