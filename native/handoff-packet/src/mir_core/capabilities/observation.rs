//! What an operator saw the MCP server do in one runtime. It proves the installed package and its
//! declaration, never that a process ran.
#![forbid(unsafe_code)]
use super::files::{exact, hex, same};
use super::{mcp, native, windows_rules};
use crate::mir_cli::bootstrap::capability_config;
use crate::python_json::{self, Value};
use serde_json::json;
use std::{collections::BTreeSet, fs, path::Path};

/// The systems that an observation from this one may name.
const PLATFORMS: &[&str] = if cfg!(windows) {
    &["windows"]
} else {
    &["macos", "linux", "wsl"]
};

/// The installation that an observation must fit.
pub struct Expected<'a> {
    pub digest: &'a str,
    pub runtime: &'a str,
    pub session: &'a str,
    pub installed: &'a Path,
    /// The active provider. A session that runs inside it proves no installation.
    pub provider: &'a Path,
    pub records: &'a Value,
    pub target: &'a str,
}

/// Is the observation complete, and does it fit? Every part that cannot be read makes it invalid.
pub fn valid(observation: &Value, expected: &Expected) -> bool {
    checked(observation, expected) == Some(true)
}
fn checked(observation: &Value, expected: &Expected) -> Option<bool> {
    let field = |key: &str| &observation[key];
    let is = |key: &str, value: &str| field(key).as_str() == Some(value);
    let any = |key: &str, values: &[&str]| values.iter().any(|value| is(key, value));
    let cwd = Path::new(field("session_cwd").as_str()?);
    let tools = capability_config::mcp_metadata()["tools"].take();
    let tools: Vec<_> = tools
        .as_array()?
        .iter()
        .filter_map(|name| name.as_str())
        .collect();
    let rows = field("tools").as_array()?;
    let names = rows.iter().map(|row| row["name"].as_str());
    let raw: BTreeSet<_> = rows.iter().map(|row| row["raw_name"].as_str()).collect();
    let launcher = launcher(expected)?;
    let native = field("backend")["kind"].as_str() == Some("native");
    let sound = exact(
        observation,
        &[
            "installed_sha256",
            "client",
            "client_version",
            "session_id",
            "session_cwd",
            "platform",
            "interpreter",
            "backend",
            "server",
            "protocol_version",
            "launcher",
            "tools",
            "safe_calls",
            "tools_list",
        ],
    ) && is("installed_sha256", expected.digest)
        && is("client", expected.runtime)
        && filled(field("client_version"))
        && is("session_id", expected.session)
        && cwd.is_absolute()
        && cwd.is_dir()
        && !crate::supply::plain(cwd.canonicalize().ok()?).starts_with(expected.provider)
        && any("platform", PLATFORMS)
        && interpreter(field("interpreter"))
        && backend(field("backend"), expected)
        && is("server", mcp::NAME)
        && any("protocol_version", &["2026-07-28", "2025-11-25"])
        && same(field("launcher"), &launcher)
        && (launcher["command"].as_str() == Some("python3") || native)
        && names.eq(tools.iter().map(|name| Some(*name)))
        && rows
            .iter()
            .all(|row| exact(row, &["name", "raw_name"]) && filled(&row["raw_name"]))
        && raw.len() == tools.len()
        && exact(field("safe_calls"), &tools)
        && budget(field("tools_list"));
    if !sound {
        return Some(false);
    }
    let schemas = input_schemas(&expected.installed.join("mir_mcp.py"))?;
    let calls = field("safe_calls").as_object()?.iter();
    let good = |(name, call): (&python_json::Text, &Value)| {
        let arguments = &call["arguments"];
        exact(call, &["arguments", "result_sha256", "is_error", "ok"])
            && call["is_error"] == Value::Bool(false)
            && call["ok"] == Value::Bool(true)
            && hex(&call["result_sha256"], 64)
            && name
                .as_str()
                .is_some_and(|name| accepts(&schemas[name], arguments) == Some(true))
            && arguments["target_root"].as_str().is_some_and(|root| {
                if cfg!(windows) {
                    windows_rules::absolute(root)
                } else {
                    root.starts_with('/')
                }
            })
    };
    Some(exact(&schemas, &tools) && calls.into_iter().all(good))
}
fn filled(value: &Value) -> bool {
    let length = value.as_text().map(|text| text.strip().codepoints.len());
    length.is_some_and(|length| (1..=4096).contains(&length))
}
/// An absolute interpreter of Python 3.11 or later.
fn interpreter(value: &Value) -> bool {
    let version = value["version"]
        .as_str()
        .and_then(|text| text.strip_prefix("3."));
    let minor = version.and_then(|text| {
        let (minor, micro) = text.split_once('.')?;
        let digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
        (digits(minor) && digits(micro)).then(|| minor.parse().unwrap_or(u32::MAX))
    });
    exact(value, &["executable", "version"])
        && value["executable"].as_str().is_some_and(|path| {
            if cfg!(windows) {
                windows_rules::program(path)
            } else {
                path.starts_with('/')
            }
        })
        && minor.is_some_and(|minor| minor >= 11)
}
/// The process that the runtime starts from the installed package.
fn launcher(expected: &Expected) -> Option<Value> {
    let claude = expected.runtime == "claude-code";
    let runtime = if claude { "claude" } else { "codex" };
    let declared = mcp::closed_json(&expected.installed.join(format!(".mcp.{runtime}.json")))?;
    let known = [mcp::declaration(runtime), mcp::native_declaration(runtime)];
    if !known.contains(&declared) {
        return None;
    }
    let mut server = declared["mcpServers"][mcp::NAME].clone();
    let fields = server.as_object_mut()?;
    fields.retain(|key, _| key != "type" && key != "env_vars");
    fields.insert("env".into(), json!({}));
    let installed = expected.installed.to_str()?;
    if !claude {
        fields.insert("cwd".into(), json!(installed));
        return Some(Value::from(&server));
    }
    let placed = |value: &mut serde_json::Value| {
        if let Some(text) = value.as_str() {
            *value = json!(text.replace("${CLAUDE_PLUGIN_ROOT}", installed));
        }
    };
    placed(fields.get_mut("command")?);
    fields
        .get_mut("args")?
        .as_array_mut()?
        .iter_mut()
        .for_each(placed);
    Some(Value::from(&server))
}
/// The script in Python, or the placed native server with the bytes that the lock pins.
fn backend(value: &Value, expected: &Expected) -> bool {
    if same(value, &Value::from(&json!({"kind": "python"}))) {
        return true;
    }
    let native = || {
        let record = expected.records.get(mcp::NAME)?.to_serde();
        let pin = record["targets"].get(expected.target)?;
        let suffix = std::env::consts::EXE_SUFFIX;
        let program = expected
            .installed
            .join(format!("bin/{}{suffix}", mcp::NAME));
        let manifest = expected.installed.join("bin/native-artifacts.json");
        let placed = json!({mcp::NAME: {"target": expected.target,
            "sha256": pin["sha256"], "size": pin["size"]}});
        let declared = json!({"kind": "native", "target": expected.target,
            "artifact_sha256": pin["sha256"]});
        Some(
            same(value, &Value::from(&declared))
                && record["plugin"] == mcp::NAME
                && record["install_path"] == "bin/mir-mcp"
                && !program.parent()?.is_symlink()
                && !manifest.is_symlink()
                && fs::metadata(&manifest).ok()?.len() <= 4096
                && mcp::closed_json(&manifest)? == placed
                && native::verify(&program, pin).is_ok()
                && native::is_executable(&program),
        )
    };
    native() == Some(true)
}
/// The size of the list of tools, as the runtime counted it.
fn budget(value: &Value) -> bool {
    let within = |key: &str, least: u64, most: u64| {
        matches!(&value[key], Value::Number(number)
            if number.token.parse().is_ok_and(|size| (least..=most).contains(&size)))
    };
    let fields = [
        "sha256",
        "bytes",
        "tokens",
        "tokenizer",
        "initial_tokens",
        "after_call_tokens",
        "deferred_loading",
    ];
    exact(value, &fields)
        && hex(&value["sha256"], 64)
        && filled(&value["tokenizer"])
        && matches!(
            value["deferred_loading"].as_str(),
            Some("observed" | "eager")
        )
        && within("bytes", 1, 16384)
        && within("tokens", 1, 6000)
        && within("initial_tokens", 0, u64::MAX)
        && within("after_call_tokens", 0, u64::MAX)
}

/// The one schema table of the installed server, read as data and never run.
pub fn input_schemas(program: &Path) -> Option<Value> {
    let program = fs::read_to_string(program).ok()?;
    let mut tables = program
        .match_indices("INPUT_SCHEMAS =")
        .filter(|(at, _)| *at == 0 || program.as_bytes()[at - 1] == b'\n');
    let (at, name) = tables.next()?;
    if tables.next().is_some() {
        return None;
    }
    literal(&program[at + name.len()..])
}
/// A table of Python constants as JSON. A form that this reader does not know is no table.
fn literal(text: &str) -> Option<Value> {
    let (mut json, mut depth) = (String::new(), 0_usize);
    // Python joins texts that stand beside each other; a long one stands in parentheses.
    let (mut joined, mut inside) = (false, false);
    let mut rest = text.trim_start();
    while let Some(first) = rest.chars().next() {
        let quoted = matches!(first, '"' | '\'');
        if inside && !quoted && !(first == ')' && joined) && !first.is_ascii_whitespace() {
            return None;
        }
        let mut length = 1;
        match first {
            ' ' | '\n' => (),
            '(' => inside = true,
            ')' if inside => inside = false,
            '"' | '\'' => {
                let body = &rest[1..];
                let end = body.find([first, '\\', '\n'])?;
                if !body[end..].starts_with(first) {
                    return None;
                }
                let text = json!(&body[..end]).to_string();
                if joined {
                    json.pop();
                    json.push_str(&text[1..]);
                } else {
                    json.push_str(&text);
                }
                length = end + 2;
            }
            '{' | '[' => {
                depth += 1;
                json.push(first);
            }
            '}' | ']' => {
                depth = depth.checked_sub(1)?;
                // Python allows a comma after the last member.
                if json.ends_with(',') {
                    json.pop();
                }
                json.push(first);
                if depth == 0 {
                    let line = rest[1..].lines().next().unwrap_or_default();
                    let value = python_json::parse(&json).ok()?;
                    return line.trim().is_empty().then_some(value);
                }
            }
            ',' | ':' => json.push(first),
            _ => {
                let word = |c: char| c.is_ascii_alphanumeric() || "+-.".contains(c);
                let word = &rest[..rest.find(|c| !word(c))?];
                json.push_str(match word {
                    "True" => "true",
                    "False" => "false",
                    "None" => "null",
                    "true" | "false" | "null" | "" => return None,
                    number => number,
                });
                length = word.len();
            }
        }
        joined = quoted || (joined && matches!(first, ' ' | '\n' | ')'));
        rest = &rest[length..];
    }
    None
}
/// Does the server take these arguments? `None` when the schema has a rule that is not known here.
pub fn accepts(schema: &Value, value: &Value) -> Option<bool> {
    let mut accepted = true;
    let number = |value: &Value| match value {
        Value::Number(number) => number.token.parse::<f64>().ok(),
        _ => None,
    };
    let text = value.as_text().map(|text| text.codepoints.len() as f64);
    // The server counts the bytes of a text against its upper bound.
    let bytes = value.as_str().map(|text| text.len() as f64);
    let list = value.as_array();
    let length = list.map(|list| list.len() as f64);
    for (keyword, rule) in schema.as_object()?.iter() {
        let bound = || number(rule);
        accepted &= match keyword.as_str()? {
            "default" | "description" => true,
            "type" => match rule.as_str()? {
                "object" => value.is_object(),
                "array" => value.is_array(),
                "string" => text.is_some(),
                "integer" => matches!(value, Value::Number(number) if number.is_integer()),
                _ => return None,
            },
            "enum" => rule.as_array()?.iter().any(|choice| same(choice, value)),
            "minimum" => number(value).is_none_or(|size| Some(size) >= bound()),
            "maximum" => number(value).is_none_or(|size| Some(size) <= bound()),
            "minLength" => text.is_none_or(|length| Some(length) >= bound()),
            "maxLength" => bytes.is_none_or(|length| Some(length) <= bound()),
            "minItems" => length.is_none_or(|length| Some(length) >= bound()),
            "maxItems" => length.is_none_or(|length| Some(length) <= bound()),
            "uniqueItems" => {
                let list = list.map_or(&[][..], Vec::as_slice);
                let repeated = |(at, item)| list[..at].iter().any(|other| same(other, item));
                !rule.truthy() || !list.iter().enumerate().any(repeated)
            }
            "items" => {
                let mut items = list.into_iter().flatten();
                items.try_fold(true, |all, item| Some(all & accepts(rule, item)?))?
            }
            "required" => {
                let mut names = rule.as_array()?.iter().map(Value::as_str);
                names.all(|name| name.is_some_and(|name| value.get(name).is_some()))
            }
            "properties" => {
                let mut rules = rule.as_object()?.iter();
                rules.try_fold(true, |all, (name, rule)| {
                    let member = value.get(name.as_str()?);
                    Some(all & member.map_or(Some(true), |member| accepts(rule, member))?)
                })?
            }
            "additionalProperties" if *rule == Value::Bool(false) => {
                let known = |name: &python_json::Text| {
                    let known = |name| schema["properties"].get(name).is_some();
                    name.as_str().is_some_and(known)
                };
                value
                    .as_object()
                    .is_none_or(|members| members.keys().all(known))
            }
            _ => return None,
        };
    }
    Some(accepted)
}
