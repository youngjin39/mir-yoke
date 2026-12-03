//! Byte-level validation and job selection for schema v4 plugin declarations.

use serde::{Deserialize, Serialize};
use std::collections::HashSet;

pub const PLUGIN_JOBS: [&str; 9] = [
    "pre-compact",
    "post-compact",
    "compact-resume",
    "stop-audit",
    "stop-failure-audit",
    "prompt-submit",
    "session-end",
    "post-edit-check",
    "post-edit-memory-sync",
];
pub const MAX_DECLARATION_BYTES: usize = 65_536;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DeclarationV4 {
    schema_version: u64,
    delivery: String,
    jobs: PluginJobs,
    except: Vec<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum PluginJobs {
    Keyword(String),
    Names(Vec<String>),
}

#[derive(Debug, PartialEq, Serialize)]
pub struct PluginDeclaration {
    pub(crate) jobs: [JobDelivery; PLUGIN_JOBS.len()],
    pub(crate) unknown: Vec<String>,
    #[serde(skip)]
    pre_tool_use: bool,
}

#[derive(Debug, PartialEq, Serialize)]
pub(crate) struct JobDelivery {
    pub(crate) job: &'static str,
    pub(crate) served: bool,
}

impl PluginDeclaration {
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        // Derived struct deserialization also accepts positional arrays.
        if bytes.len() > MAX_DECLARATION_BYTES || !starts_with_object(bytes) {
            return None;
        }
        let declaration: DeclarationV4 = serde_json::from_slice(bytes).ok()?;
        if declaration.schema_version != 4 || declaration.delivery != "plugin" {
            return None;
        }
        let except = unique_names(&declaration.except)?;
        let jobs = match &declaration.jobs {
            PluginJobs::Keyword(keyword) if keyword == "all" => None,
            PluginJobs::Keyword(_) => return None,
            PluginJobs::Names(names) => Some(unique_names(names)?),
        };
        let job_names = match &declaration.jobs {
            PluginJobs::Keyword(_) => &[][..],
            PluginJobs::Names(names) => names,
        };
        let mut seen_unknown = HashSet::new();
        let unknown = job_names
            .iter()
            .chain(&declaration.except)
            .filter(|name| {
                !PLUGIN_JOBS.contains(&name.as_str()) && seen_unknown.insert(name.as_str())
            })
            .cloned()
            .collect();
        Some(Self {
            jobs: PLUGIN_JOBS.map(|job| JobDelivery {
                job,
                served: jobs.as_ref().is_none_or(|jobs| jobs.contains(job))
                    && !except.contains(job),
            }),
            unknown,
            pre_tool_use: jobs
                .as_ref()
                .is_none_or(|jobs| jobs.contains("pre-tool-use"))
                && !except.contains("pre-tool-use"),
        })
    }

    pub fn serves_pre_tool_use(&self) -> bool {
        self.pre_tool_use
    }

    pub fn serves(&self, job: &str) -> bool {
        self.jobs
            .iter()
            .any(|entry| entry.job == job && entry.served)
    }
}

pub(crate) fn render_plugin_declaration(except: &[&str]) -> Vec<u8> {
    let names = PLUGIN_JOBS
        .into_iter()
        .filter(|job| except.contains(job))
        .map(|job| format!("\"{job}\""))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "{{\"schema_version\": 4, \"delivery\": \"plugin\", \"jobs\": \"all\", \"except\": [{names}]}}\n"
    )
    .into_bytes()
}

pub fn starts_with_object(bytes: &[u8]) -> bool {
    bytes.trim_ascii_start().first() == Some(&b'{')
}

fn unique_names(names: &[String]) -> Option<HashSet<&str>> {
    let mut seen = HashSet::new();
    names
        .iter()
        .all(|name| seen.insert(name.as_str()))
        .then_some(seen)
}

#[cfg(test)]
mod tests;
