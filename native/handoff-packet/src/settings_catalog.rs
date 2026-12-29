//! The settings catalogue shipped beside the runtime-continuity skill: each setting a repository
//! can choose for the central jobs, with the class an agent follows for it. `apply`: write it
//! after the person asks. `confirm`: show the exact line and write it after the person says yes.
//! `never`: record a request instead of writing. Job names come from the declaration's tables;
//! events, defaults, values, effects and classes are written here and checked by tests.

use crate::plugin_declaration::{PLUGIN_JOBS, SIDE_JOBS};
use serde_json::Value;

/// The guard job; excepting it is never automated.
const GUARD: &str = "pre-tool-use";

/// `job|event|effect` for each central and side job.
const JOBS: [&str; 13] = [
    "pre-compact|PreCompact|Refreshes the session handoff before compaction.",
    "post-compact|PostCompact|Checks the handoff snapshot after compaction.",
    "compact-resume|SessionStart|Gives the resumed session its handoff after compaction.",
    "stop-audit|Stop|Writes a record when a turn stops and may start the stop review.",
    "stop-failure-audit|StopFailure|Writes a record when a turn fails (Claude Code only).",
    "prompt-submit|UserPromptSubmit|Adds a context retrieval advisory to a prompt.",
    "session-end|SessionEnd|Refreshes the session handoff when a session ends.",
    "post-edit-check|PostToolUse|Advises on credentials and debug lines in edited files.",
    "post-edit-memory-sync|PostToolUse|Indexes edited files into the repository memory.",
    "pre-tool-use|PreToolUse|The guard: checks commands and file writes, with the deny-list.",
    "session-start|SessionStart|Adds the repository memory block when a session starts.",
    "pre-merge-gate|PreToolUse|Gates merge commands run through Bash.",
    "closing-check|Stop|Goes on once after many changed files, to compare documents, memory and checks with them.",
];

/// `family|key|values|default|loosens|effect`, in the plan's policy table order. `values` is
/// `path`, `paths` (a JSON list), `count` (a whole number of at least 1, as a string), `number` (a
/// JSON number) or a comma list; each value in `loosens`, also a comma list, switches a check off.
const POLICY: [&str; 26] = [
    "stop_audit|stop_directory|path|tasks/sessions||Directory for Stop records.",
    "stop_audit|stop_failure_directory|path|tasks/sessions||Directory for StopFailure records.",
    "stop_audit|assistant_record|snippet,none,chars,length_sha256|snippet||What a Stop record keeps of the last assistant message.",
    "stop_audit|non_object|skip,record|skip||With record, input that is not a JSON object is recorded.",
    "stop_audit|review|environment,off|environment|off|With off the stop review never starts.",
    "prompt_submit|command|scripts/mir.sh,uv run mir|scripts/mir.sh||The command the retrieval advisory names.",
    // Without a recovery file, preserve also makes PostCompact skip its snapshot check.
    "pre_compact|handoff|refresh,preserve|refresh|preserve|With preserve, PreCompact never changes the handoff.",
    "pre_compact|recovery_file|path|||File PreCompact replaces with the snapshot; needs handoff preserve.",
    "session_end|handoff|refresh,preserve|refresh||With preserve, SessionEnd never changes the handoff.",
    "post_edit_check|credential_detail|first_three,presence|first_three||With presence, the credential advisory omits line numbers.",
    "post_edit_memory_sync|scope|native,adr_markdown|native||With adr_markdown, only docs/decisions/adr- Markdown is synced.",
    "post_edit_memory_sync|fact_scope|off,adr_markdown,decisions_markdown|off||Edited decision records that also become facts: docs/decisions/adr- Markdown or all of docs/decisions/.",
    "merge_gate|mode|off,pr_gate|off|off|With pr_gate the merge gate runs; off switches it off.",
    "merge_gate|missing_sanitize_list|warn,silent|warn|silent|With silent, a missing restricted-string list is not reported.",
    "delegation|mode|force_codex,force_claude,select,per_project,unrestricted,user_command_priority||force_claude,select,per_project,unrestricted,user_command_priority|This repository's own delegation mode; without it the account-wide one applies. Only force_codex blocks Claude sub-agents.",
    "memory_write|arguments|strict|||With strict, memory insert refuses what memory replace refuses: a subject or predicate that is not canonical, a blank object or one above 65536 bytes.",
    "plan_cursor|section|first,first_open,active,marked|first||The section of tasks/plan.md that mir loop reads: the first one, with first_open the first one with an open step, with active the first one whose heading is Active, alone or with a blank and an em dash behind it, or with marked the first one with an open step whose heading holds the word ACTIVE or IN_PROGRESS, else as first_open.",
    "context_pull|max_query_bytes|count|||The longest query in bytes that context pull takes; it refuses a longer one. Without it there is no limit. A count is a string like every value.",
    "context_pull|max_results|count|||The largest --k that context pull takes; it refuses a larger one, and without --k it gives no more than this. No --k above 50 is taken in any project.",
    "context_pull|max_answer_bytes|count|||The longest answer of context pull in bytes: it ends after the last whole hit that fits and says how many it left out. Without it there is no limit.",
    "context_pull|fail_when_only_outdated|false,true|false||With true, context pull ends with exit 1 when every hit is outdated.",
    "context_pull|facts|all,linked_documents|all|all|With linked_documents, context pull shows only facts that the store links to an indexed document, so facts of a private ledger in the same store stay out. memory query is not a pull and still finds every fact.",
    "documents|check_paths|paths|||Further documents in which mir check docs looks for paths that do not exist, code spans included.",
    "documents|memory_map_exclude|paths|||Documents that mir memory render leaves out of the memory map, by the start of their path; mir check docs compares with the same list.",
    "closing_check|mode|continue,notice,off|continue|off|What happens at the end of a turn after which many files differ from the last check: the session goes on once, the person sees a notice, or nothing. Without a value the account file decides.",
    "closing_check|files|number|10||From how many changed files on, 1 to 10000. Without a value the account file decides.",
];

/// What adding a deny-list row, and removing or downgrading one, does.
const ADD_ROW: &str = "Adds a guard row; a bad POSIX ERE pattern blocks every guarded call.";
const REMOVE_ROW: &str = "Removing a row or lowering its severity weakens the guard.";

/// The `|`-separated fields of a table line; missing ones are empty.
fn fields<const N: usize>(line: &'static str) -> [&'static str; N] {
    let mut parts = line.split('|');
    std::array::from_fn(|_| parts.next().unwrap_or(""))
}

/// An empty field is left out of its row.
fn text(field: &str) -> Value {
    if field.is_empty() {
        Value::Null
    } else {
        field.into()
    }
}

/// One JSON object with the given members in this order; `null` members are left out.
fn row(members: &[(&str, Value)]) -> String {
    let members: Vec<String> = members
        .iter()
        .filter(|(_, value)| !value.is_null())
        .map(|(name, value)| format!("{}:{value}", Value::from(*name)))
        .collect();
    format!("{{{}}}", members.join(","))
}

/// The catalogue's bytes: one settings row per line, jobs first, then policy keys, then the
/// deny-list. `references/settings-catalog.json` holds exactly these bytes.
pub fn render() -> Vec<u8> {
    let mut rows = Vec::new();
    for job in PLUGIN_JOBS.into_iter().chain(SIDE_JOBS) {
        let [_, event, effect] = JOBS
            .into_iter()
            .map(fields::<3>)
            .find(|[name, ..]| *name == job)
            .unwrap_or_default();
        let kind = if PLUGIN_JOBS.contains(&job) {
            "job"
        } else {
            "side-job"
        };
        let agent = if job == GUARD { "never" } else { "confirm" };
        rows.push(row(&[
            ("id", format!("job:{job}").into()),
            ("kind", kind.into()),
            ("event", text(event)),
            ("default", "served".into()),
            ("set", "except".into()),
            ("agent", agent.into()),
            ("effect", text(effect)),
        ]));
    }
    for line in POLICY {
        let [family, key, values, default, loosens, effect] = fields::<6>(line);
        // The default is written as the policy file takes it.
        let default = match default.parse::<u32>() {
            Ok(number) if values == "number" => number.into(),
            _ => text(default),
        };
        let values = match values {
            "path" | "paths" | "count" | "number" => Value::from(values),
            _ => Value::from(values.split(',').collect::<Vec<_>>()),
        };
        let (loosens, agent) = match loosens {
            "" => (Value::Null, "apply"),
            values => (
                Value::from(values.split(',').collect::<Vec<_>>()),
                "confirm",
            ),
        };
        rows.push(row(&[
            ("id", format!("policy:{family}.{key}").into()),
            ("kind", "policy".into()),
            ("family", family.into()),
            ("key", key.into()),
            ("values", values),
            ("default", default),
            ("loosens", loosens),
            ("agent", agent.into()),
            ("effect", text(effect)),
        ]));
    }
    rows.push(row(&[
        ("id", "deny-list:add-row".into()),
        ("kind", "deny-list".into()),
        ("fields", vec!["id", "pattern", "severity", "reason"].into()),
        ("severity", vec!["block", "warn", "suggest"].into()),
        ("agent", "confirm".into()),
        ("effect", text(ADD_ROW)),
    ]));
    rows.push(row(&[
        ("id", "deny-list:remove-or-downgrade".into()),
        ("kind", "deny-list".into()),
        ("agent", "never".into()),
        ("effect", text(REMOVE_ROW)),
    ]));
    let files = row(&[
        ("jobs", "harness/project-hooks.json".into()),
        ("policy", "harness/project-policy.json".into()),
        ("deny_list", ".ai-harness/deny-list.yaml".into()),
        ("requests", "harness/requests.jsonl".into()),
    ]);
    let not_selectable = Value::from(vec!["plugins and skills (account scope)"]);
    format!(
        "{{\"schema\":\"mir.settings-catalog@1\",\n \"files\":{files},\n \"settings\":[\n  {}],\n \"not_selectable\":{not_selectable}}}\n",
        rows.join(",\n  ")
    )
    .into_bytes()
}

#[cfg(test)]
mod tests {
    use super::render;
    use crate::init_plan::policy::first_reason;
    use serde_json::{Value, json};

    /// A minimal valid policy holding one key; `recovery_file` is allowed only with
    /// `handoff: preserve`.
    fn policy(family: &str, key: &str, value: Value) -> Value {
        let mut fields = json!({ key: value });
        if key == "recovery_file" {
            fields["handoff"] = json!("preserve");
        }
        json!({"schema_version": 1, family: fields})
    }

    #[test]
    fn catalog_policy_values_are_accepted_and_others_refused() {
        let catalog: Value = serde_json::from_slice(&render()).unwrap();
        let rows: Vec<&Value> = catalog["settings"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["kind"] == "policy")
            .collect();
        assert_eq!(rows.len(), 26);
        for row in rows {
            let family = row["family"].as_str().unwrap();
            let key = row["key"].as_str().unwrap();
            if row["values"] == "number" {
                for (value, valid) in [
                    (row["default"].clone(), true),
                    (json!(1), true),
                    (json!(0), false),
                    (json!("10"), false),
                ] {
                    let reason = (!valid).then(|| format!("{family}: invalid {key}"));
                    let answer = first_reason(&policy(family, key, value.clone()));
                    assert_eq!(answer, reason, "{family}.{key}: {value}");
                }
                continue;
            }
            let list = row["values"] == "paths";
            let path = list || row["values"] == "path";
            // A family takes a list or one text, never the other form.
            let written = |value: &str, list: bool| {
                if list { json!([value]) } else { json!(value) }
            };
            let mut accepted: Vec<&str> = if path {
                vec!["audit/records"]
            } else if row["values"] == "count" {
                vec!["1", "2048"]
            } else {
                let values = row["values"].as_array().unwrap();
                values.iter().map(|value| value.as_str().unwrap()).collect()
            };
            assert!(!accepted.is_empty(), "{family}.{key}");
            if let Some(default) = row["default"].as_str() {
                assert!(path || accepted.contains(&default), "{family}.{key}");
                accepted.push(default);
            }
            for value in accepted {
                assert_eq!(
                    first_reason(&policy(family, key, written(value, list))),
                    None,
                    "{family}.{key}: {value}"
                );
            }
            let made_up = if path { "audit/../records" } else { "made-up" };
            for wrong in [written(made_up, list), written("audit/records", !list)] {
                assert_eq!(
                    first_reason(&policy(family, key, wrong.clone())),
                    Some(format!("{family}: invalid {key}")),
                    "{family}.{key}: {wrong}"
                );
            }
        }
    }
}
