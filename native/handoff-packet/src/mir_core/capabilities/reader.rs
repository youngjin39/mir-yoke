//! Where the capability state is, and a reading of it that no writer disturbed.
//!
//! A command that only reads looks at the home before and after its work. A writer holds the guard
//! folder `.apply.lock`; a home may also carry a generation marker that names its hashes.
#![forbid(unsafe_code)]
use super::files::{
    exact, fault, file_digest, folder, hex, named, object, read_json, real_file, refused, rows,
    same, text,
};
use super::native;
use super::system::{Identity, Opened, identified, own_folder, shown};
use super::windows_rules;
use crate::mir_cli::bootstrap::{
    Error, Host,
    capability_config::{self, Config, Kind},
};
use crate::python_json::{self, Value};
use serde_json::json;
use std::{
    collections::BTreeSet,
    env, fs, io,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

pub const GUARD: &str = ".apply.lock";
pub const MARKER: &str = ".capability-generation.json";
/// How long a reader waits for a writer.
const BOUND: Duration = Duration::from_secs(2);
const STATE: [(&str, &str); 3] = [
    ("receipt_sha256", "active.json"),
    ("registry_sha256", "consumers.json"),
    ("ledger_sha256", "consumer-bindings.json"),
];

#[derive(Clone, Default)]
pub struct Request {
    /// Resolved by the caller.
    pub project: PathBuf,
    pub config: Option<PathBuf>,
    pub home: Option<PathBuf>,
}

#[derive(Clone)]
pub struct Reader {
    pub project: PathBuf,
    /// The project in the registry.
    pub key: String,
    pub user: PathBuf,
    pub codex: PathBuf,
    pub home: PathBuf,
    pub identity: Option<Identity>,
    pub active: PathBuf,
    /// The configuration of Codex, and the folder that it has for the marketplace.
    pub settings: Option<serde_json::Value>,
    pub source: Option<PathBuf>,
    pub config: Config,
    /// The configuration of the start, which an apply may replace by the one of the source.
    pub own: Config,
    pub config_path: PathBuf,
    /// The project has no configuration of its own.
    pub provider_only: bool,
    /// The host-local approvals of active packages.
    pub approvals: Value,
    /// The packages that the configuration of the project approves in vain.
    declared: Vec<String>,
    pub target: String,
    /// The home was found while a writer published it.
    pub busy: Option<&'static str>,
}

impl Reader {
    pub fn open(request: &Request, host: &mut impl Host) -> Result<Self, Error> {
        named(&request.project)?;
        if folder(&request.project) != Some(true) {
            return Err(refused("project root is not a real directory"));
        }
        if let Some(reason) = synchronised(&request.project) {
            return Err(refused(format!(
                "project root is inside a cloud-synced folder ({reason}); \
                Mir does not run there. Move the repository to a local folder."
            )));
        }
        let user = place(host, Path::new("~"))?;
        let named = |name: &str| env::var_os(name).filter(|value| !value.is_empty());
        let codex = named("CODEX_HOME").map_or_else(|| user.join(".codex"), PathBuf::from);
        let codex = place(host, &codex)?;
        let home = match (&request.home, named("MIR_CAPABILITY_HOME")) {
            (Some(home), _) => home.clone(),
            (None, Some(home)) => host.expanduser(Path::new(&home))?,
            (None, None) if cfg!(windows) => {
                let local = named("LOCALAPPDATA").map(PathBuf::from);
                let local = local.unwrap_or_else(|| user.join("AppData").join("Local"));
                local.join("Mir").join("capabilities")
            }
            (None, None) => {
                let cache = if cfg!(target_os = "macos") {
                    user.join("Library/Caches")
                } else {
                    let cache = env::var_os("XDG_CACHE_HOME").map(PathBuf::from);
                    cache.unwrap_or_else(|| user.join(".cache"))
                };
                cache.join("mir/capabilities")
            }
        };
        let lookup = request.home.is_none() && env::var_os("MIR_CAPABILITY_HOME").is_none();
        let recorded = if lookup {
            source(settings(&codex)?.as_ref(), host)?
        } else {
            None
        };
        // The home that Codex names is waited for while a writer publishes it.
        let recorded = recorded.filter(|source| source.ends_with("active"));
        let recorded = recorded.and_then(|source| source.parent().map(Path::to_owned));
        let publishing = || recorded.as_deref().and_then(publishing);
        let mut wait = Wait::new();
        loop {
            let busy = publishing();
            if busy == Some("busy") && wait.again() {
                continue;
            }
            let found = Self::locate(request, host, &user, &codex, &home, lookup, busy);
            let (mut reader, candidate) = match found {
                Err(error) if busy.is_some() || publishing().is_none() => return Err(error),
                Err(_) => continue,
                Ok(found) => found,
            };
            if busy.is_none() && !candidate && publishing().is_some() {
                continue;
            }
            if let (Some(_), Some(home)) = (busy, &recorded) {
                reader.home = home.clone();
            }
            reader.home = place(host, &reader.home)?;
            reader.active = reader.home.join("active");
            if reader.home.exists() {
                if folder(&reader.home) != Some(true) {
                    return Err(refused("capability home is unsafe"));
                }
                reader.identity = identity(&reader.home);
            }
            reader.busy = busy;
            return Ok(reader);
        }
    }
    /// One lookup of the home and the configuration; `true` when Codex named the home.
    fn locate(
        request: &Request,
        host: &mut impl Host,
        user: &Path,
        codex: &Path,
        home: &Path,
        lookup: bool,
        busy: Option<&'static str>,
    ) -> Result<(Self, bool), Error> {
        let settings = settings(codex)?;
        let source = source(settings.as_ref(), host)?;
        let named = source.as_deref().filter(|source| {
            lookup && busy.is_none() && source.ends_with("active") && source.is_dir()
        });
        let home = named.and_then(Path::parent).unwrap_or(home).to_owned();
        let own = request.project.join("config/capability-sources.json");
        let provider = home.join("active/config/capability-sources.json");
        let (config, config_path, provider_only) = if let Some(path) = &request.config {
            (capability_config::load(path), path.clone(), false)
        } else if own.exists() || own.is_symlink() {
            (capability_config::load(&own), own, false)
        } else if busy.is_none() && real_file(&provider) {
            (capability_config::load(&provider), provider, true)
        } else {
            (capability_config::shipped(), provider, true)
        };
        let config = config?;
        let approvals = approvals(&request.project)?;
        if let Some(source) = named {
            let receipt = read_json(&home.join("active.json"))?;
            let field = |key: &str| receipt.as_ref()?.get(key)?.as_str();
            let same_source = field("source_url") == Some(&config.source_url);
            let root = field("materialized_root").filter(|_| same_source);
            let root = root.map(|root| place(host, Path::new(root))).transpose()?;
            if root.as_deref() != Some(source) {
                return Err(refused("configured Codex provider is invalid"));
            }
        }
        let system = host.platform_system();
        let candidate = named.is_some();
        let reader = Self {
            key: key_of(&request.project),
            project: request.project.clone(),
            user: user.into(),
            codex: codex.into(),
            active: home.join("active"),
            home,
            identity: None,
            settings,
            source,
            approvals: consumer_approvals(&config, &approvals),
            declared: if provider_only {
                Vec::new()
            } else {
                config.declared.clone()
            },
            own: config.clone(),
            config,
            config_path,
            provider_only,
            target: native::host_target(&system, env::consts::ARCH).unwrap_or_default(),
            busy,
        };
        Ok((reader, candidate))
    }
    /// Reads the settings of Codex again.
    pub fn refresh(&mut self, host: &mut impl Host) -> Result<(), Error> {
        self.settings = settings(&self.codex)?;
        self.source = source(self.settings.as_ref(), host)?;
        Ok(())
    }
    pub fn receipt_path(&self) -> PathBuf {
        self.home.join("active.json")
    }
    pub fn receipt(&self) -> Result<Option<Value>, Error> {
        read_json(&self.receipt_path())
    }
    pub fn registry(&self) -> Result<Value, Error> {
        let registry = read_json(&self.home.join("consumers.json"))?;
        let registry = registry.filter(Value::truthy);
        Ok(registry.unwrap_or_else(|| {
            Value::from(&json!({"schema_version": 1, "active_commit": null, "consumers": {}}))
        }))
    }
    /// Does the active provider have the configuration that the receipt names?
    pub fn bound(&self, receipt: &Value) -> Result<bool, Error> {
        let folder = self.active.join("config");
        let path = folder.join("capability-sources.json");
        Ok(!folder.is_symlink()
            && real_file(&path)
            && receipt["config_sha256"].as_str() == Some(&file_digest(&path)?))
    }
    /// Takes the configuration of the active provider in place of the one of the project. It cannot
    /// renew an approval.
    pub fn follow_provider(&mut self) -> Result<(), Error> {
        let receipt = self.receipt()?.unwrap_or(Value::Null);
        if !self.bound(&receipt)? {
            let message = "active provider configuration is missing or unbound";
            return Err(refused(message));
        }
        let path = self.active.join("config/capability-sources.json");
        let config = capability_config::load(&path)?;
        if receipt["source_url"].as_str() != Some(&config.source_url) {
            return Err(refused("active provider configuration source drift"));
        }
        self.approvals = consumer_approvals(&config, &self.approvals);
        self.config = config;
        Ok(())
    }
    /// A managed file of the project; no folder on the way to it may be a link.
    pub fn target(&self, path: &str) -> Result<PathBuf, Error> {
        let mut parents = Path::new(path).ancestors().skip(1);
        if parents.any(|parent| self.project.join(parent).is_symlink()) {
            let message = format!("project target parent is a symlink: {path}");
            return Err(refused(message));
        }
        Ok(self.project.join(path))
    }
    pub fn missing_paths(&self) -> Vec<&str> {
        let absent = |path: &str| {
            let target = self.target(path);
            target.map_or(true, |target| !target.exists() || target.is_symlink())
        };
        let paths = self
            .config
            .required_project_paths
            .iter()
            .map(String::as_str);
        paths.filter(|path| absent(path)).collect()
    }
    /// Refuses a selected package with a server or hooks that nobody approved, and an approval of
    /// other bytes.
    pub fn approve<'a>(
        &self,
        approvals: &Value,
        digests: &Value,
        selected: impl Iterator<Item = &'a str>,
    ) -> Result<(), Error> {
        let config = &self.config;
        let open = selected.filter(|name| {
            let plugin = config
                .plugin(name)
                .filter(|plugin| plugin.kind != Kind::Skills);
            plugin.is_some() && approvals.get(name).is_none()
        });
        let open: BTreeSet<_> = open.collect();
        let path = self.project.join(APPROVALS);
        let path = path.display();
        let fields = |names: &[&str]| {
            let fields = names.iter().map(|name| format!("{APPROVAL}.{name}"));
            fields.collect::<Vec<_>>().join(", ")
        };
        if !open.is_empty() {
            let open: Vec<_> = open.into_iter().collect();
            let moved = open.iter().copied();
            let moved: Vec<_> = moved
                .filter(|name| self.declared.iter().any(|d| d == name))
                .collect();
            let mut message = format!(
                "active package digest acknowledgement is missing: {}; review the package and add \
                {} to the host-local {path} (capability-sources.json does not count)",
                open.join(", "),
                fields(&open),
            );
            if !moved.is_empty() {
                let (moved, from) = (fields(&moved), self.config_path.display());
                message += &format!("; move {moved} out of {from} into that file");
            }
            return Err(refused(message));
        }
        let stale = rows(Some(approvals)).find(|(name, digest)| !same(&digests[*name], digest));
        stale.map_or(Ok(()), |(name, _)| {
            Err(refused(format!(
                "active package digest acknowledgement is stale: {name}; review the package and \
                renew {APPROVAL}.{name} in the host-local {path} with its exact tree digest \
                (capability-sources.json does not count)"
            )))
        })
    }

    /// Runs `body` until the home stood still around it, or says why there is no answer.
    pub fn settled<H: Host>(
        self,
        request: &Request,
        (operation, ready): (&str, &str),
        host: &mut H,
        mut body: impl FnMut(&Self, &mut H) -> Result<Value, Error>,
    ) -> Result<Value, Error> {
        let (home, busy) = (self.home.clone(), self.busy);
        let (mut reader, mut phase, mut faults) = (Some(self), busy, 0);
        let mut wait = Wait::new();
        while busy.is_none() {
            let current = reader.take().map_or_else(|| Self::open(request, host), Ok);
            match current {
                Err(_) => phase = None, // A rebuild during a publication is torn as well.
                Ok(current) => {
                    let before = current.observe();
                    phase = (current.home == home).then(|| current.busy.unwrap_or(before.phase));
                    if phase == Some("interrupted") {
                        break;
                    }
                    let held = before.guard == Some(true);
                    // Without a guard, a fault stays when the next observation repeats it.
                    let fault = phase == Some("unobservable") && !held;
                    faults = if fault { faults + 1 } else { 0 };
                    if faults == 1 {
                        reader = Some(current);
                    } else {
                        let result = body(&current, host);
                        let quiet = ["unmarked", "stable", "drift", "absent-home"];
                        let quiet = !held && phase.is_some_and(|phase| quiet.contains(&phase));
                        if faults == 2 || (quiet && before == current.observe()) {
                            let mut result = result?;
                            if let Value::Object(fields) = &mut result {
                                if let Some(phase @ ("drift" | "unobservable")) = phase {
                                    fields.insert("generation".into(), text(phase));
                                }
                                // A preview does not promise what the apply refuses.
                                let told = current.unmarked().err();
                                if let Some(told) = told.filter(|_| operation != "status") {
                                    fields.insert(ready.into(), Value::Bool(false));
                                    fields.insert("refusal".into(), text(&told.message));
                                }
                            }
                            return Ok(result);
                        }
                    }
                }
            }
            if !wait.again() {
                break;
            }
        }
        let interrupted = phase == Some("interrupted");
        Ok(object([
            ("operation", text(operation)),
            ("dry_run", Value::Bool(true)),
            (ready, Value::Bool(false)),
            (
                "reason",
                text(if interrupted { "interrupted" } else { "busy" }),
            ),
            ("member", text("generation")),
            ("retryable", Value::Bool(!interrupted)),
        ]))
    }
    fn observe(&self) -> Observation {
        let only = |phase| Observation {
            phase,
            epoch: None,
            pins: None,
            guard: None,
        };
        let Some(home) = self.identity else {
            let absent = found(&self.home).is_some_and(|info| info.is_none());
            return only(if absent {
                "absent-home"
            } else {
                "unobservable"
            });
        };
        let own = || {
            let info = found(&self.home)??;
            (identified(&self.home, &info)? == home && own_folder(&self.home, &info)).then_some(())
        };
        let guard = own().and_then(|()| found(&self.home.join(GUARD)));
        let guard = guard.map(|info| info.is_some());
        let seen = || {
            let marker = marker(&self.home, home)?;
            let phase = match marker.as_ref().map(|marker| &marker["phase"]) {
                None => "unmarked",
                Some(phase) if phase.as_str() == Some("busy") => "busy",
                Some(phase) if phase.as_str() == Some("interrupted") => "interrupted",
                Some(_) => "stable",
            };
            // The hashes of an unfinished home decide nothing.
            let pins = matches!(phase, "unmarked" | "stable").then(|| pins(&self.home));
            let pins = pins.map_or(Some(None), |pins| pins.map(Some))?;
            own()?;
            let held = marker.as_ref().and_then(|marker| marker.get("pins"));
            let drift =
                phase == "stable" && !held.zip(pins.as_ref()).is_some_and(|(a, b)| same(a, b));
            Some(Observation {
                phase: if drift { "drift" } else { phase },
                epoch: marker.map(|marker| marker["epoch"].clone()),
                pins,
                guard,
            })
        };
        guard.and_then(|_| seen()).unwrap_or(Observation {
            guard,
            ..only("unobservable")
        })
    }
}
#[derive(PartialEq)]
struct Observation {
    phase: &'static str,
    epoch: Option<Value>,
    pins: Option<Value>,
    guard: Option<bool>,
}

/// Pauses that grow from 10 to 100 milliseconds, two seconds in all. The first ones come whatever the
/// clock says: on a slow computer one look takes longer, and a change during it is no writer at work.
struct Wait {
    end: Instant,
    pause: Duration,
    sure: u8,
}
impl Wait {
    fn new() -> Self {
        Self {
            end: Instant::now() + BOUND,
            pause: Duration::from_millis(10),
            sure: 2,
        }
    }
    fn again(&mut self) -> bool {
        let left = self.end.saturating_duration_since(Instant::now());
        let sure = self.sure > 0;
        self.sure = self.sure.saturating_sub(1);
        std::thread::sleep(if sure {
            self.pause
        } else {
            self.pause.min(left)
        });
        self.pause = (self.pause * 2).min(Duration::from_millis(100));
        sure || !left.is_zero()
    }
}

/// The one spelling of a path, to compare it with others. Codex on Windows writes `\\?\C:\a` into its
/// settings, and `resolve` keeps such a start.
pub fn place(host: &mut impl Host, path: &Path) -> Result<PathBuf, Error> {
    let path = host.expanduser(path)?;
    host.resolve(&path).map(crate::supply::plain)
}
/// A configuration that cannot be read counts as none.
fn settings(codex: &Path) -> Result<Option<serde_json::Value>, Error> {
    let path = codex.join("config.toml");
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::InvalidData => {
            let path = path.display();
            return Err(fault(format!(
                "the settings of Codex are no UTF-8 text: {path}"
            )));
        }
        Err(_) => return Ok(None),
    };
    Ok(crate::mir_core::tomllib::load_config(&text)
        .ok()
        .map(|row| row.0))
}
fn source(
    settings: Option<&serde_json::Value>,
    host: &mut impl Host,
) -> Result<Option<PathBuf>, Error> {
    let market = settings.map(|settings| &settings["marketplaces"]["mir-yoke"]);
    let market = market.filter(|market| market["source_type"] == "local");
    let source = market.and_then(|market| market["source"].as_str());
    source
        .map(|source| place(host, Path::new(source)))
        .transpose()
}
const APPROVALS: &str = "config/capability-acknowledgements.local.json";
const APPROVAL: &str = "active_package_digest_acknowledgements";
/// In the order of the file.
pub fn approvals(project: &Path) -> Result<Value, Error> {
    let path = project.join(APPROVALS);
    capability_config::acknowledgements(&path)?;
    let approvals = read_json(&path)?;
    Ok(approvals.map_or_else(|| object([]), |approvals| approvals[APPROVAL].clone()))
}
/// The approvals that count: the ones of declared packages with a server or hooks.
pub fn consumer_approvals(config: &Config, approvals: &Value) -> Value {
    let rows = approvals
        .as_object()
        .into_iter()
        .flat_map(|rows| rows.iter());
    let rows = rows.filter_map(|(name, digest)| {
        let plugin = config.plugin(name.as_str()?)?;
        (plugin.kind != Kind::Skills).then(|| (plugin.name.as_str(), digest.clone()))
    });
    object(rows)
}
/// The project as the registry names it.
pub fn key_of(project: &Path) -> String {
    let name = project.to_string_lossy();
    let key = windows_rules::key(&name).filter(|_| cfg!(windows));
    key.unwrap_or_else(|| name.into())
}
/// The cloud service that shares this folder.
pub fn synchronised(path: &Path) -> Option<&'static str> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        let info = path
            .ancestors()
            .filter_map(|part| part.symlink_metadata().ok());
        let reason = windows_rules::cloud(info.map(|info| info.file_attributes()));
        if reason.is_some() {
            return reason;
        }
    }
    let parts: Vec<_> = path
        .iter()
        .map(|p| p.to_string_lossy().to_lowercase())
        .collect();
    let parts: Vec<_> = parts.iter().map(String::as_str).collect();
    match parts[..] {
        [_, "users", _, "library", "cloudstorage", ..] => Some("macOS CloudStorage"),
        [_, "users", _, "library", "mobile documents", ..] => Some("iCloud Drive"),
        _ => None,
    }
}

/// What stands at the path itself; the outer `None` is a fault.
pub fn found(path: &Path) -> Option<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(info) => Some(Some(info)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Some(None),
        Err(_) => None,
    }
}
pub fn identity(path: &Path) -> Option<Identity> {
    let info = found(path)??;
    info.is_dir().then(|| identified(path, &info))?
}
/// The active folder and the hashes of the state documents.
fn pins(home: &Path) -> Option<Value> {
    let active = home.join("active");
    let active = match found(&active)? {
        None => Value::Null,
        Some(info) if info.is_dir() => shown(identified(&active, &info)?),
        Some(_) => return None,
    };
    let mut pins = vec![("active", active)];
    for (name, file) in STATE {
        let digest = match Opened::read(&home.join(file))? {
            None => Value::Null,
            Some(opened) => {
                let open = file == "consumer-bindings.json" && !opened.is_private();
                if opened.bytes.is_empty() || open {
                    return None;
                }
                text(&crate::digest::sha256(&opened.bytes))
            }
        };
        pins.push((name, digest));
    }
    Some(object(pins))
}
/// The generation marker; the outer `None` is a marker that proves nothing.
fn marker(home: &Path, identity: Identity) -> Option<Option<Value>> {
    let Some(opened) = Opened::read(&home.join(MARKER))? else {
        return Some(None);
    };
    if !opened.is_private() || !opened.is_own() || opened.bytes.len() > 4096 {
        return None;
    }
    let marker = python_json::parse(std::str::from_utf8(&opened.bytes).ok()?).ok()?;
    let whole = |value: &Value| matches!(value, Value::Number(number) if number.is_integer());
    let once = |value: &Value| value.as_object().is_some_and(|o| !o.has_duplicate_keys());
    let keys = |value: &Value, keys: &[&str]| once(value) && exact(value, keys);
    let place = |value: &Value| {
        keys(value, &["device", "inode"]) && whole(&value["device"]) && whole(&value["inode"])
    };
    let token = |value: &Value| hex(value, 32);
    let state = marker.get("phase").and_then(Value::as_str);
    let sound = if let Some("busy" | "interrupted") = state {
        let fields = [
            "schema_version",
            "home",
            "phase",
            "epoch",
            "prior_epoch",
            "guard",
            "owner",
        ];
        keys(&marker, &fields)
            && token(&marker["prior_epoch"])
            && place(&marker["guard"])
            && keys(&marker["owner"], &["pid", "instance_id"])
            && matches!(&marker["owner"]["pid"], Value::Number(pid)
                if pid.token.parse::<u64>().is_ok_and(|pid| pid > 0))
            && token(&marker["owner"]["instance_id"])
    } else {
        let pins = marker.get("pins")?;
        let names = [
            "active",
            "receipt_sha256",
            "registry_sha256",
            "ledger_sha256",
        ];
        keys(
            &marker,
            &["schema_version", "home", "phase", "epoch", "pins"],
        ) && state == Some("stable")
            && keys(pins, &names)
            && (pins["active"].is_null() || place(&pins["active"]))
            && names[1..]
                .iter()
                .all(|name| pins[*name].is_null() || hex(&pins[*name], 64))
    };
    (sound
        && matches!(&marker["schema_version"], Value::Number(version) if version.token == "1")
        && token(&marker["epoch"])
        && same(&marker["home"], &shown(identity)))
    .then_some(Some(marker))
}
/// Is a writer publishing this home, or did one leave it unfinished?
fn publishing(home: &Path) -> Option<&'static str> {
    let marker = marker(home, identity(home)?).flatten();
    match marker.as_ref().and_then(|marker| marker["phase"].as_str()) {
        Some("busy") => Some("busy"),
        Some("interrupted") => Some("interrupted"),
        _ => found(&home.join(GUARD))?.map(|_| "busy"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One look of a slow computer can take longer than all the time there is.
    #[test]
    fn a_change_during_a_slow_look_gets_another_one() {
        let mut wait = Wait::new();
        wait.end = Instant::now();
        assert_eq!(
            [wait.again(), wait.again(), wait.again()],
            [true, true, false]
        );
    }
}
