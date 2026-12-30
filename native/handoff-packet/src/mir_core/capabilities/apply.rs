//! `sync --apply` and `update --apply`: the packages of one commit for the account and the project.
//!
//! The new provider is built beside the old one and takes its place by a rename. Then follow the
//! files of the project, the two runtimes, the derived files and at last the documents: receipt,
//! registry, ledger and the lock of the project. The lock ends the work. A fault or an interrupt
//! before it takes everything back; after it only the cleanup is left, and that is finished.
#![forbid(unsafe_code)]
use super::disk::{Before, Disk, INTERRUPT, STALE, stale};
use super::enrollment::{self, State};
use super::files::{hex, object, read_json, refused, rows, same, set, text};
use super::native::{self, Downloads, PlacementOptions};
use super::older::{self, form};
use super::peers::{Peers, detach};
use super::plan::Plan;
use super::reader::{Reader, Request, found, identity};
use super::system::{Identity, NEW};
use super::undo::Undo;
use super::{attest, git, install, mcp, package, plan, pointer};
use crate::mir_cli::bootstrap::{Error, Host};
use crate::python_json::Value;
use serde_json::json;
use std::{
    collections::BTreeSet,
    env, fs,
    path::{Path, PathBuf},
};

pub const INCOMPLETE: &str = "local rollback was incomplete";
const KINDS: &str = "config/repo-kinds";
const SOURCES: &str = "config/capability-sources.json";

pub fn apply(
    request: &Request,
    operation: &str,
    choice: (Option<&str>, Option<bool>),
    host: &mut impl Host,
) -> Result<Value, Error> {
    let reader = Reader::open(request, host)?;
    reader.unmarked()?; // Before `git` runs or anything is written.
    let plan = Plan::new(reader, operation, choice, host)?;
    plan.refuse()?;
    let reader = plan.reader.clone();
    reader.guarded(host, |at, host| Apply::run(at, plan, host))
}
struct Apply<'a> {
    at: &'a Reader,
    plan: &'a Plan,
    receipt: Value,
    registry: Value,
    bindings: Value,
    binding: Value,
    peers: Option<Peers>,
}
/// The peers that left, and the packages that no provider has any more.
struct Left {
    peers: Vec<String>,
    plugins: BTreeSet<String>,
}
impl<'a> Apply<'a> {
    fn run(at: &'a Reader, plan: Plan, host: &mut impl Host) -> Result<Value, Error> {
        let project = identity(&at.project);
        let lock = at.lock()?;
        plan.unchanged(lock.as_ref())?;
        let (bindings, mut registry) = (at.bindings()?, at.registry()?);
        let binding = enrollment::binding(at, lock.as_ref(), &registry, &bindings)?;
        let (third, consumers) = (form(&registry, 3), &registry["consumers"]);
        let older = form(&registry, 1) || form(&registry, 2);
        if !(older || third) || !consumers.is_object() {
            return Err(refused("global consumer registry is invalid"));
        }
        if older && consumers.truthy() {
            older::verified(at, &registry, &bindings, host)?;
        } else {
            at.registered(consumers, &bindings, &plan.plugins, true)?;
        }
        let peers = Peers::sample(at, &mut registry, &bindings, &plan.commit, host)?;
        let mut apply = Apply {
            at,
            plan: &plan,
            receipt: at.receipt()?.unwrap_or(Value::Null),
            registry,
            bindings,
            binding,
            peers,
        };
        let mut undo = apply.before(lock.as_ref())?;
        at.safe()?;

        let mut disk = Disk {
            host,
            stoppable: true,
        };
        disk.go_on()?;
        sweep(at, &mut disk)?;
        let parent = at.home.join("tmp");
        disk.folder(&parent)?;
        let stage = disk.temporary(&parent, "apply-")?;
        let outcome = apply
            .stage(&stage.join("active"), &mut disk)
            .and_then(|()| {
                let outcome = apply.publish(&stage.join("active"), project, &mut undo, &mut disk);
                // From here on an interrupt waits: the lock is written, or everything goes back.
                disk.stoppable = false;
                outcome.map_err(|error| taken_back(&error, &undo.run(at, project, &mut disk)))
            });
        disk.stoppable = false;
        let cleaned = match &outcome {
            Ok(_) => clean(&undo.backup, &at.home, &mut disk),
            Err(_) => None,
        };
        if let Err(error) = disk.remove(&stage) {
            eprintln!("Warning: {} is left: {error}", stage.display());
        }
        let left = outcome?;
        let mut more = vec![
            ("dry_run", Value::Bool(false)),
            ("applied", Value::Bool(true)),
            ("materialized_root", text(&at.active.to_string_lossy())),
            ("registration_status", text("restart-required")),
            ("account_pointer", pointer::publish(&at.user, &at.home)),
        ];
        more.extend(cleaned.map(|how| ("previous_capability_cleanup", text(how))));
        if !left.peers.is_empty() {
            let names = |names: Vec<&str>| super::files::texts(names);
            let peers = left.peers.iter().map(String::as_str).collect();
            let plugins = left.plugins.iter().map(String::as_str).collect();
            more.push(("detached_peers", names(peers)));
            more.push(("detached_plugins_dropped", names(plugins)));
        }
        Ok(plan.document(more))
    }
    /// The state that an undo gives back.
    fn before(&self, lock: Option<&Value>) -> Result<Undo, Error> {
        let (at, config) = (self.at, &self.plan.reader.config);
        // An agent that only the provider keeps now, and that the older lock gave to the project.
        let agents = lock.map_or(&Value::Null, |lock| &lock["agents"]);
        let given = |path: &&String| self.plan.renewed && agents.get(path).is_some();
        let given: Vec<_> = config
            .provider_local
            .iter()
            .filter(given)
            .cloned()
            .collect();
        let managed = |path: &&String| {
            self.plan.pack.agents.contains(path)
                || !config.provider_local.contains(path)
                || given.contains(path)
        };
        let retired = self.plan.retired.iter().map(|row| &row.0);
        let paths = config.agents.iter().filter(managed);
        let paths = paths.chain(config.commands.keys()).chain(retired);
        let mut files = paths
            .map(|path| Before::read(&at.target(path)?))
            .collect::<Result<Vec<_>, _>>()?;
        if self.plan.renewed {
            let sources = at.target(SOURCES)?;
            if sources.is_symlink() {
                return Err(refused("project capability config path is a symlink"));
            }
            files.push(Before::read(&sources)?);
        }
        let documents = ["consumers.json", "consumer-bindings.json", "active.json"];
        let documents = documents.map(|name| at.home.join(name));
        let documents = std::iter::once(at.lock_path()).chain(documents);
        Ok(Undo {
            backup: at.home.join(".active.previous"),
            provider: identity(&at.active),
            receipt: self.receipt.clone(),
            given,
            files,
            documents: documents
                .map(|path| Before::read(&path))
                .collect::<Result<_, _>>()?,
            published: false,
            registered: None,
            derived: false,
        })
    }
    /// Builds the new provider in a folder that nobody reads.
    fn stage(&self, active: &Path, disk: &mut Disk<impl Host>) -> Result<(), Error> {
        let (plan, config) = (self.plan, &self.plan.reader.config);
        let checkout = &plan.checkout;
        copy(checkout, active, Path::new(SOURCES))?;
        if config.repo_kinds {
            for entry in kinds(&checkout.join(KINDS))? {
                copy(checkout, active, &Path::new(KINDS).join(entry))?;
            }
        }
        for path in package::MARKETPLACES {
            copy(checkout, active, Path::new(path))?;
        }
        let refusal = env::var_os("MIR_CAPABILITY_NATIVE_ARTIFACTS");
        for plugin in &config.plugins {
            copy(checkout, active, Path::new(&plugin.path))?;
            let root = active.join(&plugin.path);
            let options = PlacementOptions {
                target: Some(&*plan.reader.target).filter(|target| !target.is_empty()),
                disabled: refusal.as_ref().is_some_and(|value| value == "0"),
            };
            let placed = native::place_artifacts(
                &root,
                &plugin.name,
                &plan.records,
                options,
                &mut Downloads,
            );
            let (warnings, fault) = match placed {
                Ok(warnings) => (warnings, None),
                Err(error) => (error.warnings, Some(error.message)),
            };
            for warning in warnings {
                disk.host.warn(&warning);
            }
            if let Some(fault) = fault {
                return Err(refused(fault));
            }
            disk.go_on()?;
            if plugin.name == mcp::NAME && self.starts(&root, disk.host)? {
                for runtime in ["claude", "codex"] {
                    let path = root.join(format!(".mcp.{runtime}.json"));
                    let declaration = Value::from(&mcp::native_declaration(runtime));
                    let written = disk.host.atomic_write_json(&path, &declaration);
                    written.map_err(|error| refused(error.message))?;
                }
            }
        }
        let state = State::candidate(&plan.reader, &plan.records);
        let mut plugins = Vec::new();
        for plugin in &config.plugins {
            let digest = state.digest(&active.join(&plugin.path), plugin, false)?;
            plugins.push((plugin.name.as_str(), text(&digest)));
        }
        let markets = plan::markets(active, config)?;
        if !same(&object(plugins), &plan.plugins) || !same(&markets, &plan.markets) {
            return Err(refused("staged capability inventory drift"));
        }
        let selected = plan.pack.plugins.iter().map(String::as_str);
        self.approve(selected)?;

        let info = |path: &Path| found(path).ok_or_else(|| refused("capability home is unsafe"));
        if info(&self.at.active)?.is_some_and(|info| !info.is_dir()) {
            let message = "global active capability path is not a real directory";
            return Err(refused(message));
        }
        match info(&self.at.home.join(".active.previous"))? {
            None => Ok(()),
            Some(info) => Err(refused(if info.is_dir() {
                "a prior capability backup exists; inspect it before applying"
            } else {
                "global capability backup path is unsafe"
            })),
        }
    }
    fn approve<'b>(&self, selected: impl Iterator<Item = &'b str>) -> Result<(), Error> {
        let reader = &self.plan.reader;
        reader.approve(&reader.approvals, &self.plan.plugins, selected)
    }
    /// Does the placed MCP server start by itself? Only one that this commit released is asked.
    fn starts(&self, root: &Path, host: &mut impl Host) -> Result<bool, Error> {
        let (records, target) = (&self.plan.records, &self.plan.reader.target);
        let pin = &records[mcp::NAME]["targets"][target.as_str()];
        let source = read_json(&self.plan.checkout.join(git::RECORD));
        let source = source.ok().flatten().unwrap_or(Value::Null);
        let name = format!("{}{}", mcp::NAME, env::consts::EXE_SUFFIX);
        let program = root.join("bin").join(name);
        let url = pin["url"].as_str().unwrap_or_default();
        if !released(url, &source["source"]["commit"]) || !program.is_file() {
            return Ok(false);
        }
        // On Windows a scanner may still read the program, and many accounts there have no Python.
        let (seconds, without) = match cfg!(windows) {
            true => (15, ": without Python its five tools are missing"),
            false => (3, ""),
        };
        match native::answers(&program, std::time::Duration::from_secs(seconds)) {
            Ok(()) => Ok(true),
            Err(reason) => {
                host.warn(&format!(
                    "Warning: native mir-mcp start probe failed: {reason}; retaining Python \
                    launcher{without}"
                ));
                Ok(false)
            }
        }
    }

    /// Every change that somebody can see, in this order. The lock is the last one.
    fn publish(
        &mut self,
        staged: &Path,
        project: Option<Identity>,
        undo: &mut Undo,
        disk: &mut Disk<impl Host>,
    ) -> Result<Left, Error> {
        let (at, plan, config) = (self.at, self.plan, &self.plan.reader.config);
        if undo.provider.is_some() {
            disk.rename(&at.active, &undo.backup)?;
        }
        disk.rename(staged, &at.active)?;
        undo.published = true;

        let inventory: Vec<_> = config.commands.keys().cloned().collect();
        for (all, selected) in [
            (&config.agents, &plan.pack.agents),
            (&inventory, &plan.pack.commands),
        ] {
            for path in selected {
                let source = plan.checkout.join(path);
                let failed = |error| super::files::failed(&source, &error);
                let body = fs::read(&source).map_err(failed)?;
                disk.write(&at.target(path)?, &body, NEW)?;
            }
            let leaves =
                |path: &&String| !selected.contains(path) && !config.provider_local.contains(path);
            let given = undo.given.iter().filter(|path| all.contains(path));
            for path in all.iter().filter(leaves).chain(given) {
                disk.remove(&at.target(path)?)?;
            }
        }
        for (path, digest) in &plan.retired {
            let target = at.target(path)?;
            let held = undo.files.iter().find(|file| file.path == target);
            let now = Before::read(&target).ok();
            let same = now.is_some_and(|now| Some(&now) == held);
            let bytes = held.and_then(Before::bytes).unwrap_or_default();
            if !same || crate::digest::sha256(bytes) != *digest {
                return Err(refused(format!("retired file changed: {path}")));
            }
            disk.remove(&target)?;
        }

        let selected = plan.pack.plugins.iter();
        let selected = selected.map(|name| (name.as_str(), plan.plugins[name.as_str()].clone()));
        let row = object([
            ("commit", text(&plan.commit)),
            ("plugins", object(selected)),
            ("profile", text(&plan.profile)),
            ("binding", self.binding.clone()),
        ]);
        let mut bindings = self.bindings.clone();
        set(&mut bindings, &at.key, self.binding.clone());
        let mut consumers = self.registry["consumers"].clone();
        set(&mut consumers, &at.key, row);
        // The form of today needs a binding for every project.
        let whole = rows(Some(&consumers)).all(|(_, row)| row["binding"].as_text().is_some());
        if !form(&self.registry, 3) {
            // The mark of a project that left has no meaning in an older form.
            consumers = object(rows(Some(&consumers)).map(|(root, row)| {
                let fields = rows(Some(row)).filter(|field| field.0 != "detached");
                (
                    root,
                    object(fields.map(|(name, value)| (name, value.clone()))),
                )
            }));
        }
        let names = if whole {
            at.registered(&consumers, &bindings, &plan.plugins, false)?
        } else {
            let state = State::read(at)?;
            let commit = text(&plan.commit);
            let own = Some(at.key.as_str());
            let names = state.selected(&consumers, &commit, &plan.plugins, &bindings, own)?;
            names.unwrap_or_default()
        };
        set(&mut self.registry, "consumers", consumers);
        if names.is_empty() {
            return Err(refused("global consumer registry entry is invalid"));
        }
        self.approve(names.iter().map(String::as_str))?;
        let active = names.iter().map(String::as_str);
        let active = object(active.map(|name| (name, plan.plugins[name].clone())));
        let number = if whole { 3 } else { 2 };
        set(
            &mut self.registry,
            "schema_version",
            Value::from(&json!(number)),
        );
        set(&mut self.registry, "active_commit", text(&plan.commit));
        set(&mut self.registry, "active_plugins", active.clone());

        let mut all: Vec<_> = config.plugins.iter().map(|p| p.name.clone()).collect();
        all.sort();
        undo.registered = Some(names.iter().cloned().collect());
        let lacking = install::install(at, &plan.records, &all, &active, disk)?;
        if !lacking.is_empty() {
            return Err(refused("runtime plugin registration failed"));
        }
        if plan.renewed {
            let body = fs::read(plan.checkout.join(SOURCES));
            let body = body.map_err(|error| super::files::failed(Path::new(SOURCES), &error))?;
            disk.write(&at.target(SOURCES)?, &body, NEW)?;
        }
        undo.derived = true;
        install::derive(at, disk)?;

        let time = text(&disk.host.now_iso()?);
        let lock = self.new_lock(&time);
        self.last_look(undo)?;
        let (receipt, left) = self.new_receipt(&active, &time)?;
        at.safe()?;
        disk.document(&at.receipt_path(), &receipt)?;
        disk.document(&at.home.join("consumers.json"), &self.registry)?;
        let ledger = object([
            ("schema_version", Value::from(&json!(1))),
            ("consumers", bindings),
        ]);
        disk.ledger(&at.home.join("consumer-bindings.json"), &ledger)?;
        if identity(&at.project) != project {
            return Err(refused("project root identity changed"));
        }
        disk.document(&at.lock_path(), &lock)?;
        Ok(left)
    }
    /// A project that vanished while the runtimes worked leaves with this apply as well, unless
    /// somebody wrote a document meanwhile. Its packages stay: a row that left still counts for what
    /// the provider has.
    fn last_look(&mut self, undo: &Undo) -> Result<(), Error> {
        let Some(peers) = &self.peers else {
            return Ok(());
        };
        let late = peers.faults(self.at, &self.registry, &self.bindings)?;
        if late.is_empty() {
            return Ok(());
        }
        peers.proof.clone()?;
        detach(&mut self.registry, &late);
        let same = |document: &Before| {
            Before::read(&document.path).is_ok_and(|now| now.bytes() == document.bytes())
        };
        if !undo.documents.iter().all(same) {
            return Err(refused("state changed"));
        }
        Ok(())
    }
    fn new_lock(&self, time: &Value) -> Value {
        let (plan, config) = (self.plan, &self.plan.reader.config);
        let plugins = plan.pack.plugins.iter().filter_map(|name| {
            let digest = &plan.plugins[name.as_str()];
            let plugin = config.plugin(name)?;
            Some((&**name, enrollment::metadata(config, plugin, digest)))
        });
        let file =
            |(path, digest): &(String, String)| json!({"sha256": digest, "project_path": path});
        let agents = plan.agents.iter();
        let agents = agents.filter(|row| plan.pack.agents.contains(&row.0));
        let agents = agents.map(|row| (row.0.as_str(), Value::from(&file(row))));
        let commands = plan.commands.iter();
        let commands = commands.filter(|row| plan.pack.commands.contains(&row.0));
        let commands = commands.map(|row| {
            let mut entry = file(row);
            entry["codex_skill"] = json!(config.commands.get(&row.0));
            (row.0.as_str(), Value::from(&entry))
        });
        let source = json!({"url": config.source_url, "ref": config.source_ref,
            "commit": plan.commit});
        let mut lock = object([
            ("schema_version", Value::from(&json!(2))),
            ("source", Value::from(&source)),
            ("profile", text(&plan.profile)),
            ("plugins", object(plugins)),
            ("marketplaces", plan.markets.clone()),
            ("agents", object(agents)),
            ("commands", object(commands)),
            (
                "registration",
                object([("status", text("restart-required"))]),
            ),
            ("consumer_binding", self.binding.clone()),
            ("synced_at", time.clone()),
        ]);
        if plan.records.truthy() {
            set(&mut lock, "native_artifacts", plan.records.clone());
        }
        lock
    }
    /// What sessions saw of this commit stays, but not of a project that left, nor of this one.
    fn new_receipt(&self, active: &Value, time: &Value) -> Result<(Value, Left), Error> {
        let (at, plan, config) = (self.at, self.plan, &self.plan.reader.config);
        let consumers = &self.registry["consumers"];
        let mut left = Left {
            peers: Vec::new(),
            plugins: BTreeSet::new(),
        };
        for (root, row) in rows(Some(consumers)) {
            if row["detached"] == Value::Bool(true) {
                left.peers.push(root.into());
                let names = rows(row.get("plugins")).map(|row| row.0);
                let names = names.filter(|name| plan.plugins.get(name).is_none());
                left.plugins.extend(names.map(str::to_owned));
            }
        }
        left.peers.sort();
        let kept = |key: &str| {
            let current = self.receipt["commit"].as_str() == Some(&plan.commit);
            let held = rows(self.receipt.get(key).filter(|_| current));
            object(
                held.filter(|(root, _)| {
                    *root != at.key && !left.peers.iter().any(|peer| peer == root)
                })
                .map(|(root, row)| (root, row.clone())),
            )
        };
        let mut sessions = Vec::new();
        for runtime in super::runtime::RUNTIMES {
            let session = attest::session(runtime)?;
            sessions.extend(session.map(|session| (runtime, text(&session))));
        }
        let mut installing = kept("installation_sessions");
        set(&mut installing, &at.key, object(sessions));
        let sources = plan.checkout.join(SOURCES);
        let mut receipt = object([
            ("schema_version", Value::from(&json!(2))),
            ("commit", text(&plan.commit)),
            ("source_url", text(&config.source_url)),
            ("plugins", active.clone()),
            ("materialized_plugins", plan.plugins.clone()),
            ("marketplaces", plan.markets.clone()),
            ("materialized_root", text(&at.active.to_string_lossy())),
            ("config_sha256", text(&super::files::file_digest(&sources)?)),
            ("discovery", kept("discovery")),
            ("installation_sessions", installing),
            ("updated_at", time.clone()),
        ]);
        if config.plugin(mcp::NAME).is_some() {
            let packages = enrollment::packages(config, &plan.plugins);
            set(&mut receipt, "mcp_packages", packages);
        }
        if config.schema >= 4 {
            let approvals = plan.reader.approvals.clone();
            set(&mut receipt, "consumer_digest_acknowledgements", approvals);
        }
        if plan.records.truthy() {
            set(&mut receipt, "native_artifacts", plan.records.clone());
        }
        Ok((receipt, left))
    }
}
/// Is this the address of a program that the release of this commit published?
fn released(url: &str, commit: &Value) -> bool {
    let Some(commit) = commit.as_str().filter(|_| hex(commit, 40)) else {
        return false;
    };
    let url = url.split(['?', '#']).next().unwrap_or_default();
    let mut parts = url.rsplit('/').skip(1);
    parts.next() == Some(&format!("native-{}", &commit[..12])) && parts.next() == Some("download")
}
/// The error of an apply that was taken back, with every step of the undo that failed.
fn taken_back(error: &Error, faults: &[String]) -> Error {
    if faults.is_empty() {
        if error.class == INTERRUPT {
            return error.clone();
        }
        return refused(format!(
            "capability apply failed and local rollback was complete: {error}"
        ));
    }
    let faults = faults.join("\n- ");
    let error = match &*error.class {
        INTERRUPT => "interrupted".to_owned(),
        _ => error.to_string(),
    };
    refused(format!(
        "capability apply failed and {INCOMPLETE}: {error}\n- {faults}"
    ))
}
/// Providers of before that an earlier apply could not remove. A link of that name is not ours.
fn sweep(at: &Reader, disk: &mut Disk<impl Host>) -> Result<(), Error> {
    for entry in fs::read_dir(&at.home).into_iter().flatten().flatten() {
        let stale = entry.file_name().to_string_lossy().starts_with(STALE);
        if stale && entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            let _ = disk.remove(&entry.path());
            disk.go_on()?;
        }
    }
    Ok(())
}
/// Removes the provider of before. When it cannot go, the next apply tries again.
fn clean(backup: &Path, home: &Path, disk: &mut Disk<impl Host>) -> Option<&'static str> {
    match disk.clear(backup, home) {
        Ok(true) => return None,
        Ok(false) => return Some("deferred"),
        Err(_) => (),
    }
    let moved = stale(home).and_then(|aside| disk.rename(backup, &aside));
    let Err(error) = moved else {
        return Some("deferred");
    };
    eprintln!(
        "Warning: the new state is active, but the provider of before is left in {}: {error}; \
        the next apply refuses until somebody removes that folder",
        backup.display()
    );
    Some("blocked")
}
/// Copies a file or a tree of the checked source.
fn copy(from: &Path, to: &Path, path: &Path) -> Result<(), Error> {
    let (source, target) = (from.join(path), to.join(path));
    let failed = |error| super::files::failed(&source, &error);
    let failed = |error| refused(failed(error).message);
    if source.is_dir() {
        fs::create_dir_all(&target).map_err(failed)?;
        for entry in fs::read_dir(&source).map_err(failed)? {
            copy(from, to, &path.join(entry.map_err(failed)?.file_name()))?;
        }
        return Ok(());
    }
    let parent: PathBuf = target.parent().map(Path::to_owned).unwrap_or_default();
    fs::create_dir_all(parent).map_err(failed)?;
    fs::copy(&source, target).map(drop).map_err(failed)
}
/// The kinds of repositories that the source declares: JSON files and nothing else.
fn kinds(folder: &Path) -> Result<Vec<std::ffi::OsString>, Error> {
    let staging = |error| {
        refused(format!(
            "cannot stage {KINDS}: {}",
            super::files::failed(folder, &error)
        ))
    };
    if !fs::symlink_metadata(folder).map_err(staging)?.is_dir() {
        return Err(refused(format!("{KINDS} must be a real directory")));
    }
    let mut names = Vec::new();
    for entry in fs::read_dir(folder).map_err(staging)? {
        let entry = entry.map_err(staging)?;
        names.push((entry.file_name(), entry.file_type().map_err(staging)?));
    }
    names.sort_by(|a, b| a.0.cmp(&b.0));
    if names.is_empty() {
        return Err(refused(format!("{KINDS} must contain JSON files")));
    }
    for (name, kind) in &names {
        let name = name.to_string_lossy();
        if !name.ends_with(".json") || !kind.is_file() {
            return Err(refused(format!("unexpected entry in {KINDS}: {name}")));
        }
    }
    Ok(names.into_iter().map(|row| row.0).collect())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn only_a_program_of_the_release_is_asked_to_start() {
        let commit = text(&"a1".repeat(20));
        let url = "https://example.invalid/x/download/native-a1a1a1a1a1a1/mir-mcp";
        assert!(released(url, &commit) && released(&format!("{url}?a/b#c/d"), &commit));
        assert!(!released(url, &Value::Null) && !released(url, &text("a1a1a1a1a1a1")));
        for (old, new) in [
            ("native-a1", "native-b1"),
            ("/download/", "/other/"),
            ("/x/download", ""),
        ] {
            assert!(!released(&url.replace(old, new), &commit), "{new}");
        }
    }
    #[test]
    fn the_kinds_of_repositories_are_json_files_and_nothing_else() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("kinds");
        let told = || kinds(&folder).unwrap_err().message;
        assert!(
            told().starts_with("cannot stage config/repo-kinds: "),
            "{}",
            told()
        );
        fs::write(&folder, "").unwrap();
        assert_eq!(told(), "config/repo-kinds must be a real directory");
        fs::remove_file(&folder).unwrap();
        fs::create_dir(&folder).unwrap();
        assert_eq!(told(), "config/repo-kinds must contain JSON files");
        fs::write(folder.join("b.json"), "").unwrap();
        fs::write(folder.join("a.json"), "").unwrap();
        assert_eq!(kinds(&folder).unwrap(), ["a.json", "b.json"]);
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("a.json", folder.join("c.json")).unwrap();
            assert_eq!(told(), "unexpected entry in config/repo-kinds: c.json");
            fs::remove_file(folder.join("c.json")).unwrap();
        }
        fs::create_dir(folder.join("d.json")).unwrap();
        assert_eq!(told(), "unexpected entry in config/repo-kinds: d.json");
    }
}
