//! `--renew`: what a renewal takes besides the shipped rules, the digest that ties `apply` to
//! one preview, and the copy of every file that apply deletes or rewrites.

use super::apply::{read_bytes, verify_file};
use super::convert::{COPIES, GENERATED, read_file};
use super::{
    Conversion, ConversionOperation, DECLARATION, GUARD_SCRIPT, InitPlan, KIT, PlanOptions, Refusal,
};
use crate::adoption_fs::{self, StagedFile};
use crate::digest::sha256;
use crate::test_console::digest;
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeSet;
use std::fs::Metadata;
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};

const STATE: &str = ".mir";
const FOLDER: &str = ".mir/renewed";
const MANIFEST: &str = "manifest.json";

/// Kept by the conversion while it is planned.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Renewal {
    /// The served side jobs besides the guard, on the route without a Kit record.
    pub(super) side: Vec<&'static str>,
    /// The digest of a definition in an older form that this plan reads as absent.
    pub(super) declaration: Option<String>,
    /// The guard script goes, and with it every registration that the plan can prove.
    pub(super) guard: bool,
    /// Files at Mir paths that no index holds.
    pub(super) changed: BTreeSet<&'static str>,
    /// Scripts at Mir paths for which there is no index.
    pub(super) unlisted: BTreeSet<&'static str>,
    /// Documents that lose a guard registration on an event that the shared guard does not serve.
    pub(super) unserved: BTreeSet<&'static str>,
}

/// The renewal as the plan prints it.
#[derive(Debug, PartialEq, Serialize)]
pub(super) struct RenewReport {
    /// Present only when `apply --renew` has something to do and nothing stops it.
    digest: Option<String>,
    /// The files that apply copies before its first change.
    saves: Vec<&'static str>,
    changed: Vec<&'static str>,
    unlisted: Vec<&'static str>,
    unserved: Vec<&'static str>,
    /// What the project has to run itself after apply.
    #[serde(skip)]
    due: Option<String>,
    #[serde(skip)]
    state: &'static str,
}

/// Whether the bytes are a hook definition that a release before the plugin declaration wrote.
pub(super) fn older_form(bytes: &[u8]) -> bool {
    serde_json::from_slice::<serde_json::Map<String, Value>>(bytes).is_ok_and(|root| {
        root.contains_key("events")
            && root
                .get("schema_version")
                .and_then(Value::as_u64)
                .is_some_and(|version| (1..4).contains(&version))
    })
}

/// An event is one short word; any other key of a project's file is not repeated.
pub(super) fn event(name: &str) -> &str {
    let known = name.len() <= 40 && name.chars().all(|c| c.is_ascii_alphanumeric());
    if known { name } else { "an unknown event" }
}

/// The first operation on each file that apply deletes or rewrites, with its place.
fn saved(conversion: &Conversion) -> Vec<(usize, &ConversionOperation)> {
    let mut seen = BTreeSet::new();
    (conversion.operations.iter().enumerate())
        .filter(|(_, operation)| {
            matches!(operation.op, "write" | "delete") && seen.insert(operation.path)
        })
        .filter(|(_, operation)| original(operation).is_some())
        .collect()
}

/// The digest of the file that the operation finds; `None` when it creates one.
fn original(operation: &ConversionOperation) -> Option<&String> {
    match operation.op {
        "delete" => operation.sha256.as_ref(),
        _ => operation.preimage.as_ref(),
    }
}

/// The sentence on the project's own renderer, when the plan replaces it: Mir never runs it, and
/// what it writes holds nothing that the project added by hand.
fn render_due(target: &Path, conversion: &Conversion) -> Option<String> {
    let (renderer, settings) = (COPIES[0], GENERATED[0]);
    (conversion.operations.iter()).find(|o| (o.op, o.path) == ("write", renderer))?;
    // A rendering has the one key `hooks`. Own hooks below it are not seen here.
    let own = matches!(read_file(target, Path::new(settings)), Ok(Some(bytes))
        if serde_json::from_slice::<serde_json::Map<String, Value>>(&bytes)
            .is_ok_and(|root| root.keys().any(|key| key != "hooks")));
    let mut text = format!(
        "after apply, run the hook_render command of {KIT}, because {renderer} is replaced; it writes {settings} and {} whole, so save entries of the project there first and merge them back",
        GENERATED[1]
    );
    if own {
        text.push_str(&format!("; {settings} holds entries of the project"));
    }
    Some(text)
}

impl RenewReport {
    pub(super) fn new(target: &Path, options: &PlanOptions, conversion: &Conversion) -> Self {
        let saves: Vec<_> = saved(conversion).iter().map(|(_, o)| o.path).collect();
        let kept = |paths: Option<&BTreeSet<&'static str>>| {
            let paths = paths.into_iter().flatten().copied();
            paths.filter(|path| saves.contains(path)).collect()
        };
        let renewal = conversion.renewal.as_ref();
        Self {
            digest: (conversion.state == "convertible")
                .then(|| preview_digest(target, options, conversion)),
            changed: kept(renewal.map(|renewal| &renewal.changed)),
            unlisted: kept(renewal.map(|renewal| &renewal.unlisted)),
            unserved: kept(renewal.map(|renewal| &renewal.unserved)),
            due: render_due(target, conversion),
            state: conversion.state,
            saves,
        }
    }

    /// A plan with `--tests` also shows the test declaration, so the yes covers both.
    pub(super) fn cover(&mut self, tests: &str) {
        if let Some(own) = &mut self.digest {
            *own = digest(&[b"renew tests v1", own.as_bytes(), tests.as_bytes()]);
        }
    }

    pub(super) fn digest(&self) -> Option<&str> {
        self.digest.as_deref()
    }

    pub(super) fn render(&self, conversion: Option<&Conversion>, text: &mut String) {
        let mut line = |line: String| {
            text.push_str("renew: ");
            text.push_str(&line);
            text.push('\n');
        };
        match self.state {
            "refused" => return line("nothing is renewed while a refusal stands".into()),
            "converted" => return line("there is nothing to renew".into()),
            _ => {}
        }
        line(format!(
            "apply first copies the files that it deletes or rewrites ({}) to {FOLDER}/<UTC time>",
            self.saves.len()
        ));
        let fate = |path: &str| {
            let goes = (conversion.iter().flat_map(|c| &c.operations))
                .any(|operation| operation.op == "delete" && operation.path == path);
            match (goes, path) {
                (_, GUARD_SCRIPT) => "deletes it, and the shared guard takes its place",
                (true, _) => "deletes it",
                (false, _) => "replaces it",
            }
        };
        for &path in &self.changed {
            let what = if path == DECLARATION {
                "is no declaration of this release"
            } else {
                "is no version that Mir Yoke published"
            };
            line(format!("{path} {what}; apply {}", fate(path)));
        }
        for &path in &self.unlisted {
            line(format!(
                "{path} may hold changes of the project, because no list of its versions exists; apply {}",
                fate(path)
            ));
        }
        for path in &self.unserved {
            line(format!(
                "{path} also runs the project's guard on PermissionRequest; apply removes that hook, and the shared guard runs on PreToolUse only"
            ));
        }
        if let Some(due) = &self.due {
            line(due.clone());
        }
        if let Some(digest) = &self.digest {
            text.push_str(&format!("renew-plan: {digest}\n"));
        }
    }
}

/// Everything that the reader of a preview says yes to: the target, the options, each operation
/// with its result, and what stands at each of its paths now.
fn preview_digest(target: &Path, options: &PlanOptions, conversion: &Conversion) -> String {
    let root = target
        .canonicalize()
        .unwrap_or_else(|_| target.to_path_buf());
    let mut except = options.except.to_vec();
    except.sort_unstable();
    let mut fields: Vec<Vec<u8>> = vec![
        b"renew plan v1".to_vec(),
        root.as_os_str().as_encoded_bytes().to_vec(),
        except.join(",").into_bytes(),
        options.kind.map_or("", |kind| kind.id.as_str()).into(),
        vec![options.keep_wrapper.into(), options.switch_plugins.into()],
        options.extra_index.to_vec(),
    ];
    for operation in &conversion.operations {
        let result = operation.sha256.as_deref().unwrap_or_default();
        let path = Path::new(operation.path);
        let now = match (root.join(path).symlink_metadata(), operation.op) {
            (Err(_), _) => "absent".to_owned(),
            (Ok(entry), "write" | "delete") => match read_file(&root, path) {
                Ok(Some(bytes)) => format!("{} {:o}", sha256(&bytes), mode(&entry)),
                _ => "not a file".to_owned(),
            },
            (Ok(_), _) => "a folder".to_owned(),
        };
        fields.extend([operation.op, operation.path, result, &now].map(|field| field.into()));
    }
    let fields: Vec<_> = fields.iter().map(Vec::as_slice).collect();
    digest(&fields)
}

fn mode(metadata: &Metadata) -> u32 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o7777
    }
    #[cfg(not(unix))]
    {
        let read_only = metadata.permissions().readonly();
        if read_only { 0o444 } else { 0o644 }
    }
}

#[derive(Serialize)]
struct Entry {
    path: &'static str,
    sha256: String,
    mode: String,
    happened: &'static str,
    /// `null` where no list of versions exists.
    changed_by_project: Option<bool>,
    #[serde(skip)]
    operation: usize,
}

/// The complete copy of what a renewal deletes or rewrites.
pub struct Backup {
    root: PathBuf,
    folder: String,
    entries: Vec<Entry>,
}

/// What a backup created so far, so that a failed one leaves nothing behind.
struct Created {
    root: PathBuf,
    paths: Vec<(PathBuf, bool)>,
}

impl Created {
    fn folder(&mut self, relative: &Path, exclusive: bool) -> io::Result<()> {
        let path = self.root.join(relative);
        match adoption_fs::mkdir(&self.root, &path, 0o700) {
            Ok(()) => self.paths.push((path, true)),
            Err(error) if error.kind() == ErrorKind::AlreadyExists && !exclusive => {
                let pinned = adoption_fs::parent(&self.root, &path)?;
                if pinned.object_identity(true)?.is_none() {
                    return Err(io::Error::other(format!(
                        "{} is not a folder",
                        super::convert::display_path(relative)
                    )));
                }
            }
            Err(error) => return Err(error),
        }
        Ok(())
    }

    fn file(&mut self, relative: &Path, bytes: &[u8], mode: u32) -> io::Result<()> {
        let path = self.root.join(relative);
        let pinned = adoption_fs::parent(&self.root, &path)?;
        let mut file = pinned.create(&pinned.name, 0o600)?;
        self.paths.push((path.clone(), false));
        file.write_all(bytes)?;
        adoption_fs::set_mode(&file, mode)?;
        file.sync_all()?;
        pinned.verify_parent(&self.root, &path)?;
        verify_file(&pinned, &file)
    }

    fn remove(self) -> io::Result<()> {
        for (path, folder) in self.paths.iter().rev() {
            let pinned = adoption_fs::parent(&self.root, path)?;
            pinned.unlink(&pinned.name, *folder)?;
        }
        Ok(())
    }
}

impl InitPlan {
    /// The digest that `apply --renew` needs, or `None` when nothing is to be renewed.
    pub fn renew_digest(&self) -> Option<&str> {
        self.renew.as_ref().and_then(RenewReport::digest)
    }

    /// Copies every file that this plan deletes or rewrites, or leaves nothing behind.
    pub fn save_renewed(&self, target: &Path) -> io::Result<Backup> {
        let conversion = self
            .conversion
            .as_ref()
            .ok_or_else(|| io::Error::other("the target has no plan"))?;
        let stamp: String = crate::executor_execute::utc_now()
            .chars()
            .take_while(|&c| c != '+')
            .filter(|c| !matches!(c, '-' | ':'))
            .collect();
        save(target, conversion, &format!("{stamp}Z"))
    }

    /// The command that the project has to run after this renewal.
    pub fn render_due(&self) -> Option<&str> {
        self.renew.as_ref()?.due.as_deref()
    }

    /// What is left for a person or an agent after a renewal.
    pub fn carry_over(&self) -> Option<String> {
        let renew = self.renew.as_ref()?;
        let mut parts = Vec::new();
        if !renew.changed.is_empty() {
            parts.push(format!(
                "The project had changed these files: {}.",
                renew.changed.join(", ")
            ));
        }
        if !renew.unlisted.is_empty() {
            parts.push(format!(
                "Whether it had changed these, no list of versions tells: {}.",
                renew.unlisted.join(", ")
            ));
        }
        if parts.is_empty() {
            return Some("The project had changed none of these files.".into());
        }
        parts.push("Read them in the backup and carry over what still matters: into harness/project-policy.json, into a hook of the project's own, or nowhere.".into());
        Some(parts.join(" "))
    }
}

fn save(target: &Path, conversion: &Conversion, stamp: &str) -> io::Result<Backup> {
    let mut created = Created {
        root: target.canonicalize()?,
        paths: Vec::new(),
    };
    match copy(&mut created, conversion, stamp) {
        Ok(entries) => Ok(Backup {
            root: created.root,
            folder: format!("{FOLDER}/{stamp}"),
            entries,
        }),
        Err(error) => Err(match created.remove() {
            Ok(()) => error,
            Err(left) => io::Error::other(format!("{error}; {FOLDER}/{stamp} is left: {left}")),
        }),
    }
}

fn copy(created: &mut Created, conversion: &Conversion, stamp: &str) -> io::Result<Vec<Entry>> {
    let folder = Path::new(FOLDER).join(stamp);
    created.folder(Path::new(STATE), false)?;
    created.folder(Path::new(FOLDER), false)?;
    // A folder of an earlier renewal is never used again.
    created.folder(&folder, true)?;
    // Whatever the ignore rules of the project say, Git never sees the copies.
    created.file(&folder.join(".gitignore"), b"*\n", 0o644)?;
    let renewal = conversion.renewal.as_ref();
    let mut entries = Vec::new();
    for (index, operation) in saved(conversion) {
        let changed = || io::Error::other(format!("{} changed after the plan", operation.path));
        let path = created.root.join(operation.path);
        let pinned = adoption_fs::parent(&created.root, &path)?;
        let (file, bytes) = read_bytes(&pinned)?.ok_or_else(changed)?;
        let sha256 = sha256(&bytes);
        if original(operation) != Some(&sha256) {
            return Err(changed());
        }
        let mode = mode(&file.metadata()?);
        let mut parent = folder.clone();
        for part in Path::new(operation.path).parent().into_iter().flatten() {
            parent.push(part);
            created.folder(&parent, false)?;
        }
        created.file(&folder.join(operation.path), &bytes, mode)?;
        let unlisted = renewal.is_some_and(|r| r.unlisted.contains(operation.path));
        let own = renewal.is_some_and(|r| r.changed.contains(operation.path));
        entries.push(Entry {
            path: operation.path,
            sha256,
            mode: format!("{mode:04o}"),
            happened: "not reached",
            changed_by_project: (!unlisted).then_some(own),
            operation: index,
        });
    }
    // A file that the plan creates must still be absent.
    for (index, operation) in conversion.operations.iter().enumerate() {
        let first = (conversion.operations[..index].iter()).all(|o| o.path != operation.path);
        if operation.op == "write" && operation.preimage.is_none() && first {
            let path = created.root.join(operation.path);
            match path.symlink_metadata() {
                Err(error)
                    if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {}
                _ => {
                    let text = format!("{} appeared after the plan", operation.path);
                    return Err(io::Error::other(text));
                }
            }
        }
    }
    created.file(&folder.join(MANIFEST), &manifest(&entries)?, 0o644)?;
    Ok(entries)
}

fn manifest(entries: &[Entry]) -> io::Result<Vec<u8>> {
    #[derive(Serialize)]
    struct Manifest<'a> {
        schema: &'static str,
        files: &'a [Entry],
    }
    let mut bytes = serde_json::to_vec_pretty(&Manifest {
        schema: "mir.renewed@1",
        files: entries,
    })
    .map_err(io::Error::other)?;
    bytes.push(b'\n');
    Ok(bytes)
}

impl Backup {
    /// The folder of the copies, relative to the project.
    pub fn folder(&self) -> &str {
        &self.folder
    }

    /// Writes into the manifest what happened to each file: `applied` operations were done.
    pub fn finish(&mut self, conversion: &Conversion, applied: usize) -> io::Result<()> {
        for entry in &mut self.entries {
            if entry.operation < applied {
                entry.happened = match conversion.operations[entry.operation].op {
                    "delete" => "deleted",
                    _ => "rewritten",
                };
            }
        }
        let folder = self.root.join(&self.folder);
        let mut staged = StagedFile::create(&self.root, &folder.join(".manifest.tmp"))?;
        staged.file.write_all(&manifest(&self.entries)?)?;
        adoption_fs::set_mode(&staged.file, 0o644)?;
        staged.file.sync_all()?;
        staged
            .publish(&self.root, &folder.join(MANIFEST))
            .map(|_| ())
    }
}

/// Whether the renewed plan no longer holds this refusal of the plan without a renewal.
pub(super) fn solves(renewed: &Conversion, refusal: &Refusal) -> bool {
    !renewed
        .refusals
        .iter()
        .any(|left| left.code == refusal.code && left.path == refusal.path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn delete(path: &'static str, bytes: &[u8]) -> ConversionOperation {
        ConversionOperation {
            op: "delete",
            path,
            sha256: Some(sha256(bytes)),
            bytes: None,
            preimage: None,
        }
    }

    #[test]
    fn a_backup_that_stops_in_the_middle_leaves_nothing_behind() {
        let tree = tempfile::tempdir().unwrap();
        let root = tree.path();
        std::fs::create_dir_all(root.join(".claude/hooks/_lib")).unwrap();
        std::fs::write(root.join(GUARD_SCRIPT), "guard").unwrap();
        std::fs::write(root.join(".claude/hooks/_lib/run-python.sh"), "now").unwrap();
        let mut conversion = Conversion {
            state: "convertible",
            operations: vec![
                delete(GUARD_SCRIPT, b"guard"),
                delete(".claude/hooks/_lib/run-python.sh", b"before"),
            ],
            refusals: Vec::new(),
            notes: Vec::new(),
            renewal: Some(Renewal::default()),
        };
        let error = save(root, &conversion, "one").err().unwrap();
        assert!(error.to_string().contains("run-python.sh changed"));
        assert!(!root.join(STATE).exists());

        conversion.operations[1] = ConversionOperation {
            op: "write",
            path: "HARNESS.md",
            sha256: Some(sha256(b"new")),
            bytes: Some(b"new".to_vec()),
            preimage: None,
        };
        std::fs::write(root.join("HARNESS.md"), "own").unwrap();
        let error = save(root, &conversion, "one").err().unwrap();
        assert!(error.to_string().contains("HARNESS.md appeared"));
        assert!(!root.join(STATE).exists());

        conversion.operations.pop();
        save(root, &conversion, "one").ok().unwrap();
        let again = save(root, &conversion, "one").err().unwrap();
        assert_eq!(again.kind(), ErrorKind::AlreadyExists);
        assert!(root.join(FOLDER).join("one").join(GUARD_SCRIPT).exists());
    }
}
