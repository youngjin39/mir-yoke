//! The rules of the account installer for Windows that need no call to the system, so that they are
//! tested on every one. Paths are text here: `Path` knows the form of Windows only on Windows.
//!
//! The table `capability_windows.json` has the answers that the Python installer gave; what it
//! recorded on a computer is read by these rules.
#![forbid(unsafe_code)]

/// The path with `\` only and without the start that marks a resolved one.
fn plain(path: &str) -> String {
    let path = path.replace('/', r"\");
    if let Some(share) = path.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{share}");
    }
    path.strip_prefix(r"\\?\").unwrap_or(&path).into()
}
/// What stands below the drive or the share, when the path begins with one.
fn below(path: &str) -> Option<&str> {
    if let Some(share) = path.strip_prefix(r"\\") {
        let mut parts = share.splitn(3, '\\');
        let mut named = || {
            parts
                .next()
                .filter(|part| !part.contains('?') && !["", "."].contains(part))
        };
        named().and_then(|_| named())?;
        return Some(parts.next().unwrap_or(""));
    }
    path.strip_prefix(|c: char| c.is_ascii_alphabetic())?
        .strip_prefix(r":\")
}
pub fn absolute(path: &str) -> bool {
    below(&plain(path)).is_some()
}
/// Is this the path of a program on a drive with a letter?
pub fn program(path: &str) -> bool {
    !path.starts_with(['\\', '/']) && absolute(path)
}

/// Small letters as Windows compares names: one for one, whatever stands beside the letter.
fn small(text: &str) -> String {
    let small = |letter: char| {
        let mut small = letter.to_lowercase();
        let first = small.next().filter(|_| small.next().is_none());
        first.unwrap_or(letter)
    };
    text.chars().map(small).collect()
}
/// The name of a project in the registry: two spellings of one path have the same.
pub fn key(project: &str) -> Option<String> {
    let mut key = small(&plain(project));
    if below(&key)?.is_empty() && !key.ends_with('\\') {
        key.push('\\');
    }
    Some(key)
}
/// Is this a name that `key` writes, without a step that means nothing or leads up?
pub fn is_key(name: &str) -> bool {
    let step = |part: &str| ["", ".", ".."].contains(&part);
    let clean = |below: &str| below.is_empty() || !below.split('\\').any(step);
    !name.contains('\0') && key(name).as_deref() == Some(name) && below(name).is_some_and(clean)
}

/// Does a cloud service hold the content? The attributes are those of the path and of each folder
/// above it: offline, recall on open, pinned, unpinned, recall on data access.
#[cfg(any(windows, test))]
pub fn cloud(attributes: impl IntoIterator<Item = u32>) -> Option<&'static str> {
    const HELD: u32 = 0x1000 | 0x4_0000 | 0x8_0000 | 0x10_0000 | 0x40_0000;
    let mut attributes = attributes.into_iter();
    let held = attributes.any(|attributes| attributes & HELD != 0);
    held.then_some("Windows cloud files")
}

/// Where a path of a package stood in the digest of 0.8.0: Python compared paths of Windows without
/// regard to capital letters.
#[cfg(any(windows, test))]
pub fn order(path: &std::path::Path) -> Vec<String> {
    let part =
        |part: &std::ffi::OsStr| crate::adoption_fs::python312_lower(&part.to_string_lossy());
    path.iter().map(part).collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::super::files::{Entry, Tree};
    use super::*;
    use crate::codex_binary::windows_program;
    use serde_json::Value;
    use std::path::{Path, PathBuf};

    fn table(part: &str) -> Value {
        let table = include_str!("../../../tests/fixtures/capability_windows.json");
        serde_json::from_str::<Value>(table).unwrap()[part].take()
    }
    fn rows(part: &str) -> Vec<Value> {
        let rows = table(part).as_array().unwrap().clone();
        assert!(rows.len() > 10, "{part}");
        rows
    }
    fn text(value: &Value) -> &str {
        value.as_str().unwrap()
    }

    #[test]
    fn paths_and_keys_are_those_of_python() {
        for row in rows("paths") {
            let path = text(&row["path"]);
            assert_eq!(absolute(path), row["absolute"], "{path}");
            assert_eq!(key(path).as_deref(), row["key"].as_str(), "{path}");
        }
        for row in rows("keys") {
            assert_eq!(is_key(text(&row["key"])), row["sound"], "{row}");
        }
        assert!(!is_key("c:\\work\0"));
        // Python never wrote these two, and no project is there.
        assert!(!is_key(r"\\?\c:\work"));
        assert_eq!(key(r"\\.\pipe\name"), None);
    }
    #[test]
    fn a_letter_has_one_small_form_beside_every_other() {
        assert_eq!(key(r"C:\ΟΔΟΣ\ΣΑΣ").as_deref(), Some(r"c:\οδοσ\σασ"));
        assert_eq!(key(r"D:\İstanbul").as_deref(), Some(r"d:\İstanbul"));
        assert!(is_key(r"d:\İstanbul"));
    }
    #[test]
    fn a_program_is_found_as_python_finds_it() {
        for row in rows("searches") {
            let files = row["files"].as_array().unwrap();
            let held = |name: &str| {
                let name = name.replace('/', r"\");
                let mut files = files.iter();
                files.any(|file| text(file).eq_ignore_ascii_case(&name))
            };
            let [name, path, extensions] = ["name", "path", "pathext"].map(|key| text(&row[key]));
            let found = windows_program(name, path, extensions, held);
            assert_eq!(found.as_deref(), row["found"].as_str(), "{row}");
        }
    }
    #[test]
    fn a_folder_of_a_cloud_service_is_seen() {
        for row in rows("clouds") {
            let attributes = row["attributes"].as_array().unwrap().iter();
            let attributes = attributes.map(|held| held.as_u64().unwrap() as u32);
            assert_eq!(cloud(attributes), row["reason"].as_str(), "{row}");
        }
    }
    #[test]
    fn the_evidence_of_a_session_names_places_of_windows() {
        for row in rows("evidence") {
            let [platform, executable, root] =
                ["platform", "executable", "root"].map(|key| text(&row[key]));
            let valid = platform == "windows" && program(executable) && absolute(root);
            assert_eq!(valid, row["valid"], "{row}");
        }
    }
    #[test]
    fn the_first_digest_has_the_order_of_windows() {
        let first = table("first_digest");
        let entry = |bytes: &Value| match bytes.as_str() {
            None => Entry::Folder,
            Some(bytes) => Entry::File {
                bytes: bytes.into(),
                executable: false,
            },
        };
        let files = first["files"].as_object().unwrap().iter();
        let tree = Tree {
            root: PathBuf::new(),
            entries: files
                .map(|(name, bytes)| (name.into(), entry(bytes)))
                .collect(),
        };
        let mut names: Vec<_> = tree.entries.keys().collect();
        names.sort_by_cached_key(|name| order(name));
        let expected = first["order"].as_array().unwrap().iter().map(text);
        assert!(names.iter().copied().eq(expected.map(Path::new)));
        assert_eq!(tree.hashed(true, Some(order)).unwrap(), first["digest"]);
        assert_ne!(tree.hashed(true, None).unwrap(), first["digest"]);
    }
}
