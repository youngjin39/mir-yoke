//! Composition-owned skill delivery and conservative stale-member ownership.
use super::{
    Manifest,
    composition::{Composition, Delivery, Profiles},
    paths::{Failure, Inputs, Tree},
    staging::Entry,
};
#[cfg(unix)]
use super::{composition::Skills, paths::failure};
use std::path::{Path, PathBuf};

const LIVE: &str = ".agents/skills";
const STAGED: &str = ".codex-sync/staging/.agents/skills";

fn link(target: String, directory: bool) -> Entry {
    #[cfg(not(windows))]
    let _ = directory;
    Entry::Link {
        target: target.into(),
        #[cfg(windows)]
        directory,
    }
}

fn target(name: &str, staged: bool, file: bool) -> String {
    let prefix = if staged && file {
        "../../../../../"
    } else if staged {
        "../../../../"
    } else if file {
        "../../../"
    } else {
        "../../"
    };
    format!(
        "{prefix}.claude/skills/{name}{}",
        if file { "/SKILL.md" } else { "" }
    )
}

pub(super) fn render(
    inputs: &Inputs<'_>,
    composition: &Composition,
    profile: Option<bool>,
    tree: &mut Tree,
    manifest: &mut Manifest<'_>,
) -> Result<(), Failure> {
    let Some(skills) = &composition.skills else {
        return Ok(());
    };
    let selected = !matches!(skills.profiles, Profiles::FullOnly) || profile.unwrap_or(true);
    // Even links and unselected profiles require real, bounded UTF-8 sources.
    for source in &skills.sources {
        let text = inputs.text(Path::new(source))?;
        if !selected {
            continue;
        }
        let name = &source[".claude/skills/".len()..source.len() - "/SKILL.md".len()];
        let file = matches!(
            skills.delivery,
            Delivery::FileLink | Delivery::FileLinkStaged | Delivery::FileCopy
        );
        let live = format!("{LIVE}/{name}{}", if file { "/SKILL.md" } else { "" });
        let mut targets = Vec::new();
        for (path, staged) in [
            (live, false),
            (
                format!("{STAGED}/{name}{}", if file { "/SKILL.md" } else { "" }),
                true,
            ),
        ] {
            if staged
                && !matches!(
                    skills.delivery,
                    Delivery::DirectoryLinkStaged | Delivery::FileLinkStaged
                )
            {
                continue;
            }
            if composition.keeps(&path) {
                continue;
            }
            // Real directories belong in the plan too, not just in staging's
            // implicit parent creation, so subsequent comparisons are stable.
            for parent in Path::new(&path).ancestors().skip(1) {
                if parent.as_os_str().is_empty() {
                    break;
                }
                if !tree.0.contains_key(parent) {
                    tree.directory(parent)?;
                }
            }
            let entry = if skills.delivery == Delivery::FileCopy {
                Entry::File(text.as_bytes().to_vec(), None)
            } else {
                link(target(name, staged, file), !file)
            };
            tree.insert(PathBuf::from(&path), entry)?;
            targets.push(path);
        }
        if targets.is_empty() {
            continue;
        }
        manifest.selected_skills = true;
        let source = if file {
            source.as_str()
        } else {
            &source[..source.len() - "/SKILL.md".len()]
        };
        let notes = match skills.delivery {
            Delivery::FileLink => "Project skill file link",
            Delivery::FileLinkStaged => "Project skill file links with staging",
            Delivery::DirectoryLink => "Project skill directory link",
            Delivery::DirectoryLinkStaged => "Project skill directory links with staging",
            Delivery::FileCopy => "Project skill file copy",
        };
        let policy = if skills.delivery == Delivery::FileCopy {
            "regenerate"
        } else {
            "symlink"
        };
        // JSON quoting is required: safe names can still contain quotes.
        let q = |s: &str| serde_json::Value::String(s.into()).to_string();
        manifest.mappings.push(format!(
            "    {{\n      \"source\": {},\n      \"targets\": [{}],\n      \"change_scope\": \"content\",\n      \"sync_policy\": {},\n      \"owner\": \"project-maintainer\",\n      \"notes\": {}\n    }}",
            q(source), targets.iter().map(|s| q(s)).collect::<Vec<_>>().join(", "), q(policy), q(notes)
        ));
    }
    Ok(())
}

#[cfg(unix)]
pub(super) fn validate_ownership(
    project: &Path,
    composition: &Composition,
    skills: &Skills,
    tree: &Tree,
) -> Result<(), Failure> {
    use super::paths;
    use std::{collections::BTreeMap, fs};
    let mut existing = BTreeMap::new();
    for root in [LIVE, STAGED] {
        if composition.keeps(root) {
            continue;
        }
        // Do not scan through a symlink in a tree's parent chain.
        for parent in Path::new(root).ancestors().skip(1) {
            if let Some(info) = paths::metadata(&project.join(parent), 3)?
                && (!info.is_dir() || info.is_symlink())
            {
                return Err(failure(3, parent, "unsafe skill tree parent"));
            }
        }
        let mut pending = vec![PathBuf::from(root)];
        while let Some(path) = pending.pop() {
            if composition.keeps(&path) {
                continue;
            }
            let Some(info) = paths::metadata(&project.join(&path), 3)? else {
                continue;
            };
            if info.is_dir() {
                for child in fs::read_dir(project.join(&path)).map_err(|e| failure(3, &path, e))? {
                    pending.push(path.join(child.map_err(|e| failure(3, &path, e))?.file_name()));
                }
            }
            existing.insert(path, info);
        }
    }
    for (path, info) in &existing {
        if let Some(entry) = tree.0.get(path) {
            if skills.delivery == Delivery::FileLinkStaged {
                let valid = match entry {
                    Entry::Link { target, .. } => {
                        info.is_symlink()
                            && fs::read_link(project.join(path)).is_ok_and(|t| t == *target)
                    }
                    Entry::Directory(_) => info.is_dir(),
                    Entry::File(_, _) => false,
                };
                if !valid {
                    return Err(failure(3, path, "foreign skill tree entry"));
                }
            }
            continue;
        }
        let staged = path.starts_with(STAGED);
        let root = Path::new(if staged { STAGED } else { LIVE });
        let parts: Vec<_> = path
            .strip_prefix(root)
            .map_err(|e| failure(3, path, e))?
            .components()
            .collect();
        let valid = if parts.is_empty() {
            info.is_dir()
        } else {
            let name = parts[0].as_os_str().to_str().filter(|n| {
                !n.is_empty() && !matches!(*n, "." | "..") && !n.contains(['\\', '\0'])
            });
            if let Some(name) = name {
                let file = matches!(
                    skills.delivery,
                    Delivery::FileLink | Delivery::FileLinkStaged | Delivery::FileCopy
                ) && (!staged || parts.len() > 1 || info.is_dir());
                let removable_link = |p: &Path, i: &std::fs::Metadata, file| {
                    i.is_symlink()
                        && fs::read_link(project.join(p))
                            .is_ok_and(|t| t == Path::new(&target(name, staged, file)))
                };
                if staged && skills.delivery == Delivery::FileCopy {
                    false
                } else if !file {
                    parts.len() == 1 && removable_link(path, info, false)
                } else {
                    let leaf = root.join(name).join("SKILL.md");
                    let leaf_valid = existing.get(&leaf).is_some_and(|i| {
                        if skills.delivery == Delivery::FileCopy {
                            i.is_file()
                        } else {
                            removable_link(&leaf, i, true)
                        }
                    });
                    if parts.len() == 1 {
                        info.is_dir()
                            && leaf_valid
                            && existing
                                .keys()
                                .filter(|p| *p != path && p.starts_with(path))
                                .count()
                                == 1
                    } else {
                        path == &leaf && leaf_valid
                    }
                }
            } else {
                false
            }
        };
        if !valid {
            return Err(failure(3, path, "foreign skill tree entry"));
        }
    }
    Ok(())
}
