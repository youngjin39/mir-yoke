//! Explicit, closed composition contract; validation precedes publication.
use super::paths::{Failure, Inputs, failure};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};
const RECORD: &str = "config/mir-derivatives.json";
fn invalid(detail: impl std::fmt::Display) -> Failure {
    failure(1, Path::new(RECORD), detail)
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    schema: String,
    repository: String,
    renderer_contract: u64,
    derivatives: Derivatives,
    digest: String,
}
enum Derivatives {
    Full(Box<Full>),
    Reviewer(Reviewer),
}
impl<'de> Deserialize<'de> for Derivatives {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // Parse each closed form directly from raw JSON. Serde's untagged buffer
        // would erase duplicate fields before the typed form can reject them.
        let raw = Box::<serde_json::value::RawValue>::deserialize(deserializer)?;
        match serde_json::from_str::<Full>(raw.get()) {
            Ok(full) => Ok(Self::Full(Box::new(full))),
            Err(full_error) => {
                serde_json::from_str(raw.get())
                    .map(Self::Reviewer)
                    .map_err(|reviewer_error| {
                        serde::de::Error::custom(format!(
                            "invalid derivatives form: {full_error}; {reviewer_error}"
                        ))
                    })
            }
        }
    }
}
fn present<'de, T: Deserialize<'de>, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}
fn string_value<'de, T: Deserialize<'de>, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<T, D::Error> {
    let value = String::deserialize(deserializer)?;
    T::deserialize(serde::de::value::StringDeserializer::<D::Error>::new(value))
}
fn present_string<'de, T: Deserialize<'de>, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    string_value(deserializer).map(Some)
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Full {
    agents: Agents,
    #[serde(default, deserialize_with = "present_string")]
    hooks: Option<Hooks>,
    #[serde(default, deserialize_with = "present")]
    skills: Option<Skills>,
    #[serde(default, deserialize_with = "present_string")]
    nested: Option<Nested>,
    #[serde(default, deserialize_with = "present_string")]
    config: Option<Config>,
    #[serde(default, deserialize_with = "present_string")]
    identity: Option<Identity>,
    #[serde(default, deserialize_with = "present")]
    routing: Option<super::routing::Record>,
    #[serde(default, deserialize_with = "present_string")]
    personality: Option<Personality>,
    preserve: Vec<String>,
    permissions: Permissions,
}
#[derive(Clone, Copy, Deserialize, PartialEq)]
#[serde(rename_all = "kebab-case")]
pub(super) enum Hooks {
    CodexFromSettings,
    FiveEventProject,
    SupportedRootPath,
    SharedEvents,
    SharedEventsRootExec,
    SharedEventsRootApproval,
}
#[derive(Clone, Copy, Deserialize, PartialEq)]
#[serde(rename_all = "kebab-case")]
pub(super) enum Nested {
    None,
    ProjectRecursive,
    TrackedRecursive,
    ImmediateModules,
}
#[derive(Clone, Copy, Deserialize, PartialEq)]
#[serde(rename_all = "kebab-case")]
enum Config {
    NativeAgents,
    AgentsFallback,
    CompactRestricted,
}
#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Identity {
    FamilyIfProfileAbsent,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reviewer {
    #[serde(deserialize_with = "string_value")]
    only: ReviewerKind,
}
#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
enum ReviewerKind {
    Reviewer,
    ReviewerAndEntrypoint,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Skills {
    #[serde(rename = "delivery", deserialize_with = "string_value")]
    pub(super) delivery: Delivery,
    #[serde(rename = "profiles", deserialize_with = "string_value")]
    pub(super) profiles: Profiles,
    pub(super) sources: Vec<String>,
}
#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "kebab-case")]
pub(super) enum Delivery {
    FileLink,
    FileLinkStaged,
    DirectoryLink,
    DirectoryLinkStaged,
    FileCopy,
}
#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum Profiles {
    Both,
    FullOnly,
}
fn validate_sources(skills: &Skills) -> Result<(), Failure> {
    if skills.sources.is_empty()
        || skills.sources.windows(2).any(|pair| pair[0] >= pair[1])
        || skills.sources.iter().any(|source| {
            let name = source
                .strip_prefix(".claude/skills/")
                .and_then(|s| s.strip_suffix("/SKILL.md"));
            name.is_none_or(|name| {
                name.is_empty() || matches!(name, "." | "..") || name.contains(['/', '\\', '\0'])
            })
        })
    {
        return Err(invalid("invalid skills sources"));
    }
    Ok(())
}
fn identity(inputs: &Inputs<'_>, repository: &str, fallback: bool) -> Result<(), Failure> {
    let path = Path::new(super::PROFILE);
    let slug = if !fallback || super::paths::metadata(&inputs.root.join(path), 1)?.is_some() {
        let profile: toml::Value = toml::from_str(&inputs.text(path)?).map_err(invalid)?;
        profile
            .get("repo")
            .and_then(|v| v.get("slug"))
            .and_then(toml::Value::as_str)
            .map(str::to_owned)
    } else {
        let path = Path::new(".mir/harness-config.json");
        let config: serde_json::Value =
            serde_json::from_str(&inputs.text(path)?).map_err(|error| failure(1, path, error))?;
        config
            .as_object()
            .and_then(|v| v.get("family_slug"))
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
    };
    if slug.as_deref() != Some(repository) {
        return Err(invalid("repository slug mismatch"));
    }
    Ok(())
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Agents {
    instructions: String,
    #[serde(default, deserialize_with = "present")]
    instruction_prefix: Option<String>,
}
#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Personality {
    Omit,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Permissions {
    mode: String,
    keys: Vec<String>,
    digest: String,
}
pub(super) struct Composition {
    pub(super) instruction_prefix: Option<String>,
    pub(super) routing: Option<super::routing::Routing>,
    omit_personality: bool,
    pub(super) reviewer: Option<super::reviewer::Reviewer>,
    pub(super) nested: Option<Nested>,
    config: Option<Config>,
    pub(super) skills: Option<Skills>,
    pub(super) full_body: bool,
    pub(super) settings_hooks: Option<Hooks>,
    pub(super) preserve: Vec<PathBuf>,
    lines: Vec<(String, String)>,
}
fn hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn key(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
}
pub(super) fn preserved(paths: &[PathBuf], path: &Path) -> bool {
    paths.iter().any(|p| path.starts_with(p))
}
impl Composition {
    pub(super) fn read(inputs: &Inputs<'_>) -> Result<Self, Failure> {
        let text = inputs.text(Path::new(RECORD))?;
        // Typed deserialization rejects duplicate fields as well as unknown fields.
        let record: Record = serde_json::from_str(&text).map_err(invalid)?;
        if record.schema != "mir.derivatives@1"
            || record.renderer_contract != 1
            || !hex(&record.digest)
        {
            return Err(invalid("unsupported schema, renderer contract or digest"));
        }
        let mut canonical: serde_json::Value = serde_json::from_str(&text).map_err(invalid)?;
        if let Some(object) = canonical.as_object_mut() {
            object.remove("digest");
        }
        canonical.sort_all_objects();
        if crate::digest::sha256(
            serde_json::to_string(&canonical)
                .map_err(invalid)?
                .as_bytes(),
        ) != record.digest
        {
            return Err(invalid("record digest mismatch"));
        }
        let derivatives = match record.derivatives {
            Derivatives::Full(full) => full,
            Derivatives::Reviewer(reviewer) => {
                let reviewer = super::reviewer::Reviewer::read(
                    inputs,
                    &record.repository,
                    matches!(reviewer.only, ReviewerKind::ReviewerAndEntrypoint),
                )?;
                return Ok(Self {
                    instruction_prefix: None,
                    routing: None,
                    omit_personality: false,
                    reviewer: Some(reviewer),
                    nested: None,
                    config: None,
                    skills: None,
                    full_body: false,
                    settings_hooks: None,
                    preserve: vec![],
                    lines: vec![],
                });
            }
        };
        if !matches!(
            derivatives.agents.instructions.as_str(),
            "full-body" | "sections"
        ) {
            return Err(invalid("unsupported agents instructions"));
        }
        if let Some(skills) = &derivatives.skills {
            validate_sources(skills)?;
        }
        let mut seen = BTreeSet::new();
        let mut preserve = Vec::new();
        for path in derivatives.preserve {
            if path.contains('\\')
                || path.contains(':')
                || path.starts_with('/')
                || path.split('/').any(|p| matches!(p, "" | "." | ".."))
                || !seen.insert(path.clone())
            {
                return Err(invalid("invalid or duplicate preserved path"));
            }
            preserve.push(PathBuf::from(path));
        }
        let settings_hooks = derivatives.hooks;
        if derivatives.hooks.is_some() && preserved(&preserve, Path::new(".codex/hooks.json")) {
            return Err(invalid("settings hooks cannot also be preserved"));
        }
        identity(inputs, &record.repository, derivatives.identity.is_some())?;
        let routing = derivatives
            .routing
            .map(|r| super::routing::Routing::read(inputs, r))
            .transpose()?;
        if routing.is_some()
            && derivatives
                .permissions
                .keys
                .iter()
                .any(|k| matches!(k.as_str(), "model" | "model_reasoning_effort"))
        {
            return Err(invalid("routing conflicts with frozen model keys"));
        }
        if derivatives.personality.is_some()
            && derivatives
                .permissions
                .keys
                .iter()
                .any(|k| matches!(k.as_str(), "personality" | "features.personality"))
        {
            return Err(invalid(
                "personality omission conflicts with frozen personality keys",
            ));
        }
        if routing.as_ref().is_some_and(|r| {
            preserved(&preserve, Path::new(".codex/config.toml"))
                || r.compatibility
                    .as_ref()
                    .is_some_and(|p| preserved(&preserve, Path::new(p)))
        }) {
            return Err(invalid("routing output cannot also be preserved"));
        }
        let instruction_prefix = derivatives
            .agents
            .instruction_prefix
            .map(|path| {
                if !super::routing::relative_path(&path) || !path.ends_with(".md") {
                    return Err(invalid("invalid agent instruction prefix path"));
                }
                let text = inputs
                    .text(Path::new(&path))?
                    .replace("\r\n", "\n")
                    .replace('\r', "\n");
                #[cfg(unix)]
                {
                    use std::os::unix::fs::MetadataExt;
                    if super::paths::metadata(&inputs.root.join(&path), 1)?
                        .is_some_and(|m| m.nlink() > 1)
                    {
                        return Err(invalid("linked agent instruction prefix"));
                    }
                }
                if text.trim().is_empty() {
                    return Err(invalid("empty agent instruction prefix"));
                }
                Ok(text.trim().to_owned())
            })
            .transpose()?;
        let lines = frozen(inputs, derivatives.permissions)?;
        Ok(Self {
            instruction_prefix,
            routing,
            omit_personality: derivatives.personality.is_some(),
            reviewer: None,
            nested: derivatives.nested,
            config: derivatives.config,
            skills: derivatives.skills,
            full_body: derivatives.agents.instructions == "full-body",
            settings_hooks,
            preserve,
            lines,
        })
    }
    pub(super) fn frozen_keys(&self) -> impl Iterator<Item = &str> {
        self.lines.iter().map(|(key, _)| key.as_str())
    }
    pub(super) fn keeps(&self, path: impl AsRef<Path>) -> bool {
        preserved(&self.preserve, path.as_ref())
    }
    pub(super) fn validate_paths(&self, nested: &[PathBuf]) -> Result<(), Failure> {
        for path in &self.preserve {
            if ![
                "AGENTS.md",
                ".codex",
                ".codex/agents",
                ".codex/hooks",
                ".codex/README.md",
                ".codex/config.toml",
                ".codex/hooks/lib",
                ".codex/hooks.json",
                ".claude/settings.json",
                ".agents/skills",
                ".codex-sync",
                ".codex-sync/staging/.agents/skills",
                ".codex-sync/manifest.json",
            ]
            .iter()
            .any(|p| path == Path::new(p))
                && !nested
                    .iter()
                    .any(|p| p.with_file_name("AGENTS.md") == *path)
                && ![
                    ".codex/agents",
                    ".codex/hooks/lib",
                    ".agents/skills",
                    ".codex-sync/staging/.agents/skills",
                ]
                .iter()
                .any(|root| path.starts_with(root))
            {
                return Err(invalid(format!(
                    "preserved path is not generator-owned: {}",
                    path.display()
                )));
            }
        }
        Ok(())
    }
    pub(super) fn config(
        &self,
        inputs: &Inputs<'_>,
        generated: String,
        project_hooks: bool,
    ) -> Result<String, Failure> {
        // Keep the legacy bytes and plugin-after-MCP order when config is absent.
        let (generated, mcp) = match self.config {
            None => (generated, String::new()),
            Some(mode) => {
                let (base, mcp) = generated
                    .split_once("\n[mcp_servers.")
                    .map_or((generated.as_str(), String::new()), |(base, rest)| {
                        (base, format!("[mcp_servers.{rest}"))
                    });
                let limit = if mode == Config::CompactRestricted {
                    8192
                } else {
                    32768
                };
                let mut base = base.replace("project_doc_max_bytes = 32768", &format!(
                    "project_doc_fallback_filenames = [\"AGENTS.md\"]\nproject_doc_max_bytes = {limit}"
                ));
                if mode == Config::NativeAgents {
                    base = base.replace("[features]", "[agents]\nenabled = true\n\n[features]");
                }
                if mode == Config::CompactRestricted {
                    base.push_str("[apps._default]\nenabled = false\n\n[plugins.\"github@openai-curated\"]\nenabled = false\n\n");
                }
                (base, mcp)
            }
        };
        // Retain the explicit omission selector as a compatible no-op now that
        // defaults omit personality; frozen-key conflicts are still validated.
        let generated = if self.omit_personality {
            generated
                .replace("personality = \"pragmatic\"\n", "")
                .replace("personality = true\n", "")
        } else {
            generated
        };
        let mut result = String::new();
        let (header, rest) = generated
            .split_once("\n\n")
            .ok_or_else(|| invalid("missing generated header"))?;
        result.push_str(header);
        result.push_str("\n\n");
        if let Some(routing) = &self.routing {
            result.push_str(&routing.config_text()?);
        }
        for (key, line) in &self.lines {
            if !key.starts_with("features.") {
                result.push_str(line);
            }
        }
        let mut features = false;
        let mut top = true;
        for line in rest.split_inclusive('\n') {
            if features && (line.trim().is_empty() || line.starts_with('[')) {
                for (key, line) in &self.lines {
                    if key.starts_with("features.") {
                        result.push_str(line);
                    }
                }
                features = false;
            }
            if line.trim() == "[features]" {
                features = true;
            }
            if line.starts_with('[') {
                top = false;
            }
            let name = line.split_once('=').map(|(k, _)| k.trim());
            let protected = self.lines.iter().any(|(k, _)| {
                name == Some(if features {
                    k.strip_prefix("features.").unwrap_or("")
                } else if top {
                    k.as_str()
                } else {
                    ""
                })
            });
            if !protected {
                result.push_str(line);
            }
        }
        if features {
            for (key, line) in &self.lines {
                if key.starts_with("features.") {
                    result.push_str(line);
                }
            }
        }
        // Each frozen line must survive exactly once, byte for byte.
        for (_, frozen) in &self.lines {
            if result.split_inclusive('\n').filter(|l| l == frozen).count() != 1 {
                return Err(invalid("frozen permission line not placed exactly once"));
            }
        }
        let path = Path::new(".claude/settings.json");
        if inputs.is_file(path)? {
            // External settings are tolerant; only boolean Yoke switches project.
            // Only a recognized renderer's closed hook surface is its own preimage.
            let text = if project_hooks && !self.keeps(path) {
                let text = Inputs::new(inputs.root).text(path)?;
                if super::hooks::generated_preimage(&text) {
                    text
                } else {
                    inputs.text(path)?
                }
            } else {
                inputs.text(path)?
            };
            let settings = crate::python_json::parse(&text).map_err(invalid)?;
            if let Some(switches) = settings
                .get("enabledPlugins")
                .and_then(crate::python_json::Value::as_object)
            {
                for (name, value) in switches.iter() {
                    if let (Some(name), crate::python_json::Value::Bool(enabled)) =
                        (name.as_str(), value)
                        && name.ends_with("@mir-yoke")
                    {
                        let quoted = serde_json::to_string(name)
                            .map_err(invalid)?
                            .replace('\u{7f}', "\\u007f");
                        if !result.ends_with("\n\n") {
                            result.push('\n');
                        }
                        result.push_str(&format!("[plugins.{quoted}]\nenabled = {enabled}\n\n"));
                    }
                }
            }
        }
        result.push_str(&mcp);
        toml::from_str::<toml::Value>(&result).map_err(invalid)?;
        Ok(result)
    }
}
fn frozen(inputs: &Inputs<'_>, permissions: Permissions) -> Result<Vec<(String, String)>, Failure> {
    if permissions.mode != "frozen" {
        return Err(invalid("unsupported permissions mode"));
    }
    if !hex(&permissions.digest) {
        return Err(invalid("invalid permissions digest"));
    }
    // This is also a destination: don't register it as a source alias of itself.
    let text = Inputs::new(inputs.root).text(Path::new(".codex/config.toml"))?;
    toml::from_str::<toml::Value>(&text).map_err(invalid)?;
    use serde::de::DeserializeSeed;
    let spans = Selected {
        keys: &permissions.keys,
        prefix: "",
    }
    .deserialize(toml::Deserializer::new(&text))
    .map_err(invalid)?;
    let mut seen = BTreeSet::new();
    let mut lines = Vec::new();
    for name in permissions.keys {
        let leaf = name.strip_prefix("features.").unwrap_or(&name);
        if !key(leaf) || !seen.insert(name.clone()) {
            return Err(invalid("invalid or duplicate permissions key"));
        }
        let span = spans
            .get(&name)
            .ok_or_else(|| invalid("missing frozen key"))?
            .clone();
        if text[span.clone()].contains(['\r', '\n']) {
            return Err(invalid("multi-line frozen value"));
        }
        let start = text[..span.start].rfind('\n').map_or(0, |i| i + 1);
        let end = span.end
            + text[span.end..]
                .find('\n')
                .ok_or_else(|| invalid("frozen line requires LF"))?
            + 1;
        let line = &text[start..end];
        let assignment: BTreeMap<String, toml::Value> = toml::from_str(line).map_err(invalid)?;
        if assignment.len() != 1 || !assignment.contains_key(leaf) {
            return Err(invalid("frozen key requires a standalone key line"));
        }
        lines.push((start, name, line.to_owned()));
    }
    lines.sort_by_key(|(offset, _, _)| *offset);
    let bytes = lines
        .iter()
        .map(|(_, _, line)| line.as_str())
        .collect::<String>();
    if crate::digest::sha256(bytes.as_bytes()) != permissions.digest {
        return Err(invalid("permissions digest mismatch"));
    }
    Ok(lines
        .into_iter()
        .map(|(_, name, line)| (name, line))
        .collect())
}

// Select spans only for listed values. Implicit TOML tables have no source span;
// asking for Spanned<Value> on an unrelated implicit table would reject valid TOML.
struct Selected<'a> {
    keys: &'a [String],
    prefix: &'a str,
}
impl<'de> serde::de::DeserializeSeed<'de> for Selected<'_> {
    type Value = BTreeMap<String, std::ops::Range<usize>>;
    fn deserialize<D: serde::Deserializer<'de>>(
        self,
        deserializer: D,
    ) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_map(self)
    }
}
impl<'de> serde::de::Visitor<'de> for Selected<'_> {
    type Value = BTreeMap<String, std::ops::Range<usize>>;
    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("permission key table")
    }
    fn visit_map<M: serde::de::MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
        let mut result = BTreeMap::new();
        while let Some(key) = map.next_key::<String>()? {
            let name = format!("{}{key}", self.prefix);
            if self.keys.contains(&name) {
                let value = map.next_value::<toml::Spanned<toml::Value>>()?;
                result.insert(name, value.span());
            } else if self.prefix.is_empty()
                && key == "features"
                && self.keys.iter().any(|k| k.starts_with("features."))
            {
                result.extend(map.next_value_seed(Selected {
                    keys: self.keys,
                    prefix: "features.",
                })?);
            } else {
                map.next_value::<serde::de::IgnoredAny>()?;
            }
        }
        Ok(result)
    }
}
