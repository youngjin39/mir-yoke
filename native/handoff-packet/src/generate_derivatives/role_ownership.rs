//! Per-file role admission. Projection receipts never grant deletion authority.
use super::{
    facts,
    paths::{Failure, failure},
    staging::Entry,
};
use serde::{Deserialize, Deserializer};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};
const MANIFEST: &str = ".codex-sync/manifest.json";
const RECEIPTS: &str = ".codex-sync/agent-receipts.json";
const GRANTS: &str = ".codex-sync/role-ownership.json";

#[derive(Clone, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct Grant {
    source: String,
    sha256: String,
    mode: u32,
    cleanup: String,
}
#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct Record {
    schema: u32,
    #[serde(deserialize_with = "unique")]
    entries: BTreeMap<String, Grant>,
}
fn unique<'de, D, T>(d: D) -> Result<BTreeMap<String, T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    struct Visitor<T>(std::marker::PhantomData<T>);
    impl<'de, T: Deserialize<'de>> serde::de::Visitor<'de> for Visitor<T> {
        type Value = BTreeMap<String, T>;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("unique object keys")
        }
        fn visit_map<A: serde::de::MapAccess<'de>>(
            self,
            mut a: A,
        ) -> Result<Self::Value, A::Error> {
            let mut result = BTreeMap::new();
            while let Some((key, value)) = a.next_entry::<String, T>()? {
                if result.insert(key, value).is_some() {
                    return Err(serde::de::Error::custom("duplicate destination"));
                }
            }
            Ok(result)
        }
    }
    d.deserialize_map(Visitor(std::marker::PhantomData))
}
#[derive(Deserialize)]
struct Receipts(#[serde(deserialize_with = "unique")] BTreeMap<String, String>);
fn bad(path: &str, e: impl std::fmt::Display) -> Failure {
    failure(1, Path::new(path), e)
}
fn direct(path: &str, parent: &str, suffix: &str) -> bool {
    path.strip_prefix(parent).is_some_and(|p| {
        !p.is_empty()
            && !p.contains('/')
            && !p.contains('\\')
            && p.ends_with(suffix)
            && !p.contains("..")
    })
}
fn digest(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}
fn reject_duplicate_keys(bytes: &[u8]) -> Result<(), Failure> {
    if let Ok(points) = crate::mir_cli::bootstrap_adoption::json_bytes_codepoints(bytes)
        && let Err(error) = crate::python_json::parse_record_codepoints(points)
        && error.exception == "DuplicateRecordKey"
    {
        return Err(Failure {
            code: 1,
            message: "ERROR: duplicate record key\n".into(),
        });
    }
    Ok(())
}
fn read(project: &Path, path: &str) -> Result<Option<Vec<u8>>, Failure> {
    match fs::symlink_metadata(project.join(path)) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(bad(path, e)),
        Ok(m) if !m.is_file() || m.is_symlink() => Err(bad(path, "expected regular record")),
        Ok(_) => {
            let bytes = fs::read(project.join(path)).map_err(|e| bad(path, e))?;
            reject_duplicate_keys(&bytes)?;
            // The Python route reads a record in every form that its `json.loads` decodes.
            // Other bytes stay as they are, for the error of the JSON reader.
            Ok(Some(
                crate::mir_cli::bootstrap_adoption::json_bytes_text(&bytes)
                    .map_or(bytes, String::into_bytes),
            ))
        }
    }
}
fn mappings(bytes: &[u8]) -> Result<BTreeMap<String, String>, Failure> {
    reject_duplicate_keys(bytes)?;
    let v: serde_json::Value = serde_json::from_slice(bytes).map_err(|e| bad(MANIFEST, e))?;
    let rows = v["mappings"]
        .as_array()
        .ok_or_else(|| bad(MANIFEST, "invalid mappings"))?;
    let mut result = BTreeMap::new();
    for row in rows {
        let source = row["source"]
            .as_str()
            .ok_or_else(|| bad(MANIFEST, "invalid source"))?;
        for t in row["targets"]
            .as_array()
            .ok_or_else(|| bad(MANIFEST, "invalid targets"))?
        {
            let target = t.as_str().ok_or_else(|| bad(MANIFEST, "invalid target"))?;
            if target.starts_with(".codex/agents/")
                && result.insert(target.into(), source.into()).is_some()
            {
                return Err(bad(MANIFEST, "duplicate destination"));
            }
        }
    }
    Ok(result)
}
fn put<T: serde::Serialize>(
    tree: &mut BTreeMap<PathBuf, Entry>,
    path: &str,
    value: &T,
) -> Result<(), Failure> {
    let mut bytes = serde_json::to_vec_pretty(value).map_err(|e| bad(path, e))?;
    bytes.push(b'\n');
    tree.insert(path.into(), Entry::File(bytes, None));
    Ok(())
}

fn shared(project: &Path, path: &Path, info: &fs::Metadata) -> Result<bool, Failure> {
    facts::shared(&project.join(path), info).map_err(|e| failure(3, path, e))
}

fn reviewer_plan(project: &Path, tree: &mut BTreeMap<PathBuf, Entry>) -> Result<(), Failure> {
    let selected: BTreeSet<_> = tree
        .keys()
        .filter(|p| {
            p.to_str()
                .is_some_and(|t| direct(t, ".codex/agents/", ".toml"))
        })
        .cloned()
        .collect();
    for path in &selected {
        let Some(Entry::File(rendered, _)) = tree.get(path) else {
            continue;
        };
        let header = rendered
            .split_inclusive(|b| *b == b'\n')
            .next()
            .filter(|line| line.starts_with(b"# Generated from "))
            .ok_or_else(|| failure(1, path, "missing reviewer source header"))?;
        let live = match fs::symlink_metadata(project.join(path)) {
            Ok(info) if !info.is_file() || info.is_symlink() => {
                return Err(failure(3, path, "symlink or non-regular destination"));
            }
            Ok(info) if shared(project, path, &info)? => {
                return Err(failure(3, path, "owned file has more than one hard link"));
            }
            Ok(_) => Some(fs::read(project.join(path)).map_err(|e| failure(3, path, e))?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(failure(3, path, e)),
        };
        if let Some(live) = live
            && live != *rendered
            && !live.starts_with(header)
        {
            tree.remove(path);
            eprintln!("kept {}", super::in_place::print_path(path));
        }
    }
    match fs::read_dir(project.join(".codex/agents")) {
        Ok(entries) => {
            for entry in entries {
                let entry = entry.map_err(|e| bad(".codex/agents", e))?;
                let path = Path::new(".codex/agents").join(entry.file_name());
                if !selected.contains(&path)
                    && entry.file_name().as_encoded_bytes().ends_with(b".toml")
                    && !entry
                        .file_type()
                        .map_err(|e| bad(".codex/agents", e))?
                        .is_dir()
                {
                    eprintln!("kept {}", super::in_place::print_path(&path));
                }
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        Err(e) => return Err(bad(".codex/agents", e)),
    }
    Ok(())
}

/// Names the hook registrations that stay when their definition is gone. A path that this
/// run renders, reads as a source or preserves is not left over. Nothing is removed.
fn name_leftover_registrations(
    project: &Path,
    old: &[u8],
    tree: &BTreeMap<PathBuf, Entry>,
    kept: impl Fn(&Path) -> bool,
) -> Result<(), Failure> {
    let definition = super::hooks::DEFINITION;
    let Some(Entry::File(current, _)) = tree.get(Path::new(MANIFEST)) else {
        return Ok(());
    };
    if super::paths::metadata(&project.join(definition), 1)?.is_some() {
        return Ok(());
    }
    let parse = |bytes: &[u8]| {
        serde_json::from_slice::<serde_json::Value>(bytes).map_err(|e| bad(MANIFEST, e))
    };
    let (old, current) = (parse(old)?, parse(current)?);
    let rows = |of: &serde_json::Value, source: &str| -> Vec<serde_json::Value> {
        let rows = of["mappings"].as_array().into_iter().flatten();
        rows.filter(|row| row["source"] == source)
            .flat_map(|row| row["targets"].as_array().cloned().unwrap_or_default())
            .collect()
    };
    for target in rows(&old, definition) {
        let Some(target) = target.as_str() else {
            continue;
        };
        let path = Path::new(target);
        if !tree.contains_key(path)
            && !kept(path)
            && rows(&current, target).is_empty()
            && super::paths::metadata(&project.join(path), 1)?.is_some()
        {
            let path = super::in_place::print_path(path);
            eprintln!("kept {path} ({definition} is gone)");
        }
    }
    Ok(())
}

/// The first write adds both records. A project that has neither is unrecorded,
/// not drifted, when nothing else would change and no mirror was kept unproved.
pub(super) fn only_unrecorded(
    changes: &BTreeMap<PathBuf, &'static str>,
    kept_unproved: bool,
) -> bool {
    !kept_unproved
        && changes.len() == 2
        && [GRANTS, RECEIPTS]
            .iter()
            .all(|record| changes.get(Path::new(record)) == Some(&"missing"))
}

/// Target, digest of its granted bytes, and mode.
type Removal = (PathBuf, String, u32);

/// Returns the proved removals, and whether a mirror was kept without proof.
pub(super) fn plan(
    project: &Path,
    tree: &mut BTreeMap<PathBuf, Entry>,
    preserve: &[PathBuf],
    keep_only: bool,
) -> Result<(Vec<Removal>, bool), Failure> {
    if keep_only {
        reviewer_plan(project, tree)?;
        return Ok((Vec::new(), false));
    }
    let mut kept_unproved = false;
    let kept = |p: &Path| super::composition::preserved(preserve, p);
    // A malformed legacy manifest is unproved, never a deletion grant.
    let old_manifest =
        read(project, MANIFEST)?.filter(|b| serde_json::from_slice::<serde_json::Value>(b).is_ok());
    let old = old_manifest
        .as_deref()
        .map(mappings)
        .transpose()?
        .unwrap_or_default();
    let mut receipts = read(project, RECEIPTS)?
        .map(|b| {
            serde_json::from_slice::<Receipts>(&b)
                .map(|r| r.0)
                .map_err(|e| bad(RECEIPTS, e))
        })
        .transpose()?
        .unwrap_or_default();
    if receipts
        .iter()
        .any(|(t, d)| !direct(t, ".codex/agents/", ".toml") || (!d.is_empty() && !digest(d)))
    {
        return Err(bad(RECEIPTS, "invalid receipt"));
    }
    let mut record = read(project, GRANTS)?
        .map(|b| serde_json::from_slice::<Record>(&b).map_err(|e| bad(GRANTS, e)))
        .transpose()?
        .unwrap_or(Record {
            schema: 1,
            entries: BTreeMap::new(),
        });
    if record.schema != 1
        || record.entries.iter().any(|(t, g)| {
            !direct(t, ".codex/agents/", ".toml")
                || !direct(&g.source, ".claude/agents/", ".md")
                || !digest(&g.sha256)
                || g.mode > 0o7777
                || g.cleanup != "source-absent"
        })
    {
        return Err(bad(GRANTS, "invalid cleanup grant"));
    }
    let mut new = match tree.get(Path::new(MANIFEST)) {
        Some(Entry::File(b, _)) => mappings(b)?,
        _ => BTreeMap::new(),
    };
    // A preserved manifest still needs the actual rendering map for admission.
    for (path, entry) in tree.iter() {
        let Some(target) = path
            .to_str()
            .filter(|p| direct(p, ".codex/agents/", ".toml"))
        else {
            continue;
        };
        if new.contains_key(target) {
            continue;
        }
        if let Entry::File(bytes, _) = entry {
            let source = std::str::from_utf8(bytes)
                .ok()
                .and_then(|text| text.lines().next())
                .and_then(|line| line.strip_prefix("# GENERATED FILE: edit "))
                .and_then(|line| line.strip_suffix(&format!(" and rerun {}", super::GENERATOR)))
                .ok_or_else(|| bad(target, "missing rendering source mapping"))?;
            new.insert(target.into(), source.into());
        }
    }
    if new
        .iter()
        .any(|(t, _)| !direct(t, ".codex/agents/", ".toml"))
    {
        return Err(bad(MANIFEST, "invalid role mapping"));
    }
    let mut targets: BTreeSet<String> = new
        .keys()
        .chain(old.keys())
        .filter(|t| direct(t, ".codex/agents/", ".toml"))
        .cloned()
        .collect();
    if !kept(Path::new(".codex/agents")) {
        match fs::read_dir(project.join(".codex/agents")) {
            Ok(entries) => {
                for entry in entries {
                    let e = entry.map_err(|e| bad(".codex/agents", e))?;
                    if e.file_type().map_err(|e| bad(".codex/agents", e))?.is_dir() {
                        continue;
                    }
                    let name = e.file_name();
                    if let Some(n) = name.to_str().filter(|n| n.ends_with(".toml")) {
                        targets.insert(format!(".codex/agents/{n}"));
                    } else if name.as_encoded_bytes().ends_with(b".toml") {
                        kept_unproved = true;
                        eprintln!(
                            "kept {}",
                            super::in_place::print_path(&Path::new(".codex/agents").join(name))
                        );
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => return Err(bad(".codex/agents", e)),
        }
    }
    let mut removals = Vec::new();
    let mut retained = BTreeSet::new();
    for target in targets {
        let path = Path::new(&target);
        if kept(path) {
            retained.insert(target);
            continue;
        }
        let live = fs::symlink_metadata(project.join(path))
            .map(Some)
            .or_else(|e| {
                if e.kind() == std::io::ErrorKind::NotFound {
                    Ok(None)
                } else {
                    Err(e)
                }
            })
            .map_err(|e| bad(&target, e))?;
        let bytes = live
            .as_ref()
            .filter(|m| m.is_file())
            .map(|_| fs::read(project.join(path)).map_err(|e| bad(&target, e)))
            .transpose()?;
        let hash = bytes.as_ref().map(|b| crate::digest::sha256(b));
        if let Some(Entry::File(rendered, _)) = tree.get(path) {
            let source = new
                .get(&target)
                .ok_or_else(|| bad(&target, "missing source mapping"))?;
            if live
                .as_ref()
                .is_some_and(|m| !m.is_file() || m.is_symlink())
            {
                return Err(bad(&target, "expected regular role destination"));
            }
            if let Some(live) = &live
                && shared(project, path, live)?
            {
                return Err(failure(3, path, "owned file has more than one hard link"));
            }
            let identity = bytes.as_ref() == Some(rendered);
            let mapped = old.get(&target) == Some(source);
            let header = format!(
                "# GENERATED FILE: edit {source} and rerun {}\n",
                super::GENERATOR
            );
            let admitted = live.is_none()
                || identity
                || (mapped
                    && match receipts.get(&target) {
                        Some(d) => hash.as_ref() == Some(d),
                        None => bytes
                            .as_ref()
                            .is_some_and(|b| b.starts_with(header.as_bytes())),
                    });
            if admitted && old.get(&target).is_none_or(|s| s == source) {
                if !keep_only && !kept(Path::new(GRANTS)) && !kept(Path::new(RECEIPTS)) {
                    let sha256 = crate::digest::sha256(rendered);
                    let reuse = identity
                        && record
                            .entries
                            .get(&target)
                            .is_some_and(|g| g.source == *source && g.sha256 == sha256);
                    if !reuse && direct(source, ".claude/agents/", ".md") {
                        record.entries.insert(
                            target.clone(),
                            Grant {
                                source: source.clone(),
                                sha256: sha256.clone(),
                                mode: live
                                    .as_ref()
                                    .map_or(0o644, |m| facts::mode(&m.permissions())),
                                cleanup: "source-absent".into(),
                            },
                        );
                    }
                    receipts.insert(target.clone(), sha256);
                }
                continue;
            }
            tree.remove(path);
            if !keep_only {
                if kept(Path::new(RECEIPTS)) && receipts.get(&target).is_none_or(|v| !v.is_empty())
                {
                    return Err(bad(RECEIPTS, "preserved receipts cannot record refusal"));
                }
                receipts.insert(target.clone(), String::new());
            }
        } else if !keep_only
            && !kept(Path::new(GRANTS))
            && !kept(Path::new(MANIFEST))
            && let (Some(g), Some(m), Some(h)) =
                (record.entries.get(&target), live.as_ref(), hash.as_ref())
            && old.get(&target) == Some(&g.source)
            && super::paths::metadata(&project.join(&g.source), 1)?.is_none()
            && h == &g.sha256
            && facts::mode(&m.permissions()) == g.mode
        {
            removals.push((path.into(), g.sha256.clone(), g.mode));
            record.entries.remove(&target);
            receipts.remove(&target);
            continue;
        }
        if live.is_some() {
            kept_unproved = true;
            eprintln!("kept {}", super::in_place::print_path(path));
            retained.insert(target);
        }
    }
    if let Some(old) = &old_manifest {
        name_leftover_registrations(project, old, tree, kept)?;
    }
    // Q3: separate tracked cleanup grants plus the old mapping; every legacy,
    // edited or unproved orphan is kept and named.
    if let (Some(old_bytes), Some(Entry::File(current, _))) =
        (old_manifest, tree.get_mut(Path::new(MANIFEST)))
    {
        let previous: serde_json::Value =
            serde_json::from_slice(&old_bytes).map_err(|e| bad(MANIFEST, e))?;
        let mut next: serde_json::Value =
            serde_json::from_slice(current).map_err(|e| bad(MANIFEST, e))?;
        if let Some(rows) = next["mappings"].as_array_mut() {
            let mut changed = false;
            for row in previous["mappings"].as_array().into_iter().flatten() {
                if row["targets"].as_array().is_some_and(|ts| {
                    ts.iter().any(|t| {
                        t.as_str()
                            .is_some_and(|t| retained.contains(t) && !new.contains_key(t))
                    })
                }) {
                    rows.push(row.clone());
                    changed = true;
                }
            }
            if changed {
                *current = serde_json::to_vec_pretty(&next).map_err(|e| bad(MANIFEST, e))?;
                current.push(b'\n');
            }
        }
    }
    if !keep_only {
        if !kept(Path::new(GRANTS)) {
            put(tree, GRANTS, &record)?;
        }
        if !kept(Path::new(RECEIPTS)) {
            put(tree, RECEIPTS, &receipts)?;
        }
    }
    Ok((removals, kept_unproved))
}

// Capture the actual staged mode, including the caller's umask.
pub(super) fn staged_modes(
    bytes: &[u8],
    modes: &BTreeMap<PathBuf, u32>,
) -> Result<Vec<u8>, Failure> {
    reject_duplicate_keys(bytes)?;
    let mut record: Record = serde_json::from_slice(bytes).map_err(|e| bad(GRANTS, e))?;
    for (path, mode) in modes {
        if let Some(grant) = path.to_str().and_then(|p| record.entries.get_mut(p)) {
            grant.mode = *mode;
        }
    }
    let mut bytes = serde_json::to_vec_pretty(&record).map_err(|e| bad(GRANTS, e))?;
    bytes.push(b'\n');
    Ok(bytes)
}

pub(super) fn stage_record(tree: &Path) -> Result<(), Failure> {
    let Some(bytes) = read(tree, GRANTS)? else {
        return Ok(());
    };
    let record: Record = serde_json::from_slice(&bytes).map_err(|e| bad(GRANTS, e))?;
    let mut modes = BTreeMap::new();
    for target in record.entries.keys() {
        let info = fs::symlink_metadata(tree.join(target)).map_err(|e| bad(target, e))?;
        modes.insert(PathBuf::from(target), facts::mode(&info.permissions()));
    }
    fs::write(tree.join(GRANTS), staged_modes(&bytes, &modes)?).map_err(|e| bad(GRANTS, e))
}
