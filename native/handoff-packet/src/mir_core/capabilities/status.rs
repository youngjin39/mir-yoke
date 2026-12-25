//! `mir capability status` of a project that is not enrolled, without Python.
//!
//! It writes nothing and answers only what it knows for certain. `None` hands the question to the
//! Python program, which has the words for every fault: an enrolled project, a home that a writer
//! holds or left unfinished, a document of another form, recorded observations of the MCP server.
#![forbid(unsafe_code)]
use super::files::{file_digest, same};
use super::{mcp, native, package};
use crate::mir_cli::bootstrap::{
    CommandRequest, Error, Host,
    capability_config::{self, Config, Kind, Pack, Plugin},
};
use crate::python_json::{self, Object, Text, Value};
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs, io,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

#[derive(Default)]
pub struct Request {
    /// Resolved by the caller.
    pub project: PathBuf,
    pub config: Option<PathBuf>,
    pub home: Option<PathBuf>,
    pub profile: Option<String>,
}

fn object<'a>(fields: impl IntoIterator<Item = (&'a str, Value)>) -> Value {
    let mut object = Object::default();
    for (key, value) in fields {
        object.insert(key.into(), value);
    }
    Value::Object(object)
}
fn text(text: &str) -> Value {
    Value::String(text.into())
}
fn texts<'a>(texts: impl IntoIterator<Item = &'a str>) -> Value {
    Value::Array(texts.into_iter().map(text).collect())
}
fn document(bytes: &[u8]) -> Option<Value> {
    let value = python_json::parse(std::str::from_utf8(bytes).ok()?).ok()?;
    value.is_object().then_some(value)
}

/// Is this path a folder without a link on the way (`true`), or absent (`false`)?
fn folder(path: &Path) -> Option<bool> {
    let mut parts: Vec<_> = path.ancestors().collect();
    parts.reverse();
    for part in parts {
        match fs::symlink_metadata(part) {
            Ok(info) if info.is_dir() => (),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Some(false),
            _ => return None,
        }
    }
    Some(true)
}
fn real_file(path: &Path) -> bool {
    path.is_file() && !path.is_symlink()
}

/// The capability home as one reading saw it. An answer stands between two equal readings.
#[derive(Default, PartialEq)]
struct Home {
    identity: Option<(u64, u64)>,
    active: Option<(u64, u64)>,
    receipt: Option<Vec<u8>>,
    registry: Option<Vec<u8>>,
    ledger: Option<Vec<u8>>,
}
impl Home {
    fn read(home: &Path) -> Option<Self> {
        if !folder(home)? {
            return Some(Self::default());
        }
        let found = |name: &str| match fs::symlink_metadata(home.join(name)) {
            Ok(info) => Some(Some(info)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Some(None),
            Err(_) => None,
        };
        let read = |name: &str, private: bool| match found(name)? {
            None => Some(None),
            Some(info) if info.is_file() && (!private || info.mode() & 0o7777 == 0o600) => {
                let bytes = fs::read(home.join(name)).ok()?;
                (!bytes.is_empty()).then_some(Some(bytes))
            }
            Some(_) => None,
        };
        let identity = |info: &fs::Metadata| (info.dev(), info.ino());
        let info = fs::symlink_metadata(home).ok()?;
        let quiet = found(".apply.lock")?.is_none()
            && found(".capability-generation.json")?.is_none()
            && info.uid() == crate::guard_record_identity::uids()?.0;
        let active = found("active")?;
        if !quiet || active.as_ref().is_some_and(|info| !info.is_dir()) {
            return None;
        }
        Some(Self {
            identity: Some(identity(&info)),
            active: active.as_ref().map(identity),
            receipt: read("active.json", false)?,
            registry: read("consumers.json", false)?,
            ledger: read("consumer-bindings.json", true)?,
        })
    }
}

pub fn read(request: &Request, host: &mut impl Host) -> Option<Value> {
    if !folder(&request.project)? || synchronised(&request.project) {
        return None;
    }
    let mut place = |path: &Path| host.expanduser(path).and_then(|p| host.resolve(&p)).ok();
    let user = place(Path::new("~"))?;
    let named = |name: &str| env::var_os(name).filter(|value| !value.is_empty());
    let codex = named("CODEX_HOME").map_or_else(|| user.join(".codex"), PathBuf::from);
    let codex = place(&codex)?;
    let settings = codex.join("config.toml");
    let settings = if settings.is_file() {
        let text = fs::read_to_string(settings).ok()?;
        Some(crate::mir_core::tomllib::load_config(&text).ok()?.0)
    } else {
        None
    };
    // The folder that Codex has recorded for the marketplace.
    let market = settings.as_ref().map(|s| &s["marketplaces"]["mir-yoke"]);
    let source = market.filter(|market| market["source_type"] == "local");
    let source = match source.and_then(|market| market["source"].as_str()) {
        Some(source) => Some(place(Path::new(source))?),
        None => None,
    };

    let mut home = match (&request.home, named("MIR_CAPABILITY_HOME")) {
        (Some(home), _) => home.clone(),
        (None, Some(home)) => host.expanduser(Path::new(&home)).ok()?,
        (None, None) => {
            let cache = if cfg!(target_os = "macos") {
                user.join("Library/Caches")
            } else {
                env::var_os("XDG_CACHE_HOME").map_or_else(|| user.join(".cache"), PathBuf::from)
            };
            cache.join("mir/capabilities")
        }
    };
    let mut recorded = None;
    if request.home.is_none()
        && env::var_os("MIR_CAPABILITY_HOME").is_none()
        && let Some(source) = source.as_deref().filter(|s| s.ends_with("active"))
        && let Some(parent) = source.parent()
    {
        Home::read(parent)?;
        if source.is_dir() {
            home = parent.into();
            recorded = Some(source);
        }
    }
    let own = request.project.join("config/capability-sources.json");
    let provider = home.join("active/config/capability-sources.json");
    let (config, provider_only) = if let Some(path) = &request.config {
        (capability_config::load(path), false)
    } else if own.exists() || own.is_symlink() {
        (capability_config::load(&own), false)
    } else if real_file(&provider) {
        (capability_config::load(&provider), true)
    } else {
        (capability_config::shipped(), true)
    };
    let config = config.ok()?;
    let approvals = request
        .project
        .join("config/capability-acknowledgements.local.json");
    let approvals = capability_config::acknowledgements(&approvals).ok()?;
    let approvals = approvals.iter().filter(|(name, _)| {
        let kind = config.plugin(name).map(|plugin| plugin.kind);
        kind.is_some_and(|kind| kind != Kind::Skills)
    });
    let approvals = object(approvals.map(|(name, digest)| (name.as_str(), text(digest))));

    let home = host.expanduser(&home).and_then(|p| host.resolve(&p)).ok()?;
    let before = Home::read(&home)?;
    let parsed = |bytes: &Option<Vec<u8>>| match bytes {
        Some(bytes) => document(bytes).map(Some),
        None => Some(None),
    };
    let receipt = parsed(&before.receipt)?;
    if let Some(source) = recorded {
        let receipt = receipt.as_ref()?;
        let url = receipt.get("source_url").and_then(Value::as_str);
        let root = Path::new(receipt.get("materialized_root")?.as_str()?);
        let root = host.expanduser(root).and_then(|p| host.resolve(&p)).ok()?;
        if url != Some(&config.source_url) || root != source {
            return None;
        }
    }
    let none = object([]);
    let records = receipt.as_ref().and_then(|r| r.get("native_artifacts"));
    let records = records.unwrap_or(&none);
    let known: Vec<_> = config.plugins.iter().map(|p| p.name.as_str()).collect();
    native::validate_artifacts(&records.to_serde(), &json!(known), false).ok()?;
    let system = host.platform_system();
    let reader = Reader {
        project: &request.project,
        user,
        codex,
        active: home.join("active"),
        source,
        settings,
        config: &config,
        provider_only,
        approvals,
        receipt: receipt.as_ref(),
        registry: parsed(&before.registry)?.unwrap_or(object([])),
        records,
        target: native::host_target(&system, env::consts::ARCH).unwrap_or_default(),
    };
    let answer = if provider_only {
        reader.provider(host)?
    } else {
        reader.consumer(request, parsed(&before.ledger)?, host)?
    };
    (Home::read(&home)? == before).then_some(answer)
}
/// A folder that macOS shares with a cloud service.
pub fn synchronised(path: &Path) -> bool {
    let mut parts = path.iter().map(|p| p.to_string_lossy().to_lowercase());
    parts.nth(1).is_some_and(|part| part == "users")
        && parts.nth(1).is_some_and(|part| part == "library")
        && parts
            .next()
            .is_some_and(|part| part == "cloudstorage" || part == "mobile documents")
}

struct Reader<'a> {
    project: &'a Path,
    user: PathBuf,
    codex: PathBuf,
    active: PathBuf,
    source: Option<PathBuf>,
    settings: Option<serde_json::Value>,
    config: &'a Config,
    provider_only: bool,
    approvals: Value,
    receipt: Option<&'a Value>,
    registry: Value,
    records: &'a Value,
    target: String,
}
impl Reader<'_> {
    fn receipt(&self, key: &str) -> Option<&Value> {
        self.receipt?.get(key)
    }

    /// The project has a configuration of its own, but no lock and no row.
    fn consumer(
        &self,
        request: &Request,
        ledger: Option<Value>,
        host: &mut impl Host,
    ) -> Option<Value> {
        let state = self.project.join(".mir");
        let locked = folder(&state)? && absent(&state.join("capability-lock.json")).is_none();
        let project = self.project.to_str()?;
        let rows = self.registry.get("consumers");
        if locked || rows.is_some_and(|rows| rows.get(project).is_some()) {
            return None;
        }
        if let Some(ledger) = ledger {
            let bindings = ledger.get("consumers").and_then(Value::as_object)?;
            let hex = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
            let binding = |v: &Value| {
                v.as_str()
                    .is_some_and(|s| s.len() == 64 && s.bytes().all(hex))
            };
            if !same(ledger.get("schema_version")?, &Value::from(&json!(1)))
                || !bindings.iter().all(|(_, value)| binding(value))
            {
                return None;
            }
        }
        let profile = request.profile.as_deref().filter(|name| !name.is_empty());
        let profile = self.config.resolve_profile(profile.unwrap_or("default"));
        let (profile, pack) = profile.ok()?;
        let mut skills = BTreeSet::new();
        for plugin in pack.plugins.iter().filter_map(|p| self.config.plugin(p)) {
            let root = self.active.join(&plugin.path).join("skills");
            if !root.is_dir() {
                continue;
            }
            for found in fs::read_dir(root).ok()? {
                let found = found.ok()?;
                if found.path().join("SKILL.md").exists() {
                    skills.insert(found.file_name().into_string().ok()?);
                }
            }
        }
        if skills.is_empty() {
            let plugins = pack.plugins.iter().filter_map(|p| self.config.plugin(p));
            skills.extend(plugins.flat_map(|p| p.skills.iter().cloned()));
        }
        let collisions = self.collisions(&skills)?;
        let missing = self.config.required_project_paths.iter().filter(|path| {
            let target = self.project.join(path);
            let parents = Path::new(path).ancestors().skip(1);
            let linked = parents
                .into_iter()
                .any(|p| self.project.join(p).is_symlink());
            linked || !target.exists() || target.is_symlink()
        });
        let missing = texts(missing.map(String::as_str));
        let unlocked =
            |paths: &[String]| object(paths.iter().map(|path| (path.as_str(), text("unlocked"))));
        let ready = self.provider(host)?;
        let commit = self.receipt("commit").cloned();
        Some(object([
            ("operation", text("status")),
            ("dry_run", Value::Bool(true)),
            ("ready", Value::Bool(false)),
            ("scope", text("consumer")),
            ("provider_ready", ready["provider_ready"].clone()),
            ("consumer", Value::from(&json!({"status": "not-enrolled"}))),
            ("profile", text(profile)),
            ("plugins", texts(pack.plugins.iter().map(String::as_str))),
            ("required_commit", Value::Null),
            ("active_commit", commit.unwrap_or(Value::Null)),
            ("active_integrity", Value::Bool(false)),
            ("consumer_integrity", Value::Bool(false)),
            ("collisions", collisions),
            ("missing_project_paths", missing),
            ("agent_status", unlocked(&pack.agents)),
            ("command_status", unlocked(&pack.commands)),
            ("command_skill_map", self.commands(pack)),
            ("managed_surfaces", self.surfaces(pack)),
            ("runtime_support", self.config.runtime_support.clone()),
            ("registration", Value::Null),
            ("activation", Value::from(&json!({"status": "not-synced"}))),
            ("discovery", Value::from(&json!({"status": "not-synced"}))),
        ]))
    }
    fn commands(&self, pack: &Pack) -> Value {
        let commands = pack.commands.iter();
        object(commands.filter_map(|p| Some((p.as_str(), text(self.config.commands.get(p)?)))))
    }
    /// What the profile puts under management, and where each part goes.
    fn surfaces(&self, pack: &Pack) -> Value {
        let plugins = pack.plugins.iter().filter_map(|p| self.config.plugin(p));
        let plugins: Vec<_> = plugins.collect();
        let inventory: BTreeMap<_, _> = plugins.iter().map(|p| (&p.name, &p.skills)).collect();
        let hooks = ["SessionStart", "UserPromptSubmit", "PreToolUse", "Stop"];
        let global = plugins.iter().filter(|p| p.kind == Kind::SkillsHooks);
        let global: BTreeMap<_, _> = global.map(|p| (&p.name, hooks)).collect();
        let mut surfaces = json!({
            "skills": {"delivery": "host-plugin", "plugins": pack.plugins, "inventory": inventory},
            "agents": {"delivery": "claude-project-file-codex-generated-agent",
                "sources": pack.agents},
            "commands": {"delivery": "claude-project-file-codex-plugin-skill",
                "mappings": self.commands(pack).to_serde()},
        });
        if self.config.schema >= 3 {
            let mut project = capability_config::integrations();
            surfaces["hooks"] = json!({"delivery": "host-plugin-and-target-local-generated",
                "global_plugins": global, "repository_coupled": project["hooks"].take()});
            surfaces["mcp_servers"] = project["mcp_servers"].take();
        }
        Value::from(&surfaces)
    }
    /// The skills of the account and of the project that carry a name of the package.
    fn collisions(&self, skills: &BTreeSet<String>) -> Option<Value> {
        let mut collisions = Vec::new();
        for base in [&self.user, self.project] {
            for runtime in [".claude", ".agents"] {
                for skill in skills {
                    let path = base.join(runtime).join("skills").join(skill);
                    if path.exists() || path.is_symlink() {
                        collisions.push(text(path.to_str()?));
                    }
                }
            }
        }
        Some(Value::Array(collisions))
    }

    fn provider(&self, host: &mut impl Host) -> Option<Value> {
        let null = &Value::Null;
        let commit = self.receipt("commit").unwrap_or(null);
        let folder = self.active.join("config");
        let path = folder.join("capability-sources.json");
        let recorded = self.receipt("config_sha256");
        let bound = folder.is_dir()
            && !folder.is_symlink()
            && real_file(&path)
            && recorded.and_then(Value::as_str) == Some(&file_digest(&path).ok()?);
        // A receipt of an older release does not know the configuration.
        let older = self.receipt.is_some() && recorded.is_none() && absent(&folder).is_some();
        let plugins = self
            .receipt("plugins")
            .filter(|plugins| plugins.is_object());
        let mut installed = Vec::new();
        for (name, digest) in plugins
            .and_then(Value::as_object)
            .into_iter()
            .flat_map(Object::iter)
        {
            installed.push((self.config.plugin(name.as_str()?)?, digest.as_str()?));
        }
        let server = installed.iter().any(|row| row.0.kind == Kind::McpStdio);
        if server && self.observed_server() {
            return None;
        }
        let schema = self.receipt("schema_version").unwrap_or(null);
        let sound = (bound || older)
            && same(schema, &Value::from(&json!(2)))
            && same(self.registry.get("active_commit").unwrap_or(null), commit)
            && plugins
                .is_some_and(|p| same(self.registry.get("active_plugins").unwrap_or(null), p))
            && self.integrity(&installed, host)?;
        let (active, activation) = if plugins.is_some() {
            self.activation(&installed, host)?
        } else {
            let none = json!({"status": "not-synced", "runtimes": {}});
            (false, Value::from(&none))
        };
        // Without an observation of its server the package is not ready.
        let ready = Value::Bool(sound && active && !server);
        let skills = self.config.plugins.iter().flat_map(|p| p.skills.iter());
        let collisions = self.collisions(&skills.cloned().collect())?;
        let consumer = object([
            ("status", text("not-enrolled")),
            ("collisions", collisions.clone()),
        ]);
        let status = match (bound, older) {
            (true, _) => "bound",
            (_, true) => "legacy-provider-fallback",
            _ => "missing-or-tampered",
        };
        Some(object([
            ("operation", text("status")),
            ("dry_run", Value::Bool(true)),
            ("scope", text("provider")),
            ("provider_ready", ready.clone()),
            ("active_commit", commit.clone()),
            ("active_integrity", ready),
            ("activation", activation),
            ("config_status", text(status)),
            ("collisions", collisions),
            ("consumer", consumer),
        ]))
    }
    /// Did an operator record what the MCP server answered? Python proves such an observation.
    fn observed_server(&self) -> bool {
        let below = |value: &Value| -> Vec<Value> {
            let rows = value.as_object().into_iter().flat_map(Object::iter);
            rows.map(|(_, value)| value.clone()).collect()
        };
        let projects = self.receipt("discovery").map(below).unwrap_or_default();
        let mut runtimes = projects.iter().flat_map(below);
        runtimes.any(|runtime| runtime.get("observed_mcp").is_some_and(Value::truthy))
    }

    /// Does the active provider hold exactly what its receipt says?
    fn integrity(&self, installed: &[(&Plugin, &str)], host: &mut impl Host) -> Option<bool> {
        let root = self.receipt("materialized_root").and_then(Value::as_str);
        let root = root.map(|root| host.expanduser(Path::new(root)));
        let root = root.map(|root| root.and_then(|p| host.resolve(&p)));
        let url = self.receipt("source_url").and_then(Value::as_str);
        if url != Some(&self.config.source_url) || root?.ok()? != self.active {
            return Some(false);
        }
        let (markets, actual) = match self.contents() {
            Ok(contents) => contents,
            Err(error) if ["CapabilityError", "OSError"].contains(&error.class.as_str()) => {
                return Some(false);
            }
            Err(_) => return None,
        };
        // An observer checks the approvals that the activating project recorded.
        let approvals = if self.provider_only {
            self.receipt("consumer_digest_acknowledgements")?
        } else {
            &self.approvals
        };
        let null = Value::Null;
        let actual_of = |name: &str| actual.get(name).unwrap_or(&null);
        let mut rows = approvals.as_object()?.iter();
        let approved = rows.all(|(name, digest)| {
            name.as_str()
                .is_some_and(|name| same(actual_of(name), digest))
        }) && installed.iter().all(|(plugin, _)| {
            plugin.kind == Kind::Skills || approvals.get(&plugin.name).is_some()
        });
        let equal = |key: &str, value: &Value| self.receipt(key).is_some_and(|v| same(v, value));
        let packages = match self.config.plugin(mcp::NAME) {
            Some(_) => equal("mcp_packages", &self.server_package(actual_of(mcp::NAME))),
            None => !self.receipt("mcp_packages").is_some_and(Value::truthy),
        };
        Some(
            approved
                && packages
                && equal("materialized_plugins", &actual)
                && equal("marketplaces", &markets)
                && installed
                    .iter()
                    .all(|(plugin, digest)| actual_of(&plugin.name).as_str() == Some(digest)),
        )
    }
    /// The marketplaces and the packages of the active provider, each with its digest.
    fn contents(&self) -> Result<(Value, Value), Error> {
        let markets = package::validate_marketplaces(&self.active, self.config)?;
        let markets = markets.map(|(path, digest)| (path, object([("sha256", text(&digest))])));
        let mut actual = Vec::new();
        for plugin in &self.config.plugins {
            let digest = self.digest(&self.active.join(&plugin.path), plugin, false)?;
            actual.push((plugin.name.as_str(), text(&digest)));
        }
        Ok((object(markets), object(actual)))
    }
    fn digest(&self, root: &Path, plugin: &Plugin, bytes_only: bool) -> Result<String, Error> {
        let tree = native::source_tree(root, &plugin.name, self.records, &self.target)?;
        if bytes_only {
            tree.digest()
        } else {
            package::validate_plugin(&tree, &plugin.name, plugin.kind)
        }
    }
    fn server_package(&self, digest: &Value) -> Value {
        let mut package = capability_config::mcp_metadata();
        package["sha256"] = digest.to_serde();
        package["runtimes"] = json!(self.config.required_runtimes);
        package["launchers"] =
            json!({"claude": mcp::launcher("claude"), "codex": mcp::launcher("codex")});
        package["schema_source"] = json!("mir_mcp.py");
        Value::from(&json!({mcp::NAME: package}))
    }

    /// Asks both runtimes for the plugins that they have.
    fn activation(
        &self,
        installed: &[(&Plugin, &str)],
        host: &mut impl Host,
    ) -> Option<(bool, Value)> {
        let (claude, claude_evidence) = self.runtime("claude", installed, host)?;
        let (codex, codex_evidence) = self.runtime("codex", installed, host)?;
        let required = &self.config.required_runtimes;
        let active = required.iter().all(|runtime| {
            if runtime == "claude-code" {
                claude
            } else {
                codex
            }
        });
        let status = if active {
            "active"
        } else {
            "cli-evidence-missing"
        };
        let evidence = object([
            ("status", text(status)),
            (
                "required_runtimes",
                texts(required.iter().map(String::as_str)),
            ),
            (
                "runtimes",
                object([
                    ("claude-code", claude_evidence),
                    ("codex-cli-desktop", codex_evidence),
                ]),
            ),
        ]);
        Some((active, evidence))
    }
    fn runtime(
        &self,
        name: &str,
        installed: &[(&Plugin, &str)],
        host: &mut impl Host,
    ) -> Option<(bool, Value)> {
        let failed = |reason: &str| {
            let evidence = object([("verified", Value::Bool(false)), ("reason", text(reason))]);
            Some((false, evidence))
        };
        let codex = name == "codex";
        let Some(program) = host.which(name) else {
            return failed("cli-missing");
        };
        let cache = self.codex.join("plugins/cache/mir-yoke");
        if codex && (folder(&self.codex) != Some(true) || folder(cache.parent()?).is_none()) {
            return failed("codex-home-unsafe");
        }
        let cwd = if codex { &self.codex } else { &self.user };
        let cwd = if cwd.is_dir() { cwd } else { self.project };
        let output = host.run(&CommandRequest {
            argv: [program.to_str()?, "plugin", "list", "--json"]
                .map(str::to_owned)
                .into(),
            cwd: cwd.into(),
            environment: BTreeMap::new(),
            stdin_null: true,
            capture_output: true,
            text: true,
            check: false,
        });
        let output = output.ok()?;
        let decode = |bytes: &[u8]| {
            let text = String::from_utf8_lossy(bytes).replace("\r\n", "\n");
            text.replace('\r', "\n")
        };
        if output.returncode != 0 {
            let detail = Text::from(decode(&output.stderr)).strip();
            return Some((
                false,
                object([
                    ("verified", Value::Bool(false)),
                    ("reason", text("list-failed")),
                    ("detail", Value::String(detail)),
                ]),
            ));
        }
        let payload = match python_json::parse(&decode(&output.stdout)) {
            Ok(payload) => payload,
            Err(error) if error.exception == "JSONDecodeError" => return failed("invalid-json"),
            Err(_) => return None,
        };
        let rows = ["installed", "plugins"]
            .iter()
            .find_map(|key| payload.get(key)?.as_array());
        let rows = payload.as_array().or(rows).into_iter().flatten();
        let rows: Vec<_> = rows.filter(|row| row.is_object()).collect();
        let enabled = |row: &Value| {
            row.get("enabled") == Some(&Value::Bool(true))
                || row.get("status").and_then(Value::as_str) == Some("enabled")
        };

        let mut verified = true;
        let mut evidence = Vec::<(&str, Value)>::new();
        let expected: BTreeSet<_> = installed.iter().map(|row| row.0.name.as_str()).collect();
        if codex {
            let configured = self.configured();
            if configured.as_ref() != Some(&expected) {
                let configured = configured.map_or(Value::Null, texts);
                let row = object([
                    ("status", text("enabled-set-mismatch")),
                    ("expected", texts(expected.iter().copied())),
                    ("configured", configured),
                ]);
                evidence.push(("persistent-config", row));
                verified = false;
            }
        }
        for plugin in &self.config.plugins {
            let name = plugin.name.as_str();
            let found = rows
                .iter()
                .any(|row| row_name(row) == Some(name) && enabled(row));
            if found && !expected.contains(name) {
                evidence.push((name, object([("status", text("unexpected-enabled"))])));
                verified = false;
            }
        }
        for (plugin, digest) in installed {
            let rows = rows.iter().copied();
            let rows: Vec<_> = rows.filter(|r| row_name(r) == Some(&plugin.name)).collect();
            let row = self.installed(codex, plugin, digest, &rows, enabled, host)?;
            verified &= row.get("status").and_then(Value::as_str) == Some("enabled");
            evidence.push((&plugin.name, row));
        }
        let fields = [
            ("verified", Value::Bool(verified)),
            ("plugins", object(evidence)),
        ];
        Some((verified, object(fields)))
    }
    /// Is this package installed in the runtime, and with the bytes of the receipt?
    fn installed(
        &self,
        codex: bool,
        plugin: &Plugin,
        digest: &str,
        rows: &[&Value],
        enabled: impl Fn(&Value) -> bool,
        host: &mut impl Host,
    ) -> Option<Value> {
        let status = |status: &str| Some(object([("status", text(status))]));
        let scope = |row: &Value| row.get("scope").and_then(Value::as_str) == Some("user");
        // A project that switches the plugin on adds a row beside the row of the account, and only
        // that one is the record of the installation.
        let account = rows.iter().copied().filter(|row| !codex && scope(row));
        let account: Vec<_> = account.collect();
        let row = match (rows, &account[..]) {
            ([row], _) | (_, [row]) => *row,
            _ => return status("missing-or-duplicate"),
        };
        let path = if codex {
            let version = row.get("version").and_then(Value::as_str);
            let version = version.filter(|version| package::safe_version(version));
            let cache = self.codex.join("plugins/cache/mir-yoke").join(&plugin.name);
            let path = version.map(|version| cache.join(version));
            match (self.unregistered(&plugin.name), path) {
                (Some(fault), _) => Err(fault),
                (None, None) => Err("codex-plugin-version-invalid"),
                (None, Some(path)) if folder(&path).is_none() => {
                    Err("codex-plugin-cache-path-unsafe")
                }
                (None, Some(path)) => Ok(path),
            }
        } else {
            match row_path(row) {
                Some(path) => Ok(host.expanduser(Path::new(path)).ok()?),
                None => Err("installed-path-missing"),
            }
        };
        if !enabled(row) {
            return status("disabled");
        }
        if !codex && !scope(row) {
            return Some(object([
                ("status", text("scope-mismatch")),
                (
                    "actual_scope",
                    row.get("scope").cloned().unwrap_or(Value::Null),
                ),
                ("expected_scope", text("user")),
            ]));
        }
        let path: PathBuf = match path {
            Ok(path) => path.components().collect(),
            Err(fault) => return status(fault),
        };
        if rows.iter().any(|other| row_path(other) != row_path(row)) {
            return status("project-row-path-mismatch");
        }
        let actual = match self.digest(&path, plugin, plugin.kind != Kind::McpStdio) {
            Ok(actual) => Some(actual),
            Err(error) if error.class == "CapabilityError" => None,
            Err(_) => return None,
        };
        let path = ("installed_path", text(path.to_str()?));
        Some(if actual.as_deref() == Some(digest) {
            object([("status", text("enabled")), path, ("sha256", text(digest))])
        } else {
            object([("status", text("digest-mismatch")), path])
        })
    }
    /// The packages of this marketplace that the settings of Codex switch on.
    fn configured(&self) -> Option<BTreeSet<&str>> {
        let plugins = self.settings.as_ref()?["plugins"].as_object();
        let rows = plugins.into_iter().flatten();
        let rows = rows.filter(|(_, settings)| settings["enabled"] == true);
        Some(
            rows.filter_map(|(name, _)| name.strip_suffix("@mir-yoke"))
                .collect(),
        )
    }
    /// What the settings of Codex lack to keep the package after a restart.
    fn unregistered(&self, plugin: &str) -> Option<&'static str> {
        let Some(settings) = &self.settings else {
            return Some("codex-config-missing-or-invalid");
        };
        let market = &settings["marketplaces"]["mir-yoke"];
        if !market.is_object() {
            Some("codex-marketplace-missing")
        } else if market["source_type"] != "local" {
            Some("codex-marketplace-not-local")
        } else if !market["source"].is_string() {
            Some("codex-marketplace-source-missing")
        } else if self.source.as_deref() != Some(&self.active) {
            Some("codex-marketplace-source-mismatch")
        } else if !self.configured()?.contains(plugin) {
            Some("codex-plugin-not-persistently-enabled")
        } else {
            None
        }
    }
}
/// `Some` when nothing has this name.
fn absent(path: &Path) -> Option<()> {
    let error = fs::symlink_metadata(path).err()?;
    (error.kind() == io::ErrorKind::NotFound).then_some(())
}
fn row_name(row: &Value) -> Option<&str> {
    let field = |key: &str| row.get(key)?.as_str().filter(|text| !text.is_empty());
    let identifier = || field("id").or_else(|| field("pluginId"));
    field("name").or_else(|| identifier()?.split('@').next())
}
fn row_path(row: &Value) -> Option<&str> {
    let field = |key: &&str| row.get(key)?.as_str().filter(|text| !text.is_empty());
    ["installedPath", "installPath", "installed_path", "path"]
        .iter()
        .find_map(field)
}
