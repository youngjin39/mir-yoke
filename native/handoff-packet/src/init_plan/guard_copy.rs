//! Shipped copies of the local guard: the public index of every published version, and an extra
//! index the caller may supply in the same row format.

use super::convert::{GENERATED, MAX_BYTES, SCANNED, directory, display_path, read_file};
use super::registrations::GUARD;
use super::wrapper::published;
use super::{
    Conversion, ConversionNote, ConversionOperation, GUARD_SCRIPT, KIT_DIGESTS, LOCAL_SETTINGS,
    Refusal,
};
use crate::digest::sha256;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

const PUBLIC: &str = include_str!("../../data/guard-digests.tsv");
// Besides the places the job-reference scan walks, a helper's callers are searched here: the
// hook folders, the Git hooks (no `.sample` file), Husky, a top-level Makefile and `scripts`.
// What the search cannot follow (a link, a file where a folder belongs, a folder below the
// depth bound of an executable walk) is read as an unreadable caller.
const CALLERS: [(&str, usize, &str); 6] = [
    (".claude/hooks", 0, "executable"),
    (".claude/hooks/_lib", 0, "executable"),
    (".claude/hooks/lib", 0, "executable"),
    (".git/hooks", 0, "git-hook"),
    (".husky", SCRIPTS_DEPTH, "executable"),
    ("scripts", SCRIPTS_DEPTH, "executable"),
];
const CALLER_FILES: [&str; 1] = ["Makefile"];
// The bounds of that walk: folder depth below `scripts` and `.husky`, and files listed in all.
const SCRIPTS_DEPTH: usize = 8;
const CALLER_LIMIT: usize = 2_000;
const PRUNES: [&str; 3] = [".claude/hooks/_lib", ".claude/hooks/lib", ".claude/hooks"];

fn rows(index: &str) -> impl Iterator<Item = (&str, &str)> {
    index.lines().filter_map(|row| row.split_once('\t'))
}

pub(super) fn paths() -> BTreeSet<&'static str> {
    rows(PUBLIC).map(|(path, _)| path).collect()
}

fn indexed(extra: &str, path: &str, digest: &str) -> bool {
    [PUBLIC, extra]
        .into_iter()
        .flat_map(rows)
        .any(|row| row == (path, digest))
}

fn operation(op: &'static str, path: &'static str, sha256: Option<String>) -> ConversionOperation {
    ConversionOperation {
        op,
        path,
        sha256,
        bytes: None,
        preimage: None,
    }
}

/// Accepts the caller's extra index only when every row is `path<TAB>sha256` ending in LF, for
/// a path the public index covers, so it can never make the planner delete any other path.
pub(super) fn extra_index(bytes: &[u8]) -> Result<&str, Refusal> {
    let well_formed = |row: &str| {
        row.split_once('\t').is_some_and(|(path, digest)| {
            rows(PUBLIC).any(|(covered, _)| covered == path)
                && digest.len() == 64
                && digest
                    .bytes()
                    .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        })
    };
    std::str::from_utf8(bytes)
        .ok()
        .filter(|text| text.is_empty() || text.ends_with('\n'))
        .filter(|text| text.split_terminator('\n').all(well_formed))
        .ok_or(Refusal {
            code: "guard-index-invalid",
            path: None,
            detail: None,
        })
}

/// What happens to the guard script of a served guard: `Some(Some(delete))` when either index
/// holds its bytes, `Some(None)` when no entry is at its path (its helpers and folders still go),
/// and `None` when it stays: changed, linked or unreadable, so the double-guard refusal stays
/// the only answer for a registration of it. A renewal also deletes a changed script.
pub(super) fn plan_delete(
    root: &Path,
    extra: &str,
    result: &mut Conversion,
) -> Option<Option<ConversionOperation>> {
    let bytes = match read_file(root, Path::new(GUARD_SCRIPT)) {
        Ok(None) => return Some(None),
        Ok(Some(bytes)) => bytes,
        Err(_) => return None,
    };
    let goes = indexed(extra, GUARD_SCRIPT, &published(&bytes)) || result.renews_copy(GUARD_SCRIPT);
    if let Some(renewal) = &mut result.renewal {
        renewal.guard = goes;
    }
    goes.then(|| Some(operation("delete", GUARD_SCRIPT, Some(sha256(&bytes)))))
}

/// The copy pass of a served guard whose script goes or is already gone: the guard delete, the
/// helpers (see `plan_helpers`) and, with `prune`, the hook folders every entry of which goes.
/// `owned` lists helper paths another pass of the route keeps or deletes.
pub(super) fn plan_copy(
    root: &Path,
    extra: &str,
    delete: Option<ConversionOperation>,
    owned: &[&str],
    prune: bool,
    deletes: &mut Vec<ConversionOperation>,
    result: &mut Conversion,
) {
    let gone = delete.is_none();
    deletes.extend(delete);
    plan_helpers(root, extra, gone, owned, deletes, result);
    if !prune {
        return;
    }
    // The Kit route's rule: a folder goes when every entry in it goes first, so an emptied
    // folder an earlier run left goes too.
    for path in PRUNES {
        if let Ok(Some(entries)) = directory(root, Path::new(path))
            && entries.iter().all(|entry| {
                deletes
                    .iter()
                    .any(|operation| entry == Path::new(operation.path))
            })
        {
            deletes.push(operation("prune", path, None));
        }
    }
}

// The file-name boundary the registration editor uses for a job's script.
fn names(text: &str, file: &str) -> bool {
    fn part(c: char) -> bool {
        c.is_alphanumeric() || matches!(c, '_' | '-' | '.')
    }
    text.match_indices(file).any(|(offset, _)| {
        !text[..offset].ends_with(part) && !text[offset + file.len()..].starts_with(part)
    })
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// Every other path the public index covers that is present stays while a file that stays names
/// it (until nothing changes), else goes when either index holds its bytes. While the guard
/// script goes, a helper neither index holds refuses the conversion; once it is `gone`, such a
/// helper is the project's own and stays. A renewal deletes such a helper in both cases. A path
/// in `owned`, or one the plan already changes, is left to that pass.
fn plan_helpers(
    root: &Path,
    extra: &str,
    gone: bool,
    owned: &[&str],
    deletes: &mut Vec<ConversionOperation>,
    result: &mut Conversion,
) {
    let planned = |path: &str| {
        deletes
            .iter()
            .chain(&result.operations)
            .any(|operation| operation.path == path)
    };
    let mut helpers: Vec<_> = paths()
        .into_iter()
        .filter(|&path| path != GUARD_SCRIPT && !owned.contains(&path) && !planned(path))
        .filter_map(|path| match read_file(root, Path::new(path)) {
            Ok(None) => None,
            bytes => Some((path, bytes.ok().flatten())),
        })
        .collect();
    if helpers.is_empty() {
        return;
    }
    let (mut stays, unreadable) = callers(root, &helpers, deletes, &result.operations);
    // A caller that could not be read keeps every helper: it may name any of them.
    if let Some(by) = unreadable {
        for (helper, _) in helpers {
            result.notes.push(kept_note(helper, by.clone()));
        }
        return;
    }
    if gone && result.renewal.is_none() {
        // A helper neither index holds is the project's own once the guard is gone: it stays and
        // may call the others.
        helpers.retain(|(helper, bytes)| {
            let held = bytes
                .as_ref()
                .is_some_and(|bytes| indexed(extra, helper, &published(bytes)));
            if !held {
                let text = String::from_utf8_lossy(bytes.as_deref().unwrap_or_default());
                stays.push(((*helper).into(), text.into_owned()));
            }
            held
        });
    }
    // One helper at a time, so a helper kept names the others in turn until nothing changes.
    while let Some((index, by)) = helpers
        .iter()
        .enumerate()
        .find_map(|(index, &(helper, _))| {
            let by = stays
                .iter()
                .find(|(_, text)| names(text, file_name(helper)));
            by.map(|(by, _)| (index, by.clone()))
        })
    {
        let (helper, bytes) = helpers.remove(index);
        result.notes.push(kept_note(helper, by));
        let text = String::from_utf8_lossy(&bytes.unwrap_or_default()).into_owned();
        stays.push((helper.into(), text));
    }
    for (helper, bytes) in helpers {
        match bytes {
            Some(bytes)
                // The index of the kit has versions of a helper that the guard's own lacks. A renewal
                // deletes either, and calls only a version in none of them changed.
                if indexed(extra, helper, &published(&bytes))
                    || result.renewal.is_some()
                        && indexed(KIT_DIGESTS, helper, &published(&bytes))
                    || result.renews_copy(helper) =>
            {
                deletes.push(operation("delete", helper, Some(sha256(&bytes))))
            }
            _ if gone => {}
            _ => result.refusals.push(Refusal {
                code: "copy-changed",
                path: Some(helper.into()),
                detail: Some(GUARD.name.into()),
            }),
        }
    }
}

fn kept_note(helper: &str, by: String) -> ConversionNote {
    ConversionNote {
        kind: "guard-helper-kept",
        path: Some(helper.into()),
        line: None,
        detail: Some(by),
    }
}

/// The text of every file that stays and may call a helper, as the plan leaves it: a planned
/// write wins over the disk and a delete leaves none. The second value names the first candidate
/// that could not be read (or the folder where the file limit stopped the walk).
fn callers(
    root: &Path,
    helpers: &[(&str, Option<Vec<u8>>)],
    deletes: &[ConversionOperation],
    operations: &[ConversionOperation],
) -> (Vec<(String, String)>, Option<String>) {
    let mut walk = Walk {
        root,
        files: Vec::new(),
        unreadable: None,
    };
    for (dir, depth, kind) in SCANNED.into_iter().chain(CALLERS) {
        // The job-reference scan reads the tests only for a Kit that keeps its compact scripts;
        // a folder both lists name is walked to the caller search's depth.
        let deeper = || CALLERS.iter().any(|&(caller, ..)| caller == dir) && depth == 0;
        if dir != "tests" && !(SCANNED.contains(&(dir, depth, kind)) && deeper()) {
            walk.visit(Path::new(dir), depth, kind);
        }
    }
    let settings = GENERATED.iter().chain([&LOCAL_SETTINGS]);
    walk.files
        .extend(CALLER_FILES.iter().chain(settings).map(PathBuf::from));
    let Walk {
        files, unreadable, ..
    } = walk;
    let mut stays = Vec::new();
    let mut seen = BTreeSet::new();
    for path in files {
        if !seen.insert(path.clone())
            || helpers.iter().any(|&(helper, _)| path == Path::new(helper))
        {
            continue;
        }
        let planned = deletes
            .iter()
            .chain(operations)
            .find(|operation| path == Path::new(operation.path));
        let bytes = match planned {
            Some(operation) => operation.bytes.clone(),
            // A link is not followed: like a file that cannot be read, it may name any helper.
            None => match read_file(root, &path) {
                Ok(bytes) => bytes,
                Err(_) => return (stays, Some(display_path(&path))),
            },
        };
        if let Some(bytes) = bytes {
            stays.push((
                display_path(&path),
                String::from_utf8_lossy(&bytes).into_owned(),
            ));
        }
    }
    (stays, unreadable)
}

struct Walk<'a> {
    root: &'a Path,
    files: Vec<PathBuf>,
    unreadable: Option<String>,
}

impl Walk<'_> {
    fn visit(&mut self, dir: &Path, depth: usize, kind: &str) {
        if self.unreadable.is_some() {
            return;
        }
        let entries = match directory(self.root, dir) {
            Ok(Some(entries)) => entries,
            Ok(None) => return,
            // A link, a file where a folder belongs on the way, or a folder that cannot be listed.
            Err(refusal) => {
                let at = refusal.path.unwrap_or_else(|| display_path(dir));
                self.unreadable = Some(at);
                return;
            }
        };
        let executable = matches!(kind, "executable" | "git-hook");
        for path in entries {
            let metadata = match fs::symlink_metadata(self.root.join(&path)) {
                Ok(metadata) => metadata,
                Err(_) => {
                    self.unreadable = Some(display_path(&path));
                    return;
                }
            };
            let file_type = metadata.file_type();
            if file_type.is_dir() {
                if depth > 0 {
                    self.visit(&path, depth - 1, kind);
                } else if executable && !walked(&path) {
                    // Below the depth bound a script may still call a helper.
                    self.unreadable = Some(display_path(&path));
                }
            } else if file_type.is_file() {
                if wanted(&path, kind) {
                    if self.files.len() == CALLER_LIMIT || metadata.len() > MAX_BYTES {
                        self.unreadable = Some(display_path(&path));
                        return;
                    }
                    self.files.push(path);
                }
            } else if wanted(&path, kind) || (depth > 0 && file_type.is_symlink()) {
                // A link (to a file, or to a folder the walk would enter) is not followed.
                self.unreadable = Some(display_path(&path));
            }
            if self.unreadable.is_some() {
                return;
            }
        }
    }
}

// A folder the caller search walks on its own.
fn walked(path: &Path) -> bool {
    SCANNED
        .iter()
        .chain(&CALLERS)
        .any(|&(dir, ..)| Path::new(dir) == path)
}

fn wanted(path: &Path, kind: &str) -> bool {
    let name = path.file_name().and_then(|name| name.to_str());
    match kind {
        "executable" => true,
        "git-hook" => name.is_some_and(|name| !name.ends_with(".sample")),
        "skill" => name == Some("SKILL.md"),
        _ => path.extension().is_some_and(|extension| extension == "md"),
    }
}

/// A guard script that stays keeps every helper copy another pass deletes that it names, and in
/// turn each one a kept helper names, until nothing changes; one that cannot be read keeps them
/// all.
pub(super) fn keep_sourced(root: &Path, result: &mut Conversion) {
    let mut callers = match read_file(root, Path::new(GUARD_SCRIPT)) {
        Ok(None) => return,
        Ok(Some(bytes)) => vec![(
            GUARD_SCRIPT.to_owned(),
            String::from_utf8_lossy(&bytes).into_owned(),
        )],
        Err(_) => Vec::new(),
    };
    let unreadable = callers.is_empty();
    let helpers: BTreeSet<&str> = rows(PUBLIC)
        .map(|(path, _)| path)
        .filter(|&path| path != GUARD_SCRIPT)
        .collect();
    while let Some((index, by)) = result
        .operations
        .iter()
        .enumerate()
        .filter(|(_, operation)| operation.op == "delete" && helpers.contains(operation.path))
        .find_map(|(index, operation)| {
            let by = if unreadable {
                Some(GUARD_SCRIPT.to_owned())
            } else {
                callers
                    .iter()
                    .find(|(_, text)| names(text, file_name(operation.path)))
                    .map(|(by, _)| by.clone())
            };
            by.map(|by| (index, by))
        })
    {
        let operation = result.operations.remove(index);
        result.notes.push(kept_note(operation.path, by));
        if let Ok(Some(bytes)) = read_file(root, Path::new(operation.path)) {
            let text = String::from_utf8_lossy(&bytes).into_owned();
            callers.push((operation.path.to_owned(), text));
        }
    }
}
