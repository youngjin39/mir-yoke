//! Enrollments that 0.8.0 or an older release left: a lock and a receipt of the first form, and a
//! registry whose rows have no binding. An apply moves the account to the forms of today once every
//! project of it has a binding; until then the second form of the registry holds both kinds.
#![forbid(unsafe_code)]
use super::enrollment::State;
use super::files::{exact, folder, hex, object, read_json, real_file, refused, rows, same, text};
use super::peers::plain;
use super::reader::{Reader, place};
use crate::mir_cli::bootstrap::{Error, Host};
use crate::python_json::Value;
use serde_json::json;
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

/// Has the document the form of this number?
pub fn form(document: &Value, number: u8) -> bool {
    same(&document["schema_version"], &Value::from(&json!(number)))
}
/// The lock of a registered project, unless a link leads to it.
fn lock_of(key: &str) -> Result<Option<Value>, Error> {
    let state = PathBuf::from(key).join(".mir");
    let path = state.join("capability-lock.json");
    if folder(&state) != Some(true) || !real_file(&path) {
        return Ok(None);
    }
    read_json(&path)
}

impl Reader {
    /// Is this a project as 0.8.0 left it? The row has no binding, so its lock has to be whole and
    /// has to select what the configuration of this project knows.
    pub fn genuine(&self, key: &str, row: &Value) -> Result<bool, Error> {
        let (commit, plugins) = (&row["commit"], &row["plugins"]);
        if !exact(row, &["commit", "plugins", "profile"]) || !hex(commit, 40) {
            return Ok(false);
        }
        let Some(lock) = lock_of(key)? else {
            return Ok(false);
        };
        let profile = lock["profile"].as_str();
        let pack = profile.and_then(|name| self.own.resolve_profile(name).ok());
        let Some((_, pack)) = pack else {
            return Ok(false);
        };
        let source = json!({"url": self.config.source_url, "ref": self.config.source_ref,
            "commit": commit.as_str()});
        let names = |value: &Value| -> BTreeSet<String> {
            rows(Some(value)).map(|row| row.0.to_owned()).collect()
        };
        let agent = |(path, row): (&str, &Value)| {
            row["project_path"].as_str() == Some(path) && hex(&row["sha256"], 64)
        };
        let package = |(name, digest): (&str, &Value)| {
            self.own.plugin(name).is_some_and(|plugin| {
                let row = object([("path", text(&plugin.path)), ("sha256", digest.clone())]);
                hex(digest, 64) && lock["plugins"][name] == row
            })
        };
        let keys = [
            "schema_version",
            "source",
            "profile",
            "plugins",
            "agents",
            "registration",
            "synced_at",
        ];
        Ok(form(&lock, 1)
            && exact(&lock, &keys)
            && lock["source"] == Value::from(&source)
            && row["profile"] == lock["profile"]
            && names(&lock["plugins"]) == names(plugins)
            && rows(Some(plugins)).all(package)
            && names(&lock["agents"]) == pack.agents.iter().cloned().collect()
            && rows(lock.get("agents")).all(agent)
            && ["restart-required", "active"]
                .iter()
                .any(|status| lock["registration"]["status"].as_str() == Some(status))
            && lock["synced_at"].as_text().is_some())
    }
}
impl State<'_> {
    /// The packages that the projects of an older registry select, when all of them are at `commit`
    /// and are sound: bound with a lock that says the same, or as 0.8.0 left them. The lock of the
    /// project `pending` is not written yet.
    pub fn selected(
        &self,
        consumers: &Value,
        commit: &Value,
        digests: &Value,
        bindings: &Value,
        pending: Option<&str>,
    ) -> Result<Option<BTreeSet<String>>, Error> {
        let bound = self.at.config.schema >= 3;
        let unknown = |(key, _): (&str, &Value)| consumers.get(key).is_none();
        if bound && rows(Some(bindings)).any(unknown) {
            return Ok(None);
        }
        let mut names = BTreeSet::new();
        for (key, row) in rows(Some(consumers)) {
            let (binding, plugins) = (&bindings[key], &row["plugins"]);
            let known = |(name, digest): (&str, &Value)| {
                digest.as_text().is_some() && digests[name] == *digest
            };
            let placed = plain(key) && folder(Path::new(key)) == Some(true);
            if !placed
                || row["commit"] != *commit
                || !plugins.is_object()
                || !plugins.truthy()
                || !rows(Some(plugins)).all(known)
            {
                return Ok(None);
            }
            let sound = if binding.is_null() {
                !bound || self.at.genuine(key, row)?
            } else {
                (!bound || row["binding"] == *binding)
                    && (pending == Some(key)
                        || lock_of(key)
                            .is_ok_and(|lock| lock.is_some_and(|l| self.matches(&l, row, binding))))
            };
            if !sound {
                return Ok(None);
            }
            names.extend(rows(Some(plugins)).map(|row| row.0.to_owned()));
        }
        Ok(Some(names))
    }
}
/// Is the provider of an older registry the one that its receipt describes, and does every project
/// select what it has?
pub fn verified(
    at: &Reader,
    registry: &Value,
    bindings: &Value,
    host: &mut impl Host,
) -> Result<(), Error> {
    let state = State::read(at)?;
    let (receipt, commit) = (&state.receipt, &registry["active_commit"]);
    let (first, consumers) = (form(receipt, 1), &registry["consumers"]);
    let invalid = || refused("global consumer registry is invalid");
    let mut held = || -> Result<Option<Value>, Error> {
        if receipt["commit"] != *commit {
            return Ok(None);
        }
        let mut digests = Vec::new();
        for plugin in &at.config.plugins {
            let selected = |row: (&str, &Value)| row.1["plugins"].get(&plugin.name).is_some();
            if first && !rows(Some(consumers)).any(selected) {
                continue;
            }
            let root = at.active.join(&plugin.path);
            let digest = if first {
                state.first_digest(&root, plugin)?
            } else {
                state.digest(&root, plugin, false)?
            };
            digests.push((plugin.name.as_str(), text(&digest)));
        }
        let digests = object(digests);
        if first {
            let root = receipt["materialized_root"].as_str();
            let root = root.map(|root| place(host, Path::new(root))).transpose()?;
            if receipt["source_url"].as_str() != Some(&at.config.source_url)
                || root.as_ref() != Some(&at.active)
                || !same(&receipt["plugins"], &digests)
            {
                return Ok(None);
            }
        }
        Ok(Some(digests))
    };
    let digests = held().ok().flatten().ok_or_else(invalid)?;
    let selected = state.selected(consumers, commit, &digests, bindings, None)?;
    selected.map(drop).ok_or_else(invalid)
}
