//! `check`, and the previews of `sync` and `update`: what an apply would change in the project.
#![forbid(unsafe_code)]
use super::enrollment::{self, State};
use super::files::{
    Tree, file_digest, hex, object, read_json, real_file, refused, rows, same, text, texts,
};
use super::reader::{self, Reader, Request, elsewhere};
use super::{git, package, status};
use crate::mir_cli::bootstrap::{
    Error, Host,
    capability_config::{self, Kind},
};
use crate::python_json::Value;
use serde_json::json;
use std::{collections::BTreeSet, env, fs, io, path::Path};

const SOURCES: &str = "config/capability-sources.json";
/// What a path of the source means for the file of the project with the same name.
type Changes = Vec<(String, &'static str)>;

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
        |reader, host| plan(reader.clone(), operation, (profile, server), host),
    )
}

fn plan(
    mut reader: Reader,
    operation: &str,
    (profile, server): (Option<&str>, Option<bool>),
    host: &mut impl Host,
) -> Result<Value, Error> {
    let lock = reader.lock()?;
    let lock = lock.as_ref();
    let (mut name, mut pack) = reader.profile(profile, lock, server)?;
    let registry = reader.registry();
    if let Ok(registry) = &registry {
        let row = &registry["consumers"][reader.key.as_str()];
        let forms = [1, 2].map(|form| Value::from(&json!(form)));
        let older = forms
            .iter()
            .any(|form| same(form, &registry["schema_version"]));
        if older && row.is_object() && row.get("binding").is_none() {
            return Err(elsewhere()); // An enrollment of 0.8.0 or older.
        }
    }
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

    let folder = tempfile::Builder::new();
    let folder = { folder }
        .prefix("mir-capability-check-")
        .rand_bytes(8)
        .tempdir();
    let folder = folder.map_err(|_| elsewhere())?;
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
    let records = offered_records(&checkout, config);
    let mut digests = Vec::new();
    for plugin in &config.plugins {
        let tree = Tree::read(&checkout.join(&plugin.path))?;
        let digest = package::validate_plugin(&tree, &plugin.name, plugin.kind)?;
        digests.push((plugin.name.as_str(), text(&digest)));
    }
    let used = rows(registry.get("active_plugins")).map(|row| row.0);
    let used = used.chain(pack.plugins.iter().map(String::as_str));
    reader.approve(&reader.approvals, &object(digests), used)?;
    package::validate_marketplaces(&checkout, config)?;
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
    let hashed = |path: &String| Ok((path.clone(), text(&file_digest(&checkout.join(path))?)));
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
    let plugins = pack.plugins.iter().filter_map(|name| config.plugin(name));
    let collisions = status::collisions(reader, &status::skill_names(&checkout, plugins)?);
    let mut agents = changes(reader, lock, "agents", &agents, &pack.agents)?;
    let mut commands = changes(reader, lock, "commands", &commands, &pack.commands)?;
    retired(reader, lock, "agents", &config.agents, &mut agents)?;
    let inventory: Vec<_> = config.commands.keys().cloned().collect();
    retired(reader, lock, "commands", &inventory, &mut commands)?;
    let missing = reader.missing_paths();

    let sound = |changes: &Changes| changes.iter().all(|row| row.1 != "diverged");
    let ready = current(reader, lock, &registry)?
        && !collisions.truthy()
        && missing.is_empty()
        && sound(&agents)
        && sound(&commands);
    let shown = |changes: &Changes| {
        object(
            changes
                .iter()
                .map(|(path, state)| (path.as_str(), text(state))),
        )
    };
    let newer = locked.truthy() && locked.as_str() != Some(&remote);
    Ok(object([
        ("operation", text(operation)),
        ("dry_run", Value::Bool(true)),
        ("profile", text(&name)),
        ("plugins", texts(pack.plugins.iter().map(String::as_str))),
        ("locked_commit", locked.clone()),
        ("remote_commit", text(&remote)),
        ("required_commit", text(required)),
        ("update_available", Value::Bool(newer)),
        ("pending_local_update", Value::Bool(pending)),
        ("collisions", collisions),
        ("missing_project_paths", texts(missing)),
        ("agent_changes", shown(&agents)),
        ("command_changes", shown(&commands)),
        ("command_skill_map", status::mappings(config, &pack)),
        ("native_artifacts", placements(&records, &reader.target)),
        ("managed_surfaces", status::surfaces(config, &pack)),
        ("runtime_support", config.runtime_support.clone()),
        ("ready_to_apply", Value::Bool(ready)),
    ]))
}

/// The native programs that the source offers. A record that cannot be used is a warning: the
/// packages work without them.
fn offered_records(checkout: &Path, config: &capability_config::Config) -> Value {
    let none = object([]);
    let records = read_json(&checkout.join(git::RECORD)).and_then(|document| {
        let document = document.unwrap_or_else(|| none.clone());
        enrollment::records(&document, config, true)
    });
    records.unwrap_or_else(|error| {
        eprintln!("Warning: native artifacts skipped: {error}; native hooks unavailable");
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
    offered: &[(String, Value)],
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
        let target = reader.target(path)?;
        let absent = !target.exists() && !target.is_symlink();
        let held = real_file(&target)
            .then(|| file_digest(&target))
            .transpose()?;
        let is = |digest: &Value| held.is_some() && digest.as_str() == held.as_deref();
        let state = if !selected.contains(path) {
            match reader.config.provider_local.contains(path) {
                _ if absent => "absent",
                true if is(digest) => "provider-local",
                true => "provider-local-diverged",
                false if is(digest) || is(old) => "remove",
                false => "diverged",
            }
        } else if old.is_null() {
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
    kind: &str,
    inventory: &[String],
    changes: &mut Changes,
) -> Result<(), Error> {
    let locked = rows(lock.and_then(|lock| lock.get(kind)));
    let mut old: Vec<_> = locked
        .filter(|row| !inventory.iter().any(|path| path == row.0))
        .collect();
    old.sort_by_key(|row| row.0);
    for (path, row) in old {
        let name = path.strip_prefix(&format!(".claude/{kind}/"));
        let name = name.and_then(|name| name.strip_suffix(".md"));
        let plain = name.is_some_and(|n| !n.is_empty() && !n.contains(['/', '\\', ':', '\0']));
        let (digest, place) = (&row["sha256"], &row["project_path"]);
        if !plain
            || !hex(digest, 64)
            || place.as_str() != Some(path)
            || inventory.iter().any(|current| one_file(path, current))
        {
            let message = format!("invalid retired {kind} path or lock entry: {path}");
            return Err(refused(message));
        }
        let target = reader.target(path)?;
        let state = match fs::symlink_metadata(&target) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(_) => return Err(elsewhere()),
            Ok(info) if !info.is_file() => "diverged",
            Ok(_) if digest.as_str() == Some(&file_digest(&target)?) => "remove",
            Ok(_) => "kept-locally-changed",
        };
        changes.push((path.into(), state));
    }
    Ok(())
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
/// Is the project not enrolled yet, or enrolled with every part in agreement?
fn current(reader: &Reader, lock: Option<&Value>, registry: &Value) -> Result<bool, Error> {
    if reader.config.schema < 3 {
        return Ok(true);
    }
    let checked = || -> Result<bool, Error> {
        let bindings = reader.bindings()?;
        let binding = &bindings[reader.key.as_str()];
        let row = registry["consumers"].get(&reader.key);
        if lock.is_none() && row.is_none_or(Value::is_null) && binding.is_null() {
            return Ok(true);
        }
        let Some(lock) = lock else { return Ok(false) };
        Ok(State::read(reader)?.enrolled(lock, binding))
    };
    match checked() {
        Err(error) if !error.mro.is_empty() => Ok(false),
        checked => checked,
    }
}
