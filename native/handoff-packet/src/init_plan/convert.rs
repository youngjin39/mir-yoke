use super::kit_record::{Form, KitRecord, RecordRefusal};
use super::registrations::{self, Edit, JOBS, Job};
use super::{
    Conversion, ConversionNote, ConversionOperation, DECLARATION, DELIVERY_SETTINGS, InitPlan, KIT,
    KIT_DIGESTS, LOCAL_SETTINGS, ManagedCopy, Refusal, WRAPPER, duplicate_delivery,
};
use crate::digest::sha256;
use crate::plugin_declaration::{PluginDeclaration, render_plugin_declaration};
use serde_json::Value;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

pub(super) const CENTRAL: &[u8] =
    include_bytes!("../../../../recipes/project-agent-kit/central/harness/project-hooks.json");
const ACCOUNT_WRAPPER: &[u8] =
    include_bytes!("../../../../recipes/project-agent-kit/central/scripts/mir.sh");
const STOCK_WRAPPER: &[u8] = include_bytes!("../../../../templates/common-harness/scripts/mir.sh");
const ADOPTION_DIGESTS: &str = include_str!("../../data/adoption-hook-digests.tsv");
// The registration editor and plugin declaration use this same job order.
pub(super) const ADOPTION_SCRIPTS: [&str; JOBS.len()] = [
    ".claude/hooks/pre-compact.sh",
    ".claude/hooks/post-compact.sh",
    ".claude/hooks/compact-resume.sh",
    ".claude/hooks/mir-stop.sh",
    ".claude/hooks/stop-failure-audit.sh",
    ".claude/hooks/user-prompt-submit.sh",
    ".claude/hooks/session-end.sh",
    ".claude/hooks/post-edit-check.sh",
    ".claude/hooks/post-edit-self-ingest.sh",
];
const RENDERINGS: &str = include_str!("../../data/kit-renderings.tsv");
pub(super) const MAX_BYTES: u64 = 1_048_576;
const MAX_FILES: usize = 2_000;
const IGNORE: &str = ".gitignore";
const HANDOFF: &str = "tasks/handoffs/session-handoff-LATEST.md";
const COPIES: &[&str] = &[
    "scripts/render-hook-configs.py",
    ".claude/hooks/_lib/invocation_log.sh",
    ".claude/hooks/_lib/run-python.sh",
    ".claude/hooks/pre-compact.sh",
    ".claude/hooks/post-compact.sh",
    ".claude/hooks/compact-resume.sh",
];
pub(super) const GENERATED: &[&str] = &[".claude/settings.json", ".codex/hooks.json"];
const PRUNES: &[&str] = &[".claude/hooks/_lib", ".claude/hooks", ".codex", ".claude"];

impl Refusal {
    fn at(code: &'static str, path: &Path) -> Self {
        Self {
            code,
            path: Some(display_path(path)),
            detail: None,
        }
    }
}

type Checked<T> = Result<Option<T>, Refusal>;

pub(super) fn convert(
    root: &Path,
    record: Checked<Vec<u8>>,
    kit_marker_present: bool,
    declaration: Checked<Vec<u8>>,
    except: &[&str],
    console_available: bool,
    plan: &mut InitPlan,
) -> Conversion {
    let declared = plan.declared.as_ref();
    let managed = &mut plan.managed;
    let mut result = Conversion {
        state: "convertible",
        operations: Vec::new(),
        refusals: Vec::new(),
        notes: Vec::new(),
    };
    let except_differs = !except.is_empty()
        && !matches!(declaration, Ok(None))
        && !declared.is_some_and(|declaration| {
            declaration
                .jobs
                .iter()
                .all(|entry| entry.served != except.contains(&entry.job))
        });
    match record {
        Ok(None) => plan_opt_in(root, declaration, declared, except, &mut result, managed),
        Err(refusal) if !kit_marker_present => {
            result.refuse(refusal);
            plan_opt_in(root, declaration, declared, except, &mut result, managed);
        }
        record => plan_kit_conversion(
            root,
            record,
            declaration,
            declared,
            except,
            console_available,
            &mut result,
        ),
    }
    if except_differs {
        result.refuse(Refusal::at("except-differs", Path::new(DECLARATION)));
    }
    if !result.refusals.is_empty() {
        result.state = "refused";
        result.operations.clear();
    } else if result.operations.is_empty() {
        result.state = "converted";
    }
    result
}

fn plan_opt_in(
    root: &Path,
    declaration: Checked<Vec<u8>>,
    declared: Option<&PluginDeclaration>,
    except: &[&str],
    result: &mut Conversion,
    managed: &mut Vec<ManagedCopy>,
) {
    let proposed_bytes = (!except.is_empty() && matches!(declaration, Ok(None)))
        .then(|| render_plugin_declaration(except));
    let proposed = proposed_bytes.as_deref().and_then(PluginDeclaration::parse);
    let served = declared.or(proposed.as_ref());
    // A project that already holds its declaration keeps the earlier rule: a local registration
    // this route cannot remove is attention in the plan, not a refusal.
    let declares =
        declared.is_none() && !matches!(&declaration, Ok(Some(bytes)) if bytes == CENTRAL);
    let (deletes, deleted_jobs) = plan_adoption_scripts(root, served, result, managed);
    plan_adoption_registrations(root, served, declares, result);

    match opt_in_directory(root, "harness") {
        Ok(None) => result.add_operation("mkdir", "harness", None),
        Ok(Some(())) => {}
        Err(refusal) => result.refuse(refusal),
    }
    if declares {
        match declaration {
            Ok(None) => result.add_write(
                DECLARATION,
                proposed_bytes.unwrap_or_else(|| CENTRAL.to_vec()),
                None,
            ),
            Ok(Some(_)) => {
                result.refuse(Refusal::at("declaration-changed", Path::new(DECLARATION)))
            }
            Err(refusal) => result.refuse(refusal),
        }
    }
    match read_file(root, Path::new(IGNORE)) {
        Ok(None) => result.add_write(IGNORE, b".mir/\n".to_vec(), None),
        Ok(Some(bytes)) => {
            let ignores_runtime = bytes.split(|&byte| byte == b'\n').any(|line| {
                std::str::from_utf8(line).is_ok_and(|line| {
                    let line = line.trim_end();
                    let line = line.strip_prefix('/').unwrap_or(line);
                    matches!(
                        line,
                        ".mir" | ".mir/" | ".mir/*" | ".mir/runtime" | ".mir/runtime/"
                    )
                })
            });
            if !ignores_runtime {
                result.add_note("ignore-missing", IGNORE);
            }
        }
        Err(refusal) => result.refuse(refusal),
    }
    for directory in ["tasks", "tasks/handoffs"] {
        result.checked(opt_in_directory(root, directory));
    }
    if let Some(bytes) = result.checked(read_file(root, Path::new(HANDOFF))) {
        match std::str::from_utf8(&bytes) {
            Ok(text)
                if !text.contains("<!-- mir:runtime-snapshot:begin -->")
                    || !text.contains("<!-- mir:runtime-snapshot:end -->") =>
            {
                result.add_note("handoff-snapshot", HANDOFF);
            }
            Ok(_) => {}
            Err(_) => result.refuse(Refusal::at("unreadable", Path::new(HANDOFF))),
        }
    }
    result.operations.extend(deletes);
    if !deleted_jobs.is_empty() {
        scan_references(root, result, &deleted_jobs);
    }
}

fn plan_adoption_scripts(
    root: &Path,
    declaration: Option<&PluginDeclaration>,
    result: &mut Conversion,
    managed: &mut Vec<ManagedCopy>,
) -> (Vec<ConversionOperation>, Vec<&'static Job>) {
    let mut deletes = Vec::new();
    let mut deleted_jobs = Vec::new();
    for (job, path) in JOBS.iter().zip(ADOPTION_SCRIPTS) {
        if declaration.is_some_and(|declaration| !declaration.serves(job.name)) {
            continue;
        }
        let digest = match read_file(root, Path::new(path)) {
            Ok(None) => continue,
            Ok(Some(bytes)) => Some(sha256(&bytes)),
            Err(_) => None,
        };
        let state = if let Some(digest) = digest
            && indexed(ADOPTION_DIGESTS, path, &digest)
        {
            deletes.push(ConversionOperation {
                op: "delete",
                path,
                sha256: Some(digest),
                bytes: None,
                preimage: None,
            });
            deleted_jobs.push(job);
            "shipped"
        } else {
            let mut refusal = Refusal::at("copy-changed", Path::new(path));
            refusal.detail = Some(job.name.into());
            result.refuse(refusal);
            "changed"
        };
        managed.push(ManagedCopy { path, state });
    }
    (deletes, deleted_jobs)
}

fn plan_adoption_registrations(
    root: &Path,
    declaration: Option<&PluginDeclaration>,
    declares: bool,
    result: &mut Conversion,
) {
    let jobs: Vec<_> = JOBS
        .iter()
        .filter(|job| declaration.is_none_or(|declaration| declaration.serves(job.name)))
        .map(|job| job.name)
        .collect();
    if jobs.is_empty() {
        return;
    }
    for &path in GENERATED {
        let unreadable = || Refusal::at("registration-unreadable", Path::new(path));
        let bytes = match read_file(root, Path::new(path)) {
            Ok(None) => continue,
            Ok(Some(bytes)) => bytes,
            Err(_) => {
                result.refuse(unreadable());
                continue;
            }
        };
        let edit = match jobs.as_slice() {
            [job] => registrations::remove(&bytes, job),
            _ => registrations::remove_many(&bytes, &jobs),
        };
        match edit {
            Edit::None(_) => {}
            Edit::Removed { .. } if is_generated(&bytes) => {
                result.refuse(Refusal::at("registration-generated", Path::new(path)));
            }
            Edit::Removed { bytes: edited, .. } => {
                result.add_write(path, edited, Some(sha256(&bytes)));
            }
            Edit::Unproved(unproved) => {
                let unproved: std::collections::BTreeSet<_> =
                    unproved.into_iter().map(|item| item.position.job).collect();
                for job in unproved {
                    let mut refusal = Refusal::at("registration-unproved", Path::new(path));
                    refusal.detail = Some(job.into());
                    result.refuse(refusal);
                }
            }
            // A document no editor can read delivers nothing, as before this route edited
            // documents; it blocks only when its text names a script of a served job.
            Edit::Refused(_) => {
                let text = String::from_utf8_lossy(&bytes);
                let named = |job: &&Job| text.lines().any(|line| job.named_by(line));
                if JOBS
                    .iter()
                    .filter(|job| jobs.contains(&job.name))
                    .any(|job| named(&job))
                {
                    result.refuse(unreadable());
                }
            }
        }
    }
    if declares {
        result.refuse_duplicate_delivery(root, DELIVERY_SETTINGS, declaration);
    }
}

fn is_generated(bytes: &[u8]) -> bool {
    let Ok(value) = serde_json::from_slice::<Value>(bytes) else {
        return false;
    };
    let banner = |value: &Value| {
        value
            .as_str()
            .is_some_and(|text| text.starts_with("GENERATED FILE: edit "))
    };
    value.get("generated_by").is_some()
        || value.get("description").is_some_and(banner)
        || value
            .get("//")
            .and_then(Value::as_array)
            .is_some_and(|notes| notes.iter().any(banner))
}

fn opt_in_directory(root: &Path, relative: &str) -> Checked<()> {
    let path = Path::new(relative);
    if check_path(root, path, true)?.is_none() {
        return Ok(None);
    }
    root.join(path)
        .read_dir()
        .map(|_| Some(()))
        .map_err(|_| Refusal::at("unreadable", path))
}

fn plan_kit_conversion(
    root: &Path,
    record: Checked<Vec<u8>>,
    declaration: Checked<Vec<u8>>,
    declared: Option<&PluginDeclaration>,
    except: &[&str],
    console_available: bool,
    result: &mut Conversion,
) {
    let mut local_record = false;
    if let Some(bytes) = result.checked(record) {
        match KitRecord::read(&bytes).and_then(|record| {
            local_record = record.form == Form::Local;
            let revision_record = (record.form != Form::Account).then_some(bytes.as_slice());
            record
                .into_account()
                .map(|rewritten| (revision_record, rewritten))
        }) {
            Ok((revision_record, rewritten)) => {
                // Write the wrapper first so a failed wrapper write preserves the record.
                match kit_wrapper_preimage(root, revision_record, console_available) {
                    Ok(preimage) => {
                        if let Some(digest) = preimage {
                            result.add_write(WRAPPER, ACCOUNT_WRAPPER.to_vec(), Some(digest));
                        }
                        if let Some(rewritten) = rewritten {
                            result.add_write(KIT, rewritten, Some(sha256(&bytes)));
                        }
                    }
                    Err(refusal) => result.refuse(refusal),
                }
            }
            Err(reason) => result.refuse(Refusal {
                code: "record",
                path: None,
                detail: Some(record_detail(reason)),
            }),
        }
    }
    match declaration {
        Ok(Some(bytes)) if bytes == CENTRAL || declared.is_some() => {}
        Ok(Some(bytes)) if !indexed(KIT_DIGESTS, DECLARATION, &sha256(&bytes)) => {
            result.refusals.push(Refusal {
                code: "declaration-changed",
                path: None,
                detail: None,
            });
        }
        Ok(bytes) => result.add_write(DECLARATION, CENTRAL.to_vec(), bytes.as_deref().map(sha256)),
        Err(refusal) => result.refuse(refusal),
    }
    for (paths, index, code) in [
        (COPIES, KIT_DIGESTS, "copy-changed"),
        (GENERATED, RENDERINGS, "generated-changed"),
    ] {
        for &path in paths {
            if let Some(bytes) = result.checked(read_file(root, Path::new(path))) {
                let digest = sha256(&bytes);
                if indexed(index, path, &digest) {
                    result.add_operation("delete", path, Some(digest));
                } else {
                    result.refusals.push(Refusal::at(code, Path::new(path)));
                }
            }
        }
    }
    for &path in PRUNES {
        if let Some(entries) = result.checked(directory(root, Path::new(path)))
            && entries.iter().all(|entry| {
                result
                    .operations
                    .iter()
                    .any(|operation| operation.op != "write" && entry == Path::new(operation.path))
            })
        {
            result.add_operation("prune", path, None);
        }
    }
    if (local_record
        || result
            .operations
            .iter()
            .any(|operation| !matches!(operation.path, WRAPPER | KIT)))
        && (!except.is_empty()
            || declared
                .is_some_and(|declaration| !declaration.jobs.iter().all(|entry| entry.served)))
    {
        result.refuse(Refusal::at("declaration-jobs", Path::new(DECLARATION)));
    }
    result.refuse_duplicate_delivery(root, &[LOCAL_SETTINGS], declared);
    scan_references(root, result, &[]);
}

fn kit_wrapper_preimage(
    root: &Path,
    revision_record: Option<&[u8]>,
    console_available: bool,
) -> Result<Option<String>, Refusal> {
    let path = Path::new(WRAPPER);
    let bytes = read_file(root, path)?.ok_or_else(|| Refusal::at("copy-changed", path))?;
    if bytes == ACCOUNT_WRAPPER {
        return Ok(None);
    }
    let digest = sha256(&bytes);
    if !indexed(KIT_DIGESTS, WRAPPER, &digest)
        && !revision_record.is_some_and(|record| matches_rendered_wrapper(&bytes, record))
    {
        return Err(Refusal::at("copy-changed", path));
    }
    if !console_available {
        return Err(Refusal::at("console-unavailable", path));
    }
    Ok(Some(digest))
}

fn matches_rendered_wrapper(bytes: &[u8], record: &[u8]) -> bool {
    #[derive(serde::Deserialize)]
    struct RevisionRecord {
        provider: RevisionProvider,
    }

    #[derive(serde::Deserialize)]
    struct RevisionProvider {
        revision: String,
    }

    let Ok(wrapper) = std::str::from_utf8(bytes) else {
        return false;
    };
    if !wrapper.ends_with('\n') || wrapper.contains('\r') {
        return false;
    }
    let Ok(record) = serde_json::from_slice::<RevisionRecord>(record) else {
        return false;
    };
    let revision = record.provider.revision;
    if !matches!(revision.len(), 40 | 64)
        || !revision
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    {
        return false;
    }
    let Ok(template) = std::str::from_utf8(STOCK_WRAPPER) else {
        return false;
    };
    let template = template.replace("{{MIR_YOKE_REVISION}}", &revision);
    let mut actual = wrapper.lines();
    let mut expected = template.lines();
    if actual.next() != expected.next() {
        return false;
    }
    // Matching stock commands close their quotes on each line. Rejecting trailing
    // backslashes prevents line continuations, so skipped comments are outside commands.
    if actual.clone().any(|line| line.ends_with('\\')) {
        return false;
    }
    let executable = |line: &&str| {
        let content = line.trim_start_matches([' ', '\t']);
        !content.is_empty() && !content.starts_with('#')
    };
    actual.filter(executable).eq(expected.filter(executable))
}

fn record_detail(reason: RecordRefusal) -> String {
    match reason {
        RecordRefusal::Size => "size".into(),
        RecordRefusal::Utf8 => "utf8".into(),
        RecordRefusal::Json => "json".into(),
        RecordRefusal::DuplicateKey(scope) => format!("duplicate-key {scope}"),
        RecordRefusal::Format => "format".into(),
        RecordRefusal::Content(member) => format!("content {member}"),
        RecordRefusal::Version => "version".into(),
    }
}

impl Conversion {
    fn refuse(&mut self, refusal: Refusal) {
        if !self.refusals.contains(&refusal) {
            self.refusals.push(refusal);
        }
    }

    fn refuse_duplicate_delivery(
        &mut self,
        root: &Path,
        paths: &[&'static str],
        declaration: Option<&PluginDeclaration>,
    ) {
        for attention in duplicate_delivery(root, paths, declaration, &self.operations) {
            self.refuse(Refusal {
                code: attention.kind,
                path: Some(attention.path.into()),
                detail: Some(attention.event.into()),
            });
        }
    }

    fn add_note(&mut self, kind: &'static str, path: &str) {
        self.notes.push(ConversionNote {
            kind,
            path: Some(path.into()),
            line: None,
        });
    }

    fn checked<T>(&mut self, result: Checked<T>) -> Option<T> {
        result.unwrap_or_else(|refusal| {
            self.refuse(refusal);
            None
        })
    }

    fn add_write(&mut self, path: &'static str, bytes: Vec<u8>, preimage: Option<String>) {
        self.operations.push(ConversionOperation {
            op: "write",
            path,
            sha256: Some(sha256(&bytes)),
            bytes: Some(bytes),
            preimage,
        });
    }

    fn add_operation(&mut self, op: &'static str, path: &'static str, sha256: Option<String>) {
        self.operations.push(ConversionOperation {
            op,
            path,
            sha256,
            bytes: None,
            preimage: None,
        });
    }
}

fn indexed(index: &str, path: &str, digest: &str) -> bool {
    index
        .lines()
        .any(|line| line.split_once('\t') == Some((path, digest)))
}

fn display_path(path: &Path) -> String {
    if path.as_os_str().is_empty() {
        return ".".into();
    }
    path.iter()
        .map(|component| {
            component
                .to_str()
                .map(str::to_owned)
                .unwrap_or_else(|| component.as_encoded_bytes().escape_ascii().to_string())
        })
        .collect::<Vec<_>>()
        .join("/")
}

fn check_path(root: &Path, path: &Path, directory: bool) -> Checked<fs::Metadata> {
    // Strip trailing separators or dots before checking the target root itself.
    let mut resolved: PathBuf = root.components().collect();
    let mut relative = PathBuf::new();
    let mut components = path.components().peekable();
    loop {
        let want_dir = directory || components.peek().is_some();
        let metadata = match fs::symlink_metadata(&resolved) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(Refusal::at("unreadable", &relative)),
        };
        let file_type = metadata.file_type();
        let expected_type = if want_dir {
            file_type.is_dir()
        } else {
            file_type.is_file()
        };
        if file_type.is_symlink() || !expected_type {
            return Err(Refusal::at("linked", &relative));
        }
        let Some(component) = components.next() else {
            return Ok(Some(metadata));
        };
        relative.push(component);
        resolved.push(component);
    }
}

pub(super) fn read_file(root: &Path, path: &Path) -> Checked<Vec<u8>> {
    let Some(metadata) = check_path(root, path, false)? else {
        return Ok(None);
    };
    let bytes = read_bounded(&root.join(path), metadata.len())
        .map_err(|_| Refusal::at("unreadable", path))?
        .ok_or_else(|| Refusal::at("too-large", path))?;
    Ok(Some(bytes))
}

pub(super) fn read_bounded(path: &Path, size: u64) -> io::Result<Option<Vec<u8>>> {
    if size > MAX_BYTES {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)?;
    Ok((bytes.len() as u64 <= MAX_BYTES).then_some(bytes))
}

fn directory(root: &Path, path: &Path) -> Checked<Vec<PathBuf>> {
    if check_path(root, path, true)?.is_none() {
        return Ok(None);
    }
    let mut entries = root
        .join(path)
        .read_dir()
        .and_then(|entries| {
            entries
                .map(|entry| entry.map(|entry| path.join(entry.file_name())))
                .collect::<io::Result<Vec<_>>>()
        })
        .map_err(|_| Refusal::at("unreadable", path))?;
    entries.sort();
    Ok(Some(entries))
}

fn scan_references(root: &Path, result: &mut Conversion, deleted_jobs: &[&Job]) {
    let mut scan = ReferenceScan {
        root,
        result,
        opened: 0,
        deleted_jobs,
    };
    if !deleted_jobs.is_empty() {
        for path in [".claude/hooks", ".claude/hooks/_lib"] {
            scan.visit(Path::new(path), 0, "executable");
        }
        // Never edited by this route, so a registration there would outlive the script.
        scan.read(Path::new(LOCAL_SETTINGS), true);
    }
    for (path, depth, names) in [
        (".githooks", 0, "executable"),
        ("scripts", 0, "executable"),
        ("", 0, "markdown"),
        ("docs", 2, "markdown"),
        (".claude/skills", 2, "skill"),
        (".agents/skills", 2, "skill"),
        (".claude/agents", 0, "markdown"),
    ] {
        scan.visit(Path::new(path), depth, names);
    }
    if scan.opened == MAX_FILES {
        scan.result.notes.push(ConversionNote {
            kind: "scan-limit",
            path: None,
            line: None,
        });
    }
}

struct ReferenceScan<'a> {
    root: &'a Path,
    result: &'a mut Conversion,
    opened: usize,
    deleted_jobs: &'a [&'a Job],
}

impl ReferenceScan<'_> {
    fn visit(&mut self, dir: &Path, depth: usize, names: &str) {
        if self.opened == MAX_FILES {
            return;
        }
        let executable = names == "executable";
        let entries = match directory(self.root, dir) {
            Ok(Some(entries)) => entries,
            Err(refusal) if executable && refusal.code == "unreadable" => {
                self.result.refuse(refusal);
                return;
            }
            _ => return,
        };
        for path in entries {
            if self.opened == MAX_FILES {
                break;
            }
            match fs::symlink_metadata(self.root.join(&path)) {
                Ok(metadata) if metadata.is_dir() && depth > 0 => {
                    self.visit(&path, depth - 1, names)
                }
                Ok(metadata)
                    if metadata.is_file()
                        && metadata.len() <= MAX_BYTES
                        && match names {
                            "executable" => {
                                path != Path::new(COPIES[0])
                                    && (self.deleted_jobs.is_empty()
                                        || !self.result.operations.iter().any(|operation| {
                                            operation.op == "delete"
                                                && Path::new(operation.path) == path
                                        }))
                            }
                            "skill" => path.file_name().is_some_and(|name| name == "SKILL.md"),
                            _ => path.extension().is_some_and(|extension| extension == "md"),
                        } =>
                {
                    self.read(&path, executable)
                }
                Err(_) if executable => self.result.refuse(Refusal::at("unreadable", &path)),
                _ => {}
            }
        }
    }

    fn read(&mut self, path: &Path, executable: bool) {
        self.opened += 1;
        let bytes = match read_file(self.root, path) {
            Ok(Some(bytes)) => bytes,
            Err(refusal) if executable && refusal.code == "unreadable" => {
                self.result.refuse(refusal);
                return;
            }
            _ => return,
        };
        let Ok(text) = std::str::from_utf8(&bytes) else {
            return;
        };
        let matches = text.lines().enumerate().filter_map(|(index, line)| {
            let found = if self.deleted_jobs.is_empty() {
                ["render-hook-configs", "hook_render", "hook_parity"]
                    .into_iter()
                    .chain(COPIES[1..].iter().copied())
                    .chain(GENERATED.iter().copied())
                    .any(|needle| line.contains(needle))
            } else {
                self.deleted_jobs.iter().any(|job| job.named_by(line))
            };
            found.then_some(index + 1)
        });
        for line in matches.take(if executable { 1 } else { 20 }) {
            if executable {
                self.result.refusals.push(Refusal {
                    code: "reference",
                    path: Some(display_path(path)),
                    detail: Some(line.to_string()),
                });
            } else {
                self.result.notes.push(ConversionNote {
                    kind: "reference",
                    path: Some(display_path(path)),
                    line: Some(line),
                });
            }
        }
    }
}
