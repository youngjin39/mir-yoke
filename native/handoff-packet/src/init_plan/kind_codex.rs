//! A kind's plugin switches in the Codex project configuration: `[plugins."<key>"]` tables
//! appended only where their key is absent. The file is parsed to find the keys and to prove the
//! result; it is never re-serialized, so every existing byte stays as it is. A marked generator
//! supplies missing switches in the configuration it owns.
use super::kind_claude::switches;
use super::{KindFile, KindPlan};
use crate::digest::sha256;
use crate::init_plan::convert::read_file;
use crate::init_plan::{Conversion, ConversionOperation, Refusal};
use crate::repo_kind::RepoKind;
use serde_json::Value;
use std::path::Path;
use std::sync::OnceLock;
use toml_edit::{Document, Item};

const CONFIG: &str = ".codex/config.toml";
const TABLE: &str = "plugins";
// The derivative generators rewrite the whole file and start it with this line, so a table
// appended here would be lost at their next run.
const HEADER: &str = "# GENERATED FILE";
const SWITCH_MARKER: &str = "# mir:codex-plugin-switches=1";
const GENERATORS: [&str; 2] = [
    "scripts/generate_codex_derivatives.py",
    "scripts/generate_codex_derivatives.sh",
];

/// The `kind-skipped` label of each shared switch, in the same order.
fn labels() -> &'static [String] {
    static LABELS: OnceLock<Vec<String>> = OnceLock::new();
    LABELS.get_or_init(|| {
        let keys = switches().iter().map(|switch| &switch.key);
        keys.map(|key| format!("{CONFIG} {TABLE}.{key}")).collect()
    })
}

/// Plans the kind's switches as one write added to `writes`. `record_only` (the repository
/// already holds a declaration) writes nothing and lists an existing file as skipped.
pub(super) fn plan_switches(
    target: &Path,
    kind: &RepoKind,
    record_only: bool,
    plan: &mut KindPlan,
    writes: &mut Vec<ConversionOperation>,
    conversion: &mut Conversion,
) {
    let path = Path::new(CONFIG);
    if record_only {
        if !matches!(read_file(target, path), Ok(None)) {
            plan.skipped.push(CONFIG);
        }
        return;
    }
    if conversion.state == "refused" {
        return;
    }
    let base = match read_file(target, path) {
        Ok(bytes) => bytes,
        Err(refusal) => return refuse(conversion, refusal),
    };
    let text = match base.as_deref().map(std::str::from_utf8) {
        None => "",
        Some(Ok(text)) => text,
        Some(Err(_)) => return refuse(conversion, at_config("kind-settings-invalid")),
    };
    let Ok(document) = text.parse::<Document>() else {
        return refuse(conversion, at_config("kind-settings-invalid"));
    };
    let existing = document.get(TABLE).and_then(Item::as_table_like);
    let (mut tables, mut summary) = (Vec::new(), Vec::new());
    for (switch, label) in switches().iter().zip(labels()) {
        if existing.is_some_and(|table| table.contains_key(&switch.key)) {
            plan.skipped.push(label.as_str());
            continue;
        }
        let on = kind.plugins.contains(&switch.plugin);
        let key = Value::from(switch.key.as_str());
        tables.push(format!("[{TABLE}.{key}]\nenabled = {on}\n"));
        summary.push(format!("{}={on}", switch.key));
    }
    if tables.is_empty() {
        return;
    }
    // A marked generator will pick up the switches from Claude settings on its next run.
    let generator = (GENERATORS.iter()).any(|path| target.join(path).symlink_metadata().is_ok());
    // The parser skips a leading byte order mark, so the header check does too.
    let first = text.strip_prefix('\u{feff}').unwrap_or(text);
    if first.starts_with(HEADER) || generator {
        if GENERATORS.iter().any(|path| carries_switches(target, path)) {
            plan.regenerate.push(CONFIG);
        } else {
            refuse(conversion, at_config("kind-settings-generated"));
        }
        return;
    }
    // Appended after the last byte, one blank line before each table.
    let lead = match text {
        "" => "",
        text if text.ends_with('\n') => "\n",
        _ => "\n\n",
    };
    let edited = format!("{text}{lead}{}", tables.join("\n"));
    // A `plugins` that is no table, or an inline one, takes no appended table.
    if edited.parse::<Document>().is_err() {
        return refuse(conversion, at_config("kind-settings-invalid"));
    }
    plan.defaults.push(KindFile {
        path: CONFIG,
        detail: format!("{TABLE} {}", summary.join(",")),
    });
    // Apply creates no parent folder; a folder that keeps this file is no longer pruned.
    if target.join(".codex").symlink_metadata().is_err() {
        writes.push(ConversionOperation {
            op: "mkdir",
            path: ".codex",
            sha256: None,
            bytes: None,
            preimage: None,
        });
    }
    (conversion.operations)
        .retain(|operation| (operation.op, operation.path) != ("prune", ".codex"));
    let mut write = super::write(CONFIG, edited.into_bytes());
    write.preimage = base.as_deref().map(sha256);
    writes.push(write);
}

fn carries_switches(target: &Path, path: &str) -> bool {
    let Ok(Some(bytes)) = read_file(target, Path::new(path)) else {
        return false;
    };
    bytes
        .split(|byte| *byte == b'\n')
        .any(|line| std::str::from_utf8(line).is_ok_and(|line| line.trim() == SWITCH_MARKER))
}

fn at_config(code: &'static str) -> Refusal {
    Refusal {
        code,
        path: Some(CONFIG.into()),
        detail: None,
    }
}

fn refuse(conversion: &mut Conversion, refusal: Refusal) {
    conversion.refusals.push(refusal);
    conversion.state = "refused";
    conversion.operations.clear();
}
