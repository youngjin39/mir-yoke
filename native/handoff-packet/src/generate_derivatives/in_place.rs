use super::{
    Profile, facts, missing_contract,
    paths::{self, Failure, InputFiles, Inputs, failure},
    publish::{self, TreeStage},
    render,
    staging::{self, Entry},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    fs::{self, File, Metadata, Permissions},
    io::{self, Read, Seek, Write},
    path::{Path, PathBuf},
};

const TREES: [&str; 3] = [
    ".codex/hooks/lib",
    ".agents/skills",
    ".codex-sync/staging/.agents/skills",
];

pub(super) fn run(
    project: &Path,
    check: bool,
    profile: Profile,
    composition: bool,
    skill_profile: Option<bool>,
) -> Result<i32, Failure> {
    let project = paths::absolute(project)?;
    let root = paths::metadata(&project, 3)?.ok_or_else(missing_contract)?;
    let device = volume(&project, &project, &root)?;
    let files = InputFiles::default();
    let destinations = Destinations {
        project: &project,
        device,
        inputs: &files,
    };
    // Validate shared output parents before looking up any inputs through them.
    for parent in [".claude", ".codex", ".agents"] {
        destinations.directory(Path::new(parent))?;
    }
    let inputs = Inputs {
        root: &project,
        files: Some(&files),
    };
    let composition = composition
        .then(|| super::composition::Composition::read(&inputs))
        .transpose()?;
    // A reviewer composition owns no hook library or sync tree.
    if !composition.as_ref().is_some_and(|c| c.reviewer.is_some()) {
        for parent in [".codex/hooks", ".codex-sync"] {
            destinations.directory(Path::new(parent))?;
        }
    }
    let preserve = composition
        .as_ref()
        .map_or(&[][..], |c| c.preserve.as_slice());
    let mut tree = render(&inputs, profile, composition.as_ref(), skill_profile)?;
    destinations.directory(Path::new(".codex/agents"))?;
    let (removals, kept_unproved) = super::role_ownership::plan(
        &project,
        &mut tree.0,
        preserve,
        composition.as_ref().is_some_and(|c| c.reviewer.is_some()),
    )?;
    if let Some(c) = &composition
        && let Some(skills) = &c.skills
    {
        super::skills::validate_ownership(&project, c, skills, &tree)?;
    }
    let ownership = if composition.as_ref().is_some_and(|c| c.reviewer.is_some()) {
        &[][..]
    } else {
        &TREES[..]
    };
    // Composition owns no agents directory when it renders no agent files.
    let ownership: Vec<_> = ownership
        .iter()
        .copied()
        .filter(|path| {
            !(composition.is_some()
                && *path == ".codex/agents"
                && !tree.0.keys().any(|p| p.starts_with(path))
                && !preserve.iter().any(|p| p.starts_with(path)))
        })
        .collect();
    let mut plan = Plan::build(&destinations, tree.0, preserve, &ownership)?;
    for (path, digest, mode) in removals {
        plan.role_preimages.insert(path.clone(), (digest, mode));
        let current = destinations.file(&path)?;
        plan.changes.insert(path.clone(), "obsolete");
        plan.trees.push(Replacement {
            path,
            entries: BTreeMap::new(),
            current: current.is_some(),
            reuse: BTreeSet::new(),
        });
    }
    let orphans = super::orphaned_contracts(&inputs, composition.as_ref())?;
    if check {
        plan.changes
            .extend(orphans.into_iter().map(|path| (path, "orphan")));
        if super::role_ownership::only_unrecorded(&plan.changes, kept_unproved) {
            return Ok(0);
        }
        // Check preserves contents, modes, modification times and names. Reads
        // may advance atime. Without staging, drift can precede a staging error.
        let mut changes: Vec<_> = plan
            .changes
            .keys()
            .map(|path| (print_path(path), path))
            .collect();
        changes.sort_unstable();
        let mut stdout = io::stdout().lock();
        for (display, path) in &changes {
            let status = plan.changes[*path];
            writeln!(stdout, "{status} {display}").map_err(|e| failure(3, path, e))?;
        }
        return Ok(i32::from(!changes.is_empty()));
    }

    plan.apply(&project)?;
    for path in orphans {
        let source = print_path(&path.with_file_name("CLAUDE.md"));
        eprintln!("kept {} ({source} is gone)", print_path(&path));
    }
    Ok(0)
}

pub(super) fn print_path(path: &Path) -> String {
    let mut display = String::new();
    for chunk in path.as_os_str().as_encoded_bytes().utf8_chunks() {
        for character in chunk.valid().chars() {
            if cfg!(windows) && character == '\\' {
                display.push('/');
            } else if character.is_ascii_control() || character == '%' {
                let _ = write!(display, "%{:02X}", character as u8);
            } else {
                display.push(character);
            }
        }
        for byte in chunk.invalid() {
            let _ = write!(display, "%{byte:02X}");
        }
    }
    display
}

// Inputs belong to the project; staged checks borrow the ordinary file planner.
pub(super) fn check_output(
    project: &Path,
    output: &Path,
    profile: Profile,
    composition: bool,
    skill_profile: Option<bool>,
) -> Result<i32, Failure> {
    let usage = || Failure {
        code: 2,
        message: super::USAGE.into(),
    };
    if !composition {
        return Err(usage());
    }
    let project = paths::absolute(project)?;
    if paths::inside(output, &project)? {
        return Err(usage());
    }
    let output = paths::absolute(output)?;
    let files = InputFiles::default();
    let inputs = Inputs {
        root: &project,
        files: Some(&files),
    };
    let composition = super::composition::Composition::read(&inputs)?;
    if composition.reviewer.is_none() {
        return Err(usage());
    }
    let mut tree = render(&inputs, profile, Some(&composition), skill_profile)?;
    let info = paths::metadata(&output, 3)?
        .filter(|m| m.is_dir())
        .ok_or_else(|| failure(3, &output, "expected existing output directory"))?;
    let destinations = Destinations {
        project: &output,
        device: volume(&output, &output, &info)?,
        inputs: &files,
    };
    destinations.directory(Path::new(".codex"))?;
    destinations.directory(Path::new(".codex/agents"))?;
    super::role_ownership::plan(&output, &mut tree.0, &[], true)?;
    let plan = Plan::build(&destinations, tree.0, &[], &[])?;
    let mut stdout = io::stdout().lock();
    for (path, status) in &plan.changes {
        writeln!(stdout, "{status} {}", print_path(path)).map_err(|e| failure(3, path, e))?;
    }
    Ok(i32::from(!plan.changes.is_empty()))
}

struct Destinations<'a> {
    project: &'a Path,
    device: u64,
    inputs: &'a InputFiles,
}

/// The volume of the entry at `full`, which a message calls `path`.
fn volume(full: &Path, path: &Path, info: &Metadata) -> Result<u64, Failure> {
    let identity = facts::identity(full, info).map_err(|e| failure(3, path, e))?;
    Ok(identity.volume)
}

// A device check cannot detect same-device bind mounts.
fn same_device(path: &Path, project: u64, entry: u64) -> Result<(), Failure> {
    if entry != project {
        return Err(failure(3, path, "different device from project root"));
    }
    Ok(())
}

impl Destinations<'_> {
    fn directory(&self, path: &Path) -> Result<bool, Failure> {
        let full = self.project.join(path);
        let Some(info) = paths::metadata(&full, 3)? else {
            return Ok(false);
        };
        if !info.is_dir() {
            let detail = if info.is_symlink() {
                "symlink or reparse point"
            } else {
                "expected a directory"
            };
            return Err(failure(3, path, detail));
        }
        same_device(path, self.device, volume(&full, path, &info)?)?;
        Ok(true)
    }

    fn file(&self, path: &Path) -> Result<Option<Metadata>, Failure> {
        let full = self.project.join(path);
        let Some(info) = paths::metadata(&full, 3)? else {
            return Ok(None);
        };
        if !info.is_file() {
            let detail = if info.is_symlink() {
                "symlink or reparse point"
            } else {
                "expected a regular file"
            };
            return Err(failure(3, path, detail));
        }
        self.refuse_other_entry(path, &info)?;
        if facts::shared(&full, &info).map_err(|e| failure(3, path, e))? {
            return Err(failure(3, path, "owned file has more than one hard link"));
        }
        Ok(Some(info))
    }

    /// An entry of another device, or one that is an input under a second name.
    fn refuse_other_entry(&self, path: &Path, info: &Metadata) -> Result<(), Failure> {
        let identity = facts::identity(&self.project.join(path), info);
        let identity = identity.map_err(|e| failure(3, path, e))?;
        same_device(path, self.device, identity.volume)?;
        if let Some(input) = self.inputs.borrow().get(&identity) {
            return Err(failure(
                3,
                path,
                format!("input {} aliases owned destination", input.display()),
            ));
        }
        Ok(())
    }

    fn refuse_leftover(&self, parent: &Path) -> Result<(), Failure> {
        let children = match fs::read_dir(self.project.join(parent)) {
            Ok(children) => children,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(failure(3, parent, error)),
        };
        for child in children {
            let name = child.map_err(|e| failure(3, parent, e))?.file_name();
            if name
                .as_encoded_bytes()
                .starts_with(publish::PREFIX.as_bytes())
            {
                return Err(failure(3, &parent.join(name), "leftover temporary entry"));
            }
        }
        Ok(())
    }
}

// Split only ancestors of preserved members. Authored subtrees are never scanned
// or staged; unpreserved siblings retain the existing ownership semantics.
fn owned_roots(
    destinations: &Destinations<'_>,
    path: &Path,
    preserve: &[PathBuf],
    entries: &BTreeMap<PathBuf, Entry>,
    roots: &mut Vec<PathBuf>,
) -> Result<(), Failure> {
    if super::composition::preserved(preserve, path) {
        return Ok(());
    }
    if !preserve.iter().any(|p| p.starts_with(path)) {
        roots.push(path.into());
        return Ok(());
    }
    let mut children = BTreeSet::new();
    for member in entries.keys().chain(preserve) {
        if let Ok(suffix) = member.strip_prefix(path)
            && let Some(first) = suffix.components().next()
        {
            children.insert(path.join(first));
        }
    }
    if destinations.directory(path)? {
        for child in
            fs::read_dir(destinations.project.join(path)).map_err(|e| failure(3, path, e))?
        {
            children.insert(path.join(child.map_err(|e| failure(3, path, e))?.file_name()));
        }
    }
    for child in children {
        owned_roots(destinations, &child, preserve, entries, roots)?;
    }
    Ok(())
}

#[derive(Default)]
struct Plan {
    role_preimages: BTreeMap<PathBuf, (String, u32)>,
    changes: BTreeMap<PathBuf, &'static str>,
    directories: BTreeSet<PathBuf>,
    files: Vec<(PathBuf, Vec<u8>, Option<Permissions>)>,
    trees: Vec<Replacement>,
}

struct Replacement {
    path: PathBuf,
    entries: BTreeMap<PathBuf, Entry>,
    current: bool,
    reuse: BTreeSet<PathBuf>,
}

impl Plan {
    fn build(
        destinations: &Destinations<'_>,
        entries: BTreeMap<PathBuf, Entry>,
        preserve: &[PathBuf],
        owned_trees: &[&str],
    ) -> Result<Self, Failure> {
        let mut plan = Self::default();
        let grant = entries
            .get(Path::new(".codex-sync/role-ownership.json"))
            .and_then(|e| {
                if let Entry::File(bytes, _) = e {
                    Some(bytes.clone())
                } else {
                    None
                }
            });
        let mut scanned = BTreeSet::new();
        let mut roots = Vec::new();
        for path in owned_trees {
            owned_roots(
                destinations,
                Path::new(path),
                preserve,
                &entries,
                &mut roots,
            )?;
        }
        let mut trees: Vec<_> = roots.into_iter().map(|p| (p, BTreeMap::new())).collect();
        for (path, entry) in entries {
            if let Some((_, members)) = trees.iter_mut().find(|(root, _)| path.starts_with(root)) {
                members.insert(path, entry);
                continue;
            }
            plan.parents(destinations, &path, true, &mut scanned)?;
            match entry {
                Entry::Directory(_) => {
                    if !destinations.directory(&path)? {
                        plan.keep_directory(&path);
                    }
                }
                Entry::File(bytes, _) => {
                    let current = destinations.file(&path)?;
                    if let Some(info) = &current
                        && file_matches(&destinations.project.join(&path), info, &bytes)?
                    {
                        continue;
                    }
                    plan.changes
                        .insert(path.clone(), status(current.is_some(), true));
                    let mode = current.map(|info| info.permissions());
                    plan.files.push((path, bytes, mode));
                }
                Entry::Link { .. } => unreachable!("links are inside the library tree"),
            }
        }

        if plan
            .files
            .iter()
            .any(|(p, _, _)| p.starts_with(".codex/agents"))
            && !plan
                .files
                .iter()
                .any(|(p, _, _)| p == Path::new(".codex-sync/role-ownership.json"))
            && let Some(bytes) = grant
        {
            let path = PathBuf::from(".codex-sync/role-ownership.json");
            let mode = destinations.file(&path)?.map(|m| m.permissions());
            plan.files.push((path, bytes, mode));
        }
        for (path, entries) in trees {
            plan.parents(destinations, &path, !entries.is_empty(), &mut scanned)?;
            let current = paths::metadata(&destinations.project.join(&path), 3)?;
            let mut replacement = Replacement {
                path,
                entries,
                current: current.is_some(),
                reuse: BTreeSet::new(),
            };
            if replacement.compare(destinations, current, &mut plan.changes)? {
                plan.trees.push(replacement);
            }
        }
        Ok(plan)
    }

    fn parents(
        &mut self,
        destinations: &Destinations<'_>,
        path: &Path,
        create: bool,
        scanned: &mut BTreeSet<PathBuf>,
    ) -> Result<(), Failure> {
        let parents: Vec<_> = path.ancestors().skip(1).collect();
        for &parent in parents.iter().rev() {
            if !parent.as_os_str().is_empty() && !destinations.directory(parent)? && create {
                self.keep_directory(parent);
            }
        }
        let parent = path.parent().unwrap_or(Path::new(""));
        if scanned.insert(parent.into()) {
            destinations.refuse_leftover(parent)?;
        }
        Ok(())
    }

    fn keep_directory(&mut self, path: &Path) {
        self.changes.insert(path.into(), "missing");
        self.directories.insert(path.into());
    }

    fn apply(self, project: &Path) -> Result<(), Failure> {
        self.apply_with(project, &mut |_, _| Ok(()))
    }

    // Internal synchronous seam for deterministic publication/restoration faults.
    fn apply_with(
        self,
        project: &Path,
        observe: &mut impl FnMut(&str, &Path) -> io::Result<()>,
    ) -> Result<(), Failure> {
        // A concurrent process of the same user can change the project between
        // the plan and these writes.
        let mut directories = Vec::new();
        for path in self.directories {
            let target = stage_destination(project, &path, &directories);
            let stage_directory = || {
                if target == project.join(&path) {
                    let stage = TreeStage::new(publish::parent(&target)?)?;
                    fs::create_dir(stage.tree())?;
                    return Ok(Some(stage));
                }
                fs::create_dir(target)?;
                Ok(None)
            };
            if let Some(stage) = stage_directory().map_err(|e: io::Error| failure(3, &path, e))? {
                directories.push((path, stage));
            }
        }

        let mut files = Vec::new();
        let mut role_modes = BTreeMap::new();
        for (path, bytes, mode) in self.files {
            let target = stage_destination(project, &path, &directories);
            let current = paths::metadata(&project.join(&path), 3)?.is_some();
            let file = publish::parent(&target)
                .and_then(|parent| publish::stage_file(parent, &bytes, mode))
                .map_err(|e| failure(3, &path, e))?;
            if path.starts_with(".codex/agents") {
                let mode = file
                    .as_file()
                    .metadata()
                    .map_err(|e| failure(3, &path, e))?
                    .permissions();
                role_modes.insert(path.clone(), facts::mode(&mode));
            }
            files.push((path, target, file, current));
        }
        for (path, _, file, _) in &mut files {
            if path == Path::new(".codex-sync/role-ownership.json") {
                let bytes = fs::read(file.path()).map_err(|e| failure(3, path, e))?;
                let bytes = super::role_ownership::staged_modes(&bytes, &role_modes)?;
                file.as_file_mut()
                    .set_len(0)
                    .and_then(|()| file.as_file_mut().rewind())
                    .and_then(|()| file.write_all(&bytes))
                    .map_err(|e| failure(3, path, e))?;
            }
        }
        let mut trees = Vec::new();
        for replacement in self.trees {
            let path = replacement.path.clone();
            let target = stage_destination(project, &path, &directories);
            let current = replacement.current;
            let planned = !replacement.entries.is_empty();
            let stage = publish::parent(&target)
                .and_then(|parent| replacement.stage(project, parent))
                .map_err(|e| failure(3, &path, e))?;
            trees.push((path, target, stage, current, planned));
        }

        let mut evidence = Vec::new();
        let mut journal = publish::Transaction::default();
        let publication: Result<(), Failure> = (|| {
            for (path, target, file, current) in files {
                if target == project.join(&path)
                    && matches!(
                        path.to_str(),
                        Some(
                            ".codex-sync/manifest.json"
                                | ".codex-sync/agent-receipts.json"
                                | ".codex-sync/role-ownership.json"
                        )
                    )
                {
                    evidence.push((path, target, file, current));
                    continue;
                }
                let publish_file = || -> io::Result<()> {
                    if target == project.join(&path) {
                        let stage = TreeStage::new(publish::parent(&target)?)?;
                        file.persist(stage.tree()).map_err(|e| e.error)?;
                        journal.replace(stage, &target, current, true)
                    } else {
                        // This file is still private beneath a staged new directory.
                        file.persist(&target).map_err(|e| e.error)?;
                        Ok(())
                    }
                };
                publish_file().map_err(|e| failure(3, &path, e))?;
                observe("file", &path).map_err(|e| failure(3, &path, e))?;
            }
            for (path, target, stage, current, planned) in trees {
                if let Some((digest, mode)) = self.role_preimages.get(&path) {
                    let info = fs::symlink_metadata(&target).map_err(|e| failure(3, &path, e))?;
                    if !info.is_file()
                        || facts::mode(&info.permissions()) != *mode
                        || crate::digest::sha256(
                            &fs::read(&target).map_err(|e| failure(3, &path, e))?,
                        ) != *digest
                    {
                        return Err(failure(3, &path, "role preimage changed before removal"));
                    }
                }
                // Q1: "the arbitrary-writer final interval stays an inherited limit
                // and its characterization stays red."
                if target == project.join(&path) {
                    journal.replace(stage, &target, current, planned)
                } else {
                    stage.publish(&target, current, planned)
                }
                .map_err(|e| failure(3, &path, e))?;
                observe("tree", &path).map_err(|e| failure(3, &path, e))?;
            }
            for (path, stage) in directories {
                journal
                    .replace(stage, &project.join(&path), false, true)
                    .map_err(|e| failure(3, &path, e))?;
                observe("directory", &path).map_err(|e| failure(3, &path, e))?;
            }
            // Existing live evidence is published only after all payloads. Evidence
            // under a new private directory becomes visible with that directory.
            for (path, target, file, current) in evidence {
                if current
                    && fs::read(&target).map_err(|e| failure(3, &path, e))?
                        == fs::read(file.path()).map_err(|e| failure(3, &path, e))?
                {
                    continue;
                }
                let stage =
                    TreeStage::new(publish::parent(&target).map_err(|e| failure(3, &path, e))?)
                        .map_err(|e| failure(3, &path, e))?;
                file.persist(stage.tree())
                    .map_err(|e| failure(3, &path, e.error))?;
                journal
                    .replace(stage, &target, current, true)
                    .map_err(|e| failure(3, &path, e))?;
                observe("file", &path).map_err(|e| failure(3, &path, e))?;
            }
            Ok(())
        })();
        if let Err(mut error) = publication {
            let recovery = journal.rollback(observe).replace(['\n', '\r'], " ");
            error.message.truncate(error.message.trim_end().len());
            error.message.push_str(&recovery);
            error.message.push('\n');
            return Err(error);
        }
        // Dropping the journal now discards originals only after full success.

        Ok(())
    }
}

fn stage_destination(project: &Path, path: &Path, directories: &[(PathBuf, TreeStage)]) -> PathBuf {
    for (root, stage) in directories {
        if let Ok(suffix) = path.strip_prefix(root) {
            return stage.tree().join(suffix);
        }
    }
    project.join(path)
}

fn status(current: bool, planned: bool) -> &'static str {
    match (current, planned) {
        (true, true) => "changed",
        (true, false) => "obsolete",
        (false, true) => "missing",
        (false, false) => unreachable!(),
    }
}

fn file_matches(path: &Path, info: &Metadata, bytes: &[u8]) -> Result<bool, Failure> {
    if info.len() != bytes.len() as u64 {
        return Ok(false);
    }
    let mut existing = Vec::with_capacity(bytes.len());
    File::open(path)
        .and_then(|file| file.take(info.len() + 1).read_to_end(&mut existing))
        .map_err(|e| failure(3, path, e))?;
    Ok(existing == bytes)
}

fn mode_matches(actual: &Metadata, planned: Option<&Permissions>) -> bool {
    planned.is_none_or(|mode| facts::mode(&actual.permissions()) == facts::mode(mode))
}

fn member_matches(
    project: &Path,
    path: &Path,
    info: &Metadata,
    entry: &Entry,
) -> Result<bool, Failure> {
    let full = project.join(path);
    match entry {
        Entry::Link { target, .. } => {
            Ok(info.is_symlink()
                && fs::read_link(&full).map_err(|e| failure(3, path, e))? == *target)
        }
        Entry::Directory(mode) => Ok(info.is_dir() && mode_matches(info, mode.as_ref())),
        Entry::File(bytes, mode) => {
            if !info.is_file() || !mode_matches(info, mode.as_ref()) {
                return Ok(false);
            }
            file_matches(&full, info, bytes)
        }
    }
}

impl Replacement {
    fn compare(
        &mut self,
        destinations: &Destinations<'_>,
        info: Option<Metadata>,
        changes: &mut BTreeMap<PathBuf, &'static str>,
    ) -> Result<bool, Failure> {
        let mut current = BTreeMap::new();
        if let Some(info) = info {
            let mut pending = vec![(self.path.clone(), info)];
            while let Some((path, info)) = pending.pop() {
                destinations.refuse_other_entry(&path, &info)?;
                if path == self.path
                    && !info.is_dir()
                    && matches!(self.entries.get(&path), Some(Entry::Directory(_)))
                {
                    changes.insert(path, status(true, !self.entries.is_empty()));
                    return Ok(true);
                }
                if info.is_dir() {
                    let children = fs::read_dir(destinations.project.join(&path))
                        .map_err(|e| failure(3, &path, e))?;
                    for child in children {
                        let child = child.map_err(|e| failure(3, &path, e))?;
                        let relative = path.join(child.file_name());
                        let info = fs::symlink_metadata(child.path())
                            .map_err(|e| failure(3, &relative, e))?;
                        pending.push((relative, info));
                    }
                }
                current.insert(path, info);
            }
        }
        let had_changes = changes.len();
        let mut root_change = None;
        for (path, entry) in &mut self.entries {
            let existing = current.remove(path);
            if let Some(info) = &existing
                && member_matches(destinations.project, path, info, entry)?
            {
                if matches!(entry, Entry::File(..)) {
                    self.reuse.insert(path.clone());
                }
            } else if path == &self.path {
                root_change = Some(status(existing.is_some(), true));
            } else {
                if let (Some(info), Entry::File(_, mode @ None)) = (&existing, entry)
                    && info.is_file()
                {
                    *mode = Some(info.permissions());
                }
                changes.insert(path.clone(), status(existing.is_some(), true));
            }
        }
        for path in current.into_keys() {
            if path == self.path {
                root_change = Some("obsolete");
            } else {
                changes.insert(path, "obsolete");
            }
        }
        // An empty tree or a root-only mode change has no member to report.
        if let Some(status) = root_change
            && had_changes == changes.len()
        {
            changes.insert(self.path.clone(), status);
        }
        Ok(had_changes != changes.len())
    }

    fn stage(mut self, project: &Path, parent: &Path) -> io::Result<TreeStage> {
        let stage = TreeStage::new(parent)?;
        let staged = stage.tree();
        let root = self.entries.remove(&self.path);
        if let Some(Entry::Directory(mode)) = root {
            let entries = self
                .entries
                .into_iter()
                .map(|(path, entry)| {
                    let relative = path.strip_prefix(&self.path).map_err(io::Error::other)?;
                    Ok((relative.into(), entry))
                })
                .collect::<io::Result<_>>()?;
            staging::stage_with(entries, &staged, |path, bytes, mode| {
                let relative = path.strip_prefix(&staged).map_err(io::Error::other)?;
                let original = self.path.join(relative);
                if self.reuse.contains(&original) {
                    fs::hard_link(project.join(original), path)
                } else {
                    staging::write_file(path, bytes, mode)
                }
            })?;
            if let Some(mode) = mode {
                fs::set_permissions(&staged, mode)?;
            }
        } else if let Some(entry) = root {
            match entry {
                Entry::File(bytes, mode) => staging::write_file(&staged, &bytes, mode)?,
                #[cfg(unix)]
                Entry::Link { target } => staging::link(&target, &staged)?,
                #[cfg(windows)]
                Entry::Link { target, directory } => staging::link(&target, directory, &staged)?,
                Entry::Directory(_) => unreachable!(),
            }
        }
        Ok(stage)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn transaction_fixture(root: &Path) -> Plan {
        for path in [
            "first",
            "second",
            "later/previous",
            "later/reused",
            "obsolete/old",
        ] {
            let path = root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, b"original").unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(path, Permissions::from_mode(0o640)).unwrap();
            }
        }
        Plan {
            directories: ["new-a", "new-a/nested", "new-b"].map(PathBuf::from).into(),
            files: ["first", "second", "absent", "new-a/nested/item"]
                .map(|path| {
                    (
                        path.into(),
                        b"replacement".to_vec(),
                        fs::metadata(root.join(path)).ok().map(|m| m.permissions()),
                    )
                })
                .into(),
            trees: vec![
                Replacement {
                    path: "later".into(),
                    entries: BTreeMap::from([
                        (PathBuf::from("later"), Entry::Directory(None)),
                        (
                            PathBuf::from("later/new"),
                            Entry::File(b"new".to_vec(), None),
                        ),
                        (
                            PathBuf::from("later/reused"),
                            Entry::File(b"original".to_vec(), None),
                        ),
                        (
                            PathBuf::from("later/link"),
                            Entry::Link {
                                target: "new".into(),
                                #[cfg(windows)]
                                directory: false,
                            },
                        ),
                    ]),
                    current: true,
                    reuse: BTreeSet::from([PathBuf::from("later/reused")]),
                },
                Replacement {
                    path: "obsolete".into(),
                    entries: BTreeMap::new(),
                    current: true,
                    reuse: BTreeSet::new(),
                },
            ],
            ..Plan::default()
        }
    }

    // Inspect links without following them. Directory timestamps change on rename;
    // bytes, modes, names and link values must remain identical.
    fn snapshot(root: &Path) -> BTreeMap<PathBuf, (u32, Vec<u8>)> {
        let mut result = BTreeMap::new();
        let mut pending: Vec<_> = fs::read_dir(root)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        while let Some(path) = pending.pop() {
            let info = fs::symlink_metadata(&path).unwrap();
            let bytes = if info.is_symlink() {
                fs::read_link(&path)
                    .unwrap()
                    .as_os_str()
                    .as_encoded_bytes()
                    .to_vec()
            } else if info.is_dir() {
                pending.extend(fs::read_dir(&path).unwrap().map(|e| e.unwrap().path()));
                Vec::new()
            } else {
                fs::read(&path).unwrap()
            };
            result.insert(
                path.strip_prefix(root).unwrap().into(),
                (facts::mode(&info.permissions()), bytes),
            );
        }
        result
    }

    #[test]
    fn in_place_late_failure_restores_every_published_output() {
        let scratch = tempfile::tempdir().unwrap();
        let plan = transaction_fixture(scratch.path());
        let before = snapshot(scratch.path());
        let error = plan
            .apply_with(scratch.path(), &mut |boundary, _| {
                if boundary == "tree" {
                    Err(io::Error::other("synthetic late failure"))
                } else {
                    Ok(())
                }
            })
            .unwrap_err();
        assert!(error.message.contains("synthetic late failure"));
        assert_eq!(snapshot(scratch.path()), before);
    }

    #[test]
    fn in_place_fault_boundaries_restore_unchanged_snapshots() {
        for (boundary, after) in [
            ("file", 1),
            ("file", 2),
            ("file", 3),
            ("file", 4),
            ("tree", 1),
            ("tree", 2),
            ("directory", 1),
            ("directory", 2),
        ] {
            let scratch = tempfile::tempdir().unwrap();
            let plan = transaction_fixture(scratch.path());
            let before = snapshot(scratch.path());
            let which = |path: &str| {
                let path = scratch.path().join(path);
                let info = fs::metadata(&path).unwrap();
                let identity = facts::identity(&path, &info).unwrap();
                (identity, info.modified().unwrap())
            };
            let (first, reused) = (which("first"), which("later/reused"));
            let mut count = 0;
            let error = plan
                .apply_with(scratch.path(), &mut |event, _| {
                    if event == boundary {
                        count += 1;
                        if count == after {
                            return Err(io::Error::other("synthetic boundary failure"));
                        }
                    }
                    Ok(())
                })
                .unwrap_err();
            assert!(error.message.contains("synthetic boundary failure"));
            assert_eq!(snapshot(scratch.path()), before, "{boundary} {after}");
            for (path, original) in [("first", first), ("later/reused", reused)] {
                assert_eq!(which(path), original, "{path}");
            }
        }
    }

    #[test]
    fn in_place_two_restoration_failures_retain_and_report_every_original() {
        let scratch = tempfile::tempdir().unwrap();
        let plan = transaction_fixture(scratch.path());
        let before = snapshot(scratch.path());
        let mut order = Vec::new();
        let error = plan
            .apply_with(scratch.path(), &mut |event, path| {
                if event == "directory" {
                    return Err(io::Error::other("synthetic publication failure"));
                }
                if event == "restore" {
                    order.push(path.file_name().unwrap().to_string_lossy().into_owned());
                    if path.ends_with("first") || path.ends_with("later") {
                        return Err(io::Error::other("synthetic restoration failure"));
                    }
                }
                Ok(())
            })
            .unwrap_err();
        assert_eq!(
            order,
            ["new-a", "obsolete", "later", "absent", "second", "first"]
        );
        let marker = "recovery entry kept at ";
        let backups: Vec<_> = error
            .message
            .split(marker)
            .skip(1)
            .map(|part| PathBuf::from(part.split(';').next().unwrap().trim_end()))
            .collect();
        assert_eq!(backups.len(), 2, "{}", error.message);
        assert_eq!(error.message.lines().count(), 1);
        assert!(error.message.contains("restoring "));
        assert_eq!(fs::read(&backups[1]).unwrap(), b"original");
        assert_eq!(fs::read(backups[0].join("previous")).unwrap(), b"original");
        assert_eq!(fs::read(backups[0].join("reused")).unwrap(), b"original");
        // Recover manually from the reported paths and compare the entire snapshot.
        fs::remove_dir_all(scratch.path().join("later")).unwrap();
        fs::rename(&backups[0], scratch.path().join("later")).unwrap();
        fs::remove_file(scratch.path().join("first")).unwrap();
        fs::rename(&backups[1], scratch.path().join("first")).unwrap();
        for backup in backups {
            fs::remove_dir_all(backup.parent().unwrap()).unwrap();
        }
        assert_eq!(snapshot(scratch.path()), before);
    }

    #[test]
    fn transaction_failed_install_restores_all_previous_entries() {
        let scratch = tempfile::tempdir().unwrap();
        fs::write(scratch.path().join("first"), b"original").unwrap();
        fs::write(scratch.path().join("second"), b"second original").unwrap();
        let before = snapshot(scratch.path());
        let mut journal = publish::Transaction::default();
        let first = TreeStage::new(scratch.path()).unwrap();
        fs::write(first.tree(), b"new").unwrap();
        journal
            .replace(first, &scratch.path().join("first"), true, true)
            .unwrap();
        // Missing replacement forces a real rename failure after moving the old file.
        let second = TreeStage::new(scratch.path()).unwrap();
        assert!(
            journal
                .replace(second, &scratch.path().join("second"), true, true)
                .is_err()
        );
        assert!(journal.rollback(&mut |_, _| Ok(())).is_empty());
        assert_eq!(snapshot(scratch.path()), before);
    }

    #[test]
    fn refuses_device_changes() {
        let path = Path::new("owned");
        assert!(same_device(path, 10, 10).is_ok());
        let error = same_device(path, 10, 11).unwrap_err();
        assert_eq!(error.code, 3);
        assert_eq!(error.message.lines().count(), 1);
        assert!(error.message.contains("owned"));
    }

    #[cfg(unix)] // No name on Windows holds such bytes.
    #[test]
    fn check_path_escapes_invalid_utf8_bytes() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;

        let path = Path::new(OsStr::from_bytes(b"tree/a\xff\xc3\xa9\xe2\x82%"));
        assert_eq!(print_path(path), "tree/a%FF\u{e9}%E2%82%25");
    }

    #[test]
    fn tree_publication_failure_restores_old_tree() {
        let scratch = tempfile::tempdir().unwrap();
        let destination = scratch.path().join("destination");
        fs::create_dir(&destination).unwrap();
        fs::write(destination.join("preserved"), b"old tree").unwrap();
        let temp = TreeStage::new(scratch.path()).unwrap();
        // No staged tree exists. The second rename fails with the old tree moved aside.
        let error = temp.publish(&destination, true, true).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert_eq!(
            fs::read(destination.join("preserved")).unwrap(),
            b"old tree"
        );
        assert_eq!(fs::read_dir(scratch.path()).unwrap().count(), 1);
    }
}
