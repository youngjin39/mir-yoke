//! Library-only bootstrap capability selection, activation and lock evidence.
#![forbid(unsafe_code)]
use super::authored::{json_text, read_error, read_text, value_error};
use super::content::truthy;
use super::{Error, Host, release};
use crate::executor_execute::repr;
use crate::plugin_scripts::ontology_check::{Doc, object};
use crate::python_json::{self as py, Object, Text, Value as PyValue};
use serde_json::{Value, json};
use std::{collections::BTreeSet, fs, path::Path};

pub const CATALOG_TEMPLATE_BY_PROFILE: [(&str, &str); 4] = [
    ("code_app", "code_app"),
    ("hybrid_pipeline", "hybrid_pipeline"),
    ("infra_runtime", "infra_runtime"),
    ("content_workspace", "ontology_content"),
];

/// stdout/stderr are separate because finalize redirects stdout only.
pub struct CapabilityOutput {
    pub code: i32,
    pub stdout: Text,
    pub stderr: Text,
}
impl CapabilityOutput {
    /// Reuse the library CLI with an explicitly supplied provider; no provider discovery.
    pub fn run(
        argv: &[String],
        manager: &mut impl crate::mir_cli::capability::Manager,
    ) -> Result<Self, Error> {
        let argv: Vec<_> = argv.iter().map(String::as_str).collect();
        let (code, stdout, stderr) = crate::mir_cli::capability::main(&argv, manager)?;
        Ok(Self {
            code,
            stdout: Text::from_wtf8(&stdout).map_err(super::authored::adopt_error)?,
            stderr: Text::from_wtf8(&stderr).map_err(super::authored::adopt_error)?,
        })
    }
}
pub fn load_capability_sources(root: &Path, profile: &str) -> Result<Value, Error> {
    let path = root.join("config/capability-sources.json");
    if !path.is_file() {
        return Err(value_error(
            "tracked config/capability-sources.json is missing",
        ));
    }
    let raw = json_text(&path).map_err(|e| {
        if e.class == "UnicodeDecodeError" {
            e
        } else {
            value_error(format!("invalid config/capability-sources.json: {e}"))
        }
    })?;
    if !raw.is_object() || !truthy(&raw) {
        return Err(value_error(
            "config/capability-sources.json must be a non-empty JSON object",
        ));
    }
    if !raw["source"].is_object()
        || !truthy(&raw["source"]["url"])
        || !truthy(&raw["source"]["ref"])
    {
        return Err(value_error(
            "capability source must declare source.url and source.ref",
        ));
    }
    let profiles = &raw["profiles"];
    if !profiles.is_object() || !truthy(profiles) {
        return Err(value_error(
            "capability source must declare non-empty profiles",
        ));
    }
    // Only a string alias names a pack; any other present value names none.
    let selected = match profiles["aliases"].as_object().and_then(|a| a.get(profile)) {
        Some(alias) => alias.as_str(),
        None => Some(profile),
    };
    if !profiles["packs"].is_object()
        || selected.is_none_or(|selected| profiles["packs"].get(selected).is_none())
    {
        return Err(value_error(format!(
            "capability source has no pack for profile {}",
            repr(profile)
        )));
    }
    Ok(raw)
}
fn failed(reason: impl Into<Text>) -> (String, PyValue) {
    let mut fields = Object::default();
    fields.insert("reason".into(), PyValue::String(reason.into()));
    ("failed".into(), PyValue::Object(fields))
}
/// Scalar-only artifact-validator boundary; never flatten Python strings.
pub fn scalar_evidence(value: &PyValue) -> Result<Value, Error> {
    fn has_surrogates(value: &PyValue) -> bool {
        match value {
            PyValue::String(text) => text.has_surrogates(),
            PyValue::Array(items) => items.iter().any(has_surrogates),
            PyValue::Object(fields) => fields
                .iter()
                .any(|(key, value)| key.has_surrogates() || has_surrogates(value)),
            _ => false,
        }
    }
    if has_surrogates(value) {
        return Err(value_error(
            "scalar-only bootstrap boundary: surrogate code point",
        ));
    }
    serde_json::from_str(&value.json_sorted(false))
        .map_err(|e| value_error(format!("scalar-only bootstrap boundary: {e}")))
}
/// The output of `mir capability`, or the failure of an activation that found no program.
fn installer(
    host: &mut impl Host,
    argv: &[&str],
) -> Result<Result<CapabilityOutput, (String, PyValue)>, Error> {
    let argv: Vec<_> = argv.iter().map(|word| (*word).to_owned()).collect();
    match host.capability_main(&argv) {
        Err(e) if ["ImportError", "ModuleNotFoundError"].contains(&e.class.as_str()) => {
            Ok(Err(failed(format!("capability CLI unavailable: {e}"))))
        }
        output => output.map(Ok),
    }
}
pub fn activate_capabilities(
    root: &Path,
    profile: &str,
    host: &mut impl Host,
) -> Result<(String, PyValue), Error> {
    let argv = [
        "sync",
        "--profile",
        profile,
        "--project-root",
        &root.display().to_string(),
        "--apply",
        "--json",
    ];
    let output = match installer(host, &argv)? {
        Ok(output) => output,
        Err(failure) => return Ok(failure),
    };
    if output.code != 0 {
        let text = output.stdout.concat(&output.stderr);
        let text = text.strip();
        return Ok(failed(if text.is_empty() {
            Text::from(format!("capability sync exited {}", output.code))
        } else {
            text
        }));
    }
    capability_lock_evidence(root, host)
}

/// Keep the configuration loader injectable while defaulting to the shared validator.
pub(super) fn capability_config_plugins(path: &Path) -> Result<Value, Error> {
    let config = super::capability_config::load(path)?;
    let plugins = config.plugins.into_iter();
    Ok(plugins
        .map(|plugin| (plugin.name, Value::from(plugin.path)))
        .collect())
}
pub fn capability_lock_evidence(
    root: &Path,
    host: &mut impl Host,
) -> Result<(String, PyValue), Error> {
    let path = root.join(".mir/capability-lock.json");
    if !path.is_file() {
        return Ok(failed(
            "capability sync did not write .mir/capability-lock.json",
        ));
    }
    let lock = match read_text(&path)
        .and_then(|s| py::parse(&s).map_err(|e| Error::new(e.exception, e.to_string())))
    {
        Ok(value) => value,
        Err(e) if e.class == "UnicodeDecodeError" => return Err(e),
        Err(e) => return Ok(failed(format!("invalid capability lock: {e}"))),
    };
    if !lock.is_object() {
        return Ok(failed("capability lock must be a JSON object"));
    }
    if let Some(artifacts) = lock.get("native_artifacts") {
        let mut validate = || -> Result<(), Error> {
            let config = root.join("config/capability-sources.json");
            let plugins = if config.is_file() {
                host.capability_config_plugins(&config)?
            } else {
                scalar_evidence(
                    lock.get("plugins")
                        .unwrap_or(&PyValue::Object(Object::default())),
                )?
            };
            host.validate_artifacts(&scalar_evidence(artifacts)?, &plugins)
        };
        match validate() {
            Ok(()) => (),
            Err(e) if ["ValueError", "CapabilityConfigError"].contains(&e.class.as_str()) => {
                return Ok(failed(format!("invalid capability lock: {e}")));
            }
            Err(e) => return Err(e),
        }
    }
    let source = &lock["source"];
    let commit = source
        .get("commit")
        .map(PyValue::py_str)
        .unwrap_or_default();
    if !source.is_object()
        || commit.len() != 40
        || !commit
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
        || !lock["plugins"].is_object()
        || !lock["plugins"].truthy()
    {
        return Ok(failed(
            "capability lock requires source.commit and non-empty plugins",
        ));
    }
    let hash = crate::digest::sha256(&fs::read(&path).map_err(|e| read_error(&path, e))?);
    let mut plugins: Vec<_> = lock["plugins"]
        .as_object()
        .into_iter()
        .flat_map(|m| m.keys().cloned())
        .collect();
    plugins.sort_by(|a, b| a.codepoints.cmp(&b.codepoints));
    let agents = python_sorted(
        lock.get("agents")
            .unwrap_or(&PyValue::Object(Object::default())),
    )?;
    let mut evidence = Object::default();
    for (key, value) in [
        (
            "lock_path",
            PyValue::String(".mir/capability-lock.json".into()),
        ),
        ("lock_sha256", PyValue::String(hash.into())),
        (
            "selected_plugins",
            PyValue::Array(plugins.into_iter().map(PyValue::String).collect()),
        ),
        ("selected_agents", PyValue::Array(agents)),
        ("lock_version", lock["schema_version"].clone()),
        ("source_commit", source["commit"].clone()),
        ("profile", lock["profile"].clone()),
        ("registration", lock["registration"].clone()),
    ] {
        evidence.insert(key.into(), value);
    }
    Ok(("ready".into(), PyValue::Object(evidence)))
}
/// Python `sorted(value)` for the shapes a lock can hold: dict keys, a string list, or a string.
fn python_sorted(value: &PyValue) -> Result<Vec<PyValue>, Error> {
    let mut items: Vec<PyValue> = match value {
        PyValue::Object(map) => map.keys().map(|k| PyValue::String(k.clone())).collect(),
        PyValue::String(text) => text
            .codepoints
            .iter()
            .map(|c| PyValue::String(Text::new(vec![*c])))
            .collect(),
        PyValue::Array(items) if items.iter().all(|v| v.as_text().is_some()) => items.clone(),
        // Python also raises TypeError for non-string items; its exact message is not mirrored.
        PyValue::Array(_) => {
            return Err(Error::new(
                "TypeError",
                "'<' not supported between instances of agent list items",
            ));
        }
        other => {
            return Err(Error::new(
                "TypeError",
                format!("'{}' object is not iterable", other.type_name()),
            ));
        }
    };
    items.sort_by(|a, b| {
        a.as_text()
            .map(|s| &s.codepoints)
            .cmp(&b.as_text().map(|s| &s.codepoints))
    });
    Ok(items)
}
pub fn finalize_capabilities(
    root: &Path,
    prior: Option<&Value>,
    host: &mut impl Host,
) -> Result<(String, PyValue), Error> {
    if !prior.is_some_and(|p| truthy(p) && p["status"] == "restart_required") {
        return Ok(failed(
            "--finalize requires a prior restart_required bootstrap receipt",
        ));
    }
    let argv = [
        "finalize",
        "--project-root",
        &root.display().to_string(),
        "--apply",
        "--after-restart",
        "--json",
    ];
    let output = match installer(host, &argv)? {
        Ok(output) => output,
        Err(failure) => return Ok(failure),
    };
    if output.code != 0 {
        let text = output.stdout.strip();
        return Ok(failed(if text.is_empty() {
            Text::from(format!("capability status exited {}", output.code))
        } else {
            text
        }));
    }
    let (status, evidence) = capability_lock_evidence(root, host)?;
    if !evidence["registration"].is_object()
        || evidence["registration"]["status"].as_str() != Some("active")
    {
        return Ok(failed("capability activation lock is not active"));
    }
    Ok((status, evidence))
}

fn is_object(doc: &Doc) -> bool {
    matches!(doc, Doc::Object(_))
}
fn selected(doc: &Doc, names: &BTreeSet<String>) -> Doc {
    Doc::Object(
        doc.items()
            .iter()
            .filter(|(k, v)| names.contains(k) && is_object(v))
            .cloned()
            .collect(),
    )
}
fn missing(names: &BTreeSet<String>, selected: &Doc, kind: &str) -> Result<(), Error> {
    let missing: Vec<_> = names
        .iter()
        .filter(|k| !selected.has(k))
        .map(|s| repr(s))
        .collect();
    if !missing.is_empty() {
        return Err(value_error(format!(
            "repository agent catalog is missing selected {kind}: [{}]",
            missing.join(", ")
        )));
    }
    Ok(())
}
fn filter_skills(doc: &mut Doc, skills: &Doc) {
    if let Doc::Array(values) = doc {
        values.retain(|v| v.text().is_some_and(|s| skills.has(s)));
    }
}
pub(super) fn historic_agent_selection(pack: &Value, catalog: &Value) -> bool {
    // Historic means nonempty, no modern path, and no inventory agent has source_path.
    pack["agents"].as_array().is_some_and(|paths| {
        !paths.is_empty()
            && !paths
                .iter()
                .any(|p| p.as_str().is_some_and(|s| s.starts_with(".claude/agents/")))
            && !catalog["catalog"]["agents"]
                .as_object()
                .is_some_and(|agents| agents.values().any(|a| a.get("source_path").is_some()))
    })
}

pub(super) fn selected_agent_paths(pack: &Value) -> Result<Vec<String>, Error> {
    let paths = pack["agents"]
        .as_array()
        .ok_or_else(|| value_error("selected agents must be an explicit array"))?;
    let mut seen = BTreeSet::new();
    let mut result = Vec::new();
    for path in paths {
        let path = path
            .as_str()
            .ok_or_else(|| value_error("invalid selected agent path"))?;
        let parts: Vec<_> = path.split('/').collect();
        if parts.len() != 3
            || parts[0] != ".claude"
            || parts[1] != "agents"
            || !parts[2].ends_with(".md")
            || [".md", "..md"].contains(&parts[2])
            || path.contains('\\')
        {
            return Err(value_error("invalid selected agent path"));
        }
        if !seen.insert(path.to_owned()) {
            return Err(value_error("duplicate selected agent"));
        }
        result.push(path.to_owned());
    }
    Ok(result)
}

fn mirror_path(path: &str) -> String {
    let slug = path
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .strip_suffix(".md")
        .unwrap_or_default();
    format!(".codex/agents/{slug}.toml")
}

/// The file a path names, as Python `os.stat` reports it: `(st_dev, st_ino)`.
#[cfg(unix)]
fn file_identity(path: &Path) -> std::io::Result<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let metadata = fs::metadata(path)?;
    Ok((metadata.dev(), metadata.ino()))
}
/// Volume and file ID through a handle opened for attributes only, as `os.stat` opens it.
#[cfg(windows)]
fn file_identity(path: &Path) -> std::io::Result<crate::adoption_fs::Identity> {
    use std::os::windows::fs::OpenOptionsExt;
    let file = fs::OpenOptions::new().access_mode(0x80).open(path)?; // FILE_READ_ATTRIBUTES
    crate::adoption_fs::file_identity(&file)
}

pub(super) fn validate_selected_agent_files(root: &Path, paths: &[String]) -> Result<(), Error> {
    for path in paths {
        let mirror = mirror_path(path);
        for name in [path.as_str(), mirror.as_str()] {
            if !release::is_safe_existing_project_file(root, &root.join(name)) {
                return Err(value_error(format!(
                    "required harness surface is missing or unsafe: {name}"
                )));
            }
        }
    }
    // Distinct path strings can still name one file: a case variant or a hard link.
    // Two entries never share a file of either kind; one entry's own two files may be one.
    let mut seen = vec![];
    for path in paths {
        for name in [path.clone(), mirror_path(path)] {
            let file = root.join(&name);
            let identity = file_identity(&file).map_err(|e| read_error(&file, e))?;
            match seen.iter().find(|(id, _, _)| *id == identity) {
                Some((_, owner, first)) if *owner != path => {
                    return Err(value_error(format!(
                        "selected agent sources resolve to one file: {first} and {name}"
                    )));
                }
                Some(_) => {}
                None => seen.push((identity, path, name)),
            }
        }
    }
    Ok(())
}

pub(super) fn plan_adopter_agent_catalog(
    root: &Path,
    profile: &str,
) -> Result<Vec<(String, String)>, Error> {
    let relative = "config/repo-agent-management.json";
    let path = root.join(relative);
    let digests = release::release_payload_digests(root)?;
    let Some(expected) = digests.get(relative).filter(|s| !s.is_empty()) else {
        return Ok(vec![]);
    };
    if !release::is_safe_existing_project_file(root, &path)
        || crate::digest::sha256(&fs::read(&path).map_err(|e| read_error(&path, e))?) != *expected
    {
        return Ok(vec![]);
    }
    // First use the shared Python-compatible JSON diagnostics, then retain source order.
    let raw = json_text(&path).map_err(|e| {
        if e.class == "UnicodeDecodeError" {
            e
        } else {
            value_error(format!("invalid repository agent catalog: {e}"))
        }
    })?;
    if !raw.is_object() {
        return Err(value_error(
            "repository agent catalog must be a JSON object",
        ));
    }
    let mut catalog: Doc = serde_json::from_str(&read_text(&path)?)
        .map_err(|e| value_error(format!("invalid repository agent catalog: {e}")))?;
    let capabilities = load_capability_sources(root, profile)?;
    let profiles = &capabilities["profiles"];
    let selected_profile = profiles["aliases"]
        .get(profile)
        .and_then(Value::as_str)
        .unwrap_or(profile);
    let pack = &profiles["packs"][selected_profile];
    let plugins = &capabilities["plugins"];
    if !pack.is_object() || !plugins.is_object() {
        return Err(value_error(format!(
            "capability source has no usable pack for profile {}",
            repr(profile)
        )));
    }
    let historic = historic_agent_selection(pack, &raw);
    if !historic
        && capabilities
            .get("agents")
            .is_some_and(|agents| !agents.is_object())
    {
        return Err(value_error("invalid agent inventory"));
    }
    let selected_paths = if historic {
        pack["agents"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect()
    } else {
        let paths = selected_agent_paths(pack)?;
        validate_selected_agent_files(root, &paths)?;
        paths
    };
    let agent_names = selected_paths
        .iter()
        .map(|p| {
            // Python Path.stem keeps a trailing dot; handle it independently of Rust's stem.
            let p = p.trim_end_matches('/').rsplit('/').next().unwrap_or("");
            let p = if cfg!(windows) {
                p.rsplit('\\').next().unwrap_or("")
            } else {
                p
            };
            p.rsplit_once('.')
                .filter(|(stem, ext)| !stem.is_empty() && !ext.is_empty())
                .map_or(p, |(stem, _)| stem)
                .to_owned()
        })
        .collect();
    let skill_names = pack["plugins"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .flat_map(|p| plugins[p]["skills"].as_array().into_iter().flatten())
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect();
    let mut inventory = catalog.get("catalog").clone();
    let templates = catalog.get("templates");
    let template_name = CATALOG_TEMPLATE_BY_PROFILE
        .iter()
        .find(|(p, _)| *p == profile)
        .map(|(_, t)| *t)
        .ok_or_else(|| Error::new("KeyError", repr(profile)))?;
    if !is_object(&inventory) || !is_object(templates) {
        return Err(value_error(
            "repository agent catalog is missing catalog or templates",
        ));
    }
    let mut template = templates.get(template_name).clone();
    if !is_object(inventory.get("agents"))
        || !is_object(inventory.get("skills"))
        || !is_object(&template)
    {
        return Err(value_error(format!(
            "repository agent catalog has no template for {}",
            repr(profile)
        )));
    }
    if !historic
        && inventory
            .get("agents")
            .items()
            .iter()
            .any(|(_, entry)| !is_object(entry))
    {
        return Err(value_error("invalid agent inventory"));
    }
    let mut agents = selected(inventory.get("agents"), &agent_names);
    missing(&agent_names, &agents, "agents")?;
    let mut skills = selected(inventory.get("skills"), &skill_names);
    if let Doc::Object(entries) = &mut skills {
        for (_, metadata) in entries {
            metadata.set("status", Doc::from(json!("external")));
            metadata.set("source_path", Doc::from(json!("external")));
        }
    }
    missing(&skill_names, &skills, "skills")?;
    for path in selected_paths.iter().filter(|_| !historic) {
        let slug = path
            .rsplit('/')
            .next()
            .unwrap_or_default()
            .strip_suffix(".md")
            .unwrap_or_default();
        if agents.get(slug).get("source_path").text() != Some(path.as_str())
            || inventory
                .get("agents")
                .items()
                .iter()
                .filter(|(_, metadata)| metadata.get("source_path").text() == Some(path.as_str()))
                .count()
                != 1
        {
            return Err(value_error(
                "selected agent source does not match inventory",
            ));
        }
    }
    if let Doc::Object(entries) = &mut agents {
        for (_, metadata) in entries {
            if let Doc::Object(fields) = metadata {
                for (key, value) in fields {
                    if key == "recommended_skills" {
                        filter_skills(value, &skills);
                    }
                }
            }
        }
    }
    let roles: Vec<Vec<Doc>> = ["control_plane", "execution", "review", "specialist"]
        .iter()
        .map(|role| {
            agents
                .items()
                .iter()
                .filter(|(_, m)| m.get("role").text() == Some(role))
                .map(|(slug, _)| Doc::from(json!(slug)))
                .collect()
        })
        .collect();
    if (historic || !selected_paths.is_empty()) && (roles[0].len() != 1 || roles[1].len() > 1) {
        return Err(value_error(
            "selected adopter catalog requires one orchestrator and at most one executor",
        ));
    }
    let mut agent_pack = object(vec![]);
    if let Some(orchestrator) = roles[0].first() {
        agent_pack.set("orchestrator", orchestrator.clone());
    }
    agent_pack.set("reviewers", Doc::Array(roles[2].clone()));
    agent_pack.set("specialists", Doc::Array(roles[3].clone()));
    if !roles[1].is_empty() {
        agent_pack.set("executor", roles[1][0].clone());
    }
    template.set("default_agent_pack", agent_pack);
    if let Doc::Object(fields) = &mut template {
        for (key, field) in fields {
            if key == "default_skill_pack" {
                if let Doc::Object(buckets) = field {
                    for (bucket, values) in buckets {
                        if ["core", "code", "domain"].contains(&bucket.as_str()) {
                            filter_skills(values, &skills);
                        }
                    }
                }
            } else if key == "tracked_paths"
                && let Doc::Object(paths) = field
            {
                for (name, values) in paths {
                    if let Doc::Array(values) = values {
                        values.retain(|v| !v.text().is_some_and(|s| s.starts_with("plugins/")));
                        if name == "harness_structure" {
                            for path in [
                                "config/capability-sources.json",
                                ".mir/capability-lock.json",
                            ] {
                                let path = Doc::from(json!(path));
                                if !values.contains(&path) {
                                    values.push(path);
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    inventory.set("agents", agents);
    inventory.set("skills", skills);
    catalog.set("catalog", inventory);
    catalog.set("templates", object(vec![(profile, template)]));
    catalog.remove("repositories_dir");
    catalog.set("repositories", Doc::Array(vec![]));
    catalog.set(
        "purpose",
        Doc::from(json!(concat!(
            "Repository-local adopter catalog; reusable skills are supplied by pinned external ",
            "Mir capabilities."
        ))),
    );
    Ok(vec![(relative.into(), catalog.dump(false, Some(2)) + "\n")])
}

pub fn compile_adopter_agent_catalog(root: &Path, profile: &str) -> Result<Vec<String>, Error> {
    release::rewrite_release_matched(root, &plan_adopter_agent_catalog(root, profile)?)
}
