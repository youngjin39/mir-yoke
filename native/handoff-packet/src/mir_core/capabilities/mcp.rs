//! The closed package of the MCP server, and operator-observed JSON evidence.
#![forbid(unsafe_code)]
use super::files::{Entry, Tree};
use serde_json::{Value, json};
use std::{collections::BTreeSet, fs, path::Path};

pub const NAME: &str = "mir-mcp";
const FILES: [&str; 8] = [
    ".claude-plugin/plugin.json",
    ".codex-plugin/plugin.json",
    ".mcp.claude.json",
    ".mcp.codex.json",
    "mir_mcp.py",
    "ontology/references/common-contract.json",
    "ontology/scripts/ontology_check.py",
    "shared/relations_query.py",
];

/// The declaration of one runtime, as the package has it. It starts the server without an
/// environment of its own.
pub fn source_declaration(runtime: &str) -> &'static str {
    match runtime {
        "claude" => include_str!("../../../../../plugins/mir-mcp/.mcp.claude.json"),
        _ => include_str!("../../../../../plugins/mir-mcp/.mcp.codex.json"),
    }
}
pub fn declaration(runtime: &str) -> Value {
    serde_json::from_str(source_declaration(runtime)).unwrap_or_default()
}
/// The declaration after an install placed the native server beside the script.
pub fn native_declaration(runtime: &str) -> Value {
    let root = match runtime {
        "claude" => "${CLAUDE_PLUGIN_ROOT}",
        _ => ".",
    };
    let mut declaration = declaration(runtime);
    let server = &mut declaration["mcpServers"][NAME];
    let suffix = std::env::consts::EXE_SUFFIX;
    server["command"] = json!(format!("{root}/bin/{NAME}{suffix}"));
    let script = format!("{root}/mir_mcp.py");
    server["args"] = json!([
        "--reference-python",
        "python3",
        "--reference-script",
        script
    ]);
    declaration
}
/// How a runtime starts the server, as the receipt and the lock record it.
pub fn launcher(runtime: &str) -> Value {
    let mut launcher = declaration(runtime)["mcpServers"][NAME].take();
    if let Some(launcher) = launcher.as_object_mut() {
        launcher.retain(|key, _| key != "type" && key != "env_vars");
    }
    launcher
}

/// Inspects data only; the package is never imported or started.
pub fn validate_package(tree: &Tree) -> Result<(), String> {
    let mut found = BTreeSet::new();
    for (path, entry) in &tree.entries {
        let shown = path.display();
        match entry {
            Entry::Link => return Err(rejected("symlink")),
            Entry::Special => return Err(rejected("special file")),
            Entry::Folder => {
                let mut files = FILES.iter().map(Path::new);
                let declared = files.any(|file| file.starts_with(path));
                require(declared, format!("undeclared directory: {shown}"))?;
            }
            Entry::File { executable, .. } => {
                require(!executable, "executable file")?;
                found.insert(path.as_path());
            }
        }
    }
    require(
        found == FILES.iter().map(Path::new).collect(),
        "eight-file inventory drift",
    )?;
    let read = |path: &str| closed(tree.file(path).unwrap_or_default());
    let filled = |value: &Value| value.as_str().is_some_and(|text| !text.trim().is_empty());
    let mut manifests = Vec::new();
    for runtime in ["claude", "codex"] {
        let manifest = read(&format!(".{runtime}-plugin/plugin.json"))?;
        let mut keys = vec!["name", "version", "description", "mcpServers"];
        if runtime == "codex" {
            keys.extend(["author", "interface"]);
            let (author, interface) = (&manifest["author"], &manifest["interface"]);
            require(has(author, &["name"]), "author metadata")?;
            require(
                has(interface, &["displayName", "shortDescription"]),
                "interface metadata",
            )?;
            let mut values = [author, interface]
                .into_iter()
                .filter_map(Value::as_object)
                .flat_map(|object| object.values());
            require(values.all(filled), "metadata strings")?;
        }
        require(has(&manifest, &keys), "manifest keys")?;
        require(manifest["name"] == NAME, "manifest name")?;
        require(manifest["version"].as_str().is_some_and(version), "version")?;
        require(filled(&manifest["description"]), "description")?;
        require(
            manifest["mcpServers"] == format!("./.mcp.{runtime}.json"),
            "declaration reference",
        )?;
        require(
            read(&format!(".mcp.{runtime}.json"))? == declaration(runtime),
            "closed stdio launcher and empty environment",
        )?;
        manifests.push(manifest);
    }
    for key in ["version", "description"] {
        require(
            manifests[0][key] == manifests[1][key],
            format!("{key} parity"),
        )?;
    }
    Ok(())
}
fn rejected(message: impl std::fmt::Display) -> String {
    format!("MCP package rejected: {message}")
}
fn require(condition: bool, message: impl std::fmt::Display) -> Result<(), String> {
    if condition {
        Ok(())
    } else {
        Err(rejected(message))
    }
}
fn has(value: &Value, keys: &[&str]) -> bool {
    value
        .as_object()
        .is_some_and(|o| o.len() == keys.len() && keys.iter().all(|key| o.contains_key(*key)))
}
/// `[0-9]+\.[0-9]+\.[0-9]+(?:[-+][A-Za-z0-9.-]+)?`
fn version(text: &str) -> bool {
    let (numbers, label) = match text.find(['-', '+']) {
        Some(at) => (&text[..at], Some(&text[at + 1..])),
        None => (text, None),
    };
    let numbers: Vec<_> = numbers.split('.').collect();
    let digits = |s: &&str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    numbers.len() == 3
        && numbers.iter().all(digits)
        && label.is_none_or(|label| {
            let allowed = |b: u8| b.is_ascii_alphanumeric() || b".-".contains(&b);
            !label.is_empty() && label.bytes().all(allowed)
        })
}

/// Read a JSON object, rejecting duplicate keys recursively.
/// The CLI translates both I/O and decoding failures into its evidence error.
pub fn closed_json(path: &Path) -> Option<Value> {
    closed_json_bytes(&fs::read(path).ok()?)
}

pub(crate) fn closed_json_bytes(bytes: &[u8]) -> Option<Value> {
    closed(bytes).ok()
}

fn closed(bytes: &[u8]) -> Result<Value, String> {
    let value: Value = serde_json::from_slice(bytes).map_err(|e| {
        let text = String::from_utf8_lossy(bytes);
        crate::python_json::parse(&text).map_or_else(|e| e.to_string(), |_| e.to_string())
    })?;
    if let Some(key) = duplicate_key(bytes) {
        return Err(rejected(format!("duplicate key: {key}")));
    }
    require(value.is_object(), "JSON must be an object")?;
    Ok(value)
}

/// The first key that an object of this valid document holds twice.
fn duplicate_key(bytes: &[u8]) -> Option<String> {
    let mut objects = Vec::<BTreeSet<String>>::new();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'{' => objects.push(Default::default()),
            b'}' => {
                objects.pop()?;
            }
            b'"' => {
                let start = i;
                i += 1;
                while i < bytes.len() && bytes[i] != b'"' {
                    if bytes[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
                let end = i + 1;
                let mut next = end;
                while bytes.get(next).is_some_and(u8::is_ascii_whitespace) {
                    next += 1;
                }
                if bytes.get(next) == Some(&b':') {
                    let key: String = serde_json::from_slice(bytes.get(start..end)?).ok()?;
                    if !objects.last_mut()?.insert(key.clone()) {
                        return Some(key);
                    }
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}
