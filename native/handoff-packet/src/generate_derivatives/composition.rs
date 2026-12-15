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
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Derivatives {
    agents: Agents,
    #[serde(default, deserialize_with = "hooks_mode")]
    hooks: bool,
    preserve: Vec<String>,
    permissions: Permissions,
}
fn hooks_mode<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    if String::deserialize(deserializer)? == "codex-from-settings" {
        Ok(true)
    } else {
        Err(serde::de::Error::custom("unsupported hooks mode"))
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Agents {
    instructions: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Permissions {
    mode: String,
    keys: Vec<String>,
    digest: String,
}
pub(super) struct Composition {
    pub(super) full_body: bool,
    pub(super) settings_hooks: bool,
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
            || !matches!(
                record.derivatives.agents.instructions.as_str(),
                "full-body" | "sections"
            )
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
        let profile: toml::Value =
            toml::from_str(&inputs.text(Path::new(super::PROFILE))?).map_err(invalid)?;
        if profile
            .get("repo")
            .and_then(|v| v.get("slug"))
            .and_then(toml::Value::as_str)
            != Some(record.repository.as_str())
        {
            return Err(invalid("repository slug mismatch"));
        }
        let mut seen = BTreeSet::new();
        let mut preserve = Vec::new();
        for path in record.derivatives.preserve {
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
        let settings_hooks = record.derivatives.hooks;
        if settings_hooks && preserved(&preserve, Path::new(".codex/hooks.json")) {
            return Err(invalid("settings hooks cannot also be preserved"));
        }
        let lines = frozen(inputs, record.derivatives.permissions)?;
        Ok(Self {
            full_body: record.derivatives.agents.instructions == "full-body",
            settings_hooks,
            preserve,
            lines,
        })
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
    pub(super) fn config(&self, inputs: &Inputs<'_>, generated: String) -> Result<String, Failure> {
        let mut result = String::new();
        let (header, rest) = generated
            .split_once("\n\n")
            .ok_or_else(|| invalid("missing generated header"))?;
        result.push_str(header);
        result.push_str("\n\n");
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
            let settings = crate::python_json::parse(&inputs.text(path)?).map_err(invalid)?;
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
