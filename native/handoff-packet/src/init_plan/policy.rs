//! The plan's check of the hand-written `harness/project-policy.json`. It reads the file as the
//! central jobs do and keeps one closed table of the families they read; every reason string is
//! copied byte for byte from the job that declines with it when it reads the policy, except the
//! recovery file that conflicts with the invocation log, which the job refuses only at write time.
use super::convert::read_file;
use super::{Conversion, DECLARATION, InitPlan, Refusal, WRAPPER};
use crate::plugin_declaration::PluginDeclaration;
use crate::plugin_pre_tool_entry::read_harness_object;
use crate::project_policy::{Family, read_family};
use serde::Serialize;
use serde_json::{Map, Value, value::RawValue};
use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::Path;

const POLICY: &str = "harness/project-policy.json";
const HANDOFF: &str = "tasks/handoffs/session-handoff-LATEST.md";
const INVOCATION_LOG: &str = ".mir/runtime/hook-invocations.jsonl";

type Rules = fn(&Map<String, Value>) -> Result<(), &'static str>;

/// Each family a central job reads: its known keys and its value rules, checked in the job's
/// order so the first reason is the job's.
const FAMILIES: [(&str, &[&str], Rules); 12] = [
    (
        "stop_audit",
        &[
            "stop_directory",
            "stop_failure_directory",
            "assistant_record",
            "non_object",
            "review",
        ],
        stop_audit,
    ),
    ("prompt_submit", &["command"], prompt_submit),
    ("pre_compact", &["handoff", "recovery_file"], pre_compact),
    ("session_end", &["handoff"], session_end),
    ("post_edit_check", &["credential_detail"], post_edit_check),
    (
        "post_edit_memory_sync",
        &["scope", "fact_scope"],
        post_edit_memory_sync,
    ),
    ("merge_gate", &["mode", "missing_sanitize_list"], merge_gate),
    ("delegation", &["mode"], delegation),
    ("memory_write", &["arguments"], memory_write),
    ("plan_cursor", &["section"], plan_cursor),
    (
        "context_pull",
        &[
            "max_query_bytes",
            "max_results",
            "max_answer_bytes",
            "fail_when_only_outdated",
            "facts",
        ],
        context_pull,
    ),
    (
        "documents",
        &["check_paths", "memory_map_exclude"],
        documents,
    ),
];

#[derive(Debug, PartialEq, Serialize)]
pub(super) struct PolicyLine {
    pub(super) family: String,
    pub(super) state: &'static str,
}

/// A key, when present, must hold one of these strings.
fn one_of(
    fields: &Map<String, Value>,
    key: &str,
    values: &[&str],
    reason: &'static str,
) -> Result<(), &'static str> {
    match fields.get(key) {
        Some(value) if !value.as_str().is_some_and(|value| values.contains(&value)) => Err(reason),
        _ => Ok(()),
    }
}

/// The jobs' rule for a configured project-relative path.
fn relative_path(path: &str) -> bool {
    path.len() <= 255
        && !path.contains(['\\', '\0'])
        && path.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

fn directory(
    fields: &Map<String, Value>,
    key: &str,
    reason: &'static str,
) -> Result<(), &'static str> {
    match fields.get(key) {
        Some(value) if !value.as_str().is_some_and(relative_path) => Err(reason),
        _ => Ok(()),
    }
}

fn stop_audit(fields: &Map<String, Value>) -> Result<(), &'static str> {
    directory(fields, "stop_directory", "invalid stop_directory")?;
    directory(
        fields,
        "stop_failure_directory",
        "invalid stop_failure_directory",
    )?;
    let records = ["snippet", "none", "chars", "length_sha256"];
    one_of(
        fields,
        "assistant_record",
        &records,
        "invalid assistant_record",
    )?;
    one_of(
        fields,
        "non_object",
        &["skip", "record"],
        "invalid non_object",
    )?;
    one_of(fields, "review", &["environment", "off"], "invalid review")
}

fn prompt_submit(fields: &Map<String, Value>) -> Result<(), &'static str> {
    one_of(
        fields,
        "command",
        &[WRAPPER, "uv run mir"],
        "invalid command",
    )
}

/// The job's write-time rule: after ASCII lowercase folding, a recovery file may not be the
/// invocation log, lie under it, or be a folder that holds it (compared by path components).
fn conflicts_with_log(path: &str) -> bool {
    let folded = path.to_ascii_lowercase();
    let requested = Path::new(&folded);
    let log = Path::new(INVOCATION_LOG);
    requested.starts_with(log) || log.starts_with(requested)
}

fn pre_compact(fields: &Map<String, Value>) -> Result<(), &'static str> {
    session_end(fields)?;
    match fields.get("recovery_file") {
        None => Ok(()),
        Some(_) if fields.get("handoff").and_then(Value::as_str) != Some("preserve") => {
            Err("recovery_file requires handoff preserve")
        }
        Some(Value::String(path)) if path.as_str() != HANDOFF && relative_path(path) => {
            // The job accepts this value when it reads the policy and refuses it only when it
            // writes the recovery file, so the plan refuses it here.
            if conflicts_with_log(path) {
                Err("recovery_file conflicts with the invocation log")
            } else {
                Ok(())
            }
        }
        Some(_) => Err("invalid recovery_file"),
    }
}

fn session_end(fields: &Map<String, Value>) -> Result<(), &'static str> {
    one_of(
        fields,
        "handoff",
        &["refresh", "preserve"],
        "invalid handoff",
    )
}

fn post_edit_check(fields: &Map<String, Value>) -> Result<(), &'static str> {
    let details = ["first_three", "presence"];
    one_of(
        fields,
        "credential_detail",
        &details,
        "invalid credential_detail",
    )
}

fn post_edit_memory_sync(fields: &Map<String, Value>) -> Result<(), &'static str> {
    one_of(
        fields,
        "scope",
        &["native", "adr_markdown"],
        "invalid scope",
    )?;
    one_of(
        fields,
        "fact_scope",
        &["off", "adr_markdown", "decisions_markdown"],
        "invalid fact_scope",
    )
}

fn merge_gate(fields: &Map<String, Value>) -> Result<(), &'static str> {
    one_of(fields, "mode", &["off", "pr_gate"], "invalid mode")?;
    let lists = ["warn", "silent"];
    one_of(
        fields,
        "missing_sanitize_list",
        &lists,
        "invalid missing_sanitize_list",
    )
}

fn delegation(fields: &Map<String, Value>) -> Result<(), &'static str> {
    crate::delegation_policy::family_mode(fields).map(|_| ())
}

/// Not a job: `memory insert` reads it.
fn memory_write(fields: &Map<String, Value>) -> Result<(), &'static str> {
    one_of(fields, "arguments", &["strict"], "invalid arguments")
}

/// Not a job: `mir loop` reads it.
fn plan_cursor(fields: &Map<String, Value>) -> Result<(), &'static str> {
    let sections = ["first", "first_open", "active", "marked"];
    one_of(fields, "section", &sections, "invalid section")
}

/// Not a job: `mir context pull` reads it.
fn context_pull(fields: &Map<String, Value>) -> Result<(), &'static str> {
    crate::mir_cli::context::limits::decode(fields).map(|_| ())
}

/// Not a job: `mir check docs` and `mir memory render` read it.
fn documents(fields: &Map<String, Value>) -> Result<(), &'static str> {
    crate::mir_cli::check_docs::decode(fields).map(|_| ())
}

/// The family lines and refusal details of a policy's bytes. An envelope error gives its reason
/// alone; otherwise each known family present, in table order, then unknown names, sorted.
fn check(bytes: &[u8]) -> (Vec<PolicyLine>, Vec<String>) {
    let names: Vec<String> = serde_json::from_slice::<BTreeMap<String, &RawValue>>(bytes)
        .map(|fields| fields.into_keys().collect())
        .unwrap_or_default();
    // A name the file does not hold selects no family, so only the envelope is checked.
    let probe = (1usize..)
        .map(|length| "_".repeat(length))
        .find(|name| !names.contains(name))
        .unwrap_or_default();
    if let Family::Invalid(reason) = read_family(Some(bytes), &probe, &[], |_| Ok(())) {
        return (Vec::new(), vec![reason.into()]);
    }
    let mut lines = Vec::new();
    let mut refusals = Vec::new();
    for (family, keys, rules) in FAMILIES {
        let state = match read_family(Some(bytes), family, keys, |fields| rules(&fields)) {
            Family::Absent => continue,
            Family::Valid(()) => "valid",
            Family::Invalid(reason) => {
                refusals.push(format!("{family}: {reason}"));
                "invalid"
            }
        };
        lines.push(PolicyLine {
            family: family.into(),
            state,
        });
    }
    // The jobs ignore a family they do not read.
    lines.extend(
        names
            .into_iter()
            .filter(|name| {
                name != "schema_version"
                    && FAMILIES.iter().all(|(family, ..)| *family != name.as_str())
            })
            .map(|family| PolicyLine {
                family,
                state: "unknown",
            }),
    );
    (lines, refusals)
}

/// The first reason the central jobs would decline this policy for, in the plan's refusal form:
/// the envelope's reason, else `<family>: <reason>` for the first invalid family in table order.
/// A parsed value holds no duplicate keys, so that reason never comes from here.
pub(crate) fn first_reason(policy: &Value) -> Option<String> {
    let bytes = serde_json::to_vec(policy).ok()?;
    check(&bytes).1.into_iter().next()
}

fn refuse(conversion: &mut Conversion, details: Vec<String>) {
    conversion
        .refusals
        .extend(details.into_iter().map(|detail| Refusal {
            code: "policy-invalid",
            path: Some(POLICY.into()),
            detail: Some(detail),
        }));
    conversion.state = "refused";
    conversion.operations.clear();
}

/// Lists the policy's families in the plan. An invalid file or family refuses the conversion and
/// clears its operations. Otherwise a served prompt-submit with the default command and no
/// wrapper after conversion is noted, because the plugin job is then silent.
pub(super) fn check_policy(target: &Path, plan: &mut InitPlan, conversion: &mut Conversion) {
    let bytes = match read_harness_object(target, "project-policy.json") {
        Ok(Some(bytes)) => bytes,
        Ok(None) => return,
        Err(reason) => {
            refuse(conversion, vec![reason.into()]);
            return;
        }
    };
    let (lines, refusals) = check(&bytes);
    plan.policy = lines;
    if !refusals.is_empty() {
        refuse(conversion, refusals);
        return;
    }
    let other_command = read_family(Some(&bytes), "prompt_submit", &["command"], |fields| {
        Ok(fields
            .get("command")
            .is_some_and(|command| command.as_str() != Some(WRAPPER)))
    });
    let declaration = conversion
        .operations
        .iter()
        .find(|operation| operation.op == "write" && operation.path == DECLARATION)
        .and_then(|operation| operation.bytes.clone())
        .or_else(|| read_file(target, Path::new(DECLARATION)).ok().flatten());
    let served = declaration
        .as_deref()
        .and_then(PluginDeclaration::parse)
        .is_some_and(|declaration| declaration.serves("prompt-submit"));
    let written = conversion
        .operations
        .iter()
        .any(|operation| operation.op == "write" && operation.path == WRAPPER);
    let absent = target
        .join(WRAPPER)
        .symlink_metadata()
        .is_err_and(|error| error.kind() == ErrorKind::NotFound);
    if conversion.state != "refused"
        && !matches!(other_command, Family::Valid(true))
        && served
        && absent
        && !written
    {
        conversion.add_note("prompt-submit-silent", WRAPPER);
    }
}

#[cfg(test)]
mod tests {
    use super::first_reason;
    use serde_json::json;

    #[test]
    fn first_reason_follows_the_table_and_the_job_order() {
        assert_eq!(first_reason(&json!({"schema_version": 1})), None);
        assert_eq!(
            first_reason(&json!({"schema_version": 1, "later": {"x": 1}})),
            None
        );
        assert_eq!(
            first_reason(&json!({"schema_version": 2})).as_deref(),
            Some("schema_version must be integer 1")
        );
        let policy = json!({
            "schema_version": 1,
            "merge_gate": {"mode": "on"},
            "stop_audit": {"review": "on", "stop_failure_directory": "a/../b"}
        });
        assert_eq!(
            first_reason(&policy).as_deref(),
            Some("stop_audit: invalid stop_failure_directory")
        );
    }
}
