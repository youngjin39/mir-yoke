use super::{
    Profile, missing_contract,
    paths::{self, Failure, InputFiles, Inputs, failure},
    publish::{self, TreeStage},
    render,
    staging::{self, Entry},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    fs::{self, File, Metadata, Permissions},
    io::{self, Read, Write},
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
};

const TREES: [&str; 4] = [
    ".codex/agents",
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
    let device = paths::metadata(&project, 3)?
        .ok_or_else(missing_contract)?
        .dev();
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
    let tree = render(&inputs, profile, composition.as_ref(), skill_profile)?;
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
    let plan = Plan::build(&destinations, tree.0, preserve, &ownership)?;
    if check {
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
    Ok(0)
}

fn print_path(path: &Path) -> String {
    let mut display = String::new();
    for chunk in path.as_os_str().as_encoded_bytes().utf8_chunks() {
        for character in chunk.valid().chars() {
            if character.is_ascii_control() || character == '%' {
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
    let tree = render(&inputs, profile, Some(&composition), skill_profile)?;
    let info = paths::metadata(&output, 3)?
        .filter(|m| m.is_dir())
        .ok_or_else(|| failure(3, &output, "expected existing output directory"))?;
    let destinations = Destinations {
        project: &output,
        device: info.dev(),
        inputs: &files,
    };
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

// A device check cannot detect same-device bind mounts.
fn same_device(path: &Path, project: u64, entry: u64) -> Result<(), Failure> {
    if entry != project {
        return Err(failure(3, path, "different device from project root"));
    }
    Ok(())
}

impl Destinations<'_> {
    fn directory(&self, path: &Path) -> Result<bool, Failure> {
        let Some(info) = paths::metadata(&self.project.join(path), 3)? else {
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
        same_device(path, self.device, info.dev())?;
        Ok(true)
    }

    fn file(&self, path: &Path) -> Result<Option<Metadata>, Failure> {
        let Some(info) = paths::metadata(&self.project.join(path), 3)? else {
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
        same_device(path, self.device, info.dev())?;
        self.refuse_input_alias(path, &info)?;
        if info.nlink() > 1 {
            return Err(failure(3, path, "owned file has more than one hard link"));
        }
        Ok(Some(info))
    }

    fn refuse_input_alias(&self, path: &Path, info: &Metadata) -> Result<(), Failure> {
        if let Some(input) = self.inputs.borrow().get(&(info.dev(), info.ino())) {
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
        for (path, bytes, mode) in self.files {
            let target = stage_destination(project, &path, &directories);
            let file = publish::parent(&target)
                .and_then(|parent| publish::stage_file(parent, &bytes, mode))
                .map_err(|e| failure(3, &path, e))?;
            files.push((path, target, file));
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

        for (path, target, file) in files {
            file.persist(target)
                .map_err(|e| failure(3, &path, e.error))?;
        }
        for (path, target, stage, current, planned) in trees {
            stage
                .publish(&target, current, planned)
                .map_err(|e| failure(3, &path, e))?;
        }
        for (path, stage) in directories {
            stage
                .publish(&project.join(&path), false, true)
                .map_err(|e| failure(3, &path, e))?;
        }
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
    planned.is_none_or(|mode| actual.mode() & 0o7777 == mode.mode() & 0o7777)
}

fn member_matches(
    project: &Path,
    path: &Path,
    info: &Metadata,
    entry: &Entry,
) -> Result<bool, Failure> {
    let full = project.join(path);
    match entry {
        Entry::Link { target } => {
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
                same_device(&path, destinations.device, info.dev())?;
                destinations.refuse_input_alias(&path, &info)?;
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
                Entry::Link { target } => std::os::unix::fs::symlink(target, &staged)?,
                Entry::Directory(_) => unreachable!(),
            }
        }
        Ok(stage)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_device_changes() {
        let path = Path::new("owned");
        assert!(same_device(path, 10, 10).is_ok());
        let error = same_device(path, 10, 11).unwrap_err();
        assert_eq!(error.code, 3);
        assert_eq!(error.message.lines().count(), 1);
        assert!(error.message.contains("owned"));
    }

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
