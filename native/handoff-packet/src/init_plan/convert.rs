use super::guard_copy;
use super::kit_record::{Form, KitRecord, RecordRefusal};
use super::registrations::{self, Edit, GUARD, JOBS, Job, SIDE};
use super::renew::{self, Renewal};
use super::wrapper::{self, published};
use super::{
    Conversion, ConversionNote, ConversionOperation, DECLARATION, DELIVERY_SETTINGS, InitPlan, KIT,
    KIT_DIGESTS, LOCAL_SETTINGS, ManagedCopy, PRE_MERGE_SCRIPT, Refusal, SESSION_START_SCRIPT,
    WRAPPER, duplicate_delivery,
};
use crate::digest::sha256;
use crate::plugin_declaration::{PluginDeclaration, SIDE_JOBS, render_plugin_declaration};
use serde_json::Value;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

pub(super) const CENTRAL: &[u8] =
    include_bytes!("../../../../recipes/project-agent-kit/central/harness/project-hooks.json");
const ACCOUNT_WRAPPER: &[u8] =
    include_bytes!("../../../../recipes/project-agent-kit/central/scripts/mir.sh");
const STOCK_WRAPPER: &[u8] = include_bytes!("../../../../templates/common-harness/scripts/mir.sh");
/// The renderer that a renewal puts in the place of a changed one.
const RENDERER: &[u8] =
    include_bytes!("../../../../templates/common-harness/scripts/render-hook-configs.py");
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
/// The scripts of `SIDE`, in its order.
const SIDE_SCRIPTS: [&str; SIDE.len()] = [SESSION_START_SCRIPT, PRE_MERGE_SCRIPT];
const RENDERINGS: &str = include_str!("../../data/kit-renderings.tsv");
pub(super) const MAX_BYTES: u64 = 1_048_576;
const MAX_FILES: usize = 2_000;
const IGNORE: &str = ".gitignore";
const HANDOFF: &str = "tasks/handoffs/session-handoff-LATEST.md";
pub(super) const COPIES: &[&str] = &[
    "scripts/render-hook-configs.py",
    ".claude/hooks/_lib/invocation_log.sh",
    ".claude/hooks/_lib/run-python.sh",
    ".claude/hooks/pre-compact.sh",
    ".claude/hooks/post-compact.sh",
    ".claude/hooks/compact-resume.sh",
];
pub(super) const GENERATED: &[&str] = &[".claude/settings.json", ".codex/hooks.json"];
const PRUNES: &[&str] = &[
    ".claude/hooks/_lib",
    ".claude/hooks/lib",
    ".claude/hooks",
    ".codex",
    ".claude",
];
// The places the job-reference scan walks besides the hook folders: folder, depth, file kind.
pub(super) const SCANNED: [(&str, usize, &str); 8] = [
    (".githooks", 0, "executable"),
    ("scripts", 0, "executable"),
    // A partial Kit also checks the tests that call the retained renderer.
    ("tests", 0, "executable"),
    ("", 0, "markdown"),
    ("docs", 2, "markdown"),
    (".claude/skills", 2, "skill"),
    (".agents/skills", 2, "skill"),
    (".claude/agents", 0, "markdown"),
];
// The Kit copies serve only these jobs; a partial Kit keeps them local.
const COMPACT: [&str; 3] = ["pre-compact", "post-compact", "compact-resume"];
const LOCAL_DEFINITION: &str = "harness/local-hooks.json";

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

// `guard` holds the caller's extra index when the guard is served after conversion.
#[allow(clippy::too_many_arguments)]
pub(super) fn convert(
    root: &Path,
    provider: bool,
    record: Checked<Vec<u8>>,
    kit_marker_present: bool,
    declaration: Checked<Vec<u8>>,
    except: &[&str],
    console_available: bool,
    guard: Checked<&str>,
    renewal: Option<Renewal>,
    plan: &mut InitPlan,
) -> Conversion {
    let keep_wrapper = plan.keep_wrapper;
    let declared = plan.declared.as_ref();
    let mut result = Conversion {
        state: "convertible",
        operations: Vec::new(),
        refusals: Vec::new(),
        notes: Vec::new(),
        renewal,
    };
    // Side jobs compare one way: one the command line names must not be served.
    let except_differs = !except.is_empty()
        && !matches!(declaration, Ok(None))
        && !declared.is_some_and(|declaration| {
            declaration
                .jobs
                .iter()
                .all(|entry| entry.served != except.contains(&entry.job))
                && !SIDE_JOBS
                    .into_iter()
                    .any(|job| except.contains(&job) && declaration.serves_side(job))
        });
    let mut moves_legacy = false;
    let guard = result.checked(guard);
    // Only the partial Kit route keeps a project's own console wrapper.
    if keep_wrapper && (matches!(record, Ok(None)) || (record.is_err() && !kit_marker_present)) {
        result.refuse(console_differs());
    }
    match record {
        Ok(None) => plan_opt_in(
            root,
            declaration,
            provider,
            except,
            guard,
            &mut result,
            plan,
        ),
        Err(refusal) if !kit_marker_present => {
            result.refuse(refusal);
            plan_opt_in(
                root,
                declaration,
                provider,
                except,
                guard,
                &mut result,
                plan,
            );
        }
        record => {
            moves_legacy = plan_kit_conversion(
                root,
                record,
                declaration,
                declared,
                except,
                console_available,
                keep_wrapper,
                provider,
                guard,
                &mut result,
            )
        }
    }
    // The legacy definition a Kit plan moves away or replaces is not a declaration that differs.
    if except_differs && !moves_legacy {
        result.refuse(Refusal::at("except-differs", Path::new(DECLARATION)));
    }
    if console_available {
        wrapper::replace_launcher(root, &mut result);
    }
    if plan.wrapper_for_windows && !result.notes.iter().any(|note| note.kind == "wrapper-kept") {
        wrapper::settle_for_windows(root, &mut result);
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
    provider: bool,
    except: &[&str],
    guard: Option<&str>,
    result: &mut Conversion,
    plan: &mut InitPlan,
) {
    let declared = plan.declared.as_ref();
    let proposed_bytes = (!except.is_empty() && matches!(declaration, Ok(None)))
        .then(|| render_plugin_declaration(except));
    let proposed = proposed_bytes.as_deref().and_then(PluginDeclaration::parse);
    let served = declared.or(proposed.as_ref());
    // A project that already holds its declaration keeps the earlier rule: a local registration
    // this route cannot remove is attention in the plan, not a refusal.
    let declares =
        declared.is_none() && !matches!(&declaration, Ok(Some(bytes)) if bytes == CENTRAL);
    let (mut deletes, mut deleted_jobs) = if provider {
        (Vec::new(), Vec::new())
    } else {
        plan_adoption_scripts(root, served, result, &mut plan.managed)
    };
    plan_side_scripts(root, &mut deletes, &mut deleted_jobs, result);
    // A served guard whose script either index holds goes with its registrations; once its
    // script is gone, the registrations the editor proves and its helpers go too.
    let copy = guard.and_then(|extra| Some((extra, guard_copy::plan_delete(root, extra, result)?)));
    let removal = match &copy {
        Some((_, Some(_))) => GuardRemoval::Required,
        Some((_, None)) => GuardRemoval::Optional,
        None => GuardRemoval::No,
    };
    let first_edit = result.operations.len();
    plan_adoption_registrations(root, served, declares, removal, result);
    // Use the same registration proof for sources, but never remove the provider's files.
    if let Some((extra, delete)) = copy.filter(|_| !provider) {
        if delete.is_some() {
            deleted_jobs.push(&GUARD);
        }
        guard_copy::plan_copy(root, extra, delete, &[], true, &mut deletes, result);
    }
    // Every edit that removes a registration and every delete come after `mkdir harness` and
    // the declaration write, so each prefix of the plan leaves the local guard registered or a
    // declaration that serves the plugin's guard.
    let edits: Vec<_> = result.operations.drain(first_edit..).collect();

    match opt_in_directory(root, "harness") {
        Ok(None) => result.add_operation("mkdir", "harness", None),
        Ok(Some(())) => {}
        Err(refusal) => result.refuse(refusal),
    }
    if declares {
        match declaration {
            Ok(None) => {
                // An older form that a renewal set aside is replaced.
                let older = result.renewal.as_ref().and_then(|r| r.declaration.clone());
                let bytes = proposed_bytes.unwrap_or_else(|| CENTRAL.to_vec());
                result.add_write(DECLARATION, bytes, older)
            }
            Ok(Some(_)) => {
                result.refuse(Refusal::at("declaration-changed", Path::new(DECLARATION)))
            }
            Err(refusal) => result.refuse(refusal),
        }
    }
    result.operations.extend(edits);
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
        scan_references(root, result, &deleted_jobs, false, &[]);
    }
}

/// A renewal also deletes the scripts of the served side jobs in `SIDE`. No index lists their
/// versions, so every regular file at the path counts as Mir's.
fn plan_side_scripts(
    root: &Path,
    deletes: &mut Vec<ConversionOperation>,
    deleted_jobs: &mut Vec<&'static Job>,
    result: &mut Conversion,
) {
    for (job, path) in SIDE.iter().zip(SIDE_SCRIPTS) {
        if !result.renews_side(job.name) {
            continue;
        }
        match read_file(root, Path::new(path)) {
            Ok(None) => {}
            Ok(Some(bytes)) => {
                if let Some(renewal) = &mut result.renewal {
                    renewal.unlisted.insert(path);
                }
                deletes.push(ConversionOperation {
                    op: "delete",
                    path,
                    sha256: Some(sha256(&bytes)),
                    bytes: None,
                    preimage: None,
                });
                deleted_jobs.push(job);
            }
            Err(_) => {
                let mut refusal = Refusal::at("copy-changed", Path::new(path));
                refusal.detail = Some(job.name.into());
                result.refuse(refusal);
            }
        }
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
        let bytes = match read_file(root, Path::new(path)) {
            Ok(None) => continue,
            bytes => bytes.ok().flatten(),
        };
        let shipped = bytes
            .as_deref()
            .is_some_and(|bytes| indexed(ADOPTION_DIGESTS, path, &published(bytes)));
        if let Some(bytes) = bytes
            && (shipped || result.renews_copy(path))
        {
            deletes.push(ConversionOperation {
                op: "delete",
                path,
                sha256: Some(sha256(&bytes)),
                bytes: None,
                preimage: None,
            });
            deleted_jobs.push(job);
        } else {
            let mut refusal = Refusal::at("copy-changed", Path::new(path));
            refusal.detail = Some(job.name.into());
            result.refuse(refusal);
        }
        let state = if shipped { "shipped" } else { "changed" };
        managed.push(ManagedCopy { path, state });
    }
    (deletes, deleted_jobs)
}

// Whether the registration edits also remove the guard's: required while its script goes;
// optional once the script is gone, where only a proven edit of a document that is no generator
// output removes them and any other document is read as without the guard.
#[derive(Clone, Copy, PartialEq)]
enum GuardRemoval {
    No,
    Required,
    Optional,
}

fn plan_adoption_registrations(
    root: &Path,
    declaration: Option<&PluginDeclaration>,
    declares: bool,
    guard: GuardRemoval,
    result: &mut Conversion,
) {
    let jobs: Vec<_> = JOBS
        .iter()
        .filter(|job| declaration.is_none_or(|declaration| declaration.serves(job.name)))
        .map(|job| job.name)
        .chain((SIDE.iter().map(|job| job.name)).filter(|job| result.renews_side(job)))
        .collect();
    if jobs.is_empty() && guard == GuardRemoval::No {
        return;
    }
    remove_registrations(root, GENERATED, &jobs, guard, result);
    if declares {
        result.refuse_duplicate_delivery(root, DELIVERY_SETTINGS, declaration);
    }
}

fn remove_registrations(
    root: &Path,
    paths: &[&'static str],
    served: &[&'static str],
    guard: GuardRemoval,
    result: &mut Conversion,
) {
    let with_guard: Vec<_> = served
        .iter()
        .copied()
        .chain((guard != GuardRemoval::No).then_some(GUARD.name))
        .collect();
    for &path in paths {
        let unreadable = || Refusal::at("registration-unreadable", Path::new(path));
        let bytes = match read_file(root, Path::new(path)) {
            Ok(None) => continue,
            Ok(Some(bytes)) => bytes,
            Err(_) => {
                result.refuse(unreadable());
                continue;
            }
        };
        let remove = |jobs: &[&str]| match jobs {
            _ if result.renewal.is_some() => registrations::renew_many(&bytes, jobs),
            [job] => registrations::remove(&bytes, job),
            _ => registrations::remove_many(&bytes, jobs),
        };
        let mut jobs = with_guard.as_slice();
        let mut edit = remove(jobs);
        if guard == GuardRemoval::Optional
            && !matches!(&edit, Edit::Removed { .. } if !is_generated(&bytes))
        {
            jobs = served;
            edit = remove(jobs);
        }
        match edit {
            Edit::None(_) => {}
            Edit::Removed { .. } if is_generated(&bytes) => {
                result.refuse(Refusal::at("registration-generated", Path::new(path)));
            }
            Edit::Removed {
                bytes: edited,
                removed,
            } => {
                // The shared guard serves one event fewer than a guard of the project.
                if let Some(renewal) = &mut result.renewal
                    && removed.iter().any(|item| {
                        item.position.job == GUARD.name
                            && !registrations::GUARD_SERVED_EVENTS
                                .contains(&item.position.event.as_str())
                    })
                {
                    renewal.unserved.insert(path);
                }
                result.add_write(path, edited, Some(sha256(&bytes)));
            }
            Edit::Unproved(unproved) => {
                let renews = result.renewal.is_some();
                let unproved: std::collections::BTreeSet<_> = unproved
                    .into_iter()
                    .map(|item| match item.position {
                        position if renews => {
                            format!("{} on {}", position.job, renew::event(&position.event))
                        }
                        position => position.job.into(),
                    })
                    .collect();
                for detail in unproved {
                    let mut refusal = Refusal::at("registration-unproved", Path::new(path));
                    refusal.detail = Some(detail);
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
                    .chain([&GUARD])
                    .chain(&SIDE)
                    .filter(|job| jobs.contains(&job.name))
                    .any(|job| named(&job))
                {
                    result.refuse(unreadable());
                }
            }
        }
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

#[allow(clippy::too_many_arguments)]
fn plan_kit_conversion(
    root: &Path,
    record: Checked<Vec<u8>>,
    declaration: Checked<Vec<u8>>,
    declared: Option<&PluginDeclaration>,
    except: &[&str],
    console_available: bool,
    keep_wrapper: bool,
    provider: bool,
    guard: Option<&str>,
    result: &mut Conversion,
) -> bool {
    let record = result.checked(record);
    if let Some(bytes) = &record
        && let text = wrapper::text(bytes, cfg!(windows))
        && let Ok(kit) = KitRecord::read(&text)
        && (kit.form == Form::Partial
            || kit.form == Form::Local && excepts_compact(except, declared))
    {
        return plan_partial_kit(
            root,
            provider,
            kit,
            bytes,
            declaration,
            declared,
            except,
            console_available,
            keep_wrapper,
            guard,
            result,
        );
    }
    if keep_wrapper {
        result.refuse(console_differs());
    }
    let mut local_record = false;
    if let Some(bytes) = record {
        let text = wrapper::text(&bytes, cfg!(windows));
        match KitRecord::read(&text).and_then(|record| {
            local_record = record.form == Form::Local;
            let revision_record = (record.form != Form::Account).then_some(&*text);
            record
                .into_account()
                .map(|rewritten| (revision_record, rewritten))
        }) {
            Ok((revision_record, rewritten)) => {
                // Write the wrapper first so a failed wrapper write preserves the record.
                match kit_wrapper_preimage(root, revision_record, console_available, result) {
                    Ok(preimage) => {
                        if let Some(preimage) = preimage {
                            result.add_wrapper(root, preimage);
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
    // Side jobs may be left to the project here; a plugin job needs the partial route.
    let excepts_plugin_job = JOBS.iter().any(|job| except.contains(&job.name));
    let mut replaces_legacy = false;
    match declaration {
        Ok(Some(bytes)) if bytes == CENTRAL || declared.is_some() => {}
        Ok(Some(bytes))
            if !indexed(KIT_DIGESTS, DECLARATION, &published(&bytes))
                && !result.renews_older(&bytes) =>
        {
            result.refusals.push(Refusal {
                code: "declaration-changed",
                path: None,
                detail: None,
            });
        }
        Ok(bytes) => {
            // An empty exception list keeps the fixed central bytes.
            let written = if except.is_empty() {
                CENTRAL.to_vec()
            } else {
                render_plugin_declaration(except)
            };
            replaces_legacy = bytes.is_some() && !excepts_plugin_job;
            result.add_write(DECLARATION, written, bytes.as_deref().map(sha256));
        }
        Err(refusal) => result.refuse(refusal),
    }
    // Only the renderer is outside the provider's hook sources.
    let copies = if provider { &COPIES[..1] } else { COPIES };
    // What a caller of the project may no longer name.
    let mut removed = [&copies[1..], GENERATED].concat();
    let mut own_settings = false;
    for (paths, index, code) in [
        (copies, KIT_DIGESTS, "copy-changed"),
        (GENERATED, RENDERINGS, "generated-changed"),
    ] {
        for &path in paths {
            if let Some(bytes) = result.checked(read_file(root, Path::new(path))) {
                if indexed(index, path, &published(&bytes))
                    || index == KIT_DIGESTS && result.renews_copy(path)
                {
                    result.add_operation("delete", path, Some(sha256(&bytes)));
                } else if path == GENERATED[0] && registers_nothing(&bytes) {
                    // The project's own file stays in place.
                    own_settings = true;
                    removed.retain(|&name| name != path);
                } else {
                    result.refusals.push(Refusal::at(code, Path::new(path)));
                }
            }
        }
    }
    // After the declaration write and before the prunes, which also take the guard's folders.
    if let Some(extra) = guard {
        plan_kit_guard(root, extra, false, provider, result);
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
        && (excepts_plugin_job
            || declared
                .is_some_and(|declaration| !declaration.jobs.iter().all(|entry| entry.served)))
    {
        result.refuse(Refusal::at("declaration-jobs", Path::new(DECLARATION)));
    }
    result.refuse_duplicate_delivery(root, &[LOCAL_SETTINGS], declared);
    if own_settings {
        // Only a note, because a permission rule may name such a script, too.
        let kept = |path| {
            let mut notes = result.notes.iter();
            notes.any(|note| note.kind == "guard-helper-kept" && note.path.as_deref() == Some(path))
        };
        let deleted = (result.operations.iter())
            .filter(|operation| operation.op == "delete" && !GENERATED.contains(&operation.path))
            .map(|operation| operation.path);
        // A rerun finds no delete any more, so the copies count unless a guard keeps them.
        let copies = copies[1..].iter().copied().filter(|&path| !kept(path));
        let scripts: Vec<_> = copies.chain(deleted).collect();
        ReferenceScan {
            root,
            result,
            opened: 0,
            deleted_jobs: &[],
            legacy: false,
            removed: &scripts,
        }
        .read(Path::new(GENERATED[0]), false);
    }
    scan_references(root, result, &[], false, &removed);
    replaces_legacy
}

// Every rendering has the key `hooks`; settings without it hold only what the project wrote.
fn registers_nothing(settings: &[u8]) -> bool {
    serde_json::from_slice::<serde_json::Map<String, Value>>(settings)
        .is_ok_and(|root| !root.contains_key("hooks"))
}

// The except set of a plan: the command line's, else the declaration's unserved jobs.
fn excepts_compact(except: &[&str], declared: Option<&PluginDeclaration>) -> bool {
    match declared {
        _ if !except.is_empty() => JOBS
            .iter()
            .all(|job| except.contains(&job.name) == COMPACT.contains(&job.name)),
        Some(declaration) => declaration
            .jobs
            .iter()
            .all(|entry| entry.served != COMPACT.contains(&entry.job)),
        None => false,
    }
}

// A partial Kit keeps the compact jobs, their copies and renderer local: the legacy definition
// moves to LOCAL_DEFINITION and the declaration, written last, serves the other jobs.
// Returns whether the legacy definition is being moved.
#[allow(clippy::too_many_arguments)]
fn plan_partial_kit(
    root: &Path,
    provider: bool,
    kit: KitRecord<'_>,
    bytes: &[u8],
    declaration: Checked<Vec<u8>>,
    declared: Option<&PluginDeclaration>,
    except: &[&str],
    console_available: bool,
    keep_wrapper: bool,
    guard: Option<&str>,
    result: &mut Conversion,
) -> bool {
    if !excepts_compact(except, declared) {
        result.refuse(Refusal::at("declaration-jobs", Path::new(DECLARATION)));
        return false;
    }
    // The tool never runs a project's generator, so the retained renderer needs an indexed digest.
    let renderer = Path::new(COPIES[0]);
    match read_file(root, renderer) {
        Ok(Some(bytes)) if indexed(KIT_DIGESTS, COPIES[0], &published(&bytes)) => {
            // An earlier version is no change of the project, and only a renewal replaces it.
            if result.renewal.is_some() && published(&bytes) != sha256(RENDERER) {
                result.add_write(COPIES[0], RENDERER.to_vec(), Some(sha256(&bytes)));
            }
        }
        Ok(bytes) if result.renews_copy(COPIES[0]) => {
            let preimage = bytes.as_deref().map(sha256);
            result.add_write(COPIES[0], RENDERER.to_vec(), preimage);
        }
        _ => result.refuse(Refusal::at("renderer-changed", renderer)),
    }
    let legacy = match declaration {
        Ok(Some(_)) if declared.is_some() => None,
        Ok(Some(bytes))
            if indexed(KIT_DIGESTS, DECLARATION, &published(&bytes))
                || result.renews_older(&bytes) =>
        {
            Some(bytes)
        }
        Ok(_) => {
            result.refuse(Refusal {
                code: "declaration-changed",
                path: None,
                detail: None,
            });
            None
        }
        Err(refusal) => {
            result.refuse(refusal);
            None
        }
    };
    let local_path = Path::new(LOCAL_DEFINITION);
    match (&legacy, result.checked(read_file(root, local_path))) {
        (Some(legacy), None) => result.add_write(LOCAL_DEFINITION, legacy.clone(), None),
        (Some(legacy), Some(local)) if local != *legacy => {
            result.refuse(Refusal::at("copy-changed", local_path))
        }
        (None, None) if declared.is_some() => {
            result.refuse(Refusal::at("copy-changed", local_path))
        }
        _ => {}
    }
    // A wrapper the record names as the project's own, or the operator keeps before the record
    // is written, is only required to exist: no write, digest or console check.
    let own_wrapper = kit.project_console || (keep_wrapper && kit.form == Form::Local);
    if keep_wrapper && kit.form == Form::Partial && !kit.project_console {
        result.refuse(console_differs());
    }
    if own_wrapper {
        result.add_note("wrapper-kept", WRAPPER);
        match read_file(root, Path::new(WRAPPER)) {
            Ok(Some(_)) => {}
            Ok(None) => result.refuse(Refusal::at("copy-changed", Path::new(WRAPPER))),
            Err(refusal) => result.refuse(refusal),
        }
    } else {
        // The wrapper goes before the record: only the form-3 revision proves a rendered wrapper.
        let revision_record = (kit.form == Form::Local).then_some(bytes);
        match kit_wrapper_preimage(root, revision_record, console_available, result) {
            Ok(Some(preimage)) => result.add_wrapper(root, preimage),
            Ok(None) => {}
            Err(refusal) => result.refuse(refusal),
        }
    }
    let rewritten = if own_wrapper {
        kit.into_partial_project()
    } else {
        kit.into_partial()
    };
    match rewritten {
        Ok(Some(rewritten)) => result.add_write(KIT, rewritten, Some(sha256(bytes))),
        Ok(None) => {}
        Err(reason) => result.refuse(Refusal {
            code: "record",
            path: None,
            detail: Some(record_detail(reason)),
        }),
    }
    let moves_legacy = legacy.is_some();
    if let Some(legacy) = legacy {
        // The nine-job part is the compact set; side jobs named with it are written too.
        let bytes = render_plugin_declaration(except);
        result.add_write(DECLARATION, bytes, Some(sha256(&legacy)));
    }
    // After the declaration write; the compact copies and their folders stay with the route.
    if let Some(extra) = guard {
        plan_kit_guard(root, extra, true, provider, result);
    }
    // The retained renderer writes the generated documents; a job the declaration serves must
    // not stay registered there, while the compact jobs it keeps are not duplicates.
    let proposed = PluginDeclaration::parse(&render_plugin_declaration(&COMPACT));
    result.refuse_duplicate_delivery(root, DELIVERY_SETTINGS, proposed.as_ref());
    // The retained tools keep their callers; only the definition path changes meaning, at the
    // declaration write, so its callers are checked until a declaration is in place.
    if declared.is_none() {
        scan_references(root, result, &[], true, &[]);
    }
    moves_legacy
}

// A guard the Kit route's declaration serves gets the opt-in route's copy pass: an indexed copy
// goes with its registrations in the hook documents the route keeps, its helpers and, with
// `prune`, its folders; once the script is gone, what remains of them goes. A guard script that
// stays keeps the Kit helper copies it names. A registration in the local settings document of
// a copy that goes is refused by the reference scan.
fn plan_kit_guard(root: &Path, extra: &str, prune: bool, provider: bool, result: &mut Conversion) {
    let Some(delete) = guard_copy::plan_delete(root, extra, result) else {
        if !provider {
            guard_copy::keep_sourced(root, result);
        }
        return;
    };
    let deleting = delete.is_some();
    let removal = if deleting {
        GuardRemoval::Required
    } else {
        GuardRemoval::Optional
    };
    // A rendered document the stock route deletes or refuses is no document the route keeps.
    let kept: Vec<_> = GENERATED
        .iter()
        .copied()
        .filter(|&path| {
            !result
                .operations
                .iter()
                .any(|operation| operation.path == path)
                && !(result.refusals.iter()).any(|refusal| refusal.path.as_deref() == Some(path))
        })
        .collect();
    remove_registrations(root, &kept, &[], removal, result);
    if provider {
        return;
    }
    let mut deletes = Vec::new();
    guard_copy::plan_copy(root, extra, delete, COPIES, prune, &mut deletes, result);
    result.operations.extend(deletes);
    if deleting {
        scan_references(root, result, &[&GUARD], false, &[]);
    }
}

// The option to keep the project's wrapper does not fit this route or the record.
fn console_differs() -> Refusal {
    Refusal::at("console-differs", Path::new(WRAPPER))
}

/// `None` when a wrapper of the account is in place, else the pre-image of its write.
fn kit_wrapper_preimage(
    root: &Path,
    revision_record: Option<&[u8]>,
    console_available: bool,
    result: &mut Conversion,
) -> Result<Option<Option<String>>, Refusal> {
    let path = Path::new(WRAPPER);
    let bytes = read_file(root, path)?;
    // An earlier one stays: `wrapper::settle_for_windows` renews it where it does not run.
    if (bytes.as_deref()).is_some_and(|bytes| wrapper::is_account(bytes, cfg!(windows))) {
        return Ok(None);
    }
    let digest = bytes.as_deref().map(sha256);
    let shipped = bytes.is_some_and(|bytes| {
        let bytes = wrapper::text(&bytes, cfg!(windows));
        indexed(KIT_DIGESTS, WRAPPER, &sha256(&bytes))
            || revision_record.is_some_and(|record| matches_rendered_wrapper(&bytes, record))
    });
    if !shipped && !result.renews_copy(WRAPPER) {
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
    /// Whether a renewal takes a changed copy at a Mir path; it is then reported as changed.
    pub(super) fn renews_copy(&mut self, path: &'static str) -> bool {
        self.renewal
            .as_mut()
            .map(|renewal| renewal.changed.insert(path))
            .is_some()
    }

    /// Whether a renewal replaces this definition, which is no valid declaration.
    fn renews_older(&mut self, bytes: &[u8]) -> bool {
        renew::older_form(bytes) && self.renews_copy(DECLARATION)
    }

    fn renews_side(&self, job: &str) -> bool {
        self.renewal
            .as_ref()
            .is_some_and(|renewal| renewal.side.contains(&job))
    }

    pub(super) fn add_wrapper(&mut self, root: &Path, preimage: Option<String>) {
        if let Ok(None) = check_path(root, Path::new("scripts"), true) {
            self.add_operation("mkdir", "scripts", None);
        }
        self.add_write(WRAPPER, ACCOUNT_WRAPPER.to_vec(), preimage);
    }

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

    pub(super) fn add_note(&mut self, kind: &'static str, path: &str) {
        self.notes.push(ConversionNote {
            kind,
            path: Some(path.into()),
            line: None,
            detail: None,
        });
    }

    pub(super) fn checked<T>(&mut self, result: Checked<T>) -> Option<T> {
        result.unwrap_or_else(|refusal| {
            self.refuse(refusal);
            None
        })
    }

    pub(super) fn add_write(
        &mut self,
        path: &'static str,
        bytes: Vec<u8>,
        preimage: Option<String>,
    ) {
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

pub(super) fn display_path(path: &Path) -> String {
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

pub(super) fn check_path(root: &Path, path: &Path, directory: bool) -> Checked<fs::Metadata> {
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

pub(super) fn directory(root: &Path, path: &Path) -> Checked<Vec<PathBuf>> {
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

fn scan_references(
    root: &Path,
    result: &mut Conversion,
    deleted_jobs: &[&Job],
    legacy: bool,
    removed: &[&str],
) {
    let mut scan = ReferenceScan {
        root,
        result,
        opened: 0,
        deleted_jobs,
        legacy,
        removed,
    };
    if !deleted_jobs.is_empty() {
        for path in [".claude/hooks", ".claude/hooks/_lib"] {
            scan.visit(Path::new(path), 0, "executable");
        }
        // Never edited by this route, so a registration there would outlive the script.
        scan.read(Path::new(LOCAL_SETTINGS), true);
    }
    for (path, depth, names) in SCANNED {
        if legacy || path != "tests" {
            scan.visit(Path::new(path), depth, names);
        }
    }
    if scan.opened == MAX_FILES {
        scan.result.notes.push(ConversionNote {
            kind: "scan-limit",
            path: None,
            line: None,
            detail: None,
        });
    }
}

struct ReferenceScan<'a> {
    root: &'a Path,
    result: &'a mut Conversion,
    opened: usize,
    deleted_jobs: &'a [&'a Job],
    /// Stock Kit: the copies and registrations that are not there after the plan.
    removed: &'a [&'a str],
    // Partial Kit: only the legacy definition path, which becomes the declaration.
    legacy: bool,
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
            let found = if self.legacy {
                // A parity check without a definition reads the declaration once it is written.
                line.contains(DECLARATION)
                    || (line.contains("render-hook-configs")
                        && line.contains("--check")
                        && !line.contains("--definition"))
            } else if self.deleted_jobs.is_empty() {
                ["render-hook-configs", "hook_render", "hook_parity"]
                    .into_iter()
                    .chain(self.removed.iter().copied())
                    .any(|needle| line.contains(needle))
            } else {
                self.deleted_jobs.iter().any(|job| job.named_by(line))
            };
            found.then_some(index + 1)
        });
        // A renewal lists every line to change, so that one round of repairs is enough.
        let limit = match (executable, self.result.renewal.is_some()) {
            (true, false) => 1,
            (true, true) => usize::MAX,
            (false, _) => 20,
        };
        for line in matches.take(limit) {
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
                    detail: None,
                });
            }
        }
    }
}
