//! What both clients hold of the marketplace `mir-yoke`, as lines for a shell. `install-account.sh`
//! asks the clients itself and keeps their four answers in a folder; nothing is started or written here.
#![forbid(unsafe_code)]
use crate::project_path::without_prefix;
use serde_json::Value;
use std::{fs, io, path::Path};

const MARKET: &str = "mir-yoke";
const NONE: &str = "-";

/// One line for each marketplace and each package, sorted, with a tab between the fields and `-` for
/// one that is not there:
///
/// `market <client> <kind> <source>`
/// `package <client> <name> <version> <scope> <on|off> <folder of the installation> <project>`
pub fn rows(folder: &Path) -> Result<String, String> {
    let mut lines = Vec::new();
    for client in ["claude", "codex"] {
        let markets = answer(folder, &format!("{client}-market.json"))?;
        for row in listed(&markets, client, "marketplaces")?
            .iter()
            .filter(|row| row["name"] == MARKET)
        {
            let (kind, source) = source(row).ok_or(format!("{client} names no source"))?;
            lines.push(line(&["market", client, kind, source])?);
        }
        let packages = answer(folder, &format!("{client}.json"))?;
        for row in listed(&packages, client, "installed")?
            .iter()
            .filter(|row| row["installed"] != false)
        {
            let id = ["id", "pluginId"].iter().find_map(|key| row[*key].as_str());
            let Some((name, MARKET)) = id.and_then(|id| id.split_once('@')) else {
                continue;
            };
            let field = |key: &str| row[key].as_str().filter(|text| !text.is_empty());
            let field = |key| field(key).unwrap_or(NONE);
            let on = if row["enabled"] == false { "off" } else { "on" };
            lines.push(line(&[
                "package",
                client,
                name,
                field("version"),
                field("scope"),
                on,
                field("installPath"),
                field("projectPath"),
            ])?);
        }
    }
    lines.sort();
    Ok(lines.concat())
}

/// `null` for a client that was not asked; one that says `null` itself gave no list.
fn answer(folder: &Path, name: &str) -> Result<Value, String> {
    match fs::read(folder.join(name)) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Value::Null),
        Err(error) => Err(format!("{name}: {error}")),
        Ok(bytes) => match serde_json::from_slice(&bytes) {
            Ok(Value::Null) => Err(format!("{name}: no list")),
            answer => answer.map_err(|error| format!("{name}: {error}")),
        },
    }
}
/// Claude Code prints a list, Codex an object with the list. Another answer is a fault: read as
/// nothing, it would say that a package is gone.
fn listed<'a>(answer: &'a Value, client: &str, key: &str) -> Result<&'a [Value], String> {
    if answer.is_null() {
        return Ok(&[]);
    }
    let rows = answer.as_array().or_else(|| answer[key].as_array());
    rows.map(Vec::as_slice)
        .ok_or_else(|| format!("{client} answers without a list of its {key}"))
}
/// A folder counts as `local` in both clients. Of another kind of source this is what `marketplace
/// add` takes.
fn source(row: &Value) -> Option<(&str, &str)> {
    let codex = &row["marketplaceSource"];
    if codex.is_object() {
        return Some((codex["sourceType"].as_str()?, codex["source"].as_str()?));
    }
    let kind = row["source"].as_str().unwrap_or("local");
    let source = ["path", "repo", "url", "root"].iter();
    let source = source.clone().find_map(|key| row[*key].as_str())?;
    Some((if kind == "directory" { "local" } else { kind }, source))
}
fn line(fields: &[&str]) -> Result<String, String> {
    let plain = |field: &&str| without_prefix(field).unwrap_or_else(|| (*field).to_owned());
    let fields: Vec<_> = fields.iter().map(plain).collect();
    if let Some(field) = fields.iter().find(|field| field.contains(char::is_control)) {
        return Err(format!("a name with a control character: {field:?}"));
    }
    Ok(fields.join("\t") + "\n")
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn said(files: &[(&str, &str)]) -> Result<String, String> {
        let folder = tempfile::tempdir().unwrap();
        for (name, text) in files {
            fs::write(folder.path().join(name), text).unwrap();
        }
        rows(folder.path())
    }

    #[test]
    fn both_clients_become_the_same_kind_of_line() {
        let claude = r#"[{"id": "mir-core@mir-yoke", "version": "0.15.0", "scope": "user", "enabled": true,
              "installPath": "C:\\Users\\a b\\cache\\mir-core\\0.15.0", "installedAt": "x"},
            {"id": "mir-core@mir-yoke", "version": "0.14.0", "scope": "project", "enabled": false,
              "installPath": "/c/0.14.0", "projectPath": "/work/one"},
            {"id": "mir-core@another", "version": "1", "scope": "user", "enabled": true}]"#;
        let codex = r#"{"installed": [{"pluginId": "mir-mcp@mir-yoke", "name": "mir-mcp", "version": "0.15.0",
              "marketplaceName": "mir-yoke", "installed": true, "enabled": true}],
            "available": [{"pluginId": "mir-content@mir-yoke", "installed": false}]}"#;
        let files = [
            ("claude.json", claude),
            (
                "claude-market.json",
                r#"[{"name": "official", "source": "github", "repo": "a/b"},
                    {"name": "mir-yoke", "source": "directory", "path": "C:\\a\\active", "installLocation": "C:\\a\\active"}]"#,
            ),
            ("codex.json", codex),
            (
                "codex-market.json",
                r#"{"marketplaces": [{"name": "mir-yoke", "root": "\\\\?\\C:\\a\\active",
                    "marketplaceSource": {"sourceType": "local", "source": "\\\\?\\C:\\a\\active"}}]}"#,
            ),
        ];
        let want = "market\tclaude\tlocal\tC:\\a\\active\n\
            market\tcodex\tlocal\tC:\\a\\active\n\
            package\tclaude\tmir-core\t0.14.0\tproject\toff\t/c/0.14.0\t/work/one\n\
            package\tclaude\tmir-core\t0.15.0\tuser\ton\tC:\\Users\\a b\\cache\\mir-core\\0.15.0\t-\n\
            package\tcodex\tmir-mcp\t0.15.0\t-\ton\t-\t-\n";
        assert_eq!(said(&files).unwrap(), want);
    }
    #[test]
    fn a_marketplace_of_the_network_keeps_what_add_takes() {
        let market = r#"[{"name": "mir-yoke", "source": "github", "repo": "owner/name"}]"#;
        let said = said(&[("claude-market.json", market)]).unwrap();
        assert_eq!(said, "market\tclaude\tgithub\towner/name\n");
    }
    #[test]
    fn nothing_is_nothing_and_a_broken_answer_is_a_fault() {
        assert_eq!(said(&[("claude.json", "[]")]).unwrap(), "");
        assert!(said(&[("codex.json", "Loading...")]).is_err());
        for name in ["codex.json", "codex-market.json", "claude.json"] {
            assert!(said(&[(name, r#"{"error": "no network"}"#)]).is_err());
            assert!(said(&[(name, "null")]).is_err());
        }
        let two = r#"[{"id": "a\nb@mir-yoke"}]"#;
        assert!(said(&[("claude.json", two)]).is_err());
    }
}
