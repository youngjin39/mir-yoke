//! Pure metadata classification for one archive under a reviewed classifier id. The
//! caller owns path admission, manual status preservation and successful scan markers.
use super::{
    approval::{ArchiveApproval, Refusal},
    external_store::{
        CURRENT_METADATA_VERSION, HISTORICAL_STATUSES, HelperError, METADATA_ROOTS,
        compile_pattern_set, derive_doc_category, derive_layer, extract_title_and_frontmatter,
        logical_metadata_path, matches_regex_any,
    },
};
use serde_json::Value;
use std::path::Path;

enum Rules {
    Paths,
    Yoke,
    ArchiveType,
    Migration,
    TaskLog,
}

impl Rules {
    fn named(id: &str) -> Option<Self> {
        Some(match id {
            "paths-v1" => Rules::Paths,
            "yoke-v1" => Rules::Yoke,
            "archive-type-v1" => Rules::ArchiveType,
            "migration-v1" => Rules::Migration,
            "task-log-v1" => Rules::TaskLog,
            _ => return None,
        })
    }
}

pub struct Classifier<'a> {
    id: &'a str,
    rules: Rules,
    root: String,
    historical: Vec<String>,
}

#[derive(Debug)]
pub struct Classification {
    pub category: Option<&'static str>,
    pub layer: Option<&'static str>,
    pub status: &'static str,
    pub title: Option<String>,
    pub frontmatter_json: Option<String>,
}

impl<'a> Classifier<'a> {
    /// Use the same project root and archive as the admitted scan plan.
    pub fn new(project: &Path, approved: &'a ArchiveApproval) -> Result<Self, Refusal> {
        let archive = &approved.archive;
        Self::for_archive(
            project,
            &approved.classifier_id,
            &archive.root,
            &archive.historical_glob,
        )
    }

    pub(super) fn known(id: &str) -> bool {
        Rules::named(id).is_some()
    }

    /// A sync reads the id, root and globs of a registered archive from the store.
    pub(super) fn for_archive(
        project: &Path,
        id: &'a str,
        stored_root: &str,
        historical_glob: &[String],
    ) -> Result<Self, Refusal> {
        let rules = Rules::named(id).ok_or(Refusal::Classifier)?;
        let root = Path::new(stored_root);
        // A project-root archive has no metadata prefix even if the project is named docs.
        let root = if root == project {
            String::new()
        } else if matches!(rules, Rules::Migration) {
            // This profile preserves repository-relative prefixes, including nested roots.
            root.strip_prefix(project)
                .ok()
                .and_then(Path::to_str)
                .unwrap_or_default()
                .replace(std::path::MAIN_SEPARATOR, "/")
        } else {
            stored_root.to_owned()
        };
        let historical = compile_pattern_set(historical_glob).map_err(|_| Refusal::Archives)?;
        Ok(Self {
            id,
            rules,
            root,
            historical,
        })
    }

    /// Both markers must come from the same archive.
    pub fn is_current(&self, version: Option<&str>, classifier_id: Option<&str>) -> bool {
        version == Some(CURRENT_METADATA_VERSION) && classifier_id == Some(self.id)
    }

    fn logical_path(&self, rel: &str) -> String {
        if !matches!(self.rules, Rules::Migration) {
            return logical_metadata_path(&self.root, rel);
        }
        if self.root.is_empty()
            || under(rel, &self.root)
            || METADATA_ROOTS.iter().any(|r| under(rel, r))
        {
            rel.into()
        } else {
            format!("{}/{rel}", self.root)
        }
    }

    /// Classify the current archive-relative POSIX path, even for unchanged bytes.
    pub fn classify(&self, rel: &str, text: &str) -> Result<Classification, HelperError> {
        let path = self.logical_path(rel);
        let mut category = derive_doc_category(&path);
        let mut layer = derive_layer(&path);
        let (title, frontmatter_json) = extract_title_and_frontmatter(text);
        let front: Value = frontmatter_json
            .as_deref()
            .and_then(|json| serde_json::from_str(json).ok())
            .unwrap_or(Value::Null);
        let dirs = path.rsplit_once('/').map_or("", |(dirs, _)| dirs);
        let mut expired = false;
        match self.rules {
            Rules::Paths => {}
            Rules::Yoke => {
                let field = |key: &str| {
                    front[key]
                        .as_str()
                        .unwrap_or_default()
                        .trim_matches(|c: char| {
                            c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
                        })
                        .to_lowercase()
                };
                expired = HISTORICAL_STATUSES.contains(&field("status").as_str())
                    || field("source") == "mirrored-summary";
            }
            Rules::ArchiveType => {
                if front["type"] == "archive"
                    || (path.starts_with("docs/") && dirs.split('/').any(|d| d == "archive"))
                {
                    category = Some("archive");
                }
            }
            Rules::TaskLog => {
                if under(&path, "tasks/log") {
                    category = Some("archive");
                }
            }
            Rules::Migration => {
                if dirs
                    .split('/')
                    .any(|d| matches!(d, "_archive" | "_archived" | "archived"))
                {
                    category = Some("archive");
                } else if under(&path, "docs/migration") {
                    // The original reader hid these active rows by path. The shared
                    // reader has no migration filter, so carry that exclusion in status.
                    layer = Some("episodic");
                    expired = true;
                } else if category == Some("archive") {
                    // Task history keeps its domain and is already filtered by path.
                    category = Some("task");
                }
            }
        }
        if category == Some("archive") {
            layer = Some("episodic");
            expired = true;
        }
        expired |= matches_regex_any(&path, &self.historical)?;
        Ok(Classification {
            category,
            layer,
            status: if expired { "expired" } else { "active" },
            title,
            frontmatter_json,
        })
    }
}

fn under(path: &str, prefix: &str) -> bool {
    path == prefix
        || path
            .strip_prefix(prefix)
            .is_some_and(|rest| rest.starts_with('/'))
}
