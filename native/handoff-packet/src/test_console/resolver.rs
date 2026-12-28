use super::contract::{Check, Command, KEYS, id};
use crate::{adoption_fs, mir_core::capabilities::mcp::closed_json_bytes};
use serde_json::Value;
use std::{
    io::ErrorKind,
    path::{Path, PathBuf},
};

pub(crate) struct Kit {
    pub project: String,
    commands: Value,
    patterns: Value,
}

impl Kit {
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let mut record = closed_json_bytes(bytes)?;
        let project = record["project_slug"].as_str()?.to_owned();
        if !matches!(record["schema_version"].as_u64(), Some(3..=5)) || !id(&project) {
            return None;
        }
        let commands = record.get_mut("commands")?.take();
        if commands
            .as_object()?
            .keys()
            .any(|k| !KEYS.contains(&k.as_str()))
        {
            return None;
        }
        // Read only the four root command patterns from the shipped Kit schema.
        let mut schema: Value = serde_json::from_str(include_str!(
            "../../../../recipes/project-agent-kit/project-agent-kit.schema.json"
        ))
        .ok()?;
        Some(Self {
            project,
            commands,
            patterns: schema["properties"]["commands"]["properties"].take(),
        })
    }

    // A parity recipe selects one of the Kit's distinct validator forms. A change
    // between valid forms must also invalidate a seeded reference.
    pub fn recipe(&self, key: &str) -> Result<String, &'static str> {
        let argv = self.commands.get(key).ok_or("missing-command")?;
        let pattern = &self.patterns[key];
        if let Some(variants) = pattern["oneOf"].as_array() {
            let variant = variants
                .iter()
                .position(|v| v.get("const") == Some(argv))
                .ok_or("stale-kit")?;
            if variant != 0 {
                return Ok(format!("kit-{key}-{variant}"));
            }
        } else if pattern.get("const") != Some(argv) {
            return Err("stale-kit");
        }
        Ok(format!("kit-{key}"))
    }
}

pub(crate) fn resolve(
    project: &str,
    check: &Check,
    record: Option<&Kit>,
) -> Result<Vec<String>, &'static str> {
    let mut argv: Vec<String> = match &check.command {
        Command::Direct { argv } => argv.clone(),
        Command::Kit { kit } => {
            let record = record.ok_or("missing-kit")?;
            if record.project != project {
                return Err("project-mismatch");
            }
            let recipe = record.recipe(kit)?;
            if kit == "generated_parity" && recipe != check.recipe {
                return Err("stale-kit");
            }
            serde_json::from_value(record.commands[kit].clone()).map_err(|_| "invalid-kit")?
        }
    };
    // The report for programs. The last reporter counts, whatever the declaration names.
    if check.adapter == "flutter" {
        argv.push("--reporter=json".into());
    }
    Ok(argv)
}

pub(super) fn cwd(root: &Path, check: &Check) -> PathBuf {
    if check.cwd == "." {
        root.to_path_buf()
    } else {
        root.join(&check.cwd)
    }
}

/// The file that a run starts. A bare name is looked up once in the caller's PATH.
pub(super) fn tool(root: &Path, check: &Check, name: &str) -> Result<PathBuf, &'static str> {
    match reason(root, check, name) {
        "tool-unpinned" => std::env::var_os("PATH")
            .iter()
            .flat_map(std::env::split_paths)
            .map(|dir| root.join(dir).join(name))
            .find(|path| path.is_file() && adoption_fs::is_executable(path))
            .ok_or("tool-missing"),
        "backend-unavailable" => Ok(cwd(root, check).join(name)),
        reason => Err(reason),
    }
}

pub(super) fn reason(root: &Path, check: &Check, tool: &str) -> &'static str {
    let cwd = cwd(root, check);
    if let Err(e) = adoption_fs::directory_identity(&cwd) {
        return if e.kind() == ErrorKind::NotFound {
            "cwd-missing"
        } else {
            "unsafe-path"
        };
    }
    if !tool.contains('/') {
        return "tool-unpinned";
    }
    let path = cwd.join(tool);
    let result = adoption_fs::parent(root, &path).and_then(|p| {
        if p.identity()?.is_none() {
            return Ok("unsafe-path");
        }
        #[cfg(unix)]
        if p.slot_metadata()?.st_mode & 0o111 == 0 {
            return Ok("tool-not-executable");
        }
        Ok(if check.admission == "off" {
            "disabled"
        } else {
            "backend-unavailable"
        })
    });
    match result {
        Ok(code) => code,
        Err(e) if e.kind() == ErrorKind::NotFound => "tool-missing",
        Err(_) => "unsafe-path",
    }
}
