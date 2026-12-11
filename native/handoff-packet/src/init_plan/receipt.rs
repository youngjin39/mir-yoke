//! Bootstrap receipt notes, from files only: the planner starts no process, so a pinned
//! evaluator, Git and the recorded CLI are never run, and a greenfield receipt gets no stale note.
use super::convert::read_file;
use super::{Conversion, MANIFEST, RECEIPT};
use crate::digest::sha256;
use serde_json::Value;
use std::path::{Component, Path};

/// The receipt mode a converted repository holds; its hooks refresh it, so it gets no note.
pub(super) const CENTRAL_FORM: &str = "central_form";
const SETTINGS: &str = ".claude/settings.json";

/// Notes, for a plan that is not refused, what the receipt gate makes of it: a manifest without
/// a receipt, a receipt that is not ready, planned operations on receipt evidence, and evidence
/// or a manifest that no longer matches a ready adoption receipt.
pub(super) fn add_notes(root: &Path, conversion: &mut Conversion) {
    if conversion.state == "refused" {
        return;
    }
    let manifest = read_file(root, Path::new(MANIFEST));
    let receipt = match read_file(root, Path::new(RECEIPT)) {
        Ok(None) => {
            if !matches!(manifest, Ok(None)) {
                conversion.add_note("receipt-missing", MANIFEST);
            }
            return;
        }
        Ok(Some(bytes)) => serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        Err(_) => Value::Null,
    };
    // Beside a manifest the gate reads a central receipt as an adoption one, which is invalid.
    let central = receipt["mode"] == CENTRAL_FORM;
    if central && matches!(manifest, Ok(None)) {
        return;
    }
    let ready = receipt["status"] == "ready" && !central;
    if !ready {
        conversion.add_note("receipt-not-ready", RECEIPT);
    }
    let evidence: Vec<(&str, Option<&str>)> = receipt["evidence"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| {
            let path = row["path"].as_str()?;
            let relative = !path.is_empty()
                && Path::new(path)
                    .components()
                    .all(|component| matches!(component, Component::Normal(_)));
            relative.then_some((path, row["sha256"].as_str()))
        })
        .collect();
    // Applying such an operation changes evidence, which locks the gate until a reissue.
    for &(path, _) in &evidence {
        if conversion
            .operations
            .iter()
            .any(|operation| match operation.op {
                "write" | "delete" => operation.path == path,
                "prune" => Path::new(path).starts_with(operation.path),
                _ => false,
            })
        {
            conversion.add_note("receipt-evidence", path);
        }
    }
    let adoption =
        receipt["mode"] == "existing_repository_adoption" || !matches!(manifest, Ok(None));
    if !ready || !adoption {
        return;
    }
    let current =
        |bytes: &[u8], expected: Option<&str>| expected.is_some_and(|sha| sha256(bytes) == sha);
    let manifest_matches = match &manifest {
        Ok(Some(bytes)) => current(bytes, receipt["manifest"]["sha256"].as_str()),
        _ => false,
    };
    if !manifest_matches {
        conversion.add_note("receipt-stale", MANIFEST);
    }
    for &(path, expected) in &evidence {
        // Settings evidence may also pin only the hooks, so other preferences may change.
        let matches = read_file(root, Path::new(path)).is_ok_and(|bytes| {
            bytes.is_some_and(|bytes| {
                current(&bytes, expected)
                    || (path == SETTINGS
                        && expected.is_some()
                        && crate::bootstrap_json::hook_hash(&bytes).as_deref() == expected)
            })
        });
        if !matches {
            conversion.add_note("receipt-stale", path);
        }
    }
}
