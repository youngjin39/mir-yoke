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
/// Something that the installer needs is not there or cannot be read. It ends the command as well,
/// but says nothing about the state: no command takes it for "not enrolled" and goes on.
pub fn fault(message: impl Into<String>) -> Error {
    Error::new("Fault", message)
}
pub(super) fn failed(path: &Path, error: &io::Error) -> Error {
    let message = crate::executor_brief_profile::python_os_error_message(error, path);
    Error::new("OSError", message)
}

/// A name that goes into a document or to a program.
pub fn named(path: &Path) -> Result<&str, Error> {
    let shown = path.display();
    path.to_str()
        .ok_or_else(|| fault(format!("a name that is no UTF-8 text: {shown}")))
}

pub fn object<'a>(fields: impl IntoIterator<Item = (&'a str, Value)>) -> Value {
    let mut object = python_json::Object::default();
    for (key, value) in fields {
        object.insert(key.into(), value);
    }
    Value::Object(object)
}
pub fn text(text: &str) -> Value {
    Value::String(text.into())
}
pub fn texts<'a>(texts: impl IntoIterator<Item = &'a str>) -> Value {
    Value::Array(texts.into_iter().map(text).collect())
}
pub fn set(document: &mut Value, key: &str, value: Value) {
    if let Value::Object(fields) = document {
        fields.insert(key.into(), value);
    }
}
/// The rows of a document that is an object; every other value has none.
pub fn rows(value: Option<&Value>) -> impl Iterator<Item = (&str, &Value)> {
    let rows = value.and_then(Value::as_object).into_iter();
    let rows = rows.flat_map(python_json::Object::iter);
    rows.map(|(name, value)| (name.as_str().unwrap_or("\u{fffd}"), value))
}

/// Has the object these keys, each once, and no other?
pub fn exact(value: &Value, keys: &[&str]) -> bool {
    value.as_object().is_some_and(|object| {
        object.len() == keys.len() && keys.iter().all(|key| object.get(key).is_some())
    })
}
pub fn hex(value: &Value, length: usize) -> bool {
    let digit = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
    value
        .as_str()
        .is_some_and(|text| text.len() == length && text.bytes().all(digit))
}

/// A new folder that only the account can read; it leaves with its value.
pub fn private_folder(prefix: &str, parent: &Path) -> io::Result<tempfile::TempDir> {
    let mut folder = tempfile::Builder::new();
    folder.prefix(prefix).rand_bytes(8);
    #[cfg(unix)]
    folder.permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700));
    let folder = folder.tempdir_in(parent)?;
    // Nothing is in it yet.
    #[cfg(windows)]
    crate::private_access::close_folder(folder.path())?;
    Ok(folder)
}
/// Fresh bytes as hexadecimal text. The standard library gives the ones of Windows only as the keys
/// of a hasher, 128 bits.
#[cfg(windows)]
pub fn random(bytes: usize) -> Result<String, Error> {
    use std::hash::{BuildHasher, Hasher, RandomState};
    let fresh = |_| format!("{:016x}", RandomState::new().build_hasher().finish());
    let mut held: String = (0..bytes.div_ceil(8)).map(fresh).collect();
    held.truncate(2 * bytes);
    Ok(held)
}
/// Fresh bytes of the system as hexadecimal text.
#[cfg(unix)]
pub fn random(bytes: usize) -> Result<String, Error> {
    let source = Path::new("/dev/urandom");
    let mut held = vec![0; bytes];
    let read =
        fs::File::open(source).and_then(|mut file| io::Read::read_exact(&mut file, &mut held));
    read.map_err(|error| failed(source, &error))?;
    Ok(held.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Is this path a folder without a link on the way (`true`), or absent (`false`)?
pub fn folder(path: &Path) -> Option<bool> {
    let mut parts: Vec<_> = path.ancestors().collect();
    parts.reverse();
    for part in parts {
        match fs::symlink_metadata(part) {
            Ok(info) if info.is_dir() => (),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Some(false),
            _ => return None,
        }
    }
    Some(true)
}
pub fn real_file(path: &Path) -> bool {
    path.is_file() && !path.is_symlink()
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
    let text = decode(bytes).map_err(|e| fault(format!("{e}: {}", path.display())))?;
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
/// What decides the place of a path among the others.
pub(super) type Order = fn(&Path) -> Vec<String>;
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
        self.hashed(false, None)
    }
    /// The same as 0.8.0 took it, with the caches.
    pub fn first_digest(&self) -> Result<String, Error> {
        #[cfg(windows)]
        let order = Some(super::windows_rules::order as Order);
        #[cfg(not(windows))]
        let order = None;
        self.hashed(true, order)
    }
    /// A name stands in the digest with `/` on every system.
    pub(super) fn hashed(&self, caches: bool, order: Option<Order>) -> Result<String, Error> {
        let mut entries: Vec<_> = self.entries.iter().collect();
        if let Some(order) = order {
            entries.sort_by_cached_key(|(relative, _)| order(relative));
        }
        let mut digest = Sha256::new();
        for (relative, entry) in entries {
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
            named(relative)?;
            if !caches && transient(relative) {
                continue;
            }
            let parts: Vec<_> = relative.iter().filter_map(|part| part.to_str()).collect();
            digest.update(parts.join("/").as_bytes());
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
