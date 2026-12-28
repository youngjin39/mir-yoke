//! Is a plugin folder, or the marketplaces of a provider, exactly what this release admits?
#![forbid(unsafe_code)]
use super::files::{Entry, Tree, file_digest, read_json, refused, same};
use super::mcp;
use crate::mir_cli::bootstrap::{
    Error,
    capability_config::{Config, Kind},
};
use crate::python_json::{Object, Value, python_strip};
use regex::Regex;
use std::{
    collections::BTreeSet,
    path::{Component, Path, PathBuf},
    sync::LazyLock,
};

/// The hook table and the Windows launcher of this release: no other ones are admitted.
const HOOKS: &str = include_str!("../../../../../plugins/mir-lifecycle-hooks/hooks/hooks.json");
const LAUNCHER: &[u8] =
    include_bytes!("../../../../../plugins/mir-lifecycle-hooks/hooks/windows_hook.py");
const CLAUDE_KEYS: [&str; 9] = [
    "$schema",
    "author",
    "description",
    "homepage",
    "keywords",
    "license",
    "name",
    "repository",
    "version",
];
const CODEX_KEYS: [&str; 10] = [
    "author",
    "description",
    "homepage",
    "interface",
    "keywords",
    "license",
    "name",
    "repository",
    "skills",
    "version",
];
pub const MARKETPLACES: [&str; 2] = [
    ".claude-plugin/marketplace.json",
    ".agents/plugins/marketplace.json",
];

#[allow(clippy::unwrap_used)] // The patterns are constants; every test of this file compiles them.
static CREDENTIALS: LazyLock<regex::bytes::RegexSet> = LazyLock::new(|| {
    regex::bytes::RegexSet::new([
        r"(?i-u)https?://[^\s/@]+@",
        r"(?-u)-----BEGIN [A-Z ]*PRIVATE KEY-----",
        r"(?-u)\bsk-(?:proj-)?[A-Za-z0-9_-]{20,}\b",
        r"(?-u)\b(?:ghp|gho|ghu|ghs|ghr|github_pat)_[A-Za-z0-9_]{20,}\b",
        r"(?-u)\bAKIA[0-9A-Z]{16}\b",
        r"(?i-u)\bBearer\s+[A-Za-z0-9._~+/-]{20,}\b",
    ])
    .unwrap()
});
#[allow(clippy::unwrap_used)]
static LINK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[[^\]]*\]\(([^)]+)\)").unwrap());

/// `^[A-Za-z0-9][A-Za-z0-9._-]*$`: a version is one path part.
pub fn safe_version(version: &str) -> bool {
    version.starts_with(|c: char| c.is_ascii_alphanumeric())
        && version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}
fn joined<'a>(names: impl IntoIterator<Item = &'a str>) -> String {
    names.into_iter().collect::<Vec<_>>().join(", ")
}
fn names(expected: &[&str]) -> BTreeSet<String> {
    expected.iter().map(|name| (*name).to_owned()).collect()
}
/// The keys that are not allowed, in their order.
fn unknown<'a>(object: &'a Object, allowed: &[&str]) -> BTreeSet<&'a str> {
    let keys = object.keys().map(|key| key.as_str().unwrap_or("\u{fffd}"));
    keys.filter(|key| !allowed.contains(key)).collect()
}

/// Returns the digest of an admitted package.
pub fn validate_plugin(tree: &Tree, name: &str, kind: Kind) -> Result<String, Error> {
    let hooks = match kind {
        Kind::McpStdio => {
            require(name == mcp::NAME, "mcp-stdio admits only mir-mcp")?;
            mcp::validate_package(tree).map_err(refused)?;
            no_credentials(tree)?;
            return tree.digest();
        }
        Kind::SkillsHooks => true,
        Kind::Skills => false,
    };
    let mut expected = names(&[".claude-plugin", ".codex-plugin", "skills"]);
    if hooks {
        expected.insert("hooks".into());
    }
    let entries = tree.names("");
    if entries != expected {
        let extra = joined(entries.difference(&expected).map(String::as_str));
        let extra = if extra.is_empty() { "none" } else { &extra };
        return Err(refused(format!(
            "plugin root content rejected in {name}: {extra}"
        )));
    }
    if hooks {
        for runtime in ["claude", "codex"] {
            require(
                tree.names(&format!(".{runtime}-plugin")) == names(&["plugin.json"]),
                format!("shared hook manifest content rejected in {name}.{runtime}"),
            )?;
        }
    }
    let mut manifests = Vec::new();
    for (runtime, allowed) in [("claude", &CLAUDE_KEYS[..]), ("codex", &CODEX_KEYS)] {
        let manifest = tree.json(&format!(".{runtime}-plugin/plugin.json"))?;
        let manifest = manifest.filter(|m| m.get("name").and_then(Value::as_str) == Some(name));
        let manifest =
            manifest.ok_or_else(|| refused(format!("invalid {runtime} manifest for {name}")))?;
        let extra = manifest.as_object().map(|m| joined(unknown(m, allowed)));
        let extra = extra.unwrap_or_default();
        require(
            extra.is_empty(),
            format!("remote plugin manifest keys rejected: {name}.{runtime}: {extra}"),
        )?;
        manifests.push(manifest);
    }
    let field = |index: usize, key: &str| manifests[index].get(key).unwrap_or(&Value::Null);
    require(
        same(field(0, "version"), field(1, "version")),
        format!("dual-runtime manifest version drift for {name}"),
    )?;
    require(
        field(0, "version").as_str().is_some_and(safe_version),
        format!("unsafe plugin version for {name}"),
    )?;
    require(
        field(1, "skills").as_str() == Some("./skills/"),
        format!("Codex skills path drift for {name}"),
    )?;
    if hooks {
        validate_hooks(tree, name)?;
    }
    let skill = |path: &&PathBuf| {
        path.starts_with("skills") && path.components().count() == 3 && path.ends_with("SKILL.md")
    };
    require(
        tree.entries.keys().any(|path| skill(&path)),
        format!("plugin has no skills: {name}"),
    )?;
    for (path, entry) in &tree.entries {
        if let Entry::File { bytes, .. } = entry
            && path
                .file_name()
                .is_some_and(|n| n.to_string_lossy().ends_with(".md"))
        {
            validate_markdown(tree, path, bytes)?;
        }
    }
    if hooks {
        no_credentials(tree)?;
    }
    tree.digest()
}
fn require(condition: bool, message: impl Into<String>) -> Result<(), Error> {
    if condition {
        Ok(())
    } else {
        Err(refused(message))
    }
}
fn no_credentials(tree: &Tree) -> Result<(), Error> {
    for (path, entry) in &tree.entries {
        if let Entry::File { bytes, .. } = entry {
            let file = path.file_name().unwrap_or_default().to_string_lossy();
            require(
                !CREDENTIALS.is_match(bytes),
                format!("credential-bearing content rejected in active package: {file}"),
            )?;
        }
    }
    Ok(())
}
fn validate_hooks(tree: &Tree, name: &str) -> Result<(), Error> {
    require(
        tree.names("hooks") == names(&["hooks.json", "windows_hook.py"]),
        format!("shared hook content rejected in {name}"),
    )?;
    let table = tree.json("hooks/hooks.json")?.unwrap_or(Value::Null);
    let shipped = crate::python_json::parse(HOOKS).unwrap_or(Value::Null);
    require(
        !shipped.is_null() && same(&table, &shipped),
        format!("shared hook schema drift for {name}"),
    )?;
    let launcher = tree.file("hooks/windows_hook.py").ok_or_else(|| {
        refused(format!(
            "Windows hook launcher is missing or linked: {name}"
        ))
    })?;
    require(
        launcher == LAUNCHER,
        "Windows hook launcher is not the reviewed read-only launcher",
    )?;
    let scripts = "skills/runtime-continuity/scripts";
    let empty = match tree.entries.get(Path::new(scripts)) {
        None => true,
        Some(Entry::Folder) => tree.names(scripts).is_empty(),
        Some(_) => false,
    };
    require(
        empty,
        "shared handoff scripts rejected; native handlers only",
    )
}
/// Every relative link of a skill text leads to an entry of the same package.
fn validate_markdown(tree: &Tree, path: &Path, bytes: &[u8]) -> Result<(), Error> {
    let shown = tree.root.join(path);
    let shown = shown.display();
    let text = std::str::from_utf8(bytes)
        .map_err(|e| Error::new("UnicodeDecodeError", format!("{shown}: {e}")))?;
    require(
        !text.contains("archive/skills/") && !text.contains("memory_gc_runner.py"),
        format!("plugin references an unavailable resource: {shown}"),
    )?;
    for link in LINK.captures_iter(text) {
        let target = python_strip(&link[1]).split('#').next().unwrap_or("");
        if target.is_empty() || target.contains("://") || target.starts_with("mailto:") {
            continue;
        }
        require(
            !target.contains('\\') && !target.starts_with('/'),
            format!("unsafe plugin link in {shown}: {target}"),
        )?;
        let full = lexical(&tree.root.join(path).join("..").join(target));
        let inside = full
            .strip_prefix(lexical(&tree.root))
            .map_err(|_| refused(format!("plugin link escapes its root: {shown}: {target}")))?;
        require(
            inside.as_os_str().is_empty() || tree.entries.contains_key(inside),
            format!("plugin link target is missing: {shown}: {target}"),
        )?;
    }
    Ok(())
}
/// Folds `..`; a tree with a link never gets this far with success, so nothing else resolves.
fn lexical(path: &Path) -> PathBuf {
    let mut folded = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => {
                folded.pop();
            }
            Component::CurDir => (),
            part => folded.push(part),
        }
    }
    folded
}

fn plugin_rows<'a>(document: &'a Value, path: &str) -> Result<Vec<(&'a str, &'a Object)>, Error> {
    let rows = document.get("plugins").and_then(Value::as_array);
    let rows =
        rows.ok_or_else(|| refused(format!("marketplace plugins must be an array: {path}")))?;
    let mut entries = Vec::<(&str, &Object)>::new();
    for row in rows {
        let name = row.get("name").and_then(Value::as_str);
        let (Some(name), Some(row)) = (name, row.as_object()) else {
            return Err(refused(format!("invalid marketplace plugin entry: {path}")));
        };
        require(
            entries.iter().all(|entry| entry.0 != name),
            format!("duplicate marketplace plugin entry: {path}: {name}"),
        )?;
        entries.push((name, row));
    }
    Ok(entries)
}
/// Returns both files with their digests.
pub fn validate_marketplaces(
    root: &Path,
    config: &Config,
) -> Result<[(&'static str, String); 2], Error> {
    let [claude_path, codex_path] = MARKETPLACES;
    let claude = read_json(&root.join(claude_path))?;
    let codex = read_json(&root.join(codex_path))?;
    let (Some(claude), Some(codex)) = (claude, codex) else {
        return Err(refused("capability marketplaces are missing"));
    };
    let name = |document: &Value| document.get("name").and_then(Value::as_str) == Some("mir-yoke");
    require(
        name(&claude) && name(&codex),
        "capability marketplace name drift",
    )?;
    let closed = |document: &Value, allowed: &[&str]| {
        document
            .as_object()
            .is_some_and(|object| unknown(object, allowed).is_empty())
    };
    require(
        closed(
            &claude,
            &["$schema", "name", "description", "owner", "plugins"],
        ),
        "Claude marketplace contains unsupported fields",
    )?;
    require(
        closed(&codex, &["name", "interface", "plugins"]),
        "Codex marketplace contains unsupported fields",
    )?;
    let claude_rows = plugin_rows(&claude, claude_path)?;
    let codex_rows = plugin_rows(&codex, codex_path)?;
    let row = |rows: &[(&str, _)], name: &str| rows.iter().position(|row| row.0 == name);
    let exact = |rows: &[(&str, _)]| {
        config
            .plugins
            .iter()
            .all(|plugin| row(rows, &plugin.name).is_some())
            && (config.schema < 3 || rows.len() == config.plugins.len())
    };
    require(
        exact(&claude_rows) && exact(&codex_rows),
        "capability marketplace inventory drift",
    )?;
    let null = Value::Null;
    for plugin in &config.plugins {
        let name = &plugin.name;
        let (Some(claude), Some(codex)) = (row(&claude_rows, name), row(&codex_rows, name)) else {
            continue; // Refused above.
        };
        let (claude, codex) = (claude_rows[claude].1, codex_rows[codex].1);
        let claude_keys = [
            "name",
            "source",
            "description",
            "version",
            "author",
            "category",
        ];
        require(
            unknown(claude, &claude_keys).is_empty(),
            format!("Claude marketplace plugin fields drift: {name}"),
        )?;
        require(
            unknown(codex, &["name", "source", "policy", "category"]).is_empty(),
            format!("Codex marketplace plugin fields drift: {name}"),
        )?;
        let path = format!("./{}", plugin.path);
        require(
            claude.get("source").and_then(Value::as_str) == Some(&path),
            format!("Claude marketplace source drift: {name}"),
        )?;
        let is = |key: &str, expected: serde_json::Value| {
            same(codex.get(key).unwrap_or(&null), &Value::from(&expected))
        };
        require(
            is(
                "source",
                serde_json::json!({"source": "local", "path": path}),
            ),
            format!("Codex marketplace source drift: {name}"),
        )?;
        let policy = serde_json::json!(
            {"installation": "AVAILABLE", "authentication": "ON_INSTALL"}
        );
        require(
            is("policy", policy),
            format!("Codex marketplace policy drift: {name}"),
        )?;
        let manifest = read_json(&root.join(&plugin.path).join(".claude-plugin/plugin.json"))?;
        let version = claude.get("version").unwrap_or(&null);
        require(
            manifest.is_some_and(|m| same(version, m.get("version").unwrap_or(&null))),
            format!("Claude marketplace version drift: {name}"),
        )?;
    }
    let digest = |path| file_digest(&root.join(path)).map(|digest| (path, digest));
    Ok([digest(claude_path)?, digest(codex_path)?])
}
