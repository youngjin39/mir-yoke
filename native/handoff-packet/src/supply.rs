//! Native UserPromptSubmit and the pins of a packet.
use crate::supply_text as t;
use crate::{
    Error, LIMIT, Owner, Result, detect, files_restricted, owner_sections, recipient, restricted,
};
use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    time::Duration,
};
/// Gives what `mapping --handoff` prints for a project and these paths, or nothing when it
/// fails or needs more than its time.
pub type PinSource<'a> = &'a dyn Fn(&Path, &[String], Duration) -> Option<String>;
pub const UNAVAILABLE: &str = "hook unavailable; allowing turn to continue. Check native payload, explicit transcript tail and repository runner; pins/check unavailable.";
pub struct Output {
    pub context: Option<String>,
    pub warning: Option<&'static str>,
}
fn items(s: &str) -> impl Iterator<Item = &str> {
    s.split([';', '\n'])
        .map(|s| s.trim().trim_start_matches(['-', '*', ' ']).trim())
        .filter(|s| !s.is_empty())
}
pub fn tool_attempt_rule(owner: &Owner) -> Result<String> {
    let mut out = String::new();
    for (rule, active) in [
        (
            t::SHELL_TOOL_RULE,
            restricted(&format!("May not: {}", owner.may_not))?,
        ),
        (t::FILE_TOOL_RULE, files_restricted(owner)?),
    ] {
        if active {
            out.push_str(rule);
            out.push_str(t::ATTEMPT_RULE);
            out.push('\n');
        }
    }
    Ok(out)
}
/// The command that gives the pins of further files. A project that still carries the copied
/// starter keeps it: its `scripts/mir.sh` may start a console that does not know the command. A
/// project without a wrapper calls the account console by its name.
pub(crate) fn pin_command(event: &Value) -> &'static str {
    match repository_root(event) {
        Ok(root) if root.join("scripts/mir_ontology.py").is_file() => {
            "python3 scripts/mir_ontology.py"
        }
        Ok(root) if root.join("scripts/mir.sh").is_file() => "scripts/mir.sh ontology",
        _ => "mir ontology",
    }
}
fn context_text(
    event: &Value,
    owner: &Owner,
    pins: Option<&str>,
    prompt: Option<&str>,
) -> Result<String> {
    let mut names: Vec<String> = [
        "repository_root",
        "head",
        "mapping.identity",
        "mapping.version",
        "mapping.digest",
        "contract.identity",
        "contract.version",
        "contract.digest",
    ]
    .map(str::to_owned)
    .to_vec();
    for (i, _) in items(&owner.sources).enumerate() {
        names.extend([
            format!("sources[{i}].digest"),
            format!("sources[{i}].revision"),
        ]);
    }
    let unavailable = format!("unavailable pins: {}", names.join("; "));
    let mut pins = pins.unwrap_or(&unavailable).to_owned();
    if let Some(prompt) = prompt {
        pins.push_str(&format!(
            "\nPrompt SHA256: {}",
            crate::digest::sha256(prompt.as_bytes())
        ));
    }
    let excluded = owner.excluded.join("; ");
    // Split fixed markers so inserted owner strings cannot substitute each other.
    let values = [
        pins.as_str(),
        if owner.may.is_empty() {
            if owner.explicit_authority {
                "unavailable"
            } else {
                "read/inspect only"
            }
        } else {
            &owner.may
        },
        if owner.may_not.is_empty() {
            "unavailable; do not infer authority"
        } else {
            &owner.may_not
        },
        &excluded,
        pin_command(event),
    ];
    let mut text = t::CONTEXT;
    let mut out = String::new();
    let markers = [
        "@@PINS@@",
        "@@MAY@@",
        "@@MAY_NOT@@",
        "@@EXCLUDED@@",
        "@@COMMAND@@",
    ];
    for (marker, value) in markers.into_iter().zip(values) {
        let (before, after) = text.split_once(marker).ok_or(Error::Shape)?;
        out.push_str(before);
        out.push_str(value);
        text = after;
    }
    out.push_str(text);
    out.push_str(&tool_attempt_rule(owner)?);
    Ok(out)
}
pub fn exception(event: &Value) -> Result<Output> {
    let context = match event.get("prompt").and_then(Value::as_str) {
        Some(prompt) if detect(prompt)? => {
            Some(context_text(event, &owner_sections(prompt)?, None, None)?)
        }
        _ => None,
    };
    Ok(Output {
        context,
        warning: Some(UNAVAILABLE),
    })
}
pub fn supply(event: &Value, source: PinSource<'_>) -> Result<Output> {
    let prompt = match event.get("prompt") {
        None => "",
        Some(v) => v.as_str().ok_or(Error::Shape)?,
    };
    if recipient(prompt)? {
        return Ok(Output {
            context: Some(format!(
                "{}\n{}",
                t::RECEIPT_RULE,
                tool_attempt_rule(&owner_sections(prompt)?)?
            )),
            warning: None,
        });
    }
    if !detect(prompt)? {
        return Ok(Output {
            context: None,
            warning: None,
        });
    }
    let owner = owner_sections(prompt)?;
    if restricted(prompt)? {
        return Ok(Output {
            context: Some(context_text(event, &owner, None, None)?),
            warning: Some(
                "pins/check unavailable: owner forbids commands; no runner performed. Inventory unavailable pins.",
            ),
        });
    }
    let pins = run_pins(event, &owner, None, Duration::from_secs(5), source)?;
    Ok(Output {
        context: Some(context_text(event, &owner, Some(&pins), Some(prompt))?),
        warning: None,
    })
}
// Windows canonicalize returns verbatim paths (\\?\C:\...); Python's resolve
// strips that prefix, and the hook compares paths with that plain form.
pub fn plain(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    if let Some(text) = path.to_str() {
        if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{rest}"));
        }
        if let Some(rest) = text.strip_prefix(r"\\?\")
            && rest.as_bytes().get(1) == Some(&b':')
        {
            return PathBuf::from(rest);
        }
    }
    path
}
pub(crate) fn repository_root(event: &Value) -> Result<PathBuf> {
    let cwd = Path::new(event["cwd"].as_str().ok_or(Error::Shape)?);
    if !cwd.is_absolute() || !cwd.is_dir() {
        return Err(Error::Shape);
    }
    let cwd = plain(cwd.canonicalize()?);
    cwd.ancestors()
        .find(|p| p.join(".git").exists())
        .map(Path::to_owned)
        .ok_or(Error::Shape)
}
// Resolve missing final components like Python Path.resolve(strict=False).
pub(crate) fn resolve(path: &Path) -> Result<PathBuf> {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            other => out.push(other),
        }
        if out
            .symlink_metadata()
            .is_ok_and(|m| m.file_type().is_symlink())
        {
            out = plain(out.canonicalize()?);
        }
    }
    Ok(out)
}
pub(crate) fn source_paths(owner: &Owner, root: &Path) -> Result<Vec<String>> {
    let mut paths = Vec::new();
    for raw in owner.sources.split([';', ',', '\n']) {
        let raw = raw
            .trim()
            .trim_start_matches(['-', '*', ' '])
            .trim()
            .trim_matches('`');
        if raw.is_empty() {
            continue;
        }
        let path = resolve(&root.join(raw))?;
        let relative = path.strip_prefix(root).map_err(|_| Error::Shape)?;
        let value = relative.to_str().ok_or(Error::Shape)?.replace('\\', "/");
        if relative.components().any(|p| {
            p.as_os_str()
                .to_str()
                .is_some_and(|s| s.starts_with(".env") || s == "secrets")
        }) || value.starts_with(".mir/memory.db")
            || owner.excluded.iter().any(|s| raw.contains(s))
        {
            return Err(Error::Shape);
        }
        paths.push(if value.is_empty() { ".".into() } else { value });
    }
    if paths.len() > 16 {
        return Err(Error::Shape);
    }
    Ok(paths)
}
pub(crate) fn run_pins(
    event: &Value,
    owner: &Owner,
    paths: Option<&[String]>,
    timeout: Duration,
    source: PinSource<'_>,
) -> Result<String> {
    let root = repository_root(event)?;
    let paths = match paths {
        Some(paths) => paths.to_vec(),
        None => source_paths(owner, &root)?,
    };
    let stdout = source(&root, &paths, timeout).ok_or(Error::Shape)?;
    let (_, body) = stdout.split_once("handoff pins:\n").ok_or(Error::Shape)?;
    if stdout.chars().count() > LIMIT {
        return Err(Error::Shape);
    }
    let pins = format!("handoff pins:\n{}", body.trim_end_matches('\n'));
    if !serde_json::from_str::<Value>(body)?.is_object()
        || owner.excluded.iter().any(|s| pins.contains(s))
    {
        return Err(Error::Shape);
    }
    Ok(pins)
}
