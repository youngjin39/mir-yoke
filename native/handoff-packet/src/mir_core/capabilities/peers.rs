//! The other projects of the account. One whose folder or lock is gone leaves the account when an
//! apply passes by: its row stays, marked as detached, and holds the provider back no more.
#![forbid(unsafe_code)]
use super::disk::Disk;
use super::enrollment::{State, locked};
use super::files::{hex, read_json, refused, rows, same, set, text};
use super::reader::{Reader, found, identity};
use crate::mir_cli::bootstrap::{Error, Host};
use crate::python_json::{self, Value};
use serde_json::json;
use std::{
    collections::BTreeSet,
    fs,
    io::{self, Read},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    time::Duration,
};

fn text_of(value: &Value) -> bool {
    value.as_text().is_some()
}
/// Is this the whole number, written as one?
fn number(value: &Value, wanted: &str) -> bool {
    matches!(value, Value::Number(number) if number.token == wanted)
}
/// A path as the registry names a project: absolute, and without a step that means nothing.
fn plain(root: &str) -> bool {
    let path = Path::new(root);
    let parts: PathBuf = path.components().collect();
    path.is_absolute()
        && path.parent().is_some()
        && parts.as_os_str() == path.as_os_str()
        && !path.iter().any(|part| part == "..")
        && !root.contains('\0')
}

impl Reader {
    /// The packages that the rows select. Each row has to be sound; a project that left may name a
    /// package that the provider no longer has. The own project may be `returning` from there.
    pub fn registered(
        &self,
        consumers: &Value,
        bindings: &Value,
        inventory: &Value,
        returning: bool,
    ) -> Result<BTreeSet<String>, Error> {
        let invalid = || refused("global consumer registry is invalid");
        if !consumers.is_object() {
            return Err(invalid());
        }
        let mut names = BTreeSet::new();
        for (root, row) in rows(Some(consumers)) {
            let detached = row.get("detached");
            let plugins = row.get("plugins").filter(|plugins| plugins.is_object());
            if let Some(detached) = detached {
                if returning && root == self.key && *detached == Value::Bool(true) {
                    formed(row)?;
                } else {
                    self.detached(root, row, bindings)?;
                }
            } else {
                let profile = row["profile"].as_str();
                let known = |plugin: (&str, &Value)| {
                    self.config.plugin(plugin.0).is_some() && hex(plugin.1, 64)
                };
                let sound = plugins.is_some()
                    && hex(&row["commit"], 40)
                    && hex(&bindings[root], 64)
                    && row["binding"] == bindings[root]
                    && rows(plugins).all(known)
                    && profile.is_some_and(|name| self.config.resolve_profile(name).is_ok());
                if !sound {
                    return Err(invalid());
                }
            }
            let plugins = rows(plugins).map(|row| row.0);
            let plugins =
                plugins.filter(|name| detached.is_none() || inventory.get(name).is_some());
            names.extend(plugins.map(str::to_owned));
        }
        Ok(names)
    }
    /// A project that left the account. Its row must not name a folder that a reader or a writer
    /// uses.
    fn detached(&self, root: &str, row: &Value, bindings: &Value) -> Result<(), Error> {
        let invalid = || refused("invalid detached consumer row");
        if row["detached"] != Value::Bool(true) {
            return Err(invalid());
        }
        formed(row)?;
        if !hex(&row["commit"], 40) || !rows(row.get("plugins")).all(|row| hex(row.1, 64)) {
            return Err(invalid());
        }
        if !hex(&bindings[root], 64) || row["binding"] != bindings[root] {
            return Err(refused("invalid detached consumer binding"));
        }
        let path = Path::new(root);
        let mut anchors = self.anchors().into_iter();
        if !plain(root) || anchors.any(|a| path.starts_with(&a) || a.starts_with(path)) {
            return Err(invalid());
        }
        Ok(())
    }
    fn anchors(&self) -> [PathBuf; 4] {
        let claude = self.user.join(".claude");
        [
            self.project.clone(),
            self.home.clone(),
            self.codex.clone(),
            claude,
        ]
    }
}
fn formed(row: &Value) -> Result<(), Error> {
    let sound = row["plugins"].is_object()
        && rows(row.get("plugins")).all(|row| text_of(row.1))
        && text_of(&row["commit"])
        && text_of(&row["profile"])
        && row.get("binding").is_none_or(text_of);
    let refusal = || refused("unverified prior state");
    sound.then_some(()).ok_or_else(refusal)
}
/// Do a lock and its row belong together, whatever the provider holds?
fn bound(lock: &Value, row: &Value, binding: &Value) -> bool {
    let (held, required) = (&lock["plugins"], &row["plugins"]);
    let names = |value: &Value| rows(Some(value)).map(|row| row.0.to_owned()).collect();
    let (left, right): (BTreeSet<_>, BTreeSet<_>) = (names(held), names(required));
    number(&lock["schema_version"], "2")
        && lock["profile"] == row["profile"]
        && hex(binding, 64)
        && lock["consumer_binding"] == *binding
        && row["binding"] == *binding
        && hex(&row["commit"], 40)
        && lock["source"]["commit"] == row["commit"]
        && held.is_object()
        && required.is_object()
        && left == right
        && rows(Some(required)).all(|(name, digest)| {
            hex(digest, 64) && held[name].is_object() && held[name]["sha256"] == *digest
        })
}
/// Is the lock of this source? A project may follow another name of the same commit.
fn sourced(at: &Reader, lock: &Value, commit: &Value) -> bool {
    let named = lock["source"]["ref"].as_text();
    let source = json!({"url": at.config.source_url,
        "ref": lock["source"]["ref"].to_serde(), "commit": commit.to_serde()});
    named.is_some_and(|name| !name.is_empty()) && same(&lock["source"], &Value::from(&source))
}
fn packaged(at: &Reader, lock: &Value, row: &Value) -> bool {
    rows(row.get("plugins")).all(|(name, digest)| {
        let plugin = at.config.plugin(name);
        plugin.is_some_and(|plugin| locked(&at.config, plugin, &lock["plugins"][name], digest))
    })
}

/// What an apply needs to know before it may detach a project.
pub struct Peers {
    /// `Ok` when every part of the state before this apply agrees, down to the two runtimes.
    pub proof: Result<(), Error>,
    /// The commit of the provider, and the one of the apply.
    commits: [Value; 2],
}
impl Peers {
    /// None when no project can be concerned.
    pub fn sample(
        at: &Reader,
        registry: &mut Value,
        bindings: &Value,
        commit: &str,
        host: &mut impl Host,
    ) -> Result<Option<Self>, Error> {
        let commits = [registry["active_commit"].clone(), text(commit)];
        let marked = |row: &Value| row.get("detached").is_some();
        let consumers = || rows(registry.get("consumers"));
        let concerned = |(root, row): (&str, &Value)| {
            marked(row) || (root != at.key && commits.contains(&row["commit"]))
        };
        if !number(&registry["schema_version"], "3") || !consumers().any(concerned) {
            return Ok(None);
        }
        let detached = consumers().any(|row| marked(row.1));
        // The proof reads its own documents: they have to be the ones that this apply writes.
        let proof = proof(at, host).and_then(|()| {
            let bound = at.bindings().is_ok_and(|held| same(&held, bindings));
            let rows = at.registry().is_ok_and(|held| same(&held, registry));
            let refusal = || refused("state changed");
            (bound && rows).then_some(()).ok_or_else(refusal)
        });
        let peers = Self { proof, commits };
        let early = peers.faults(at, registry, bindings)?;
        if detached || !early.is_empty() {
            peers.proof.clone()?;
        }
        detach(registry, &early);
        Ok(Some(peers))
    }
    /// The projects of the provider whose lock is gone or does not belong to their row. A path that
    /// is not what it seems is a refusal and no reason to detach.
    pub fn faults(
        &self,
        at: &Reader,
        registry: &Value,
        bindings: &Value,
    ) -> Result<BTreeSet<String>, Error> {
        let invalid = || refused("invalid peer lock path");
        let place = |info: &fs::Metadata| (info.dev(), info.ino());
        let mut seen = BTreeSet::new();
        let documents = ["consumers.json", "consumer-bindings.json", "active.json"];
        let documents = documents.map(|name| at.home.join(name));
        let own = [at.lock_path(), at.project.join(".mir")];
        for path in at.anchors().into_iter().chain(documents).chain(own) {
            match fs::metadata(path) {
                Ok(info) => drop(seen.insert(place(&info))),
                Err(error) if error.kind() == io::ErrorKind::NotFound => (),
                Err(_) => return Err(invalid()),
            }
        }
        let mut faults = BTreeSet::new();
        for (root, row) in rows(registry.get("consumers")) {
            let concerned = self.commits.contains(&row["commit"]);
            if root == at.key || row.get("detached").is_some() || !concerned {
                continue;
            }
            // `None` when the lock is not there.
            let mut read = || -> Result<Option<Vec<u8>>, Error> {
                if !plain(root) {
                    return Err(invalid());
                }
                let state = Path::new(root).join(".mir");
                let mut folders: Vec<_> = state.ancestors().collect();
                folders.pop();
                for folder in folders.into_iter().rev() {
                    match found(folder).ok_or_else(invalid)? {
                        None => return Ok(None),
                        Some(info) if info.is_dir() && !seen.contains(&place(&info)) => (),
                        Some(_) => return Err(invalid()),
                    }
                }
                let path = state.join("capability-lock.json");
                let Some(info) = found(&path).ok_or_else(invalid)? else {
                    return Ok(None);
                };
                let flags = libc::O_NOFOLLOW | libc::O_NONBLOCK;
                let mut options = fs::OpenOptions::new();
                let file = options.read(true).custom_flags(flags).open(path);
                let mut file = match file {
                    Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
                    file => file.map_err(|_| invalid())?,
                };
                let opened = file.metadata().map_err(|_| invalid())?;
                if !info.is_file() || place(&opened) != place(&info) || !seen.insert(place(&info)) {
                    return Err(invalid());
                }
                let mut bytes = Vec::new();
                file.read_to_end(&mut bytes).map_err(|_| invalid())?;
                Ok(Some(bytes))
            };
            let lock = read()?.and_then(|bytes| String::from_utf8(bytes).ok());
            let lock = lock.and_then(|text| python_json::parse(&text).ok());
            let sound = lock.is_some_and(|lock| {
                let whole = || sourced(at, &lock, &row["commit"]) && packaged(at, &lock, row);
                bound(&lock, row, &bindings[root]) && (row["commit"] != self.commits[1] || whole())
            });
            if !sound {
                faults.insert(root.to_owned());
            }
        }
        let anchors = at.anchors();
        let above = anchors.iter().flat_map(|anchor| anchor.ancestors().skip(1));
        let above: BTreeSet<_> = above.filter_map(identity).collect();
        for root in &faults {
            let mut row = registry["consumers"][root.as_str()].clone();
            set(&mut row, "detached", Value::Bool(true));
            at.detached(root, &row, bindings)?;
            // Another name of a folder above a protected one.
            let info = found(Path::new(root)).ok_or_else(invalid)?;
            if info.is_some_and(|info| above.contains(&place(&info))) {
                return Err(invalid());
            }
        }
        Ok(faults)
    }
}
pub fn detach(registry: &mut Value, roots: &BTreeSet<String>) {
    let mut consumers = registry["consumers"].clone();
    for root in roots {
        let mut row = consumers[root.as_str()].clone();
        set(&mut row, "detached", Value::Bool(true));
        set(&mut consumers, root, row);
    }
    set(registry, "consumers", consumers);
}

/// Does every part of the state before this apply agree? Nothing is changed for the answer.
fn proof(at: &Reader, host: &mut impl Host) -> Result<(), Error> {
    let refusal = || refused("unverified legacy prior");
    match proven(at, host) {
        Ok(true) => Ok(()),
        _ => Err(refusal()),
    }
}
fn proven(at: &Reader, host: &mut impl Host) -> Result<bool, Error> {
    let state = |at: &Reader| -> Result<_, Error> {
        at.safe()?;
        let paths = [at.receipt_path(), at.home.join("consumers.json")];
        if paths.iter().any(|path| path.is_symlink()) {
            return Err(refused("a state document is a link"));
        }
        let ledger = read_json(&at.home.join("consumer-bindings.json"))?;
        let ledger = ledger.is_some_and(|ledger| number(&ledger["schema_version"], "1"));
        let bindings = at.bindings()?;
        let active = identity(&at.active).filter(|_| ledger);
        Ok((at.lock()?, at.registry()?, at.receipt()?, bindings, active))
    };
    let held = state(at)?;
    let (lock, registry, receipt, bindings, active) = &held;
    let consumers = &registry["consumers"];
    let mut keys = rows(Some(consumers));
    let named = |value: &Value| -> BTreeSet<String> {
        rows(Some(value)).map(|row| row.0.to_owned()).collect()
    };
    if active.is_none()
        || !receipt
            .as_ref()
            .is_some_and(|r| number(&r["schema_version"], "2"))
        || named(consumers) != named(bindings)
        || !keys.all(|(root, row)| plain(root) && row["binding"] == bindings[root])
    {
        return Ok(false);
    }
    let mut prior = at.clone();
    prior.follow_provider()?;
    prior.provider_only = true;
    if prior.config.schema < 3 {
        return Ok(false);
    }
    let mut provider = State::read(&prior)?;
    provider.returning = true;
    let inventory = &provider.receipt["materialized_plugins"];
    if !provider.provider_integrity(host)? || !provider.union(inventory) {
        return Ok(false);
    }
    let (union, commit) = (&provider.receipt["plugins"], &registry["active_commit"]);
    let within = rows(Some(consumers)).all(|(_, row)| {
        row["commit"] != *commit
            || row.get("detached").is_some()
            || rows(row.get("plugins")).all(|(name, digest)| union[name] == *digest)
    });
    let own = consumers.get(&at.key);
    let enrolled = match (lock, own) {
        (None, None) => true,
        (Some(lock), Some(row)) => {
            bound(lock, row, &bindings[at.key.as_str()])
                && sourced(&prior, lock, &row["commit"])
                && (row["commit"] != *commit || packaged(&prior, lock, row))
        }
        _ => false,
    };
    let names: Vec<_> = rows(Some(union)).map(|row| row.0).collect();
    if !within || !enrolled || !installed(&prior, &names, host)? {
        return Ok(false);
    }
    Ok(state(at)? == held && provider.provider_integrity(host)?)
}
/// The guard is held while a runtime answers.
const LIMIT: Duration = Duration::from_secs(30);
/// Do both runtimes have this marketplace and exactly these packages of it, by their own answer?
fn installed(at: &Reader, names: &[&str], host: &mut impl Host) -> Result<bool, Error> {
    let mut at = at.clone();
    at.refresh(host)?;
    let root = at.active.to_str().unwrap_or_default();
    let mut wanted: Vec<_> = names.to_vec();
    wanted.sort_unstable();
    let mut whole = true;
    for codex in [false, true] {
        let mut listed = |words: &[&str]| -> Result<Option<serde_json::Value>, Error> {
            let program = host.which(if codex { "codex" } else { "claude" });
            let Some(program) = program else {
                return Ok(None);
            };
            let stoppable = true;
            let cwd = at.beside(codex);
            let mut disk = Disk { host, stoppable };
            let (code, printed, _) = disk.within(Some(LIMIT), &program, words, cwd)?;
            let answer = python_json::parse(&printed).ok().filter(|_| code == 0);
            Ok(answer.map(|answer| answer.to_serde()))
        };
        let markets = listed(&["plugin", "marketplace", "list", "--json"])?;
        let markets = markets.and_then(|markets| match markets {
            serde_json::Value::Object(mut fields) if codex && fields.len() == 1 => {
                fields.remove("marketplaces")
            }
            serde_json::Value::Array(_) if !codex => Some(markets),
            _ => None,
        });
        let markets = markets.as_ref().and_then(|markets| markets.as_array());
        let named = |row: &serde_json::Value| row["name"].as_str().is_some_and(|n| !n.is_empty());
        let Some(markets) = markets.filter(|rows| rows.iter().all(named)) else {
            return Ok(false);
        };
        let plugins = listed(&["plugin", "list", "--json"])?;
        let Some(plugins) = plugins.as_ref().and_then(entries) else {
            return Ok(false);
        };
        let own: Vec<_> = markets.iter().filter(|m| m["name"] == "mir-yoke").collect();
        if own.len() > 1 {
            return Ok(false);
        }
        let source = json!({"sourceType": "local", "source": root});
        let local = |market: &serde_json::Value| match codex {
            true => market["root"] == root && market["marketplaceSource"] == source,
            false => {
                let places = [&market["path"], &market["installLocation"]];
                market["source"] == "directory" && places.iter().all(|place| **place == root)
            }
        };
        let scope = |row: &serde_json::Value| match row.get("scope") {
            None => codex,
            Some(scope) => scope == "user",
        };
        let own_scope =
            |market: &serde_json::Value| market.get("scope").is_none_or(|s| s == "user");
        whole &= matches!(own[..], [market] if local(market) && own_scope(market));
        let mut found = Vec::new();
        for (name, market, row) in &plugins {
            let status = row.get("status").map(|status| status == "enabled");
            let known = row
                .get("status")
                .is_none_or(|status| status == "enabled" || status == "disabled");
            let enabled = row.get("enabled").map(serde_json::Value::as_bool);
            let agreed = known
                && enabled != Some(None)
                && enabled
                    .flatten()
                    .is_none_or(|on| status.is_none_or(|s| s == on));
            match market.as_deref() {
                _ if !agreed => return Ok(false),
                Some("mir-yoke") => (),
                Some(_) => continue,
                None => return Ok(false),
            }
            let on = enabled.flatten().or(status) == Some(true);
            let sources = !codex || row.get("marketplaceSource").is_none_or(|s| *s == source);
            whole &= on && scope(row);
            if !sources || !at.sourced(codex, name, row) {
                return Ok(false);
            }
            found.push(name.as_str());
        }
        found.sort_unstable();
        whole &= found == wanted && (!codex || at.persistent(&wanted));
    }
    Ok(whole)
}
type Listed<'a> = (String, Option<String>, &'a serde_json::Value);
/// The rows of a plugin list, each with one name and at most one marketplace.
fn entries(payload: &serde_json::Value) -> Option<Vec<Listed<'_>>> {
    let list = match payload {
        serde_json::Value::Object(fields) => {
            let mut lists = ["installed", "plugins"]
                .iter()
                .filter_map(|k| fields.get(*k));
            let list = lists.next()?;
            lists.next().is_none().then_some(list)?
        }
        list => list,
    };
    let listed = |row| {
        let row: &serde_json::Value = row;
        let fields = row.as_object()?;
        let (mut names, mut markets) = (BTreeSet::new(), BTreeSet::new());
        for key in ["id", "pluginId", "name"] {
            let Some(value) = fields.get(key) else {
                continue;
            };
            let (name, market) = match value.as_str()?.split_once('@') {
                None => (value.as_str()?, None),
                Some((name, market)) => (name, Some(market)),
            };
            names.insert(name);
            markets.extend(market);
        }
        if let Some(market) = fields.get("marketplaceName") {
            markets.insert(market.as_str()?);
        }
        let sound = |market: &&str| !market.is_empty() && !market.contains('@');
        let single = names.len() == 1 && markets.len() <= 1 && markets.iter().all(sound);
        let name = names
            .pop_first()
            .filter(|name| single && !name.is_empty())?;
        Some((name.into(), markets.pop_first().map(str::to_owned), row))
    };
    list.as_array()?.iter().map(listed).collect()
}
impl Reader {
    /// Does every path that the row of an installed package names lead to this provider?
    fn sourced(&self, codex: bool, name: &str, row: &serde_json::Value) -> bool {
        const FIELDS: [&str; 8] = [
            "source",
            "sourcePath",
            "readFromFolder",
            "installedPath",
            "installPath",
            "installed_path",
            "path",
            "installLocation",
        ];
        let plugin = self.config.plugin(name).map(|plugin| plugin.path.as_str());
        let cache = self.user.join(".claude/plugins/cache/mir-yoke").join(name);
        let within = |place: &str| {
            plugin.is_some_and(|path| {
                place == path
                    || place.strip_prefix("./") == Some(path)
                    || Path::new(place).as_os_str() == self.active.join(path).as_os_str()
            })
        };
        let mut fields = FIELDS.iter().filter_map(|key| Some((*key, row.get(key)?)));
        fields.all(|(key, value)| {
            if key == "installPath" && !codex {
                let place = value.as_str().map(Path::new);
                return plugin.is_some() && place.and_then(Path::parent) == Some(&cache);
            }
            let local = value
                .as_object()
                .filter(|o| key == "source" && o.len() == 2);
            let local = local.filter(|fields| fields.get("source") == Some(&json!("local")));
            let value = local.and_then(|fields| fields.get("path")).unwrap_or(value);
            value.as_str().is_some_and(within)
        })
    }
    /// Do the settings of Codex keep this marketplace and these packages, and nothing unclear?
    fn persistent(&self, names: &[&str]) -> bool {
        if self.codex.join("config.toml").is_symlink() {
            return false;
        }
        let none = json!({});
        let settings = self.settings.as_ref().unwrap_or(&none);
        let plugins = settings.get("plugins").unwrap_or(&none).as_object();
        let market = &settings["marketplaces"]["mir-yoke"];
        let scoped = |row: &serde_json::Value| {
            row.is_object() && row.get("scope").is_none_or(|scope| scope == "user")
        };
        let whole = |key: &String| {
            let parts: Vec<_> = key.split('@').collect();
            matches!(parts[..], [name, market] if !name.is_empty() && !market.is_empty())
        };
        let Some(plugins) = plugins else { return false };
        let own = plugins.iter().filter_map(|(key, row)| {
            let name = key.strip_suffix("@mir-yoke")?;
            Some((name, row))
        });
        let mut held: Vec<_> = own.clone().map(|row| row.0).collect();
        held.sort_unstable();
        plugins.keys().all(whole)
            && scoped(market)
            && own
                .clone()
                .all(|row| scoped(row.1) && row.1["enabled"] == true)
            && market["source_type"] == "local"
            && market["source"].as_str() == self.active.to_str()
            && held == names
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every member of a row has its form, before anything is compared.
    #[test]
    fn a_row_has_its_form() {
        let row = json!({"profile": "a", "commit": "a", "binding": "a", "plugins": {"one": "a"}});
        assert!(formed(&Value::from(&row)).is_ok());
        for pointer in [
            "/profile",
            "/commit",
            "/binding",
            "/plugins",
            "/plugins/one",
        ] {
            let mut row = row.clone();
            *row.pointer_mut(pointer).unwrap() = json!(1);
            assert!(formed(&Value::from(&row)).is_err(), "{pointer}");
        }
    }
    /// Each part of a lock and its row that has to agree, taken alone.
    #[test]
    fn a_lock_and_its_row_belong_together() {
        let (commit, other, digest) = ("a".repeat(40), "b".repeat(40), "c".repeat(64));
        let lock = json!({"schema_version": 2, "profile": "core", "consumer_binding": digest,
            "source": {"commit": commit}, "plugins": {"one": {"sha256": digest}}});
        let row = json!({"profile": "core", "binding": digest, "commit": commit,
            "plugins": {"one": digest}});
        let held = |lock: &serde_json::Value, row: &serde_json::Value, binding: &str| {
            bound(&Value::from(lock), &Value::from(row), &text(binding))
        };
        assert!(held(&lock, &row, &digest));
        assert!(!held(&lock, &row, "c"));
        let empty = json!({});
        for (pointer, value) in [
            ("/schema_version", json!(1)),
            ("/profile", json!("other")),
            ("/consumer_binding", json!(other)),
            ("/source/commit", json!(other)),
            ("/plugins/one", json!({"sha256": other})),
            ("/plugins/one", json!(digest)),
            ("/plugins", empty.clone()),
            ("/plugins", json!([])),
        ] {
            let mut lock = lock.clone();
            *lock.pointer_mut(pointer).unwrap() = value;
            assert!(!held(&lock, &row, &digest), "{pointer} of the lock");
        }
        for (pointer, value) in [
            ("/profile", json!("other")),
            ("/binding", json!(other)),
            ("/commit", json!(other)),
            ("/plugins/one", json!(other)),
            ("/plugins", empty),
        ] {
            let mut row = row.clone();
            *row.pointer_mut(pointer).unwrap() = value;
            assert!(!held(&lock, &row, &digest), "{pointer} of the row");
        }
        // Both sides are the same and are still not what they have to be.
        for (of_lock, of_row, value) in [
            ("/source/commit", "/commit", json!("a")),
            ("/plugins/one/sha256", "/plugins/one", json!("c")),
        ] {
            let (mut lock, mut row) = (lock.clone(), row.clone());
            *lock.pointer_mut(of_lock).unwrap() = value.clone();
            *row.pointer_mut(of_row).unwrap() = value;
            assert!(!held(&lock, &row, &digest), "{of_row} of both");
        }
        for (left, right) in [(json!([]), json!({})), (json!({}), json!([]))] {
            let (mut lock, mut row) = (lock.clone(), row.clone());
            lock["plugins"] = left;
            row["plugins"] = right;
            assert!(!held(&lock, &row, &digest), "packages that are no object");
        }
    }
}
