use crate::mir_core::capabilities::mcp::closed_json_bytes;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;

#[derive(Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Contract {
    pub v: u8,
    pub kind: String,
    pub project: String,
    pub scratch: String,
    pub checks: Vec<Check>,
}

#[derive(Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Check {
    pub id: String,
    pub level: String,
    pub claim: String,
    pub command: Command,
    pub cwd: String,
    pub adapter: String,
    pub recipe: String,
    pub timeout_s: u16,
    pub admission: String,
}

#[derive(Debug, PartialEq, Deserialize, Serialize)]
#[serde(untagged, deny_unknown_fields)]
pub(crate) enum Command {
    Kit { kit: String },
    Direct { argv: Vec<String> },
}

pub(crate) const KEYS: [&str; 4] = ["test", "build", "lint", "generated_parity"];

pub(crate) fn id(s: &str) -> bool {
    s.len() <= 64
        && s.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b))
}

pub(super) fn relative(path: &str) -> bool {
    path.chars().count() <= 512
        && !path.contains(['\\', ':'])
        && !path.chars().any(char::is_control)
        && path
            .split('/')
            .all(|part| !matches!(part, "" | "." | "..") && !part.ends_with(['.', ' ']))
}

impl Check {
    fn valid(&self) -> bool {
        id(&self.id)
            && id(&self.recipe)
            && (1..=3600).contains(&self.timeout_s)
            && matches!(
                self.level.as_str(),
                "unit" | "integration" | "e2e" | "live-readback"
            )
            && matches!(self.claim.as_str(), "product" | "reader" | "safety")
            && matches!(
                self.adapter.as_str(),
                "pytest" | "cargo" | "unittest" | "flutter" | "validator" | "steps"
            )
            && matches!(self.admission.as_str(), "auto" | "approval" | "off")
            && (self.cwd == "." || relative(&self.cwd))
            && match &self.command {
                Command::Kit { kit } => KEYS.contains(&kit.as_str()),
                Command::Direct { argv } => {
                    (1..=64).contains(&argv.len())
                        && relative(&argv[0])
                        && !argv[0].starts_with('-')
                        && argv.iter().all(|a| {
                            !a.is_empty()
                                && a.chars().count() <= 1024
                                && !a.chars().any(char::is_control)
                        })
                }
            }
    }
}

impl Contract {
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let value = closed_json_bytes(bytes)?;
        let contract: Self = serde_json::from_value(value.clone()).ok()?;
        let mut ids = HashSet::new();
        // Serde also accepts positional structs. The wire requires objects.
        (contract.v == 1
            && contract.kind == "contract"
            && contract.scratch == "private"
            && id(&contract.project)
            && contract.checks.len() <= 128
            && contract
                .checks
                .iter()
                .all(|c| c.valid() && ids.insert(&c.id))
            && serde_json::to_value(&contract).ok()? == value)
            .then_some(contract)
    }

    pub fn references_kit(&self) -> bool {
        self.checks
            .iter()
            .any(|c| matches!(c.command, Command::Kit { .. }))
    }
}

pub(super) fn source(input: &[u8]) -> Option<Value> {
    let request = closed_json_bytes(input)?;
    if request.as_object()?.len() != 3 || request["v"] != 1 || request["kind"] != "inspect" {
        return None;
    }
    let source = &request["source"];
    valid_source(source).then(|| source.clone())
}

/// A run uses the working tree as it is. The other valid sources need a snapshot.
pub(super) fn working(source: &Value) -> Result<(), &'static str> {
    match source["add"].as_array() {
        None => Err("commit-source"),
        Some(add) if !add.is_empty() => Err("overlay-source"),
        Some(_) => Ok(()),
    }
}

pub(super) fn valid_source(source: &Value) -> bool {
    match source.as_object().map(|fields| fields.len()) {
        Some(1) => source["commit"].as_str().is_some_and(|hash| {
            matches!(hash.len(), 40 | 64)
                && hash
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        }),
        Some(2) if source["working"] == true => source["add"].as_array().is_some_and(|add| {
            let mut paths = HashSet::new();
            add.len() <= 64
                && add.iter().all(|item| {
                    item.as_str()
                        .is_some_and(|p| relative(p) && paths.insert(p.to_lowercase()))
                })
        }),
        _ => false,
    }
}
