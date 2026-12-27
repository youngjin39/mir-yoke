//! What the two runtimes have installed, by their own answer and by the bytes on the disk.
#![forbid(unsafe_code)]
use super::enrollment::State;
use super::files::{fault, folder, named, object, refused, rows, text, texts};
use super::package;
use super::reader::Reader;
use crate::mir_cli::bootstrap::{CommandRequest, Error, Host, capability_config::Kind};
use crate::python_json::{self, Text, Value};
use serde_json::json;
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    time::Duration,
};

pub const RUNTIMES: [&str; 2] = ["claude-code", "codex-cli-desktop"];

/// A list of a runtime takes less than a second. Codex asks the network for it, and a call that
/// gets no answer there never ends.
pub const LIMIT: Duration = Duration::from_secs(30);
/// The question for the packages of a runtime. Codex is asked for this marketplace only: without
/// the name it first loads the whole remote catalogue, which can take minutes.
pub const OWN_LIST: &[&str] = &["plugin", "list", "--json", "--marketplace", "mir-yoke"];

/// Runs a program and keeps what it printed as text, in which each fault becomes a sign.
pub fn run(
    host: &mut impl Host,
    program: &str,
    words: &[&str],
    cwd: &Path,
    environment: &[(&str, &str)],
    limit: Option<Duration>,
) -> Result<(i32, String, String), Error> {
    let owned = |&(name, value): &(&str, &str)| (name.to_owned(), value.to_owned());
    let argv = std::iter::once(&program).chain(words);
    let output = host.run(&CommandRequest {
        argv: argv.map(|word| (*word).to_owned()).collect(),
        cwd: cwd.into(),
        environment: environment.iter().map(owned).collect(),
        stdin_null: true,
        capture_output: true,
        text: false,
        check: false,
        limit,
    })?;
    let text = |bytes: &[u8]| {
        let text = String::from_utf8_lossy(bytes).replace("\r\n", "\n");
        text.replace('\r', "\n")
    };
    let (printed, told) = (text(&output.stdout), text(&output.stderr));
    Ok((output.returncode, printed, told))
}

/// A package that has to be installed, and its digest.
type Wanted<'a> = (&'a str, Option<&'a str>);

impl State<'_> {
    /// Asks both runtimes for the packages of the receipt; without a receipt, for those of the lock.
    pub fn activation(
        &self,
        plugins: &Value,
        registration: &Value,
        restart: bool,
        host: &mut impl Host,
    ) -> Result<Value, Error> {
        if !registration.is_object() || !plugins.is_object() {
            let invalid = json!({"status": "invalid-lock", "runtimes": {}});
            return Ok(Value::from(&invalid));
        }
        let wanted = if self.receipt["plugins"].is_object() {
            self.wanted()
        } else {
            let rows = rows(Some(plugins));
            rows.map(|(name, row)| (name, row["sha256"].as_str()))
                .collect()
        };
        let mut evidence = Vec::new();
        for runtime in RUNTIMES {
            evidence.push((runtime, self.runtime(runtime, &wanted, host)?));
        }
        let required = &self.at.config.required_runtimes;
        let mut needed = evidence
            .iter()
            .filter(|row| required.iter().any(|r| r == row.0));
        let verified = needed.all(|row| row.1["verified"] == Value::Bool(true));
        let status = match registration["status"].as_str() == Some("active") {
            _ if !verified => "cli-evidence-missing",
            true => "active",
            false if restart => "restart-required",
            false => "verified",
        };
        Ok(object([
            ("status", text(status)),
            (
                "required_runtimes",
                texts(required.iter().map(String::as_str)),
            ),
            ("runtimes", object(evidence)),
        ]))
    }
    /// The packages of the receipt.
    pub fn wanted(&self) -> Vec<Wanted<'_>> {
        let rows = rows(self.receipt.get("plugins"));
        rows.filter_map(|(name, digest)| Some((name, Some(digest.as_str()?))))
            .collect()
    }
    /// Asks one runtime for the packages that it has.
    pub fn runtime(
        &self,
        runtime: &str,
        wanted: &[Wanted],
        host: &mut impl Host,
    ) -> Result<Value, Error> {
        let failed = |reason: &str| {
            let evidence = object([("verified", Value::Bool(false)), ("reason", text(reason))]);
            Ok(evidence)
        };
        let codex = runtime == "codex-cli-desktop";
        let home = &self.at.codex;
        let Some(program) = host.which(if codex { "codex" } else { "claude" }) else {
            return failed("cli-missing");
        };
        if codex && (folder(home) != Some(true) || folder(&home.join("plugins/cache")).is_none()) {
            return failed("codex-home-unsafe");
        }
        let cwd = self.at.beside(codex);
        let program = named(&program)?;
        let words = if codex { OWN_LIST } else { &OWN_LIST[..3] };
        let (code, printed, told) = match run(host, program, words, cwd, &[], Some(LIMIT)) {
            Err(error) if error.class == "TimeoutExpired" => return failed("no-answer"),
            ran => ran?,
        };
        if code != 0 {
            let detail = Text::from(told).strip();
            return Ok(object([
                ("verified", Value::Bool(false)),
                ("reason", text("list-failed")),
                ("detail", Value::String(detail)),
            ]));
        }
        let payload = match python_json::parse(&printed) {
            Ok(payload) => payload,
            Err(error) if error.exception == "JSONDecodeError" => return failed("invalid-json"),
            Err(error) => return Err(fault(format!("{program} plugin list --json: {error}"))),
        };
        let listed = listed_rows(&payload);

        let mut verified = true;
        let mut evidence = Vec::<(&str, Value)>::new();
        let expected: BTreeSet<_> = wanted.iter().map(|row| row.0).collect();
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
        for plugin in &self.at.config.plugins {
            let name = plugin.name.as_str();
            let mut listed = listed.iter();
            if !expected.contains(name)
                && listed.any(|row| row_name(row) == Some(name) && enabled(row))
            {
                evidence.push((name, object([("status", text("unexpected-enabled"))])));
                verified = false;
            }
        }
        for wanted in wanted {
            let listed = listed.iter().copied();
            let listed: Vec<_> = listed.filter(|r| row_name(r) == Some(wanted.0)).collect();
            let row = self.installed(codex, wanted, &listed, host)?;
            verified &= row["status"].as_str() == Some("enabled");
            evidence.push((wanted.0, row));
        }
        Ok(object([
            ("verified", Value::Bool(verified)),
            ("plugins", object(evidence)),
        ]))
    }
    /// Is this package installed in the runtime, and with the bytes of the receipt?
    fn installed(
        &self,
        codex: bool,
        &(name, digest): &Wanted,
        listed: &[&Value],
        host: &mut impl Host,
    ) -> Result<Value, Error> {
        let status = |status: &str| Ok(object([("status", text(status))]));
        let scope = |row: &Value| row["scope"].as_str() == Some("user");
        // A project that switches the plugin on adds a row beside the row of the account, and only
        // that one is the record of the installation.
        let account = listed.iter().copied().filter(|row| !codex && scope(row));
        let account: Vec<_> = account.collect();
        let row = match (listed, &account[..]) {
            ([row], _) | (_, [row]) => *row,
            _ => return status("missing-or-duplicate"),
        };
        let path = if codex {
            let version = row["version"].as_str();
            let version = version.filter(|version| package::safe_version(version));
            let cache = self.at.codex.join("plugins/cache/mir-yoke").join(name);
            let path = version.map(|version| cache.join(version));
            match (self.unregistered(name), path) {
                (Some(fault), _) => Err(fault),
                (None, None) => Err("codex-plugin-version-invalid"),
                (None, Some(path)) if folder(&path).is_none() => {
                    Err("codex-plugin-cache-path-unsafe")
                }
                (None, Some(path)) => Ok(path),
            }
        } else {
            match row_path(row) {
                Some(path) => Ok(host.expanduser(Path::new(path))?),
                None => Err("installed-path-missing"),
            }
        };
        if !enabled(row) {
            return status("disabled");
        }
        if !codex && !scope(row) {
            return Ok(object([
                ("status", text("scope-mismatch")),
                ("actual_scope", row["scope"].clone()),
                ("expected_scope", text("user")),
            ]));
        }
        let path: PathBuf = match path {
            Ok(path) => path.components().collect(),
            Err(fault) => return status(fault),
        };
        if listed.iter().any(|other| row_path(other) != row_path(row)) {
            return status("project-row-path-mismatch");
        }
        // Python has no words for this one: its program ended with a `KeyError`.
        let plugin = self.at.config.plugin(name).ok_or_else(|| {
            refused(format!(
                "the active provider has a package that this configuration does not declare: {name}"
            ))
        })?;
        let actual = match self.digest(&path, plugin, plugin.kind != Kind::McpStdio) {
            Err(error) if error.class == "CapabilityError" => None,
            actual => Some(actual?),
        };
        let place = ("installed_path", text(named(&path)?));
        Ok(match (actual, digest) {
            (Some(actual), Some(digest)) if actual == digest => {
                object([("status", text("enabled")), place, ("sha256", text(digest))])
            }
            _ => object([("status", text("digest-mismatch")), place]),
        })
    }
    /// The packages of this marketplace that the settings of Codex switch on.
    fn configured(&self) -> Option<BTreeSet<&str>> {
        let plugins = self.at.settings.as_ref()?["plugins"].as_object();
        let rows = plugins.into_iter().flatten();
        let rows = rows.filter(|(_, settings)| settings["enabled"] == true);
        Some(
            rows.filter_map(|(name, _)| name.strip_suffix("@mir-yoke"))
                .collect(),
        )
    }
    /// What the settings of Codex lack to keep the package after a restart.
    fn unregistered(&self, plugin: &str) -> Option<&'static str> {
        let Some(settings) = &self.at.settings else {
            return Some("codex-config-missing-or-invalid");
        };
        let market = &settings["marketplaces"]["mir-yoke"];
        if !market.is_object() {
            Some("codex-marketplace-missing")
        } else if market["source_type"] != "local" {
            Some("codex-marketplace-not-local")
        } else if !market["source"].is_string() {
            Some("codex-marketplace-source-missing")
        } else if self.at.source.as_deref() != Some(&self.at.active) {
            Some("codex-marketplace-source-mismatch")
        } else if !self.configured()?.contains(plugin) {
            Some("codex-plugin-not-persistently-enabled")
        } else {
            None
        }
    }
}
impl Reader {
    /// The folder in which a runtime is started.
    pub fn beside(&self, codex: bool) -> &Path {
        let home = if codex { &self.codex } else { &self.user };
        if home.is_dir() { home } else { &self.project }
    }
}
pub fn listed_rows(payload: &Value) -> Vec<&Value> {
    let listed = ["installed", "plugins"]
        .iter()
        .find_map(|key| payload.get(key)?.as_array());
    let listed = payload.as_array().or(listed).into_iter().flatten();
    listed.filter(|row| row.is_object()).collect()
}
fn enabled(row: &Value) -> bool {
    row["enabled"] == Value::Bool(true) || row["status"].as_str() == Some("enabled")
}
pub fn row_name(row: &Value) -> Option<&str> {
    let field = |key: &str| row.get(key)?.as_str().filter(|text| !text.is_empty());
    let identifier = || field("id").or_else(|| field("pluginId"));
    field("name").or_else(|| identifier()?.split('@').next())
}
pub fn row_path(row: &Value) -> Option<&str> {
    let field = |key: &&str| row.get(key)?.as_str().filter(|text| !text.is_empty());
    ["installedPath", "installPath", "installed_path", "path"]
        .iter()
        .find_map(field)
}
