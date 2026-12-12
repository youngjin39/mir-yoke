//! `mir-init --kind`: a repository kind's defaults for files that do not exist yet, and the
//! kind record. A kind never overwrites a file; a repository that already holds a declaration
//! receives only the record.
use super::convert::read_file;
use super::{Conversion, ConversionOperation, DECLARATION, Refusal};
use crate::digest::sha256;
use crate::plugin_declaration::starts_with_object;
use crate::repo_kind::RepoKind;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::fmt::Write;
use std::path::Path;

#[path = "kind_claude.rs"]
mod kind_claude;
#[path = "kind_codex.rs"]
mod kind_codex;

const RECORD: &str = "harness/project-kind.json";

#[derive(Debug, PartialEq, Serialize)]
pub(super) struct KindPlan {
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<String>,
    state: &'static str,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    defaults: Vec<KindFile>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    skipped: Vec<&'static str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    regenerate: Vec<&'static str>,
}

/// A file the kind writes; `detail` summarizes it.
#[derive(Debug, PartialEq, Serialize)]
struct KindFile {
    path: &'static str,
    detail: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    schema_version: u64,
    kind: String,
}

impl KindPlan {
    pub(super) fn render(&self, text: &mut String) {
        let _ = match &self.id {
            Some(id) => writeln!(text, "kind: {id} {}", self.state),
            None => writeln!(text, "kind: {}", self.state),
        };
        for file in &self.defaults {
            let _ = writeln!(text, "kind-default: {} {}", file.path, file.detail);
        }
        for path in &self.skipped {
            let _ = writeln!(text, "kind-skipped: {path} exists");
        }
        for path in &self.regenerate {
            let _ = writeln!(text, "kind-regenerate: {path}");
        }
    }
}

/// The policy file a kind's policy stands for; the kind validator checks it with the plan's table.
pub(crate) fn policy_file(policy: &Map<String, Value>) -> Value {
    let mut file = Map::from_iter([("schema_version".to_owned(), Value::from(1))]);
    file.extend(policy.clone());
    Value::Object(file)
}

/// The exceptions a new declaration takes: an explicit list replaces the kind's as a whole, and
/// the kind's apply only when no declaration exists.
pub(super) fn except<'a>(
    kind: Option<&'a RepoKind>,
    explicit: &[&str],
    declaration_absent: bool,
) -> Option<Vec<&'a str>> {
    let kind = kind.filter(|_| explicit.is_empty() && declaration_absent)?;
    Some(kind.except.iter().map(String::as_str).collect())
}

/// The recorded kind, read with the plan's bounded rule that follows no link: `None` when there
/// is no record, `Some(None)` when it cannot be read.
fn recorded(target: &Path) -> Option<Option<String>> {
    let bytes = match read_file(target, Path::new(RECORD)) {
        Ok(None) => return None,
        Ok(Some(bytes)) => bytes,
        // A `harness` that is a file, or a link to a folder without the record, holds none.
        Err(_) if target.join(RECORD).symlink_metadata().is_err() => return None,
        Err(_) => return Some(None),
    };
    // Derived struct deserialization also accepts positional arrays.
    let record = starts_with_object(&bytes)
        .then(|| serde_json::from_slice::<Record>(&bytes).ok())
        .flatten()
        .filter(|record| {
            record.schema_version == 1
                && !record.kind.is_empty()
                && record
                    .kind
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        });
    Some(record.map(|record| record.kind))
}

fn write(path: &'static str, bytes: Vec<u8>) -> ConversionOperation {
    ConversionOperation {
        op: "write",
        path,
        sha256: Some(sha256(&bytes)),
        bytes: Some(bytes),
        preimage: None,
    }
}

/// Lists the recorded kind. With a chosen kind, plans its record and its defaults for files that
/// do not exist; a recorded kind that differs refuses the conversion. `declares` says the kind's
/// exceptions go into the planned declaration; `switch_plugins` plans the plugin switches even
/// where a declaration exists.
pub(super) fn plan_kind(
    target: &Path,
    kind: Option<&RepoKind>,
    declares: bool,
    switch_plugins: bool,
    conversion: &mut Conversion,
) -> Option<KindPlan> {
    let recorded = recorded(target);
    let mut plan = KindPlan {
        id: recorded.clone().flatten(),
        state: match recorded {
            None => "to-write",
            Some(None) => "unreadable",
            Some(Some(_)) => "recorded",
        },
        defaults: Vec::new(),
        skipped: Vec::new(),
        regenerate: Vec::new(),
    };
    let Some(kind) = kind else {
        return recorded.is_some().then_some(plan);
    };
    if plan.id.as_ref().is_some_and(|id| *id != kind.id) {
        conversion.refusals.push(Refusal {
            code: "kind-differs",
            path: Some(RECORD.into()),
            detail: None,
        });
        conversion.state = "refused";
        conversion.operations.clear();
        return Some(plan);
    }
    let mut writes = Vec::new();
    // An unreadable record is left alone, like every other existing file.
    if recorded.is_none() {
        plan.id = Some(kind.id.clone());
        let record = format!(
            "{{\"schema_version\":1,\"kind\":{}}}\n",
            Value::from(kind.id.as_str())
        );
        writes.push(write(RECORD, record.into_bytes()));
    }
    // A repository that already holds a declaration keeps every other file as it is.
    // A legacy Kit definition the conversion writes over (a write with a pre-image) is not kept.
    let declared = !matches!(read_file(target, Path::new(DECLARATION)), Ok(None))
        && !conversion.operations.iter().any(|operation| {
            (operation.op, operation.path) == ("write", DECLARATION) && operation.preimage.is_some()
        });
    if declared {
        plan.skipped.push(DECLARATION);
    } else if declares {
        let except = if kind.except.is_empty() {
            "none".to_owned()
        } else {
            kind.except.join(",")
        };
        plan.defaults.push(KindFile {
            path: DECLARATION,
            detail: format!("except {except}"),
        });
    }
    // Extension point: later passes plan their writes of other files here (the policy file, the
    // CLI settings switches): only when absent, and none when `declared`.
    // `declared` is the record-only step; the explicit opt-in turns it off for the switches.
    let declared = declared && !switch_plugins;
    // An unreadable record cannot show which kind wrote the files: only the record-only step,
    // which writes nothing, goes on.
    if recorded == Some(None) && !declared {
        conversion.refusals.push(Refusal {
            code: "kind-record-unreadable",
            path: Some(RECORD.into()),
            detail: None,
        });
        conversion.state = "refused";
        conversion.operations.clear();
        plan.defaults.clear();
        return Some(plan);
    }
    kind_claude::plan_switches(target, kind, declared, &mut plan, &mut writes, conversion);
    kind_codex::plan_switches(target, kind, declared, &mut plan, &mut writes, conversion);
    if conversion.state == "refused" || writes.is_empty() {
        return Some(plan);
    }
    // The record and the switches go before the declaration: a rerun after any applied prefix
    // that holds the declaration (the record-only step) finds them written.
    let at = conversion
        .operations
        .iter()
        .position(|operation| operation.op == "mkdir" && operation.path == "harness")
        .map_or(0, |index| index + 1);
    conversion.operations.splice(at..at, writes);
    conversion.state = "convertible";
    Some(plan)
}
