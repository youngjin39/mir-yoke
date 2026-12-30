//! The parts of the enrollment, each held against the others: the lock of the project, its row in
//! the registry, its binding, the receipt of the account and the bytes of the active provider.
#![forbid(unsafe_code)]
use super::files::{
    exact, file_digest, folder, hex, object, random, read_json, real_file, refused, rows, same,
    text,
};
use super::older::form;
use super::reader::Reader;
use super::system::{PRIVATE, access};
use super::{mcp, native, package};
use crate::mir_cli::bootstrap::{
    Error, Host,
    capability_config::{self, Config, Kind, Pack, Plugin},
};
use crate::python_json::Value;
use serde_json::json;
use std::{
    collections::BTreeSet,
    fs, io,
    path::{Path, PathBuf},
};

impl Reader {
    pub fn lock_path(&self) -> PathBuf {
        self.project.join(".mir/capability-lock.json")
    }
    pub fn lock(&self) -> Result<Option<Value>, Error> {
        let path = self.lock_path();
        if folder(&self.project.join(".mir")).is_none() {
            return Err(refused("project .mir capability state path is unsafe"));
        }
        if path.is_symlink() {
            return Err(refused("project capability lock path is a symlink"));
        }
        let lock = read_json(&path)?;
        if let Some(lock) = &lock {
            records(lock, &self.config, false)?;
        }
        Ok(lock)
    }
    /// The profile that the caller or the lock names, with the MCP server when it is selected.
    pub fn profile(
        &self,
        requested: Option<&str>,
        lock: Option<&Value>,
        server: Option<bool>,
    ) -> Result<(String, Pack), Error> {
        let requested = requested.filter(|name| !name.is_empty()).map(text);
        let recorded = lock.and_then(|lock| lock.get("profile")).cloned();
        let profile = requested.or(recorded).filter(Value::truthy);
        let profile = profile.unwrap_or_else(|| text("default"));
        let profile = profile.as_str();
        let profile = profile.ok_or_else(|| refused("capability lock profile is invalid"))?;
        let (profile, pack) = self.config.resolve_profile(profile)?;
        let mut pack = pack.clone();
        let locked = lock.is_some_and(|lock| lock["plugins"].get(mcp::NAME).is_some());
        if server.unwrap_or(locked) {
            if self.config.plugin(mcp::NAME).is_none() {
                let message = "MCP opt-in requires schema 5 mir-mcp admission";
                return Err(refused(message));
            }
            pack.plugins.push(mcp::NAME.into());
        }
        Ok((profile.into(), pack))
    }
    /// The private ledger: the binding of every enrolled project.
    pub fn bindings(&self) -> Result<Value, Error> {
        let path = self.home.join("consumer-bindings.json");
        let invalid = || refused("consumer binding ledger is invalid");
        match fs::symlink_metadata(&path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(object([])),
            Ok(info) if info.is_file() && access(&path, &info) == PRIVATE => (),
            _ => return Err(invalid()),
        }
        let ledger = read_json(&path)?.ok_or_else(invalid)?;
        let bindings = &ledger["consumers"];
        let known = same(&ledger["schema_version"], &Value::from(&json!(1)));
        if !known || !bindings.is_object() || !rows(Some(bindings)).all(|row| hex(row.1, 64)) {
            return Err(invalid());
        }
        Ok(bindings.clone())
    }
}
/// The native programs that a document records. A `portable` record names no place of a computer.
pub fn records(document: &Value, config: &Config, portable: bool) -> Result<Value, Error> {
    let none = object([]);
    let records = document.get("native_artifacts").unwrap_or(&none);
    let known: Vec<_> = config.plugins.iter().map(|p| p.name.as_str()).collect();
    native::validate_artifacts(&records.to_serde(), &json!(known), portable).map_err(refused)?;
    Ok(records.clone())
}
/// The agents or commands of the lock against the files of the project.
pub fn managed(
    reader: &Reader,
    lock: Option<&Value>,
    key: &str,
    paths: &[String],
) -> Result<Value, Error> {
    let none = object([]);
    let locked = lock.and_then(|lock| lock.get(key)).unwrap_or(&none);
    if !locked.is_object() {
        let message = format!("capability lock {key} field is invalid");
        return Err(refused(message));
    }
    let mut states = Vec::new();
    for path in paths {
        let (row, target) = (&locked[path.as_str()], reader.project.join(path));
        let state = match row["sha256"].as_str() {
            None => "unlocked",
            Some(_) if !real_file(&target) => "missing",
            Some(digest) if file_digest(&target)? != digest => "diverged",
            Some(_) => match reader.config.commands.get(path) {
                Some(skill) if row["codex_skill"].as_str() != Some(skill) => "mapping-mismatch",
                _ => "unchanged",
            },
        };
        states.push((path.as_str(), text(state)));
    }
    Ok(object(states))
}
/// `Null` when the value has no such key.
pub fn commit(document: Option<&Value>) -> &Value {
    document.map_or(&Value::Null, |document| &document["commit"])
}

/// The two shared state documents of one reading, and what the active provider holds.
pub struct State<'a> {
    pub at: &'a Reader,
    /// `Null` without a receipt.
    pub receipt: Value,
    pub registry: Value,
    records: Result<Value, Error>,
    /// The own project may come back to the account that it left.
    pub returning: bool,
}
/// The marketplaces and the packages of the active provider, each with its digest.
pub struct Contents {
    pub markets: Value,
    pub plugins: Value,
}
impl<'a> State<'a> {
    pub fn read(at: &'a Reader) -> Result<Self, Error> {
        let receipt = at.receipt()?.unwrap_or(Value::Null);
        Ok(Self {
            at,
            records: records(&receipt, &at.config, false),
            receipt,
            registry: at.registry()?,
            returning: false,
        })
    }
    /// A provider that no receipt describes yet, with the native programs of its source.
    pub fn candidate(at: &'a Reader, records: &Value) -> Self {
        Self {
            at,
            receipt: Value::Null,
            registry: Value::Null,
            records: Ok(records.clone()),
            returning: false,
        }
    }
    pub fn row(&self, key: &str) -> Option<&Value> {
        let row = self.registry["consumers"].get(key);
        row.filter(|row| row.is_object())
    }
    /// Rows with the `detached` field came with the third form of the registry.
    pub fn detached(&self, row: Option<&Value>) -> bool {
        form(&self.registry, 3) && row.is_some_and(|row| row.get("detached").is_some())
    }
    pub fn digest(&self, root: &Path, plugin: &Plugin, bytes: bool) -> Result<String, Error> {
        let records = self.records.as_ref().map_err(Error::clone)?;
        let tree = native::source_tree(root, &plugin.name, records, &self.at.target)?;
        if bytes {
            tree.digest()
        } else {
            package::validate_plugin(&tree, &plugin.name, plugin.kind)
        }
    }
    /// The digest that 0.8.0 recorded. It had only packages with skills.
    pub fn first_digest(&self, root: &Path, plugin: &Plugin) -> Result<String, Error> {
        let records = self.records.as_ref().map_err(Error::clone)?;
        let tree = native::source_tree(root, &plugin.name, records, &self.at.target)?;
        package::validate_plugin(&tree, &plugin.name, Kind::Skills)?;
        tree.first_digest()
    }
    fn contents(&self) -> Result<Contents, Error> {
        let (active, config) = (&self.at.active, &self.at.config);
        let markets = super::plan::markets(active, config)?;
        let mut plugins = Vec::new();
        for plugin in &config.plugins {
            let digest = self.digest(&active.join(&plugin.path), plugin, false)?;
            plugins.push((plugin.name.as_str(), text(&digest)));
        }
        Ok(Contents {
            markets,
            plugins: object(plugins),
        })
    }
    /// The active provider, when it is whole and `approvals` allow these packages of it.
    pub fn held<'n>(
        &self,
        approvals: &Value,
        names: impl Iterator<Item = &'n str>,
    ) -> Result<Option<Contents>, Error> {
        let contents = match self.contents() {
            Err(error) if ["CapabilityError", "OSError"].contains(&error.class.as_str()) => {
                return Ok(None);
            }
            contents => contents?,
        };
        let approved = self.at.approve(approvals, &contents.plugins, names);
        Ok(approved.is_ok().then_some(contents))
    }
    /// The active provider, when it holds exactly what its receipt says and what `approvals` allow.
    pub fn proven(&self, approvals: &Value) -> Result<Option<Contents>, Error> {
        let (receipt, config) = (&self.receipt, &self.at.config);
        let active = rows(receipt.get("plugins")).map(|row| row.0);
        let Some(contents) = self.held(approvals, active)? else {
            return Ok(None);
        };
        let actual = |name: &str| &contents.plugins[name];
        let server = config.plugin(mcp::NAME).is_none_or(|_| {
            let packages = packages(config, &contents.plugins);
            same(&receipt["mcp_packages"], &packages)
        });
        let proven = server
            && same(&receipt["materialized_plugins"], &contents.plugins)
            && same(&receipt["marketplaces"], &contents.markets)
            && receipt["plugins"].is_object()
            && rows(receipt.get("plugins")).all(|(name, digest)| same(actual(name), digest));
        Ok(proven.then_some(contents))
    }
    /// Is the active provider the one that its receipt describes?
    pub fn provider_integrity(&self, host: &mut impl Host) -> Result<bool, Error> {
        let receipt = &self.receipt;
        let root = receipt["materialized_root"].as_str();
        let root = root.map(|root| super::reader::place(host, Path::new(root)));
        let approvals = if self.at.provider_only {
            self.recorded_approvals()
        } else {
            Some(self.at.approvals.clone())
        };
        let Some(approvals) = approvals else {
            return Ok(false);
        };
        let server = self.at.config.plugin(mcp::NAME).is_some();
        Ok(
            receipt["source_url"].as_str() == Some(&self.at.config.source_url)
                && root.transpose()?.as_ref() == Some(&self.at.active)
                && (server || !receipt["mcp_packages"].truthy())
                && self.proven(&approvals)?.is_some(),
        )
    }
    /// An observer checks the approvals that the activating project recorded. An older receipt has
    /// only the one of the MCP server.
    pub fn recorded_approvals(&self) -> Option<Value> {
        let recorded = self.receipt.get("consumer_digest_acknowledgements");
        if let Some(recorded) = recorded {
            return recorded.is_object().then(|| recorded.clone());
        }
        let server = self.receipt.get("mcp_digest_acknowledgements");
        if server.is_some_and(|server| !server.is_object()) {
            return None;
        }
        let own = rows(Some(&self.at.approvals)).filter(|row| row.0 != mcp::NAME);
        let server = rows(server).filter(|row| row.0 == mcp::NAME);
        let server = server.filter(|_| self.at.config.plugin(mcp::NAME).is_some());
        Some(object(
            own.chain(server)
                .map(|(name, digest)| (name, digest.clone())),
        ))
    }
    /// Does the provider hold what the lock pins, with every part of the state in agreement?
    pub fn active_integrity(
        &self,
        lock: Option<&Value>,
        plugins: &[String],
    ) -> Result<bool, Error> {
        let Some(lock) = lock else { return Ok(false) };
        let (config, receipt) = (&self.at.config, &self.receipt);
        let (new, first) = (form(receipt, 2), form(receipt, 1));
        let known = match form(lock, 2) {
            true => new,
            // The lock of 0.8.0 knows no marketplace; nor does its receipt, which may be gone.
            false => {
                let without = first && receipt["materialized_plugins"].is_null();
                let without = without && receipt["marketplaces"].is_null();
                let receipt = new || without || receipt["schema_version"].is_null();
                config.schema < 3 && lock["marketplaces"].is_null() && receipt
            }
        };
        if !known || !lock["plugins"].is_object() {
            return Ok(false);
        }
        let contents = if new {
            self.proven(&self.at.approvals)?
        } else {
            let active = rows(receipt.get("plugins")).map(|row| row.0);
            let own = plugins.iter().map(String::as_str);
            let own = own.filter(|_| receipt.is_null());
            self.held(&self.at.approvals, active.chain(own))?
        };
        let Some(contents) = contents else {
            return Ok(false);
        };
        let pinned = plugins.iter().all(|name| {
            let name = name.as_str();
            let (row, digest) = (&lock["plugins"][name], &contents.plugins[name]);
            config.plugin(name).is_some_and(|plugin| {
                let whole = || same(row, &metadata(config, plugin, digest));
                same(&row["sha256"], digest) && (plugin.kind != Kind::McpStdio || whole())
            })
        });
        let markets = form(lock, 1) || same(&lock["marketplaces"], &contents.markets);
        Ok(pinned && markets && (!new || self.union(&contents.plugins)?))
    }
    /// Is the set of active packages the union of what the registered projects select?
    pub fn union(&self, inventory: &Value) -> Result<bool, Error> {
        let (registry, receipt) = (&self.registry, &self.receipt);
        let commit = &receipt["commit"];
        if !hex(commit, 40)
            || !same(&registry["active_commit"], commit)
            || !receipt["plugins"].truthy()
            || !same(&registry["active_plugins"], &receipt["plugins"])
        {
            return Ok(false);
        }
        let selected = if form(registry, 3) {
            self.registered(inventory)
        } else if let (true, Ok(bindings)) = (form(registry, 2), self.at.bindings()) {
            self.selected(&registry["consumers"], commit, inventory, &bindings, None)?
        } else {
            None
        };
        let active = rows(receipt.get("plugins")).map(|row| row.0.to_owned());
        Ok(selected == Some(active.collect()))
    }
    /// The packages that the rows of the registry select, when every row is sound.
    fn registered(&self, inventory: &Value) -> Option<BTreeSet<String>> {
        let bindings = self.at.bindings().ok()?;
        let rows = &self.registry["consumers"];
        let names = self
            .at
            .registered(rows, &bindings, inventory, self.returning);
        names.ok()
    }
    /// Do the lock and the row of a project say the same, on packages that are whole?
    pub fn matches(&self, lock: &Value, row: &Value, binding: &Value) -> bool {
        let (config, url) = (&self.at.config, &self.at.config.source_url);
        let bound = config.schema >= 3;
        let source =
            json!({"url": url, "ref": config.source_ref, "commit": row["commit"].as_str()});
        let names = |value: &Value| -> BTreeSet<String> {
            rows(Some(value)).map(|row| row.0.to_owned()).collect()
        };
        lock["source"]["commit"] == row["commit"]
            && (!bound
                || same(&lock["source"], &Value::from(&source))
                    && form(lock, 2)
                    && lock["consumer_binding"] == *binding)
            && lock["plugins"].is_object()
            && row["plugins"].is_object()
            && names(&lock["plugins"]) == names(&row["plugins"])
            && self.records.as_ref().is_ok_and(|records| {
                rows(row.get("plugins")).all(|(name, digest)| {
                    let Some(plugin) = config.plugin(name) else {
                        return false;
                    };
                    let root = self.at.active.join(&plugin.path);
                    let gone = !root.exists() && !root.is_symlink();
                    let whole =
                        gone || native::source_tree(&root, name, records, &self.at.target).is_ok();
                    let held = &lock["plugins"][name];
                    let same = match bound {
                        true => locked(config, plugin, held, digest),
                        false => held["sha256"] == *digest,
                    };
                    whole && same
                })
            })
    }
}
/// Is this the package that the project was enrolled with? What the lock records about a server
/// comes from the release that enrolled it, so there only the form counts.
pub fn locked(config: &Config, plugin: &Plugin, row: &Value, digest: &Value) -> bool {
    let expected = metadata(config, plugin, digest);
    let keys: Vec<_> = rows(Some(&expected)).map(|row| row.0).collect();
    if !exact(row, &keys)
        || !["path", "package_kind", "sha256"]
            .iter()
            .all(|k| row[*k] == expected[*k])
    {
        return false;
    }
    let (contract, current) = (&row["mcp"], &expected["mcp"]);
    if current.is_null() {
        return true;
    }
    let keys: Vec<_> = rows(Some(current)).map(|row| row.0).collect();
    let filled = |value: &Value| value.as_text().is_some_and(|text| !text.is_empty());
    let list = |value: &Value| {
        let list = value.as_array().filter(|list| !list.is_empty());
        list.is_some_and(|list| list.iter().all(filled))
    };
    let names = |value: &Value| {
        let mut seen = value.as_array().into_iter().flatten().enumerate();
        list(value)
            && seen.all(|(at, name)| !value.as_array().is_some_and(|l| l[..at].contains(name)))
    };
    let launcher = |launcher: &Value| {
        let keys = [&["command", "args"][..], &["command", "args", "cwd"]];
        keys.iter().any(|keys| exact(launcher, keys))
            && filled(&launcher["command"])
            && list(&launcher["args"])
            && launcher.get("cwd").is_none_or(filled)
    };
    let launchers = &contract["launchers"];
    let runtimes: Vec<_> = rows(current.get("launchers")).map(|row| row.0).collect();
    exact(contract, &keys)
        && contract["path"] == row["path"]
        && contract["package_kind"] == row["package_kind"]
        && contract["server"].as_str() == Some(&plugin.name)
        && same(&contract["runtimes"], &current["runtimes"])
        && names(&contract["files"])
        && names(&contract["tools"])
        && contract["files"]
            .as_array()
            .is_some_and(|f| f.contains(&contract["schema_source"]))
        && exact(launchers, &runtimes)
        && rows(Some(launchers)).all(|row| launcher(row.1))
}
/// Do the lock and the row of the project select the same packages?
pub fn consumer_integrity(lock: Option<&Value>, row: Option<&Value>, plugins: &[String]) -> bool {
    let (Some(lock), Some(row)) = (lock, row) else {
        return false;
    };
    let names = |value: &Value| -> BTreeSet<String> {
        rows(Some(value)).map(|row| row.0.to_owned()).collect()
    };
    let (locked, required) = (&lock["plugins"], &row["plugins"]);
    lock["source"].is_object()
        && same(&row["commit"], commit(lock.get("source")))
        && names(locked) == plugins.iter().cloned().collect()
        && names(locked) == names(required)
        && rows(Some(locked)).all(|(name, metadata)| {
            let digest = &metadata["sha256"];
            digest.as_text().is_some() && required[name] == *digest
        })
}
/// Is the project not enrolled yet, or enrolled with every part in agreement?
pub fn current(reader: &Reader, lock: Option<&Value>, registry: &Value) -> Result<bool, Error> {
    let bindings = reader.bindings();
    let binding = bindings.and_then(|bindings| match reader.config.schema < 3 {
        true => Ok(Value::Null), // A configuration of that time knows no binding.
        false => binding(reader, lock, registry, &bindings),
    });
    match binding {
        Err(error) if error.mro.is_empty() => Err(error),
        binding => Ok(binding.is_ok()),
    }
}
/// The binding of an enrolled project. One that is not enrolled yet gets a new one, and so does one
/// of 0.8.0 whose lock is whole.
pub fn binding(
    reader: &Reader,
    lock: Option<&Value>,
    registry: &Value,
    bindings: &Value,
) -> Result<Value, Error> {
    let binding = &bindings[reader.key.as_str()];
    let row = registry["consumers"].get(&reader.key);
    let row = row.filter(|row| !row.is_null());
    let new = || random(32).map(|binding| text(&binding));
    let Some(row) = row else {
        return if lock.is_none() && binding.is_null() {
            new()
        } else {
            Err(refused("current consumer enrollment is invalid"))
        };
    };
    if (form(registry, 1) || form(registry, 2))
        && binding.is_null()
        && reader.genuine(&reader.key, row)?
    {
        return new();
    }
    if let Some(lock) = lock
        && hex(binding, 64)
        && row["binding"] == *binding
        && hex(&row["commit"], 40)
        && State::read(reader)?.matches(lock, row, binding)
    {
        return Ok(binding.clone());
    }
    Err(refused("current consumer enrollment is invalid"))
}
/// What the lock and the receipt record about the server beside its digest.
pub fn contract(config: &Config) -> serde_json::Value {
    let mut contract = capability_config::mcp_metadata();
    contract["runtimes"] = json!(config.required_runtimes);
    contract["launchers"] =
        json!({"claude": mcp::launcher("claude"), "codex": mcp::launcher("codex")});
    contract["schema_source"] = json!("mir_mcp.py");
    contract
}
/// The server packages of the receipt.
pub fn packages(config: &Config, digests: &Value) -> Value {
    let mut package = contract(config);
    package["sha256"] = digests[mcp::NAME].to_serde();
    Value::from(&json!({mcp::NAME: package}))
}
/// One package in the lock.
pub fn metadata(config: &Config, plugin: &Plugin, digest: &Value) -> Value {
    let kind = plugin.kind.name();
    let mut row = json!({"path": plugin.path, "package_kind": kind, "sha256": digest.to_serde()});
    if plugin.kind == Kind::McpStdio {
        row["mcp"] = contract(config);
    }
    Value::from(&row)
}
