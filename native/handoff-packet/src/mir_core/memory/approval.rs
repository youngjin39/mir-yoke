//! Pure scan admission. The caller supplies an independent review and the pinned
//! project root. Filesystem identity and registry checks still precede any scan.
use super::{
    external_store::{compile_globs, compile_pattern_set},
    family::Family,
};
use crate::mir_core::{
    config::loader::{ResolvedConfig, paths_overlap},
    tomllib,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::BTreeSet,
    path::{Component, Path},
};

#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    Config,
    Family,
    Archives,
    Classifier,
    Delivery,
}

/// Only a fixed check name and a syntactically valid archive label can leave admission.
#[derive(Debug)]
pub(crate) struct Mismatch {
    reason: Refusal,
    check: &'static str,
    archive: Option<String>,
}

impl Mismatch {
    pub(crate) fn new(check: &'static str) -> Self {
        Self {
            reason: Refusal::Archives,
            check,
            archive: None,
        }
    }

    pub(crate) fn at(mut self, slug: &str) -> Self {
        self.archive = super::family::slug_syntax(slug).then(|| slug.to_owned());
        self
    }
}

impl From<Refusal> for Mismatch {
    fn from(reason: Refusal) -> Self {
        let check = match reason {
            Refusal::Config => "config",
            Refusal::Family => "family",
            Refusal::Archives => "archive-list",
            Refusal::Classifier => "classifier",
            Refusal::Delivery => "delivery",
        };
        Self {
            reason,
            check,
            archive: None,
        }
    }
}

impl std::fmt::Display for Mismatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "check={} archive={}",
            self.check,
            self.archive.as_deref().unwrap_or("-")
        )
    }
}

/// Match presence as well as defaults. When an embedding section is present,
/// review its entire resolved value, including the destination and encoder.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScanApproval {
    family: String,
    vector_mode: Option<String>,
    embedding: Option<Value>,
    archives: Vec<ArchiveApproval>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ArchiveApproval {
    pub classifier_id: String,
    pub deliver_documents: bool,
    pub archive: Archive,
}

/// All fields are mandatory on the review side. A relative config root is
/// compared against the independently approved absolute spelling.
#[derive(Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Archive {
    pub slug: String,
    pub root: String,
    pub mode: String,
    pub glob_include: Vec<String>,
    pub glob_exclude: Vec<String>,
    pub historical_glob: Vec<String>,
    pub chunk_size: i64,
    pub chunk_overlap: i64,
}

pub struct ScanPlan<'a> {
    pub(crate) config: ResolvedConfig,
    family: &'a Family,
    approval: &'a ScanApproval,
    archives: Vec<&'a ArchiveApproval>,
}

impl ScanPlan<'_> {
    pub fn family(&self) -> &Family {
        self.family
    }

    pub fn archives(&self) -> &[&ArchiveApproval] {
        &self.archives
    }

    pub fn vector_mode(&self) -> Option<&str> {
        self.approval.vector_mode.as_deref()
    }

    /// An empty archive set grants no document delivery, even in vector mode.
    pub fn embedding(&self) -> Option<&Value> {
        self.approval
            .embedding
            .as_ref()
            .filter(|e| !self.archives.is_empty() && e["enabled"] == true)
    }
}

pub(super) fn absolute_root(project: &Path, authored: &str) -> Result<String, Refusal> {
    let path = Path::new(authored);
    if !project.is_absolute()
        || authored.is_empty()
        || authored.contains('\0')
        || authored.starts_with('~')
        || path.components().any(|c| c == Component::ParentDir)
        || (!path.is_absolute()
            && (path.has_root() || matches!(path.components().next(), Some(Component::Prefix(_)))))
    {
        return Err(Refusal::Archives);
    }
    let root = if authored == "." {
        project.to_owned()
    } else {
        project.join(path)
    };
    root.into_os_string()
        .into_string()
        .map_err(|_| Refusal::Archives)
}

fn check_archive(archive: &Archive, approved: &ArchiveApproval) -> Result<(), Mismatch> {
    let other = &approved.archive;
    if archive.root != other.root {
        return Err(Mismatch::new("root"));
    }
    if archive.mode != other.mode {
        return Err(Mismatch::new("mode"));
    }
    if archive.chunk_size != other.chunk_size {
        return Err(Mismatch::new("chunk-size"));
    }
    if archive.chunk_overlap != other.chunk_overlap {
        return Err(Mismatch::new("chunk-overlap"));
    }
    if archive.glob_include.is_empty() {
        return Err(Mismatch::new("glob-include"));
    }
    // The registry stores comma-separated patterns and strips each on read.
    for (check, patterns, expected) in [
        ("glob-include", &archive.glob_include, &other.glob_include),
        ("glob-exclude", &archive.glob_exclude, &other.glob_exclude),
        (
            "historical-glob",
            &archive.historical_glob,
            &other.historical_glob,
        ),
    ] {
        if patterns != expected
            || compile_globs(Some(&patterns.join(","))) != *patterns
            || compile_pattern_set(patterns).is_err()
        {
            return Err(Mismatch::new(check));
        }
    }
    // Classifier selection belongs to the review, never to a metadata version.
    let id = &approved.classifier_id;
    if id.is_empty() || id.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(Refusal::Classifier.into());
    }
    Ok(())
}

/// Parse supplied TOML before any path discovery. Never open a configured path
/// or reflect input (including unknown settings) in a refusal.
pub fn approve_scan<'a>(
    project: &Path,
    family: &'a Family,
    text: Option<&str>,
    approval: &'a ScanApproval,
) -> Result<ScanPlan<'a>, Refusal> {
    approve_detailed(project, family, text, approval).map_err(|e| e.reason)
}

pub(crate) fn approve_detailed<'a>(
    project: &Path,
    family: &'a Family,
    text: Option<&str>,
    approval: &'a ScanApproval,
) -> Result<ScanPlan<'a>, Mismatch> {
    if approval.family != family.document_source() {
        return Err(Refusal::Family.into());
    }
    let (raw, overflow) =
        tomllib::load_config(text.ok_or(Refusal::Config)?).map_err(|_| Refusal::Config)?;
    if overflow.is_some() || !raw["memory"].is_object() {
        return Err(Refusal::Config.into());
    }
    let config = ResolvedConfig::from_dict(&raw).map_err(|_| Refusal::Config)?;
    let cfg = config.to_dict();
    let memory = &cfg["memory"];
    if memory["enabled"] != true {
        return Err(Refusal::Config.into());
    }
    let input = &raw["memory"];
    let embedding = &memory["embedding"];
    let enabled = embedding["enabled"] == true;
    if input["vector_mode"].as_str() != approval.vector_mode.as_deref()
        || input.get("embedding").map(|_| embedding) != approval.embedding.as_ref()
        || enabled && input["embedding"]["enabled"] != true
        || (embedding["required"] == true) != (memory["vector_mode"] == "required")
    {
        return Err(Refusal::Delivery.into());
    }

    let configured = memory["external_archives"]
        .as_array()
        .ok_or(Refusal::Config)?;
    if configured.len() != approval.archives.len() {
        return Err(Refusal::Archives.into());
    }
    let mut seen = BTreeSet::new();
    let mut archives: Vec<&ArchiveApproval> = Vec::new();
    for item in configured {
        let mut archive: Archive =
            serde_json::from_value(item.clone()).map_err(|_| Refusal::Config)?;
        archive.root = absolute_root(project, &archive.root)
            .map_err(|_| Mismatch::new("root").at(&archive.slug))?;
        if !Path::new(&archive.root).starts_with(project) {
            return Err(Mismatch::new("root").at(&archive.slug));
        }
        let approved = approval
            .archives
            .iter()
            .find(|a| a.archive.slug == archive.slug)
            .ok_or_else(|| Mismatch::new("archive-slug").at(&archive.slug))?;
        check_archive(&archive, approved).map_err(|e| e.at(&archive.slug))?;
        if !seen.insert(&approved.archive.slug) {
            return Err(Mismatch::new("archive-slug").at(&archive.slug));
        }
        if archives
            .iter()
            .any(|a| paths_overlap(Path::new(&a.archive.root), Path::new(&archive.root)))
        {
            return Err(Mismatch::new("root").at(&archive.slug));
        }
        if approved.deliver_documents != enabled {
            return Err(Mismatch::from(Refusal::Delivery).at(&archive.slug));
        }
        archives.push(approved);
    }
    Ok(ScanPlan {
        config,
        family,
        approval,
        archives,
    })
}
