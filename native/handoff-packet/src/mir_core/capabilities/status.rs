//! `mir capability status`: the state of the account and of one project in it. It writes nothing.
#![forbid(unsafe_code)]
use super::enrollment::{self, State};
use super::files::{exact, file_digest, hex, object, real_file, refused, rows, same, text, texts};
use super::observation::{self, Expected};
use super::reader::{Reader, Request, elsewhere};
use super::{mcp, runtime::RUNTIMES};
use crate::mir_cli::bootstrap::{
    Error, Host,
    capability_config::{self, Config, Kind, Pack},
};
use crate::python_json::Value;
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

const WITH_SERVER: &str = "operator-observed-runtime-catalog-hooks-and-mcp";
const WITH_HOOKS: &str = "operator-observed-runtime-catalog-and-hooks";

pub fn read(
    request: &Request,
    profile: Option<&str>,
    host: &mut impl Host,
) -> Result<Value, Error> {
    let reader = Reader::open(request, host)?;
    let scope = if reader.provider_only {
        "provider"
    } else {
        "consumer"
    };
    let mut status = reader.settled(request, ("status", "ready"), host, |reader, host| {
        if reader.provider_only {
            State::read(reader)?.provider(host)
        } else {
            consumer(reader, profile, host)
        }
    })?;
    if let Value::Object(fields) = &mut status
        && fields.get("scope").is_none()
    {
        fields.insert("provider_ready".into(), Value::Bool(false));
        fields.insert("scope".into(), text(scope));
    }
    Ok(status)
}

/// The project has a configuration of its own.
fn consumer(reader: &Reader, profile: Option<&str>, host: &mut impl Host) -> Result<Value, Error> {
    let (config, project) = (&reader.config, &reader.project);
    let lock = reader.lock()?;
    let lock = lock.as_ref();
    let (profile, pack) = reader.profile(profile, lock, None)?;
    let state = State::read(reader)?;
    let second = Value::from(&json!(2));
    if lock.is_some() && (config.schema < 3 || same(&state.registry["schema_version"], &second)) {
        return Err(elsewhere()); // An enrollment of 0.8.0 or older.
    }
    let collisions = collisions(reader, &skills(reader, &pack)?);
    let row = state.row(&reader.key);
    let source = lock.and_then(|lock| lock.get("source"));
    let required = enrollment::commit(source);
    let active = &state.receipt["commit"];
    let active_integrity = state.active_integrity(lock, &pack.plugins)?;
    let provider_ready = state.provider(host)?["provider_ready"].clone();
    let consumer_integrity = enrollment::consumer_integrity(lock, row, &pack.plugins);
    let agents = enrollment::managed(reader, lock, "agents", &pack.agents)?;
    let commands = enrollment::managed(reader, lock, "commands", &pack.commands)?;
    let missing = config.required_project_paths.iter().filter(|path| {
        let mut parents = Path::new(path).ancestors().skip(1);
        let target = project.join(path);
        parents.any(|p| project.join(p).is_symlink()) || !target.exists() || target.is_symlink()
    });
    let missing: Vec<_> = missing.map(String::as_str).collect();
    let unsynced = Value::from(&json!({"status": "not-synced"}));
    let (mut activation, mut discovery) = (unsynced.clone(), unsynced);
    if let Some(lock) = lock {
        activation = state.activation(&lock["plugins"], &lock["registration"], true, host)?;
        discovery = state.discovery(lock, &reader.key, host)?;
    }
    let bindings = reader.bindings()?;
    let binding = lock.map(|lock| &lock["consumer_binding"]);
    let bound = config.schema < 3
        || row.zip(binding).is_some_and(|(row, binding)| {
            let own = &bindings[reader.key.as_str()];
            binding.as_text().is_some() && own == binding && row["binding"] == *binding
        });
    let integration = match row {
        None => "not-enrolled",
        Some(_) if !bound => "invalid",
        Some(row) if state.detached(Some(row)) => {
            if row["detached"] == Value::Bool(true) {
                "detached"
            } else {
                "invalid"
            }
        }
        Some(row) if !same(&row["commit"], &state.registry["active_commit"]) => {
            "pending-local-update"
        }
        Some(_) if consumer_integrity => "active",
        Some(_) => "invalid",
    };
    let consumer = if row.is_some() {
        json!({"status": "enrolled", "integration": integration})
    } else {
        json!({"status": "not-enrolled"})
    };
    let unchanged = |states| rows(Some(states)).all(|row| row.1.as_str() == Some("unchanged"));
    let ready = hex(required, 40)
        && same(active, required)
        && active_integrity
        && row.is_some_and(|row| same(&row["commit"], required))
        && consumer_integrity
        && !collisions.truthy()
        && missing.is_empty()
        && unchanged(&agents)
        && unchanged(&commands)
        && activation["status"].as_str() == Some("active")
        && discovery["status"].as_str() == Some("verified")
        && integration != "detached";
    let registration = lock.map_or(&Value::Null, |lock| &lock["registration"]);
    Ok(object([
        ("operation", text("status")),
        ("dry_run", Value::Bool(true)),
        ("ready", Value::Bool(ready)),
        ("scope", text("consumer")),
        ("provider_ready", provider_ready),
        ("consumer", Value::from(&consumer)),
        ("profile", text(&profile)),
        ("plugins", texts(pack.plugins.iter().map(String::as_str))),
        ("required_commit", required.clone()),
        ("active_commit", active.clone()),
        ("active_integrity", Value::Bool(active_integrity)),
        ("consumer_integrity", Value::Bool(consumer_integrity)),
        ("collisions", collisions),
        ("missing_project_paths", texts(missing)),
        ("agent_status", agents),
        ("command_status", commands),
        ("command_skill_map", mappings(config, &pack)),
        ("managed_surfaces", surfaces(config, &pack)),
        ("runtime_support", config.runtime_support.clone()),
        ("registration", registration.clone()),
        ("activation", activation),
        ("discovery", discovery),
    ]))
}
fn mappings(config: &Config, pack: &Pack) -> Value {
    let commands = pack.commands.iter();
    object(commands.filter_map(|p| Some((p.as_str(), text(config.commands.get(p)?)))))
}
/// What the profile puts under management, and where each part goes.
fn surfaces(config: &Config, pack: &Pack) -> Value {
    let plugins = pack.plugins.iter().filter_map(|p| config.plugin(p));
    let (server, plugins): (Vec<_>, Vec<_>) = plugins.partition(|p| p.kind == Kind::McpStdio);
    let names: Vec<_> = plugins.iter().map(|p| &p.name).collect();
    let inventory: BTreeMap<_, _> = plugins.iter().map(|p| (&p.name, &p.skills)).collect();
    let global = plugins.iter().filter(|p| p.kind == Kind::SkillsHooks);
    let global: BTreeMap<_, _> = global.map(|p| (&p.name, HOOKS)).collect();
    let mut surfaces = json!({
        "skills": {"delivery": "host-plugin", "plugins": names, "inventory": inventory},
        "agents": {"delivery": "claude-project-file-codex-generated-agent",
            "sources": pack.agents},
        "commands": {"delivery": "claude-project-file-codex-plugin-skill",
            "mappings": mappings(config, pack).to_serde()},
    });
    if !server.is_empty() {
        surfaces["mcp"] = json!({"delivery": "host-plugin-opt-in",
            "runtimes": config.required_runtimes,
            "plugins": {mcp::NAME: enrollment::contract(config)}});
    }
    if config.schema >= 3 {
        let mut project = capability_config::integrations();
        surfaces["hooks"] = json!({"delivery": "host-plugin-and-target-local-generated",
            "global_plugins": global, "repository_coupled": project["hooks"].take()});
        surfaces["mcp_servers"] = project["mcp_servers"].take();
    }
    Value::from(&surfaces)
}
const HOOKS: [&str; 4] = ["SessionStart", "UserPromptSubmit", "PreToolUse", "Stop"];

/// The skills that the active provider has for a profile, or else the ones of the configuration.
fn skills(reader: &Reader, pack: &Pack) -> Result<BTreeSet<String>, Error> {
    let plugins = || pack.plugins.iter().filter_map(|p| reader.config.plugin(p));
    let mut skills = BTreeSet::new();
    for plugin in plugins() {
        let root = reader.active.join(&plugin.path).join("skills");
        if !root.is_dir() {
            continue;
        }
        for found in fs::read_dir(root).map_err(|_| elsewhere())? {
            let found = found.map_err(|_| elsewhere())?;
            if found.path().join("SKILL.md").exists() {
                skills.insert(found.file_name().into_string().map_err(|_| elsewhere())?);
            }
        }
    }
    if skills.is_empty() {
        skills.extend(plugins().flat_map(|p| p.skills.iter().cloned()));
    }
    Ok(skills)
}
/// The skills of the account and of the project that carry a name of the package.
fn collisions(reader: &Reader, skills: &BTreeSet<String>) -> Value {
    let mut collisions = Vec::new();
    for base in [&reader.user, &reader.project] {
        for runtime in [".claude", ".agents"] {
            for skill in skills {
                let path = base.join(runtime).join("skills").join(skill);
                if path.exists() || path.is_symlink() {
                    collisions.push(text(&path.to_string_lossy()));
                }
            }
        }
    }
    Value::Array(collisions)
}

impl State<'_> {
    /// The status of the account, for a project without a configuration of its own.
    fn provider(&self, host: &mut impl Host) -> Result<Value, Error> {
        let (reader, receipt, registry) = (self.at, &self.receipt, &self.registry);
        let folder = reader.active.join("config");
        let path = folder.join("capability-sources.json");
        let recorded = receipt.get("config_sha256");
        let bound = receipt.is_object()
            && folder.is_dir()
            && !folder.is_symlink()
            && real_file(&path)
            && recorded.and_then(Value::as_str) == Some(&file_digest(&path)?);
        // A receipt of an older release does not know the configuration.
        let absent = !folder.exists() && !folder.is_symlink();
        let older = receipt.is_object() && recorded.is_none() && absent;
        let plugins = &receipt["plugins"];
        let activation = if plugins.is_object() {
            let active = Value::from(&json!({"status": "active"}));
            self.activation(plugins, &active, true, host)?
        } else {
            Value::from(&json!({"status": "not-synced", "runtimes": {}}))
        };
        let ready = (bound || older)
            && same(&receipt["schema_version"], &Value::from(&json!(2)))
            && plugins.is_object()
            && same(&registry["active_commit"], &receipt["commit"])
            && same(&registry["active_plugins"], plugins)
            && self.provider_integrity(host)?
            && activation["status"].as_str() == Some("active")
            && self.server_observed(host)?;
        let skills = reader.config.plugins.iter().flat_map(|p| p.skills.iter());
        let collisions = collisions(reader, &skills.cloned().collect());
        let consumer = object([
            ("status", text("not-enrolled")),
            ("collisions", collisions.clone()),
        ]);
        let status = match (bound, older) {
            (true, _) => "bound",
            (_, true) => "legacy-provider-fallback",
            _ => "missing-or-tampered",
        };
        Ok(object([
            ("operation", text("status")),
            ("dry_run", Value::Bool(true)),
            ("scope", text("provider")),
            ("provider_ready", Value::Bool(ready)),
            ("active_commit", receipt["commit"].clone()),
            ("active_integrity", Value::Bool(ready)),
            ("activation", activation),
            ("config_status", text(status)),
            ("collisions", collisions),
            ("consumer", consumer),
        ]))
    }
    /// An active MCP server needs one project whose observations of it are complete.
    fn server_observed(&self, host: &mut impl Host) -> Result<bool, Error> {
        let (receipt, active) = (&self.receipt, &self.receipt["plugins"]);
        let known = self.at.config.plugin(mcp::NAME).is_some();
        if !known || active.get(mcp::NAME).is_none() {
            return Ok(true);
        }
        if !receipt["discovery"].is_object() {
            return Ok(false);
        }
        for (root, row) in rows(self.registry.get("consumers")) {
            let selected = &row["plugins"];
            if selected.get(mcp::NAME).is_none()
                || !same(&row["commit"], &receipt["commit"])
                || !rows(Some(selected)).all(|(name, digest)| same(&active[name], digest))
            {
                continue;
            }
            let plugins = rows(Some(selected));
            let plugins =
                plugins.map(|(name, digest)| (name, object([("sha256", digest.clone())])));
            let none = object([]);
            let records = receipt.get("native_artifacts").unwrap_or(&none);
            let lock = object([
                ("source", object([("commit", receipt["commit"].clone())])),
                ("plugins", object(plugins)),
                ("native_artifacts", records.clone()),
            ]);
            if self.discovery(&lock, root, host)?["status"].as_str() == Some("verified") {
                return Ok(true);
            }
        }
        Ok(false)
    }
    /// What an operator saw each runtime load, for the project `key`.
    pub fn discovery(&self, lock: &Value, key: &str, host: &mut impl Host) -> Result<Value, Error> {
        let (config, null) = (&self.at.config, &Value::Null);
        // A detached row claims no evidence of the receipt.
        let detached = self.detached(self.row(key));
        let receipt = if detached { null } else { &self.receipt };
        let (skills, hooks) = expected(config, lock)?;
        let plugins = rows(lock.get("plugins")).filter(|row| row.1.is_object());
        let plugins = object(plugins.map(|(name, row)| (name, row["sha256"].clone())));
        let server = config.plugin(mcp::NAME).is_some() && lock["plugins"].get(mcp::NAME).is_some();
        let own = &receipt["discovery"][key];
        let mut found = Vec::new();
        for runtime in RUNTIMES {
            let row = &own[runtime];
            let mut status = "missing";
            let mut fields = Vec::new();
            if row.is_object() {
                let missing = |expected: &BTreeSet<String>, key: &str| {
                    let seen = row[key].as_array().into_iter().flatten();
                    let seen: BTreeSet<_> = seen.filter_map(Value::as_str).collect();
                    let expected = expected.iter().map(String::as_str);
                    texts(expected.filter(|name| !seen.contains(name)))
                };
                let session = row["session_id"].as_str();
                let installation = &receipt["installation_sessions"][key][runtime];
                let kind = row["attestation_kind"].as_str();
                let absent = [
                    ("missing_skills", missing(&skills, "observed_skills")),
                    ("missing_hooks", missing(&hooks, "observed_hooks")),
                ];
                status = if !same(&row["commit"], &lock["source"]["commit"])
                    || !same(&row["plugins"], &plugins)
                {
                    "provider-mismatch"
                } else if !session.is_some_and(session_id) {
                    "session-invalid"
                } else if installation.as_str() == session {
                    "session-stale"
                } else if absent[0].1.truthy() {
                    "skills-missing"
                } else if absent[1].1.truthy() {
                    "hooks-missing"
                } else if !hooks.is_empty()
                    && ![Some(WITH_HOOKS), Some(WITH_SERVER)].contains(&kind)
                {
                    "hook-attestation-invalid"
                } else if !self.observed(
                    lock,
                    runtime,
                    session,
                    &row["observed_mcp"],
                    None,
                    host,
                )? || server && kind != Some(WITH_SERVER)
                {
                    "mcp-attestation-invalid"
                } else {
                    "verified"
                };
                fields.extend(absent);
            }
            found.push((runtime, status, fields));
        }
        let required = |runtime: &str| config.required_runtimes.iter().any(|r| r == runtime);
        let mut needed = found.iter().filter(|row| required(row.0));
        let mut verified = needed.all(|row| row.1 == "verified");
        if verified && server {
            // Both runtimes have to see the same list of tools.
            let list = |runtime: &str| &own[runtime]["observed_mcp"][mcp::NAME]["tools_list"];
            let lists = config.required_runtimes.iter().map(|runtime| list(runtime));
            let lists: Vec<_> = lists.collect();
            let equal = |key: &str| lists.iter().all(|list| same(&list[key], &lists[0][key]));
            verified = equal("sha256") && equal("bytes");
            for row in found.iter_mut().filter(|row| !verified && required(row.0)) {
                row.1 = "mcp-schema-parity-mismatch";
            }
        }
        let evidence = found.into_iter().map(|(runtime, status, mut fields)| {
            fields.push(("status", text(status)));
            fields.push(("required", Value::Bool(required(runtime))));
            (runtime, object(fields))
        });
        let evidence = object(evidence);
        let status = if verified { "verified" } else { "incomplete" };
        let required = config.required_runtimes.iter().map(String::as_str);
        Ok(object([
            ("status", text(status)),
            ("required_runtimes", texts(required)),
            ("runtimes", evidence),
        ]))
    }
    /// Do the observations prove the MCP server of the lock in this runtime? Without the server
    /// there must be none.
    pub fn observed(
        &self,
        lock: &Value,
        runtime: &str,
        session: Option<&str>,
        observations: &Value,
        evidence: Option<&Value>,
        host: &mut impl Host,
    ) -> Result<bool, Error> {
        let config = &self.at.config;
        let selected = lock["plugins"].get(mcp::NAME);
        let Some(selected) = selected.filter(|_| config.plugin(mcp::NAME).is_some()) else {
            return Ok(!observations.truthy());
        };
        let Some(session) = session.filter(|_| exact(observations, &[mcp::NAME])) else {
            return Ok(false);
        };
        let evidence = match evidence {
            Some(evidence) => evidence.clone(),
            None => self.runtime(runtime, &self.wanted(), host)?,
        };
        let installed = &evidence["plugins"][mcp::NAME];
        let (Some(digest), Some(path)) = (
            selected["sha256"].as_str(),
            installed["installed_path"].as_str(),
        ) else {
            return Ok(false);
        };
        let expected = Expected {
            digest,
            runtime,
            session,
            installed: Path::new(path),
            provider: &self.at.active,
            records: &enrollment::records(lock, config)?,
            target: &self.at.target,
        };
        Ok(evidence["verified"] == Value::Bool(true)
            && observation::valid(&observations[mcp::NAME], &expected))
    }
}
/// The skills and the hooks that a runtime has to show for the packages of the lock.
pub fn expected(
    config: &Config,
    lock: &Value,
) -> Result<(BTreeSet<String>, BTreeSet<String>), Error> {
    if !lock["plugins"].is_object() {
        return Err(refused("capability lock plugins field is invalid"));
    }
    let (mut skills, mut hooks) = (BTreeSet::new(), BTreeSet::new());
    for plugin in rows(lock.get("plugins")).filter_map(|(name, _)| config.plugin(name)) {
        let name = &plugin.name;
        skills.extend(plugin.skills.iter().map(|skill| format!("{name}:{skill}")));
        if plugin.kind == Kind::SkillsHooks {
            hooks.extend(HOOKS.map(|hook| format!("{name}:{hook}")));
        }
    }
    Ok((skills, hooks))
}
/// The form of a session name that both runtimes use.
pub fn session_id(session: &str) -> bool {
    session.len() <= 256
        && session.starts_with(|c: char| c.is_ascii_alphanumeric())
        && session
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._:-".contains(&b))
}
