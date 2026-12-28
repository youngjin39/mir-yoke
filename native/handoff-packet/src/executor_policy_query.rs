//! Native-owned policy query. Unsupported inputs fail before routing output.
use crate::delegation_policy::DEFAULT_MODE;
use crate::executor_policy::{NOWHERE, Policy, account_policy_file, load_data, named_policy};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
};

type Output = (String, String, i32);

// Strict JSON intentionally declines Python extensions, invalid Unicode and deep
// inputs: the public boundary returns a safe error for unadmitted input.
fn read(path: &Path) -> Option<Value> {
    let value: Value = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
    value.is_object().then_some(value)
}

fn uncertain(value: &Value) -> bool {
    match value {
        // Rust trim and Python strip differ for these four control characters.
        Value::String(text) => text.contains(['\u{1c}', '\u{1d}', '\u{1e}', '\u{1f}']),
        Value::Array(items) => items.iter().any(uncertain),
        Value::Object(items) => items.values().any(uncertain),
        _ => false,
    }
}

fn named_path(value: &str, account: &Path, _env: &BTreeMap<String, String>) -> Option<PathBuf> {
    // pathlib and std print alternate Windows separators/UNC prefixes differently.
    #[cfg(windows)]
    if value.contains('/') && !value.starts_with("~/") {
        return None;
    }
    let path = if value.starts_with('~') {
        #[cfg(unix)]
        let home = _env
            .get("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| account.to_owned());
        #[cfg(windows)]
        let home = account.to_owned();
        if value == "~" {
            home
        } else {
            // Includes ~other-account and Windows backslash spellings.
            let rest = value.strip_prefix("~/")?;
            if home.as_os_str().is_empty() {
                return None;
            }
            home.join(rest.trim_start_matches('/'))
        }
    } else {
        value.into()
    };
    // POSIX pathlib retains exactly two leading slashes; std components do not.
    #[cfg(unix)]
    if path.to_str()?.starts_with("//") {
        return None;
    }
    // pathlib removes current-directory and repeated separators, preserving '..'.
    let path: PathBuf = path
        .components()
        .filter(|c| *c != std::path::Component::CurDir)
        .collect();
    Some(if path.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        path
    })
}

/// The policy, and whether no layer at all holds the shared routes.
fn load(root: &Path, account: &Path, env: &BTreeMap<String, String>) -> Option<(Policy, bool)> {
    let mut warning = String::new();
    let named = match named_policy(env) {
        Some(value) => {
            let path = named_path(value, account, env)?;
            path.to_str()?;
            Some(path)
        }
        None => None,
    };
    let account = account_policy_file(account, named, &mut warning);
    let read = |path: &Path| read(path).ok_or_else(|| "cannot be read as one JSON object".into());
    let (data, layer, _) = load_data(root, &account, read, &mut warning).ok()?;
    let declared = data
        .get("delegation")
        .and_then(|d| d.get("mode"))
        .or_else(|| data.get("mode"));
    // Python's frozenset membership raises TypeError on these shapes.
    if declared.is_some_and(|v| v.is_array() || v.is_object()) || uncertain(&data) {
        return None;
    }
    // The query prints routes only, so the mode and its diagnostics stay out of it.
    let mut policy = Policy::with_mode(&data, DEFAULT_MODE);
    policy.warning = warning;
    Some((policy, layer == NOWHERE))
}

fn python_json(value: &Value) -> Option<String> {
    Some(ascii_json_text(&serde_json::to_string(value).ok()?))
}

pub(crate) fn ascii_json_text(text: &str) -> String {
    let mut output = String::new();
    for ch in text.chars() {
        if ch >= '\u{7f}' {
            for unit in ch.encode_utf16(&mut [0; 2]) {
                output.push_str(&format!("\\u{unit:04x}"));
            }
        } else {
            output.push(ch);
        }
    }
    output
}

/// `account` is passwd home on Unix and Python's account profile on Windows.
/// Roots retain their spelling: resolving symlinks or '..' changes config lookup.
fn admitted_query(
    raw: &[OsString],
    cwd: &Path,
    default_root: &Path,
    account: &Path,
    env: &BTreeMap<String, String>,
    target: impl FnOnce(PathBuf) -> Result<PathBuf, Output>,
) -> Option<Output> {
    let mut args = raw.iter();
    if args.next()? != "policy-resolve" {
        return None;
    }
    let mut category = None;
    let mut root = default_root.to_owned();
    let mut format = "json";
    let mut seen = BTreeSet::new();
    while let Some(arg) = args.next() {
        let arg = arg.to_str()?;
        let (key, inline) = arg
            .split_once('=')
            .map_or((arg, None), |(k, v)| (k, Some(v)));
        if !matches!(key, "--category" | "--repo-root" | "--format") || !seen.insert(key) {
            return None;
        }
        let value = if let Some(value) = inline {
            value
        } else {
            let value = args.next()?.to_str()?;
            if value.starts_with('-') {
                return None;
            }
            value
        };
        match key {
            "--category" => category = Some(value),
            "--repo-root" => {
                root = if value.is_empty() {
                    PathBuf::from(".")
                } else {
                    value.into()
                }
            }
            "--format" => format = value,
            _ => return None,
        }
    }
    if !matches!(format, "json" | "text") {
        return None;
    }
    let category = category?;
    let root = if root.is_absolute() {
        root
    } else {
        cwd.join(root)
    };
    let root = match target(root) {
        Ok(root) => root,
        Err(output) => return Some(output),
    };
    let (policy, unshared) = load(&root, account, env)?;
    if let Some(line) = policy.unknown_category(category) {
        return Some((String::new(), policy.warning + &line, 2));
    }
    let result = policy.category(category);
    if unshared && result["model"].is_null() {
        let line = format!("[mir policy] no route for {category}\n");
        return Some((String::new(), policy.warning + &line, 2));
    }
    let stdout = if format == "json" {
        format!(
            "{{\"model\": {}, \"reasoning_effort\": {}}}\n",
            python_json(&result["model"])?,
            python_json(&result["reasoning_effort"])?
        )
    } else {
        format!(
            "model={}\nreasoning_effort={}\n",
            result["model"].as_str().unwrap_or(""),
            result["reasoning_effort"].as_str().unwrap_or("")
        )
    };
    Some((stdout, policy.warning, 0))
}

/// Safe refusal replaces the former exit-64 Python fallback protocol.
pub fn refusal() -> Output {
    (
        String::new(),
        "[mir policy] unsupported native policy input or environment; no routing result\n".into(),
        2,
    )
}

/// Resolve supported inputs or return a final diagnostic without routing output.
pub fn query(
    raw: &[OsString],
    cwd: &Path,
    account: &Path,
    env: &BTreeMap<String, String>,
) -> Option<Output> {
    if raw.first().is_none_or(|arg| arg != "policy-resolve") {
        return None;
    }
    Some(admitted_query(raw, cwd, cwd, account, env, Ok).unwrap_or_else(refusal))
}

/// Process adapter; never guess an account identity from a session HOME on Unix.
pub fn run(raw: &[OsString], cwd: &Path) -> Option<Output> {
    if raw.first().is_none_or(|arg| arg != "policy-resolve") {
        return None;
    }
    Some(admitted_run(raw, cwd, cwd, Ok).unwrap_or_else(refusal))
}

/// Use the ordinary policy parser with the account checkout boundary.
#[cfg(unix)]
pub fn run_account(raw: &[OsString], scope: &crate::account_executor::Scope) -> Output {
    admitted_run(raw, scope.cwd(), scope.invoking(), |root| {
        match scope.target(&root) {
            Ok(Some(root)) => Ok(root),
            Ok(None) => Err(crate::account_executor::scope_output()),
            Err(error) => Err((String::new(), format!("[mir_executor] {error}\n"), 1)),
        }
    })
    .unwrap_or_else(refusal)
}

fn policy_encoding_supported(encoding: &str) -> bool {
    matches!(
        encoding.to_ascii_lowercase().as_str(),
        "" | "utf8" | "utf-8" | "utf_8"
    )
}

/// The policy query emits UTF-8 and does not use the status stream overrides.
#[cfg(unix)]
pub fn account_streams_supported() -> bool {
    let setting = std::env::var_os("PYTHONIOENCODING").unwrap_or_default();
    let Some(setting) = setting.to_str() else {
        return false;
    };
    let (encoding, handler) = setting.split_once(':').unwrap_or((setting, ""));
    policy_encoding_supported(encoding) && crate::account_executor::facade_error_handler(handler)
}

fn admitted_run(
    raw: &[OsString],
    cwd: &Path,
    default_root: &Path,
    target: impl FnOnce(PathBuf) -> Result<PathBuf, Output>,
) -> Option<Output> {
    let env: BTreeMap<String, String> = std::env::vars_os()
        .map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
        .collect::<Option<_>>()?;
    if env
        .get("PYTHONIOENCODING")
        .is_some_and(|s| !policy_encoding_supported(s.split(':').next().unwrap_or("")))
    {
        return None;
    }
    #[cfg(unix)]
    let account = crate::account_home::get()?;
    #[cfg(windows)]
    let account = crate::executor_policy::windows_account_home(&env).ok()?;
    admitted_query(raw, cwd, default_root, &account, &env, target)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn python_expanduser_keeps_account_with_repeated_slashes() {
        let account = PathBuf::from("/account");
        let env = BTreeMap::from([("HOME".into(), "/account".into())]);
        assert_eq!(
            named_path("~//policy.json", &account, &env),
            Some(account.join("policy.json"))
        );
    }

    #[test]
    fn python_json_ascii_controls_and_surrogate_pairs() {
        assert_eq!(
            python_json(&serde_json::json!("\u{7f}\u{e9}\u{1f600}\n\"\\")),
            Some(r#""\u007f\u00e9\ud83d\ude00\n\"\\""#.into())
        );
        assert_eq!(python_json(&Value::Null), Some("null".into()));
    }
}
