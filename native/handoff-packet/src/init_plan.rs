use crate::plugin_declaration::PluginDeclaration;
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

mod apply;
mod convert;
mod kit_record;
mod registrations;
pub use apply::{ApplyError, apply_conversion};
use convert::{ADOPTION_SCRIPTS, CENTRAL, GENERATED, read_bounded, read_file};
const KIT_DIGESTS: &str = include_str!("../data/kit-digests.tsv");
const MANIFEST: &str = "config/bootstrap-adoption.json";
const RECEIPT: &str = ".mir/bootstrap-receipt.json";
const LOCK: &str = ".mir/capability-lock.json";
const DECLARATION: &str = "harness/project-hooks.json";
const KIT: &str = "harness/project-agent-kit.json";
const WRAPPER: &str = "scripts/mir.sh";
const STARTER: &str = "HARNESS.md";
const LOCAL_SETTINGS: &str = ".claude/settings.local.json";
const DELIVERY_SETTINGS: &[&str] = &[GENERATED[0], GENERATED[1], LOCAL_SETTINGS];
const GUARD_SCRIPT: &str = ".claude/hooks/pre-tool-use.sh";

#[derive(Serialize, Debug, PartialEq)]
pub struct InitPlan {
    schema: &'static str,
    case: &'static str,
    reason: Option<&'static str>,
    git: &'static str,
    route: Option<&'static str>,
    channels: Vec<Channel>,
    managed: Vec<ManagedCopy>,
    #[serde(skip_serializing_if = "Option::is_none")]
    declared: Option<PluginDeclaration>,
    attention: Vec<Attention>,
    conversion: Option<Conversion>,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct Conversion {
    pub state: &'static str,
    pub operations: Vec<ConversionOperation>,
    pub refusals: Vec<Refusal>,
    pub notes: Vec<ConversionNote>,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct ConversionOperation {
    pub op: &'static str,
    pub path: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(skip)]
    pub bytes: Option<Vec<u8>>,
    #[serde(skip)]
    preimage: Option<String>,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct Refusal {
    pub code: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct ConversionNote {
    pub kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<usize>,
}

#[derive(Debug, PartialEq, Serialize)]
struct Attention {
    kind: &'static str,
    path: &'static str,
    event: &'static str,
}

#[derive(Serialize, Debug, PartialEq)]
struct ManagedCopy {
    path: &'static str,
    state: &'static str,
}

#[derive(Serialize, Debug, PartialEq)]
struct Channel {
    channel: &'static str,
    marker: &'static str,
    revision: Option<String>,
    relation: &'static str,
}

enum Outcome {
    Empty,
    Existing,
    Adopted,
    Blocked(&'static str),
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "refusal: {}", self.code)?;
        if let Some(path) = &self.path {
            write!(f, " {path}")?;
        }
        if let Some(detail) = &self.detail {
            let separator = if self.code == "reference" { ":" } else { " " };
            write!(f, "{separator}{detail}")?;
        }
        Ok(())
    }
}

impl std::fmt::Display for ConversionNote {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "note: {}", self.kind)?;
        if let Some(path) = &self.path {
            write!(f, " {path}")?;
            if let Some(line) = self.line {
                write!(f, ":{line}")?;
            }
        }
        Ok(())
    }
}

impl InitPlan {
    pub fn is_blocked(&self) -> bool {
        self.case == "blocked"
    }

    pub fn blocked_reason(&self) -> Option<&str> {
        self.reason
    }

    pub fn git(&self) -> &str {
        self.git
    }

    pub fn conversion(&self) -> Option<&Conversion> {
        self.conversion.as_ref()
    }

    pub fn render_text(&self) -> String {
        use std::fmt::Write;

        let mut text = format!("case: {}\n", self.case);
        if self.is_blocked() {
            if let Some(reason) = self.reason {
                let _ = writeln!(text, "reason: {reason}");
            }
        } else if let Some(route) = self.route {
            let _ = writeln!(text, "route: {route}");
        }
        let _ = writeln!(text, "git: {}", self.git);
        for channel in &self.channels {
            let _ = writeln!(
                text,
                "channel: {} {} {} {}",
                channel.channel,
                channel.marker,
                channel.revision.as_deref().unwrap_or("-"),
                channel.relation
            );
        }
        for copy in &self.managed {
            let _ = writeln!(text, "managed: {} {}", copy.path, copy.state);
        }
        if let Some(declaration) = &self.declared {
            for entry in &declaration.jobs {
                let state = if entry.served { "served" } else { "not-served" };
                let _ = writeln!(text, "declared: {} {state}", entry.job);
            }
            for name in &declaration.unknown {
                let _ = writeln!(text, "declared-unknown: {}", name.escape_debug());
            }
        }
        for attention in &self.attention {
            let _ = writeln!(
                text,
                "attention: {} {} {}",
                attention.kind, attention.path, attention.event
            );
        }
        if let Some(conversion) = &self.conversion {
            let _ = writeln!(text, "conversion: {}", conversion.state);
            for operation in &conversion.operations {
                let _ = writeln!(text, "operation: {} {}", operation.op, operation.path);
            }
            for refusal in &conversion.refusals {
                let _ = writeln!(text, "{refusal}");
            }
            for note in &conversion.notes {
                let _ = writeln!(text, "{note}");
            }
        }
        text
    }

    fn new(outcome: Outcome, git: &'static str, channels: Vec<Channel>) -> Self {
        let (case, reason, route) = match outcome {
            Outcome::Empty => ("empty", None, Some("new-project")),
            Outcome::Existing => ("existing", None, Some("restructure")),
            Outcome::Adopted => ("adopted", None, Some("update")),
            Outcome::Blocked(reason) => ("blocked", Some(reason), None),
        };
        Self {
            schema: "mir.init-plan@1",
            case,
            reason,
            git,
            route,
            channels,
            managed: Vec::new(),
            declared: None,
            attention: Vec::new(),
            conversion: None,
        }
    }
}

/// Returns the same conversion and write payloads as the target's plan.
pub fn plan_conversion(target: &Path) -> Option<Conversion> {
    plan(target, None).conversion
}

/// Returns conversion operations for the caller's observed console availability.
pub fn plan_conversion_for_host(target: &Path, console_available: bool) -> Option<Conversion> {
    plan_for_host(target, None, &[], console_available).conversion
}

/// Classifies a target and identifies copies of shipped Kit files.
pub fn plan(target: &Path, provider_revision: Option<&str>) -> InitPlan {
    plan_with_exceptions(target, provider_revision, &[])
}

/// Plans with known jobs reserved for the project and no host console assumed.
pub fn plan_with_exceptions(
    target: &Path,
    provider_revision: Option<&str>,
    except: &[&str],
) -> InitPlan {
    plan_for_host(target, provider_revision, except, false)
}

/// Plans with the caller's observation of account console availability.
pub fn plan_for_host(
    target: &Path,
    provider_revision: Option<&str>,
    except: &[&str],
    console_available: bool,
) -> InitPlan {
    let unreadable = || {
        let git = git_state(target, target.join(".git").symlink_metadata().is_ok());
        InitPlan::new(Outcome::Blocked("unreadable"), git, Vec::new())
    };
    match target.metadata() {
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => return InitPlan::new(Outcome::Blocked("not-a-directory"), "none", Vec::new()),
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            return InitPlan::new(Outcome::Blocked("missing"), "none", Vec::new());
        }
        Err(_) => return unreadable(),
    };
    let Ok((has_git, has_content)) = directory_entries(target) else {
        return unreadable();
    };
    let git = git_state(target, has_git);
    let mut channels = Vec::new();
    for (marker, name, section, key) in [
        (
            MANIFEST,
            "adoption-manifest",
            None,
            "mir_yoke_source_commit",
        ),
        (
            RECEIPT,
            "adoption-receipt",
            Some("source"),
            "mir_yoke_commit",
        ),
        (LOCK, "capability-lock", Some("source"), "commit"),
        (KIT, "project-agent-kit", Some("provider"), "revision"),
    ] {
        let mut channel = Channel {
            channel: name,
            marker,
            revision: None,
            relation: "unknown",
        };
        let object = match read_marker(&target.join(marker)) {
            Ok(Some(object)) => object,
            Ok(None) => continue,
            Err(()) => {
                return InitPlan::new(Outcome::Blocked("malformed-marker"), git, vec![channel]);
            }
        };
        let mut revision = match section {
            Some(section) => object.get(section).and_then(|section| section.get(key)),
            None => object.get(key),
        };
        if marker == RECEIPT {
            let mode = object.get("mode").and_then(Value::as_str);
            let cli_revision = object.get("cli").and_then(|cli| cli.get("source_commit"));
            if mode != Some("existing_repository_adoption")
                && (cli_revision.is_some() || revision.is_none())
            {
                channel.channel = "greenfield-receipt";
                revision = cli_revision;
            }
        }
        if let Some(value) = revision {
            let Some(revision) = value.as_str() else {
                return InitPlan::new(Outcome::Blocked("malformed-marker"), git, vec![channel]);
            };
            channel.revision = Some(revision.to_owned());
            channel.relation = match provider_revision {
                Some(provider) if provider == revision => "same",
                Some(_) => "different",
                None => "unknown",
            };
        }
        channels.push(channel);
    }
    if target
        .join(STARTER)
        .metadata()
        .is_ok_and(|metadata| metadata.is_file())
    {
        channels.push(Channel {
            channel: "starter",
            marker: STARTER,
            revision: None,
            relation: "unknown",
        });
    }
    let outcome = if !channels.is_empty() {
        Outcome::Adopted
    } else if has_content {
        Outcome::Existing
    } else if git == "inside" {
        Outcome::Blocked("empty-inside-work-tree")
    } else {
        Outcome::Empty
    };
    let has_project = matches!(outcome, Outcome::Existing | Outcome::Adopted);
    let mut plan = InitPlan::new(outcome, git, channels);
    if plan.is_blocked() {
        return plan;
    }
    let declaration = read_file(target, Path::new(DECLARATION));
    let record = read_file(target, Path::new(KIT));
    let kit_marker_present = plan.channels.iter().any(|channel| channel.marker == KIT);
    let opt_in = matches!(record, Ok(None)) || (record.is_err() && !kit_marker_present);
    let bytes = declaration.as_ref().ok().and_then(|bytes| bytes.as_deref());
    let central = bytes == Some(CENTRAL);
    let parsed = bytes.and_then(PluginDeclaration::parse);
    let selected = parsed
        .as_ref()
        .is_some_and(PluginDeclaration::serves_pre_tool_use);
    // A new declaration selects the same guard even when CLI options except other jobs.
    let selects_after_conversion = selected
        || (matches!(declaration, Ok(None))
            && PluginDeclaration::parse(CENTRAL)
                .is_some_and(|declaration| declaration.serves_pre_tool_use()));
    // This name is outside the nine-job projection. When it appears there and is
    // unserved, the declaration must explicitly except it.
    let excepted = !selected
        && parsed
            .as_ref()
            .is_some_and(|declaration| declaration.unknown.iter().any(|job| job == "pre-tool-use"));
    if has_project {
        plan.declared = parsed.filter(|_| !central);
        plan.managed = managed_copies(target, plan.declared.is_some(), opt_in);
        if central || plan.declared.is_some() {
            plan.attention =
                duplicate_delivery(target, DELIVERY_SETTINGS, plan.declared.as_ref(), &[]);
        }
    }
    let guards = if selects_after_conversion || excepted {
        local_guard_registrations(target)
    } else {
        Vec::new()
    };
    let mut conversion = convert::convert(
        target,
        record,
        kit_marker_present,
        declaration,
        except,
        console_available,
        &mut plan,
    );
    if selects_after_conversion && !guards.is_empty() {
        conversion.state = "refused";
        conversion.operations.clear();
        conversion
            .refusals
            .extend(
                guards
                    .iter()
                    .copied()
                    .chain([DECLARATION])
                    .map(|path| Refusal {
                        code: "double-pre-tool-guard",
                        path: Some(path.into()),
                        detail: None,
                    }),
            );
    } else if excepted && !guards.is_empty() {
        retain_guard_registrations(&mut conversion, &guards, guard_target(target).as_deref());
    }
    plan.conversion = Some(conversion);
    plan.managed.sort_by_key(|copy| copy.path);
    plan
}

fn local_guard_registrations(root: &Path) -> Vec<&'static str> {
    if !guard_script_present(root) {
        return Vec::new();
    }
    let git_root = root
        .join(".git")
        .symlink_metadata()
        .is_ok_and(|entry| entry.is_dir() || entry.is_file());
    DELIVERY_SETTINGS
        .iter()
        .filter_map(|&path| {
            let bytes = read_file(root, Path::new(path)).ok()??;
            registrations::published_guard_registered(&bytes, path == GENERATED[1], git_root)?
                .then_some(path)
        })
        .collect()
}

fn guard_script_present(root: &Path) -> bool {
    let Ok(root) = root.canonicalize() else {
        return false;
    };
    root.join(GUARD_SCRIPT).canonicalize().is_ok_and(|script| {
        script.starts_with(&root) && script.metadata().is_ok_and(|entry| entry.is_file())
    })
}

/// The guard script's resolved path relative to the project, when it resolves inside it.
fn guard_target(root: &Path) -> Option<PathBuf> {
    let root = root.canonicalize().ok()?;
    let script = root.join(GUARD_SCRIPT).canonicalize().ok()?;
    script.strip_prefix(&root).ok().map(Path::to_path_buf)
}

fn retain_guard_registrations(conversion: &mut Conversion, guards: &[&str], target: Option<&Path>) {
    // A whole-file Kit deletion also subsumes edits to its dependencies, and no
    // operation may change the file a retained guard link resolves to.
    if let Some(operation) = conversion.operations.iter().find(|operation| {
        (operation.op == "delete" && guards.contains(&operation.path))
            || target.is_some_and(|target| Path::new(operation.path) == target)
    }) {
        conversion.refusals.push(Refusal {
            code: "reference",
            path: Some(operation.path.into()),
            detail: None,
        });
        conversion.state = "refused";
        conversion.operations.clear();
        return;
    }
    // Keep the hook tree intact because retained commands may have indirect dependencies.
    let hooks = Path::new(".claude/hooks");
    conversion.operations.retain(|operation| {
        let path = Path::new(operation.path);
        !guards.contains(&operation.path)
            && !(operation.op == "delete" && path.starts_with(hooks))
            && !(operation.op == "prune" && (path.starts_with(hooks) || hooks.starts_with(path)))
    });
    if conversion.state == "convertible" && conversion.operations.is_empty() {
        conversion.state = "converted";
    }
}

fn managed_copies(target: &Path, declared: bool, opt_in: bool) -> Vec<ManagedCopy> {
    let mut index = BTreeMap::<_, Vec<_>>::new();
    for (path, digest) in KIT_DIGESTS.lines().filter_map(|line| line.split_once('\t')) {
        if !opt_in || !ADOPTION_SCRIPTS.contains(&path) {
            index.entry(path).or_default().push(digest);
        }
    }
    index
        .into_iter()
        .filter_map(|(path, digests)| {
            if path == DECLARATION && declared {
                return Some(ManagedCopy {
                    path,
                    state: "declared",
                });
            }
            let resolved = path
                .split('/')
                .fold(target.to_path_buf(), |mut path, part| {
                    path.push(part);
                    path
                });
            managed_state(path, &resolved, &digests).map(|state| ManagedCopy { path, state })
        })
        .collect()
}

fn managed_state(path: &str, resolved: &Path, digests: &[&str]) -> Option<&'static str> {
    match resolved.metadata() {
        Ok(metadata) if metadata.is_file() => {
            let state = match read_bounded(resolved, metadata.len()) {
                Ok(Some(bytes)) if path == DECLARATION && bytes == CENTRAL => "central",
                Ok(Some(bytes)) if digests.contains(&crate::digest::sha256(&bytes).as_str()) => {
                    "shipped"
                }
                _ => "changed",
            };
            Some(state)
        }
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            None
        }
        _ => Some("changed"),
    }
}

fn names_hook_script(groups: Option<&Value>, script: &str) -> bool {
    groups
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|group| group.get("hooks").and_then(Value::as_array))
        .flatten()
        .filter_map(|hook| hook.get("command").and_then(Value::as_str))
        .any(|command| {
            // Both renderers quote paths, and Codex prefixes them with its Git root variable.
            command
                .split(|c: char| c.is_whitespace() || "'\";|&()<>".contains(c))
                .any(|word| {
                    word == script
                        || word
                            .strip_suffix(script)
                            .is_some_and(|prefix| prefix.ends_with('/'))
                })
        })
}

fn duplicate_delivery(
    root: &Path,
    paths: &[&'static str],
    declaration: Option<&PluginDeclaration>,
    operations: &[ConversionOperation],
) -> Vec<Attention> {
    let mut attention = Vec::new();
    for &path in paths {
        let bytes = if let Some(edited) = operations
            .iter()
            .find(|operation| operation.path == path)
            .and_then(|operation| operation.bytes.as_deref())
        {
            std::borrow::Cow::Borrowed(edited)
        } else if let Ok(Some(bytes)) = read_file(root, Path::new(path)) {
            std::borrow::Cow::Owned(bytes)
        } else {
            continue;
        };
        let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
            continue;
        };
        let Some(hooks) = value.get("hooks").and_then(Value::as_object) else {
            continue;
        };
        let compact_start = hooks
            .get("SessionStart")
            .and_then(Value::as_array)
            .is_some_and(|groups| {
                groups.iter().any(|group| {
                    group
                        .get("matcher")
                        .and_then(Value::as_str)
                        .is_some_and(|matcher| matcher.contains("compact"))
                })
            });
        for (job, event, present) in [
            (
                "pre-compact",
                "PreCompact",
                hooks.contains_key("PreCompact"),
            ),
            (
                "post-compact",
                "PostCompact",
                hooks.contains_key("PostCompact"),
            ),
            ("compact-resume", "SessionStart", compact_start),
            (
                "stop-audit",
                "Stop",
                names_hook_script(hooks.get("Stop"), ".claude/hooks/mir-stop.sh"),
            ),
            (
                "stop-failure-audit",
                "StopFailure",
                names_hook_script(
                    hooks.get("StopFailure"),
                    ".claude/hooks/stop-failure-audit.sh",
                ),
            ),
            (
                "prompt-submit",
                "UserPromptSubmit",
                names_hook_script(
                    hooks.get("UserPromptSubmit"),
                    ".claude/hooks/user-prompt-submit.sh",
                ),
            ),
            (
                "session-end",
                "SessionEnd",
                names_hook_script(hooks.get("SessionEnd"), ".claude/hooks/session-end.sh"),
            ),
            (
                "post-edit-check",
                "PostToolUse",
                names_hook_script(hooks.get("PostToolUse"), ".claude/hooks/post-edit-check.sh"),
            ),
            (
                "post-edit-memory-sync",
                "PostToolUse",
                names_hook_script(
                    hooks.get("PostToolUse"),
                    ".claude/hooks/post-edit-self-ingest.sh",
                ),
            ),
        ] {
            if present && declaration.is_none_or(|declaration| declaration.serves(job)) {
                attention.push(Attention {
                    kind: "duplicate-delivery",
                    path,
                    event,
                });
            }
        }
    }
    attention
}

fn directory_entries(target: &Path) -> io::Result<(bool, bool)> {
    let mut has_git = false;
    let mut has_content = false;
    for entry in target.read_dir()? {
        if entry?.file_name() == ".git" {
            has_git = true;
        } else {
            has_content = true;
        }
    }
    Ok((has_git, has_content))
}

fn git_state(target: &Path, has_git: bool) -> &'static str {
    if has_git {
        return "root";
    }
    let resolved = target
        .canonicalize()
        .or_else(|_| std::path::absolute(target));
    let target = resolved.as_deref().unwrap_or(target);
    if target
        .ancestors()
        .skip(1)
        .any(|ancestor| ancestor.join(".git").symlink_metadata().is_ok())
    {
        "inside"
    } else {
        "none"
    }
}

fn read_marker(path: &Path) -> Result<Option<Value>, ()> {
    if path
        .symlink_metadata()
        .is_err_and(|error| matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory))
    {
        return Ok(None);
    }
    let contents = fs::read_to_string(path).map_err(|_| ())?;
    let value: Value = serde_json::from_str(&contents).map_err(|_| ())?;
    if value.is_object() {
        Ok(Some(value))
    } else {
        Err(())
    }
}
