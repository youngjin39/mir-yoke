use crate::plugin_declaration::{PluginDeclaration, SIDE_JOBS};
use crate::repo_kind::RepoKind;
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

mod apply;
mod convert;
mod guard_copy;
mod guide;
pub(crate) mod kind;
mod kit_record;
mod knowledge;
pub(crate) mod policy;
mod receipt;
mod registrations;
mod renew;
mod simple_call;
mod tests_contract;
mod wrapper;
pub use apply::{ApplyError, apply_conversion};
use convert::{ADOPTION_SCRIPTS, CENTRAL, GENERATED, read_bounded, read_file};
pub use guide::{blocked_meaning, refusal_remedy};
pub use policy::unusable_policy;
pub use renew::Backup;
pub use tests_contract::plan_with_tests;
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
/// Shipped by earlier releases, but in no index of the planner.
const SESSION_START_SCRIPT: &str = ".claude/hooks/session-start.sh";
const PRE_MERGE_SCRIPT: &str = ".claude/hooks/pre-merge-gate.sh";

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
    #[serde(skip_serializing_if = "Vec::is_empty")]
    policy: Vec<policy::PolicyLine>,
    #[serde(skip_serializing_if = "Option::is_none")]
    kind: Option<kind::KindPlan>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tests: Option<tests_contract::TestsReport>,
    attention: Vec<Attention>,
    conversion: Option<Conversion>,
    #[serde(skip_serializing_if = "Option::is_none")]
    renew: Option<renew::RenewReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    knowledge: Option<knowledge::Knowledge>,
    // The operator's confirmation that the project keeps its own console wrapper.
    #[serde(skip)]
    keep_wrapper: bool,
    #[serde(skip)]
    wrapper_for_windows: bool,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct Conversion {
    pub state: &'static str,
    pub operations: Vec<ConversionOperation>,
    pub refusals: Vec<Refusal>,
    pub notes: Vec<ConversionNote>,
    /// Present while a renewal is planned.
    #[serde(skip)]
    renewal: Option<renew::Renewal>,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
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
        if let Some(detail) = &self.detail {
            write!(f, " {detail}")?;
        }
        Ok(())
    }
}

impl InitPlan {
    pub fn enrich_knowledge(&mut self, target: &Path) {
        self.knowledge = Some(knowledge::read(target));
    }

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
        for line in &self.policy {
            let _ = writeln!(
                text,
                "policy: {} {}",
                line.family.escape_debug(),
                line.state
            );
        }
        if let Some(kind) = &self.kind {
            kind.render(&mut text);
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
        if let Some(renew) = &self.renew {
            renew.render(self.conversion.as_ref(), &mut text);
        }
        if let Some(tests) = &self.tests
            && let Ok(report) = serde_json::to_string(tests)
        {
            let _ = writeln!(text, "tests: {report}");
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
            policy: Vec::new(),
            kind: None,
            tests: None,
            attention: Vec::new(),
            conversion: None,
            renew: None,
            knowledge: None,
            keep_wrapper: false,
            wrapper_for_windows: false,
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
    plan_for_kind(target, provider_revision, except, None, console_available)
}

/// Plans with a chosen repository kind, whose defaults go only into files that do not exist.
pub fn plan_for_kind(
    target: &Path,
    provider_revision: Option<&str>,
    except: &[&str],
    chosen_kind: Option<&RepoKind>,
    console_available: bool,
) -> InitPlan {
    let options = PlanOptions {
        except,
        kind: chosen_kind,
        console_available,
        ..PlanOptions::default()
    };
    plan_with_options(target, provider_revision, &options)
}

/// Plans as `plan_for_host`, also removing a guard copy whose bytes the caller's extra index
/// names: `path<TAB>sha256` rows ending in LF, each for a path the public guard index covers.
/// Any other extra index refuses the whole plan with `guard-index-invalid`.
pub fn plan_with_guard_index(
    target: &Path,
    provider_revision: Option<&str>,
    except: &[&str],
    console_available: bool,
    extra_index: &[u8],
) -> InitPlan {
    let options = PlanOptions {
        except,
        console_available,
        extra_index,
        ..PlanOptions::default()
    };
    plan_with_options(target, provider_revision, &options)
}

/// Plans with a chosen repository kind and the caller's extra guard index together.
/// `keep_wrapper` confirms that a partial Kit keeps the project's own console wrapper.
pub fn plan_with(
    target: &Path,
    provider_revision: Option<&str>,
    except: &[&str],
    chosen_kind: Option<&RepoKind>,
    console_available: bool,
    extra_index: &[u8],
    keep_wrapper: bool,
) -> InitPlan {
    let options = PlanOptions {
        except,
        kind: chosen_kind,
        console_available,
        extra_index,
        keep_wrapper,
        ..PlanOptions::default()
    };
    plan_with_options(target, provider_revision, &options)
}

/// What a plan takes besides the target and the provider revision; the default plans with no
/// exceptions, no kind, no console, no extra guard index and no confirmation.
#[derive(Clone, Copy, Default)]
pub struct PlanOptions<'a> {
    /// Jobs reserved for the project.
    pub except: &'a [&'a str],
    /// The chosen repository kind, whose defaults go only into files that do not exist.
    pub kind: Option<&'a RepoKind>,
    /// The caller's observation of account console availability.
    pub console_available: bool,
    /// The caller's extra guard index, as `plan_with_guard_index` reads it.
    pub extra_index: &'a [u8],
    /// Confirms that a partial Kit keeps the project's own console wrapper.
    pub keep_wrapper: bool,
    /// Also gives the project the wrapper that runs in Git Bash, and the line ends that it needs.
    pub wrapper_for_windows: bool,
    /// With a kind, also plans its plugin switches where a declaration already exists.
    pub switch_plugins: bool,
    /// Also takes changed Mir copies and their registrations in any simple spelling.
    pub renew: bool,
}

/// Plans with every option at once; the entries above are this with fewer options.
pub fn plan_with_options(
    target: &Path,
    provider_revision: Option<&str>,
    options: &PlanOptions,
) -> InitPlan {
    let PlanOptions {
        except,
        kind: chosen_kind,
        console_available,
        extra_index,
        keep_wrapper,
        wrapper_for_windows,
        switch_plugins,
        renew,
    } = *options;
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
            if mode == Some(receipt::CENTRAL_FORM) {
                channel.channel = "central-receipt";
                // The installed plugin release; without one the revision stays absent.
                let commit = object.get("plugin").and_then(|plugin| plugin.get("commit"));
                revision = commit.filter(|commit| commit.is_string());
            } else if mode != Some("existing_repository_adoption")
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
    plan.keep_wrapper = keep_wrapper;
    plan.wrapper_for_windows = wrapper_for_windows;
    let mut declaration = read_file(target, Path::new(DECLARATION));
    let record = read_file(target, Path::new(KIT));
    let kit_marker_present = plan.channels.iter().any(|channel| channel.marker == KIT);
    let opt_in = matches!(record, Ok(None)) || (record.is_err() && !kit_marker_present);
    let provider = crate::bootstrap_state::provider(target);
    // The provider's hook files are the sources, so nothing there is renewed.
    let mut renewal = (renew && !provider).then(renew::Renewal::default);
    if let Some(renewal) = renewal.as_mut().filter(|_| opt_in)
        && let Ok(Some(bytes)) = &declaration
        && renew::older_form(bytes)
    {
        // The plan writes the declaration as if none stood there, and keeps the pre-image.
        renewal.declaration = Some(crate::digest::sha256(bytes));
        renewal.changed.insert(DECLARATION);
        declaration = Ok(None);
    }
    let kind_except = kind::except(chosen_kind, except, matches!(declaration, Ok(None)));
    let except = kind_except.as_deref().unwrap_or(except);
    let bytes = declaration.as_ref().ok().and_then(|bytes| bytes.as_deref());
    let central = bytes.is_some_and(|bytes| *wrapper::text(bytes, cfg!(windows)) == *CENTRAL);
    let parsed = bytes.and_then(PluginDeclaration::parse);
    let selected = parsed
        .as_ref()
        .is_some_and(PluginDeclaration::serves_pre_tool_use);
    // A new declaration selects the same guard unless CLI options except the guard itself. A
    // definition that is no declaration (a legacy Kit one) counts as none for this one flag.
    let cli_excepts_guard =
        parsed.is_none() && declaration.is_ok() && except.contains(&"pre-tool-use");
    // The guard is decided by the declaration that exists after the plan: a legacy definition
    // a Kit route writes over counts as absent.
    let replaced = !opt_in && parsed.is_none() && matches!(declaration, Ok(Some(_)));
    let selects_after_conversion = selected
        || ((matches!(declaration, Ok(None)) || replaced)
            && !cli_excepts_guard
            && PluginDeclaration::parse(CENTRAL)
                .is_some_and(|declaration| declaration.serves_pre_tool_use()));
    // This name is outside the nine-job projection. When it appears there and is
    // unserved, the declaration must explicitly except it.
    let excepted = !selected
        && (cli_excepts_guard
            || parsed.as_ref().is_some_and(|declaration| {
                declaration.unknown.iter().any(|job| job == "pre-tool-use")
            }));
    // Side jobs left to the project: the declaration's exceptions, else the command line's.
    let side_local: Vec<_> = SIDE_JOBS
        .into_iter()
        .filter(|&job| match &parsed {
            Some(declaration) => {
                declaration.unknown.iter().any(|name| name == job) && !declaration.serves_side(job)
            }
            None => except.contains(&job),
        })
        .collect();
    // The guard's rule: the declaration decides, else the command line's exceptions.
    let serves_side = |job: &str| match &parsed {
        Some(declaration) => declaration.serves_side(job),
        None => matches!(declaration, Ok(None)) && !except.contains(&job),
    };
    let serves_session_start = serves_side("session-start");
    let serves_pre_merge_gate = serves_side("pre-merge-gate");
    if let Some(renewal) = renewal.as_mut().filter(|_| opt_in) {
        renewal
            .side
            .extend(serves_session_start.then_some("session-start"));
        renewal
            .side
            .extend(serves_pre_merge_gate.then_some("pre-merge-gate"));
    }
    if has_project {
        plan.declared = parsed.filter(|_| !central);
        plan.managed = managed_copies(target, plan.declared.is_some(), opt_in, provider);
        if central || plan.declared.is_some() {
            plan.attention =
                duplicate_delivery(target, DELIVERY_SETTINGS, plan.declared.as_ref(), &[]);
        }
    }
    let mut conversion = convert::convert(
        target,
        provider,
        record,
        kit_marker_present,
        declaration,
        except,
        console_available,
        guard_copy::extra_index(extra_index).map(|extra| selects_after_conversion.then_some(extra)),
        renewal,
        &mut plan,
    );
    policy::check_policy(target, &mut plan, &mut conversion);
    // A renewal that deletes the guard removes every registration of it or refuses with its name.
    let guard_goes = conversion.renewal.as_ref().is_some_and(|r| r.guard);
    let guards = if selects_after_conversion && !guard_goes || excepted {
        // The provider keeps the script, so a registration edit can remove the guard on its own.
        let edits = if provider && selects_after_conversion {
            conversion.operations.as_slice()
        } else {
            &[]
        };
        local_guard_registrations(target, edits)
    } else {
        Vec::new()
    };
    // A settings file the conversion deletes registers nothing afterwards.
    let deletes = |path: &str| {
        conversion
            .operations
            .iter()
            .any(|operation| operation.op == "delete" && operation.path == path)
    };
    let served_guards: Vec<_> = guards
        .iter()
        .copied()
        .filter(|&path| !deletes(path) && !deletes(GUARD_SCRIPT))
        .collect();
    let codex_kept = !deletes(GENERATED[1]);
    let delivery_kept: Vec<_> = DELIVERY_SETTINGS
        .iter()
        .copied()
        .filter(|&path| !deletes(path))
        .collect();
    let mut guard_refusals = Vec::new();
    // The guard pass never reads through a link, so such a document would keep a guard
    // registration nobody checked: beside a served guard, or unseen while an excepted guard's
    // helpers are removed.
    if (selects_after_conversion || excepted)
        && guard_script_present(target)
        && read_file(target, Path::new(LOCAL_SETTINGS)).is_err()
    {
        guard_refusals.push(Refusal {
            code: "registration-unreadable",
            path: Some(LOCAL_SETTINGS.into()),
            detail: None,
        });
    }
    if selects_after_conversion && !guard_goes && guard_script_present(target) {
        // The plugin's guard does not run there: removing the registration would drop a layer.
        guard_refusals.extend(
            unserved_guard_registrations(target, &delivery_kept)
                .into_iter()
                .map(|(path, event)| Refusal {
                    code: "guard-event-unserved",
                    path: Some(path.into()),
                    detail: Some(event.into()),
                }),
        );
    }
    if selects_after_conversion && !served_guards.is_empty() {
        guard_refusals.extend(
            served_guards
                .iter()
                .copied()
                .chain([DECLARATION])
                .map(|path| Refusal {
                    code: "double-pre-tool-guard",
                    path: Some(path.into()),
                    detail: None,
                }),
        );
    }
    if !guard_refusals.is_empty() {
        conversion.state = "refused";
        conversion.operations.clear();
        conversion.refusals.extend(guard_refusals);
    } else if excepted && !guards.is_empty() {
        let renews = conversion.renewal.is_some() && opt_in;
        let guard = guard_target(target);
        retain_guard_registrations(&mut conversion, &guards, guard.as_deref(), renews);
        refuse_kept_duplicates(target, &mut conversion, plan.declared.as_ref());
    }
    if serves_session_start && codex_kept && own_session_start(target, &conversion) {
        conversion.notes.push(ConversionNote {
            kind: "own-session-start",
            path: Some(GENERATED[1].into()),
            line: None,
            detail: None,
        });
    }
    if serves_pre_merge_gate {
        conversion.notes.extend(
            own_pre_merge_gate(target, &delivery_kept, &conversion.operations)
                .into_iter()
                .map(|path| ConversionNote {
                    kind: "own-pre-merge-gate",
                    path: Some(path.into()),
                    line: None,
                    detail: None,
                }),
        );
    }
    conversion
        .notes
        .extend(side_local.into_iter().map(|job| ConversionNote {
            kind: "side-job-local",
            path: Some(DECLARATION.into()),
            line: None,
            detail: Some(job.into()),
        }));
    plan.kind = kind::plan_kind(
        target,
        chosen_kind,
        kind_except.is_some(),
        switch_plugins,
        &mut conversion,
    );
    // After the kind's writes, so a planned write on receipt evidence is noted.
    receipt::add_notes(target, &mut conversion);
    plan.renew = (conversion.renewal.is_some())
        .then(|| renew::RenewReport::new(target, options, &conversion));
    plan.conversion = Some(conversion);
    plan.managed.sort_by_key(|copy| copy.path);
    plan
}

fn git_root(root: &Path) -> bool {
    root.join(".git")
        .symlink_metadata()
        .is_ok_and(|entry| entry.is_dir() || entry.is_file())
}

fn local_guard_registrations(root: &Path, edits: &[ConversionOperation]) -> Vec<&'static str> {
    if !guard_script_present(root) {
        return Vec::new();
    }
    let git_root = git_root(root);
    DELIVERY_SETTINGS
        .iter()
        .filter_map(|&path| {
            let bytes = edits
                .iter()
                .find(|edit| edit.path == path)
                .and_then(|edit| edit.bytes.clone())
                .or_else(|| read_file(root, Path::new(path)).ok().flatten())?;
            let published =
                registrations::published_guard_registered(&bytes, path == GENERATED[1], git_root)?;
            let own = guard_registered_on(&bytes, git_root, &registrations::GUARD_EVENTS);
            (published || own).then_some(path)
        })
        .collect()
}

/// Each document of `paths` with a guard registration on an event the plugin's guard job does
/// not serve, with that event.
fn unserved_guard_registrations(
    root: &Path,
    paths: &[&'static str],
) -> Vec<(&'static str, &'static str)> {
    let git_root = git_root(root);
    let unserved = registrations::GUARD_EVENTS
        .into_iter()
        .filter(|event| !registrations::GUARD_SERVED_EVENTS.contains(event));
    let mut found = Vec::new();
    for &path in paths {
        let Ok(Some(bytes)) = read_file(root, Path::new(path)) else {
            continue;
        };
        for event in unserved.clone() {
            if guard_registered_on(&bytes, git_root, &[event]) {
                found.push((path, event));
            }
        }
    }
    found
}

/// A command action on one of `events` that names the guard script, in any matcher or spelling.
fn guard_registered_on(bytes: &[u8], git_root: bool, events: &[&str]) -> bool {
    let Ok(value) = serde_json::from_slice::<Value>(bytes) else {
        return false;
    };
    events
        .iter()
        .filter_map(|&event| value.get("hooks")?.get(event)?.as_array())
        .flatten()
        .filter_map(|group| group.get("hooks").and_then(Value::as_array))
        .flatten()
        .filter(|action| action.get("type").and_then(Value::as_str) == Some("command"))
        .filter_map(|action| action.get("command").and_then(Value::as_str))
        // A command that finds the project through Git reaches no script outside a Git root.
        .any(|command| {
            (git_root || !command.contains("git rev-parse")) && names_script(command, GUARD_SCRIPT)
        })
}

/// The documents of `paths`, as the plan leaves them, that register the project's own pre-merge
/// gate script on `PreToolUse` beside the served side job.
fn own_pre_merge_gate(
    root: &Path,
    paths: &[&'static str],
    operations: &[ConversionOperation],
) -> Vec<&'static str> {
    paths
        .iter()
        .copied()
        .filter(|&path| {
            let planned = operations
                .iter()
                .find(|operation| operation.path == path)
                .and_then(|operation| operation.bytes.clone());
            let Some(bytes) = planned.or_else(|| read_file(root, Path::new(path)).ok().flatten())
            else {
                return false;
            };
            serde_json::from_slice::<Value>(&bytes).is_ok_and(|value| {
                names_hook_script(value.pointer("/hooks/PreToolUse"), PRE_MERGE_SCRIPT)
            })
        })
        .collect()
}

/// Whether the Codex hooks file starts sessions with a group that is not compact-only.
/// A renewal can remove such a group, so there the plan's bytes count.
fn own_session_start(root: &Path, conversion: &Conversion) -> bool {
    let planned = (conversion.operations.iter())
        .find(|operation| conversion.renewal.is_some() && operation.path == GENERATED[1])
        .and_then(|operation| operation.bytes.clone());
    let Some(bytes) = planned.or_else(|| read_file(root, Path::new(GENERATED[1])).ok().flatten())
    else {
        return false;
    };
    serde_json::from_slice::<Value>(&bytes).is_ok_and(|value| {
        value
            .pointer("/hooks/SessionStart")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .any(|group| group.get("matcher").and_then(Value::as_str) != Some("^compact$"))
    })
}

/// Whether a registration of the guard script runs a script: its path resolves, through any
/// link and wherever the link leads, to a regular file. A link to nothing or to a folder runs
/// nothing and counts as no guard script. Metadata only: nothing is read.
fn guard_script_present(root: &Path) -> bool {
    root.join(GUARD_SCRIPT)
        .metadata()
        .is_ok_and(|entry| entry.is_file())
}

/// The guard script's resolved path relative to the project, when it resolves inside it.
fn guard_target(root: &Path) -> Option<PathBuf> {
    let root = root.canonicalize().ok()?;
    let script = root.join(GUARD_SCRIPT).canonicalize().ok()?;
    script.strip_prefix(&root).ok().map(Path::to_path_buf)
}

fn retain_guard_registrations(
    conversion: &mut Conversion,
    guards: &[&str],
    target: Option<&Path>,
    renews: bool,
) {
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
    // A renewal without a Kit record removes the registrations of the other jobs one by one and
    // deletes only scripts that nothing left behind names.
    if renews {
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

/// The registrations kept for the guard must not deliver a job the declaration serves: the one
/// the plan writes, else the existing one.
fn refuse_kept_duplicates(
    root: &Path,
    conversion: &mut Conversion,
    existing: Option<&PluginDeclaration>,
) {
    let operations = &conversion.operations;
    let written = operations
        .iter()
        .find(|operation| operation.op == "write" && operation.path == DECLARATION)
        .and_then(|operation| operation.bytes.as_deref())
        .and_then(PluginDeclaration::parse);
    let Some(declaration) = written.as_ref().or(existing) else {
        return;
    };
    // A settings file the conversion deletes registers nothing afterwards.
    let kept: Vec<_> = DELIVERY_SETTINGS
        .iter()
        .copied()
        .filter(|&path| {
            !operations
                .iter()
                .any(|operation| operation.op == "delete" && operation.path == path)
        })
        .collect();
    let duplicates = duplicate_delivery(root, &kept, Some(declaration), operations);
    if duplicates.is_empty() {
        return;
    }
    conversion
        .refusals
        .extend(duplicates.into_iter().map(|attention| Refusal {
            code: attention.kind,
            path: Some(attention.path.into()),
            detail: Some(attention.event.into()),
        }));
    conversion.state = "refused";
    conversion.operations.clear();
}

fn managed_copies(target: &Path, declared: bool, opt_in: bool, provider: bool) -> Vec<ManagedCopy> {
    let mut index = BTreeMap::<_, Vec<_>>::new();
    // Some Kit paths are also adoption scripts or guard helpers. Report each path once.
    let mut sources = std::collections::BTreeSet::new();
    if provider {
        sources = guard_copy::paths();
        sources.extend(ADOPTION_SCRIPTS);
        for &path in &sources {
            index.entry(path).or_default();
        }
    }
    for (path, digest) in KIT_DIGESTS.lines().filter_map(|line| line.split_once('\t')) {
        if !opt_in || !ADOPTION_SCRIPTS.contains(&path) {
            index.entry(path).or_default().push(digest);
        }
    }
    index
        .into_iter()
        .filter_map(|(path, digests)| {
            if sources.contains(path) {
                return matches!(
                    convert::check_path(target, Path::new(path), false),
                    Ok(Some(_))
                )
                .then_some(ManagedCopy {
                    path,
                    state: "source",
                });
            }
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
                Ok(Some(bytes))
                    if path == DECLARATION && *wrapper::text(&bytes, cfg!(windows)) == *CENTRAL =>
                {
                    "central"
                }
                Ok(Some(bytes)) if digests.contains(&wrapper::published(&bytes).as_str()) => {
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
        .any(|command| names_script(command, script))
}

fn names_script(command: &str, script: &str) -> bool {
    // Both renderers quote paths, and Codex prefixes them with its Git root variable.
    command
        .split(|c: char| c.is_whitespace() || "'\";|&()<>".contains(c))
        .any(|word| {
            word == script
                || word
                    .strip_suffix(script)
                    .is_some_and(|prefix| prefix.ends_with('/'))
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
