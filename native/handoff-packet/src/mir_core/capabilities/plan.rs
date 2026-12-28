//! `check`, and the previews of `sync` and `update`: what an apply would change in the project.
#![forbid(unsafe_code)]
use super::enrollment;
use super::files::{
    Tree, failed, file_digest, hex, object, private_folder, read_json, real_file, refused, rows,
    same, text, texts,
};
use super::reader::{self, Reader, Request};
use super::{git, package, status};
use crate::mir_cli::bootstrap::{
    Error, Host,
    capability_config::{self, Kind, Pack},
};
use crate::python_json::Value;
use serde_json::json;
use std::{
    collections::BTreeSet,
    env, fs, io,
    path::{Path, PathBuf},
};

const SOURCES: &str = "config/capability-sources.json";
/// What a path of the source means for the file of the project with the same name.
type Changes = Vec<(String, &'static str)>;
/// A path and the digest of its bytes.
pub type Digests = Vec<(String, String)>;

/// The packages and files of one commit, checked, and what an apply would do with them.
pub struct Plan {
    /// With the configuration that the apply uses.
    pub reader: Reader,
    _folder: tempfile::TempDir,
    pub checkout: PathBuf,
    pub commit: String,
    pub profile: String,
    pub pack: Pack,
    /// The native programs that the source offers.
    pub records: Value,
    pub plugins: Value,
    pub markets: Value,
    pub agents: Digests,
    pub commands: Digests,
    /// The files that the source has no more and that nobody changed.
    pub retired: Digests,
    /// The project gets the configuration of the source: its own has the first form.
    pub renewed: bool,
    operation: String,
    lock: Option<Value>,
    registry: Value,
    agent_changes: Changes,
    command_changes: Changes,
    collisions: Value,
    fields: Vec<(&'static str, Value)>,
}

pub fn preview(
    request: &Request,
    operation: &str,
    (profile, server): (Option<&str>, Option<bool>),
    host: &mut impl Host,
) -> Result<Value, Error> {
    let reader = Reader::open(request, host)?;
    reader.settled(
        request,
        (operation, "ready_to_apply"),
        host,
        |reader, host| Plan::new(reader.clone(), operation, (profile, server), host)?.preview(),
    )
}

impl Plan {
    pub fn new(
        mut reader: Reader,
        operation: &str,
        (profile, server): (Option<&str>, Option<bool>),
        host: &mut impl Host,
    ) -> Result<Self, Error> {
        let lock = reader.lock()?;
        let lock = lock.as_ref();
        let (mut name, mut pack) = reader.profile(profile, lock, server)?;
        let registry = reader.registry();
        let mut remote = git::resolve(&reader.config, host)?;
        let registry = registry?;
        let row = &registry["consumers"][reader.key.as_str()];
        let locked = enrollment::commit(lock.and_then(|lock| lock.get("source")));
        let active = &registry["active_commit"];
        let third = same(&registry["schema_version"], &Value::from(&json!(3)));
        // Another project moved the provider on: this one follows it and asks for nothing newer.
        let pending = operation == "update"
            && third
            && row.is_object()
            && hex(active, 40)
            && !same(&row["commit"], active);
        if pending {
            reader.follow_provider()?;
            (name, pack) = reader.profile(profile, lock, server)?;
            remote = git::resolve(&reader.config, host)?;
        } else if let Some(lock) = lock
            && operation != "update"
            && third
            && locked.truthy()
            && same(locked, active)
            && let Some(enrolled) = lock["profile"]
                .as_str()
                .and_then(|name| reader.config.pack(name))
        {
            let lacks = |kind: &str, paths: &[String]| {
                let held = &lock[kind];
                held.is_object() && paths.iter().any(|path| held.get(path).is_none())
            };
            if lacks("agents", &enrolled.agents) || lacks("commands", &enrolled.commands) {
                // The configuration of the project still names paths that the commit has no more.
                let mut provider = reader.clone();
                provider.follow_provider()?;
                let (config, provider) = (&mut reader.config, provider.config);
                config.agents.retain(|path| provider.agents.contains(path));
                config
                    .commands
                    .retain(|path, _| provider.commands.contains_key(path));
                pack.agents.retain(|path| config.agents.contains(path));
                pack.commands
                    .retain(|path| config.commands.contains_key(path));
            }
        }
        if operation == "sync"
            && reader.config.schema >= 4
            && hex(locked, 40)
            && locked.as_str() != Some(&remote)
        {
            let held = lock.map_or(&Value::Null, |lock| &lock["plugins"]);
            if !held.is_object() {
                return Err(refused("capability lock plugins field is invalid"));
            }
            let new = pack.plugins.iter().filter(|name| held.get(name).is_none());
            let new: BTreeSet<_> = new.map(String::as_str).collect();
            if !new.is_empty() {
                let new = new.into_iter().collect::<Vec<_>>().join(", ");
                return Err(refused(format!(
                    "capability source update required before sync: the current lock lacks newly \
                selected plugins ({new}); run 'mir capability update --apply'"
                )));
            }
        }
        let required = if pending {
            active.as_str()
        } else if operation == "sync" && hex(locked, 40) {
            locked.as_str()
        } else {
            Some(remote.as_str())
        };
        let required = required.unwrap_or_default();

        let parent = env::temp_dir();
        let folder = private_folder("mir-capability-check-", &parent);
        let folder = folder.map_err(|error| failed(&parent, &error))?;
        let checkout = folder.path().join("checkout");
        let mut source = reader.config.clone();
        let newer = operation == "update" && !pending;
        if newer {
            let probe = folder.path().join("config-probe");
            git::export(&reader.config, required, &[SOURCES], &probe, host)?;
            source = capability_config::load(&probe.join(SOURCES))?;
        }
        let mut paths = vec![SOURCES];
        paths.extend(package::MARKETPLACES);
        paths.extend(source.plugins.iter().map(|plugin| plugin.path.as_str()));
        paths.extend(source.agents.iter().map(String::as_str));
        paths.extend(source.commands.keys().map(String::as_str));
        paths.extend(source.repo_kinds.then_some("config/repo-kinds"));
        paths.push(git::RECORD);
        git::export(&reader.config, required, &paths, &checkout, host)?;
        if newer {
            reader.config = capability_config::load(&checkout.join(SOURCES))?;
            let approvals = reader::approvals(&reader.project)?;
            reader.approvals = reader::consumer_approvals(&reader.config, &approvals);
            (name, pack) = reader.profile(profile, lock, server)?;
        }
        let (reader, config) = (&reader, &reader.config);
        let records = offered_records(&checkout, config, host);
        let mut digests = Vec::new();
        for plugin in &config.plugins {
            let tree = Tree::read(&checkout.join(&plugin.path))?;
            let digest = package::validate_plugin(&tree, &plugin.name, plugin.kind)?;
            digests.push((plugin.name.as_str(), text(&digest)));
        }
        let used = rows(registry.get("active_plugins")).map(|row| row.0);
        let used = used.chain(pack.plugins.iter().map(String::as_str));
        let plugins = object(digests);
        reader.approve(&reader.approvals, &plugins, used)?;
        let markets = markets(&checkout, config)?;
        for plugin in config
            .plugins
            .iter()
            .filter(|plugin| plugin.kind != Kind::McpStdio)
        {
            let found = status::skill_names(&checkout, [plugin].into_iter())?;
            if found != plugin.skills.iter().cloned().collect() {
                let message = format!("remote plugin skill inventory drift: {}", plugin.name);
                return Err(refused(message));
            }
        }
        let hashed = |path: &String| Ok((path.clone(), file_digest(&checkout.join(path))?));
        let agents = config
            .agents
            .iter()
            .map(hashed)
            .collect::<Result<Vec<_>, Error>>()?;
        let commands = config
            .commands
            .keys()
            .map(hashed)
            .collect::<Result<Vec<_>, Error>>()?;
        let selected = pack.plugins.iter().filter_map(|name| config.plugin(name));
        let collisions = status::collisions(reader, &status::skill_names(&checkout, selected)?);
        let mut agent_changes = changes(reader, lock, "agents", &agents, &pack.agents)?;
        let mut command_changes = changes(reader, lock, "commands", &commands, &pack.commands)?;
        let retired = retired(reader, lock, &mut agent_changes, &mut command_changes)?;

        let shown = |changes: &Changes| {
            object(
                changes
                    .iter()
                    .map(|(path, state)| (path.as_str(), text(state))),
            )
        };
        let newer = locked.truthy() && locked.as_str() != Some(&remote);
        let fields = vec![
            ("operation", text(operation)),
            ("profile", text(&name)),
            ("plugins", texts(pack.plugins.iter().map(String::as_str))),
            ("locked_commit", locked.clone()),
            ("remote_commit", text(&remote)),
            ("required_commit", text(required)),
            ("update_available", Value::Bool(newer)),
            ("pending_local_update", Value::Bool(pending)),
            ("collisions", collisions.clone()),
            ("missing_project_paths", texts(reader.missing_paths())),
            ("agent_changes", shown(&agent_changes)),
            ("command_changes", shown(&command_changes)),
            ("command_skill_map", status::mappings(config, &pack)),
            ("native_artifacts", placements(&records, &reader.target)),
            ("managed_surfaces", status::surfaces(config, &pack)),
            ("runtime_support", config.runtime_support.clone()),
        ];
        let renewed = operation == "update" && reader.own.schema == 1;
        Ok(Self {
            commit: required.into(),
            markets,
            lock: lock.cloned(),
            reader: reader.clone(),
            profile: name,
            _folder: folder,
            checkout,
            pack,
            records,
            plugins,
            agents,
            commands,
            retired,
            operation: operation.into(),
            renewed,
            registry,
            agent_changes,
            command_changes,
            collisions,
            fields,
        })
    }
    fn preview(self) -> Result<Value, Error> {
        let sound = |changes: &Changes| changes.iter().all(|row| row.1 != "diverged");
        let older = self.older();
        let ready = older.is_none()
            && enrollment::current(&self.reader, self.lock.as_ref(), &self.registry)?
            && !self.collisions.truthy()
            && self.reader.missing_paths().is_empty()
            && sound(&self.agent_changes)
            && sound(&self.command_changes);
        let refusal = older.map(|told| ("refusal", text(&told)));
        let ends = [
            ("dry_run", Value::Bool(true)),
            ("ready_to_apply", Value::Bool(ready)),
        ];
        Ok(self.document(ends.into_iter().chain(refusal)))
    }
    /// Why nothing is written with a configuration of an older release: the enrollment would have no
    /// binding, and no command could update it any more.
    fn older(&self) -> Option<String> {
        let (reader, form) = (&self.reader, self.reader.config.schema);
        if form >= 3 || self.operation == "check" {
            return None;
        }
        let told = format!("has the form of an older release (schema_version {form})");
        if self.operation == "update" {
            return Some(format!("the configuration of the source {told}"));
        }
        // An update moves one project of 0.8.0; every other project needs its binding by then.
        let consumers = rows(self.registry.get("consumers"));
        let mut unbound = consumers.filter(|(_, row)| row.get("binding").is_none());
        let stuck = unbound.find_map(|(key, row)| {
            let moves = key == reader.key && reader.genuine(key, row).unwrap_or(false);
            (!moves).then_some(key)
        });
        Some(match stuck {
            None => format!(
                "the configuration of this project {told}: run `mir capability update --apply`"
            ),
            Some(key) => format!(
                "the configuration of this project {told}, and no command moves this account on: \
                the enrollment of {key} has no binding"
            ),
        })
    }
    pub fn document<'a>(self, more: impl IntoIterator<Item = (&'a str, Value)>) -> Value {
        object(self.fields.into_iter().chain(more))
    }
    /// An apply refuses what a preview shows: nothing that somebody else made is overwritten.
    pub fn refuse(&self) -> Result<(), Error> {
        if let Some(told) = self.older() {
            return Err(refused(told));
        }
        let listed = |rows: &Value| {
            let rows = rows.as_array().into_iter().flatten();
            rows.filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join("\n- ")
        };
        let missing = self.reader.missing_paths();
        let diverged = |changes: &Changes| {
            let rows = changes.iter().filter(|row| row.1 == "diverged");
            rows.map(|row| row.0.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        };
        let changed = |what: &str, paths: String| {
            format!(
                "project-local {what} diverged from the trusted source or prior lock; refusing \
                overwrite: {paths}"
            )
        };
        let (agents, commands) = (
            diverged(&self.agent_changes),
            diverged(&self.command_changes),
        );
        Err(refused(if self.collisions.truthy() {
            format!(
                "standalone skill collision detected; move or disable it explicitly before \
                applying (nothing was removed):\n- {}",
                listed(&self.collisions)
            )
        } else if !missing.is_empty() {
            let missing = missing.join(", ");
            format!("required project harness paths are missing: {missing}")
        } else if !agents.is_empty() {
            changed("agents", agents)
        } else if !commands.is_empty() {
            changed("command", commands)
        } else {
            return Ok(());
        }))
    }
    /// Under the guard: is the project still the one that the plan was made for?
    pub fn unchanged(&self, lock: Option<&Value>) -> Result<(), Error> {
        let reader = &self.reader;
        let (mut agents, mut commands) = (Vec::new(), Vec::new());
        let retired = retired(reader, lock, &mut agents, &mut commands)?;
        let diverged = agents
            .iter()
            .chain(&commands)
            .any(|row| row.1 == "diverged");
        if retired != self.retired || diverged {
            return Err(refused("retired file plan changed before apply"));
        }
        let Some(lock) = lock else { return Ok(()) };
        let mapped = enrollment::commit(lock.get("source")).as_str() == Some(&self.commit);
        for (kind, one) in [("agents", "agent"), ("commands", "command")] {
            let Some(held) = lock
                .get(kind)
                .or_else(|| (kind == "agents").then_some(&Value::Null))
            else {
                continue;
            };
            if !held.is_object() {
                return Err(refused(format!("capability lock {kind} field is invalid")));
            }
            for (path, row) in rows(Some(held)) {
                if !row.is_object() {
                    return Err(refused(format!("capability lock {one} entry is invalid")));
                }
                let skill = reader.config.commands.get(path);
                let known = match kind {
                    "agents" => reader.config.agents.iter().any(|agent| agent == path),
                    _ => skill.is_some(),
                };
                if !known {
                    continue;
                }
                let target = reader.target(path)?;
                let mapping =
                    |skill: &String| !mapped || row["codex_skill"].as_str() == Some(skill);
                let digest = row["sha256"].as_str();
                if !(kind == "agents" || skill.is_none_or(mapping))
                    || !real_file(&target)
                    || digest != Some(&file_digest(&target)?)
                {
                    let what = match kind {
                        "agents" => "agent diverged from its lock",
                        _ => "command or Codex skill mapping diverged from its lock",
                    };
                    let message = format!("project-local {what}; refusing overwrite: {path}");
                    return Err(refused(message));
                }
            }
        }
        Ok(())
    }
}

/// The digests of the two marketplaces, in the form of a document.
pub fn markets(root: &Path, config: &capability_config::Config) -> Result<Value, Error> {
    let markets = package::validate_marketplaces(root, config)?;
    let row = |digest: &str| object([("sha256", text(digest))]);
    Ok(object(markets.map(|(path, digest)| (path, row(&digest)))))
}
/// The native programs that the source offers. A record that cannot be used is a warning: the
/// packages work without them.
fn offered_records(
    checkout: &Path,
    config: &capability_config::Config,
    host: &mut impl Host,
) -> Value {
    let none = object([]);
    let records = read_json(&checkout.join(git::RECORD)).and_then(|document| {
        let document = document.unwrap_or_else(|| none.clone());
        enrollment::records(&document, config, true)
    });
    records.unwrap_or_else(|error| {
        host.warn(&format!(
            "Warning: native artifacts skipped: {error}; native hooks unavailable"
        ));
        none
    })
}
/// The programs that an apply would place on this computer, by package.
fn placements(records: &Value, target: &str) -> Value {
    let mut plan = std::collections::BTreeMap::<_, Vec<_>>::new();
    if env::var_os("MIR_CAPABILITY_NATIVE_ARTIFACTS").is_none_or(|value| value != "0") {
        for (name, record) in rows(Some(records)) {
            let pin = &record["targets"][target];
            if let (Some(plugin), true) = (record["plugin"].as_str(), pin.is_object()) {
                let row =
                    json!({"name": name, "target": target, "sha256": pin["sha256"].to_serde()});
                plan.entry(plugin).or_default().push(row);
            }
        }
    }
    Value::from(&json!(plan))
}
/// What happens to the agents or the commands that the source has.
fn changes(
    reader: &Reader,
    lock: Option<&Value>,
    kind: &str,
    offered: &[(String, String)],
    selected: &[String],
) -> Result<Changes, Error> {
    let locked = lock.and_then(|lock| lock.get(kind));
    if locked.is_some_and(|locked| !locked.is_object()) {
        let message = format!("capability lock {kind} field is invalid");
        return Err(refused(message));
    }
    let mut changes = Vec::new();
    for (path, digest) in offered {
        let old = locked.map_or(&Value::Null, |locked| &locked[path.as_str()]["sha256"]);
        let known = !old.is_null();
        let old = old.as_str();
        let target = reader.target(path)?;
        let absent = !target.exists() && !target.is_symlink();
        let held = real_file(&target)
            .then(|| file_digest(&target))
            .transpose()?;
        let is = |digest: Option<&str>| held.is_some() && digest == held.as_deref();
        let digest = Some(digest.as_str());
        let state = if !selected.contains(path) {
            match reader.config.provider_local.contains(path) {
                _ if absent => "absent",
                true if is(digest) => "provider-local",
                true => "provider-local-diverged",
                false if is(digest) || is(old) => "remove",
                false => "diverged",
            }
        } else if !known {
            match absent {
                true => "add",
                false if is(digest) => "unchanged",
                false => "diverged",
            }
        } else if !is(old) {
            "diverged"
        } else if old == digest {
            "unchanged"
        } else {
            "update"
        };
        changes.push((path.clone(), state));
    }
    Ok(changes)
}
/// What happens to the files that only the lock knows: the source has them no more. A lock alone
/// must never name an arbitrary file of the project for a removal.
fn retired(
    reader: &Reader,
    lock: Option<&Value>,
    agents: &mut Changes,
    commands: &mut Changes,
) -> Result<Digests, Error> {
    let config = &reader.config;
    let (mut removals, inventory) = (Vec::new(), config.commands.keys().cloned().collect());
    for (kind, inventory, changes) in [
        ("agents", &config.agents, agents),
        ("commands", &inventory, commands),
    ] {
        let locked = lock.and_then(|lock| lock.get(kind));
        if locked.is_some_and(|locked| !locked.is_object()) {
            let message = format!("capability lock {kind} field is invalid");
            return Err(refused(message));
        }
        let mut old: Vec<_> = rows(locked)
            .filter(|row| !inventory.iter().any(|path| path == row.0))
            .collect();
        old.sort_by_key(|row| row.0);
        for (path, row) in old {
            let name = path.strip_prefix(&format!(".claude/{kind}/"));
            let name = name.and_then(|name| name.strip_suffix(".md"));
            let plain = name.is_some_and(|n| !n.is_empty() && !n.contains(['/', '\\', ':', '\0']));
            let place = &row["project_path"];
            let digest = row["sha256"].as_str().filter(|_| hex(&row["sha256"], 64));
            let one = |current: &String| one_file(path, current);
            let Some(digest) = digest
                .filter(|_| plain && place.as_str() == Some(path) && !inventory.iter().any(one))
            else {
                let message = format!("invalid retired {kind} path or lock entry: {path}");
                return Err(refused(message));
            };
            let target = reader.target(path)?;
            let state = match fs::symlink_metadata(&target) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(failed(&target, &error)),
                Ok(info) if !info.is_file() => "diverged",
                Ok(_) if digest == file_digest(&target)? => {
                    removals.push((path.into(), digest.into()));
                    "remove"
                }
                Ok(_) => "kept-locally-changed",
            };
            changes.push((path.into(), state));
        }
    }
    Ok(removals)
}
/// Can a disk that ignores case take both paths for one file? The table has every character
/// outside ASCII that folds to ASCII. A current path outside ASCII counts as the same: a file
/// stays rather than leaves by mistake.
fn one_file(path: &str, current: &str) -> bool {
    let fold = |c: char| match c {
        '\u{df}' | '\u{1e9e}' => "ss".into(),
        '\u{17f}' => "s".into(),
        '\u{37e}' => ";".into(),
        '\u{1fef}' => "`".into(),
        '\u{212a}' => "k".into(),
        '\u{fb00}' => "ff".into(),
        '\u{fb01}' => "fi".into(),
        '\u{fb02}' => "fl".into(),
        '\u{fb03}' => "ffi".into(),
        '\u{fb04}' => "ffl".into(),
        '\u{fb05}' | '\u{fb06}' => "st".into(),
        c => c.to_ascii_lowercase().to_string(),
    };
    let folded: String = path.chars().map(fold).collect();
    !current.is_ascii() || folded == current.to_ascii_lowercase()
}
