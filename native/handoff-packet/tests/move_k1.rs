#![forbid(unsafe_code)]
use handoff_packet::mir_cli::changes::snapshot_project;
use handoff_packet::mir_core::memory::family::{Admission, Family, admit};
use serde_json::Value;
use std::{fs, io, path::Path};

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/move/k1.json")).unwrap()
}

fn unchanged<T>(dir: &Path, check: impl FnOnce() -> T) -> T {
    let before = snapshot_project(dir).unwrap();
    let result = check();
    assert_eq!(snapshot_project(dir).unwrap(), before);
    result
}

fn registrations(archive: &str, result: io::Result<Family>) -> Vec<(&str, String, String)> {
    let mut calls = Vec::new();
    let register = |f: Family| calls.push((archive, f.owner(), f.document_source().to_owned()));
    result.into_iter().for_each(register);
    calls
}

#[test]
fn family_preserves_hyphens() {
    let data = fixture();
    let archive = data["archive"].as_str().unwrap();
    for case in data["valid"].as_array().unwrap() {
        let expected = case[0].as_str().unwrap();
        for suffix in ["", data["upgrade_suffix"].as_str().unwrap()] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().join(data["folder"].as_str().unwrap());
            fs::create_dir_all(root.join(".mir")).unwrap();
            let text = format!("{}{suffix}", case[1].as_str().unwrap());
            fs::write(root.join(".mir/repo-profile.toml"), &text).unwrap();
            let calls = unchanged(dir.path(), || {
                registrations(archive, admit(&root, expected).unwrap().verify())
            });
            assert_eq!(calls.len(), 1);
            assert_eq!(calls[0].1, case[2]);
            assert_eq!(calls[0].2, case[3]);
            let decoded = Family::decode(expected, text.as_bytes()).unwrap();
            assert_eq!(
                (archive, decoded.owner().as_str(), decoded.document_source()),
                (calls[0].0, calls[0].1.as_str(), calls[0].2.as_str())
            );
        }
    }
}

#[test]
fn invalid_profiles_never_register() {
    let data = fixture();
    for (name, case) in data["invalid_data"].as_object().unwrap() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("trial");
        fs::create_dir_all(root.join(".mir")).unwrap();
        let expected = case[0].as_str().unwrap();
        let bytes = case[1].as_str().unwrap().as_bytes();
        fs::write(root.join(".mir/repo-profile.toml"), bytes).unwrap();
        let checked = unchanged(dir.path(), || {
            admit(&root, expected).and_then(Admission::verify)
        });
        for result in [Family::decode(expected, bytes), checked] {
            assert_eq!(
                result.as_ref().err().map(io::Error::kind),
                Some(io::ErrorKind::InvalidData),
                "{name}"
            );
            assert!(registrations("docs-only", result).is_empty(), "{name}");
        }
    }
}

#[test]
fn unsafe_or_changed_paths_never_register() {
    let data = fixture();
    for phase in ["unsafe_paths", "after_admission"] {
        for case in data[phase].as_array().unwrap() {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().join("trial");
            let parent = root.join(".mir");
            let path = parent.join("repo-profile.toml");
            let old = dir.path().join("old");
            fs::create_dir_all(&parent).unwrap();
            let text = data["valid"][0][1].as_str().unwrap();
            fs::write(&path, text).unwrap();
            let read = || unchanged(dir.path(), || admit(&root, "sample-o"));
            let admitted = (phase == "after_admission").then(|| read().unwrap());
            match case.as_str().unwrap() {
                "missing" => fs::remove_file(&path).unwrap(),
                "directory" => {
                    fs::remove_file(&path).unwrap();
                    fs::create_dir(&path).unwrap();
                }
                "hardlink" => fs::hard_link(&path, &old).unwrap(),
                #[cfg(unix)]
                name @ ("linked-file" | "linked-parent" | "linked-root") => {
                    let link = match name {
                        "linked-file" => &path,
                        "linked-parent" => &parent,
                        _ => &root,
                    };
                    fs::rename(link, &old).unwrap();
                    std::os::unix::fs::symlink(&old, link).unwrap();
                }
                #[cfg(not(unix))]
                "linked-file" | "linked-parent" | "linked-root" => continue,
                "one-byte" => fs::write(&path, text.replace(" = ", "\t= ")).unwrap(),
                "replace-file" => {
                    fs::rename(&path, &old).unwrap();
                    fs::write(&path, text).unwrap();
                }
                // Windows moves no folder while the admission holds the file in it.
                "replace-parent" | "replace-root" if cfg!(windows) && admitted.is_some() => {
                    let folder = if case == "replace-root" {
                        &root
                    } else {
                        &parent
                    };
                    let error = fs::rename(folder, &old).unwrap_err();
                    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied, "{case}");
                    continue;
                }
                "replace-parent" => {
                    fs::rename(&parent, &old).unwrap();
                    fs::create_dir(&parent).unwrap();
                    fs::rename(old.join("repo-profile.toml"), &path).unwrap();
                }
                "replace-root" => {
                    fs::rename(&root, &old).unwrap();
                    fs::create_dir(&root).unwrap();
                    fs::rename(old.join(".mir"), &parent).unwrap();
                }
                _ => panic!("{case}"),
            }
            let result = unchanged(dir.path(), || match admitted {
                Some(a) => a.verify(),
                None => read().and_then(Admission::verify),
            });
            assert!(registrations("docs-only", result).is_empty(), "{case}");
        }
    }
}

#[cfg(unix)]
#[test]
fn alias_above_project_is_pinned_at_admission() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let root = base.join("project");
    let alias = base.join("alias");
    fs::create_dir_all(root.join(".mir")).unwrap();
    fs::write(root.join(".mir/repo-profile.toml"), "[repo]\nslug='sample'").unwrap();
    std::os::unix::fs::symlink(&base, &alias).unwrap();
    let expected = admit(&root, "sample").unwrap().verify().unwrap();
    let via = alias.join("project");
    let pinned = admit(&via, "sample").unwrap();
    fs::remove_file(&alias).unwrap();
    assert_eq!(pinned.verify().unwrap(), expected);
}
