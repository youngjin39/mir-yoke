//! The parts of the enrollment, each held against the others: the lock of the project, its row in
//! the registry, its binding, the receipt of the account and the bytes of the active provider.
#![forbid(unsafe_code)]
use super::files::{
    exact, file_digest, folder, hex, object, read_json, real_file, refused, rows, same, text,
};
use super::reader::Reader;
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
    os::unix::fs::MetadataExt,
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
            Ok(info) if info.is_file() && info.mode() & 0o7777 == 0o600 => (),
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
        })
    }
    pub fn row(&self, key: &str) -> Option<&Value> {
        let row = self.registry["consumers"].get(key);
        row.filter(|row| row.is_object())
    }
    /// Rows with the `detached` field came with the third form of the registry.
    pub fn detached(&self, row: Option<&Value>) -> bool {
        let third = same(&self.registry["schema_version"], &Value::from(&json!(3)));
        third && row.is_some_and(|row| row.get("detached").is_some())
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
    fn contents(&self) -> Result<Contents, Error> {
        let (active, config) = (&self.at.active, &self.at.config);
        let markets = package::validate_marketplaces(active, config)?;
        let markets = markets.map(|(path, digest)| (path, object([("sha256", text(&digest))])));
        let mut plugins = Vec::new();
        for plugin in &config.plugins {
            let digest = self.digest(&active.join(&plugin.path), plugin, false)?;
            plugins.push((plugin.name.as_str(), text(&digest)));
        }
        Ok(Contents {
            markets: object(markets),
            plugins: object(plugins),
        })
    }
    /// The active provider, when it holds exactly what its receipt says and what `approvals` allow.
    fn proven(&self, approvals: &Value) -> Result<Option<Contents>, Error> {
        let contents = match self.contents() {
            Err(error) if ["CapabilityError", "OSError"].contains(&error.class.as_str()) => {
                return Ok(None);
            }
            contents => contents?,
        };
        let (receipt, config) = (&self.receipt, &self.at.config);
        let actual = |name: &str| &contents.plugins[name];
        let active = rows(receipt.get("plugins")).map(|row| row.0);
        let approved = self.at.approve(approvals, &contents.plugins, active);
        let server = config.plugin(mcp::NAME).is_none_or(|_| {
            let packages = packages(config, &contents.plugins);
            same(&receipt["mcp_packages"], &packages)
        });
        let proven = approved.is_ok()
            && server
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
        let config = &self.at.config;
        let second = |document: &Value| same(&document["schema_version"], &Value::from(&json!(2)));
        if !lock["plugins"].is_object()
            || !second(lock)
            || !second(&self.receipt)
            || plugins.iter().any(|name| config.plugin(name).is_none())
        {
            return Ok(false);
        }
        let Some(contents) = self.proven(&self.at.approvals)? else {
            return Ok(false);
        };
        let pinned = plugins.iter().all(|name| {
            let (row, digest) = (
                &lock["plugins"][name.as_str()],
                &contents.plugins[name.as_str()],
            );
            let plugin = config.plugin(name);
            let whole = plugin.filter(|plugin| plugin.kind == Kind::McpStdio);
            same(&row["sha256"], digest)
                && whole.is_none_or(|plugin| same(row, &metadata(config, plugin, digest)))
        });
        Ok(pinned && same(&lock["marketplaces"], &contents.markets) && self.union(&contents))
    }
    /// Is the set of active packages the union of what the registered projects select?
    fn union(&self, contents: &Contents) -> bool {
        let (registry, receipt) = (&self.registry, &self.receipt);
        let consumers = rows(registry.get("consumers"));
        let names = || {
            let detached = consumers.into_iter().any(|row| self.detached(Some(row.1)));
            let inventory = detached.then_some(&contents.plugins);
            self.registered(&self.at.bindings()?, inventory)
        };
        same(&registry["schema_version"], &Value::from(&json!(3)))
            && hex(&receipt["commit"], 40)
            && same(&registry["active_commit"], &receipt["commit"])
            && receipt["plugins"].truthy()
            && same(&registry["active_plugins"], &receipt["plugins"])
            && names().is_ok_and(|names| {
                names
                    == rows(receipt.get("plugins"))
                        .map(|row| row.0.to_owned())
                        .collect()
            })
    }
    /// The packages that the rows of the registry select. The `inventory` admits detached rows.
    pub fn registered(
        &self,
        bindings: &Value,
        inventory: Option<&Value>,
    ) -> Result<BTreeSet<String>, Error> {
        let config = &self.at.config;
        let invalid = || refused("global consumer registry is invalid");
        let consumers = self
            .registry
            .get("consumers")
            .filter(|rows| rows.is_object());
        let mut names = BTreeSet::new();
        for (root, row) in rows(Some(consumers.ok_or_else(invalid)?)) {
            if self.detached(Some(row)) {
                let inventory =
                    inventory.ok_or_else(|| refused("unverified detached consumer row"))?;
                self.detached_row(root, row, bindings)?;
                let plugins = rows(row.get("plugins")).map(|row| row.0);
                let known = plugins.filter(|name| inventory.get(name).is_some());
                names.extend(known.map(str::to_owned));
                continue;
            }
            let plugins = row.get("plugins").filter(|plugins| plugins.is_object());
            let profile = row["profile"].as_str();
            let sound = hex(&row["commit"], 40)
                && plugins.is_some()
                && profile.is_some_and(|profile| config.resolve_profile(profile).is_ok())
                && hex(&bindings[root], 64)
                && row["binding"] == bindings[root]
                && rows(plugins)
                    .all(|(name, digest)| config.plugin(name).is_some() && hex(digest, 64));
            if !sound {
                return Err(invalid());
            }
            names.extend(rows(plugins).map(|row| row.0.to_owned()));
        }
        Ok(names)
    }
    /// A project that left the account while others stayed. Its row must not name a folder that a
    /// reader or a writer uses.
    fn detached_row(&self, root: &str, row: &Value, bindings: &Value) -> Result<(), Error> {
        let plugins = row.get("plugins").filter(|plugins| plugins.is_object());
        let texts = |keys: &[&str]| keys.iter().all(|key| row[*key].as_text().is_some());
        if plugins.is_none()
            || !rows(plugins).all(|(_, digest)| digest.as_text().is_some())
            || !texts(&["commit", "profile"])
            || row
                .get("binding")
                .is_some_and(|binding| binding.as_text().is_none())
        {
            return Err(refused("unverified prior state"));
        }
        let path = Path::new(root);
        let plain: PathBuf = path.components().collect();
        let anchors = [
            &self.at.project,
            &self.at.home,
            &self.at.codex,
            &self.at.user.join(".claude"),
        ];
        let sound = row["detached"] == Value::Bool(true)
            && hex(&row["commit"], 40)
            && rows(plugins).all(|row| hex(row.1, 64))
            && path.is_absolute()
            && path.parent().is_some()
            && plain.as_os_str() == path.as_os_str()
            && !path.iter().any(|part| part == "..")
            && !root.contains('\0')
            && !anchors
                .iter()
                .any(|a| path.starts_with(a) || a.starts_with(path));
        if !sound {
            return Err(refused("invalid detached consumer row"));
        }
        if !hex(&bindings[root], 64) || row["binding"] != bindings[root] {
            return Err(refused("invalid detached consumer binding"));
        }
        Ok(())
    }
    /// Do the lock, the row and the binding of the project agree, on packages that are whole?
    pub fn enrolled(&self, lock: &Value, binding: &Value) -> bool {
        let (config, url) = (&self.at.config, &self.at.config.source_url);
        let Some(row) = self.row(&self.at.key) else {
            return false;
        };
        let source =
            json!({"url": url, "ref": config.source_ref, "commit": row["commit"].as_str()});
        let names = |value: &Value| -> Vec<String> {
            let mut names: Vec<_> = rows(Some(value)).map(|row| row.0.to_owned()).collect();
            names.sort();
            names
        };
        hex(binding, 64)
            && lock["consumer_binding"] == *binding
            && row["binding"] == *binding
            && hex(&row["commit"], 40)
            && same(&lock["source"], &Value::from(&source))
            && same(&lock["schema_version"], &Value::from(&json!(2)))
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
                    whole && locked(config, plugin, &lock["plugins"][name], digest)
                })
            })
    }
}
/// Is this the package that the project was enrolled with? What the lock records about a server
/// comes from the release that enrolled it, so there only the form counts.
fn locked(config: &Config, plugin: &Plugin, row: &Value, digest: &Value) -> bool {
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
        && !names(required).is_empty()
        && names(locked) == plugins.iter().cloned().collect()
        && names(locked) == names(required)
        && rows(Some(locked)).all(|(name, metadata)| {
            let digest = &metadata["sha256"];
            digest.as_text().is_some() && required[name] == *digest
        })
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
fn packages(config: &Config, digests: &Value) -> Value {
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
