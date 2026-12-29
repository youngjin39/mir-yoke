use handoff_packet::plugin_declaration::{PLUGIN_JOBS, SIDE_JOBS};
use handoff_packet::settings_catalog::render;
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};

const CATALOG: &str =
    "plugins/mir-lifecycle-hooks/skills/runtime-continuity/references/settings-catalog.json";

fn crate_dir() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn repo_file(path: &str) -> PathBuf {
    crate_dir().join("../..").join(path)
}

fn catalog() -> Value {
    serde_json::from_slice(&render()).unwrap()
}

fn rows(catalog: &Value, kinds: &[&str]) -> Vec<Value> {
    catalog["settings"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| kinds.contains(&row["kind"].as_str().unwrap()))
        .cloned()
        .collect()
}

fn text<'a>(row: &'a Value, member: &str) -> &'a str {
    row[member]
        .as_str()
        .unwrap_or_else(|| panic!("{row}: {member}"))
}

fn strings(value: &Value) -> Vec<&str> {
    value
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item.as_str().unwrap())
        .collect()
}

#[test]
fn shipped_catalog_matches_render() {
    let expected = render();
    let shipped = fs::read(repo_file(CATALOG)).unwrap_or_default();
    if shipped != expected {
        let out = crate_dir().join("target/settings-catalog.json");
        fs::create_dir_all(out.parent().unwrap()).unwrap();
        fs::write(&out, &expected).unwrap();
        panic!(
            "{CATALOG} differs from render(); the expected bytes are in {}",
            out.display()
        );
    }
    assert!(expected.ends_with(b"}\n"));
    assert_eq!(catalog()["schema"], "mir.settings-catalog@1");
}

#[test]
fn catalog_jobs_equal_plugin_and_side_jobs() {
    let catalog = catalog();
    let jobs = rows(&catalog, &["job", "side-job"]);
    let ids: Vec<&str> = jobs.iter().map(|row| text(row, "id")).collect();
    let expected: Vec<String> = PLUGIN_JOBS
        .iter()
        .chain(&SIDE_JOBS)
        .map(|job| format!("job:{job}"))
        .collect();
    assert_eq!(ids, expected);
    for row in &jobs {
        let job = &text(row, "id")["job:".len()..];
        let kind = if PLUGIN_JOBS.contains(&job) {
            "job"
        } else {
            "side-job"
        };
        assert_eq!(text(row, "kind"), kind, "{job}");
        assert!(!text(row, "event").is_empty(), "{job}");
        assert!(!text(row, "effect").is_empty(), "{job}");
        assert_eq!(text(row, "default"), "served", "{job}");
        assert_eq!(text(row, "set"), "except", "{job}");
    }
    assert_eq!(
        rows(&catalog, &["side-job"]).len(),
        SIDE_JOBS.len(),
        "every side job has a row"
    );
}

#[test]
fn catalog_events_match_hooks_json() {
    let hooks: Value = serde_json::from_slice(
        &fs::read(repo_file("plugins/mir-lifecycle-hooks/hooks/hooks.json")).unwrap(),
    )
    .unwrap();
    let catalog = catalog();
    for row in rows(&catalog, &["job", "side-job"]) {
        let job = &text(&row, "id")["job:".len()..];
        let form = format!("/bin/project-hooks\" plugin {job} )");
        let events: Vec<&str> = hooks["hooks"]
            .as_object()
            .unwrap()
            .iter()
            .filter(|(_, groups)| {
                groups.as_array().unwrap().iter().any(|group| {
                    group["hooks"].as_array().unwrap().iter().any(|hook| {
                        hook["command"]
                            .as_str()
                            .is_some_and(|command| command.contains(&form))
                    })
                })
            })
            .map(|(event, _)| event.as_str())
            .collect();
        // The plugin registers every central job; a side job's event is checked once it is
        // registered there.
        if PLUGIN_JOBS.contains(&job) || !events.is_empty() {
            assert_eq!(events, [text(&row, "event")], "{job}");
        }
    }
}

#[test]
fn catalog_policy_equals_plan_table() {
    // The plan's closed table is private; its family and key names are read from the source
    // in table order: each family name followed by its keys.
    let source = fs::read_to_string(crate_dir().join("src/init_plan/policy.rs")).unwrap();
    let start = source.find("const FAMILIES").unwrap();
    let end = start + source[start..].find("\n];").unwrap();
    let table: Vec<&str> = source[start..end].split('"').skip(1).step_by(2).collect();
    assert!(table.len() > 7, "{table:?}");
    let catalog = catalog();
    let mut sequence: Vec<String> = Vec::new();
    let mut families: Vec<String> = Vec::new();
    for row in rows(&catalog, &["policy"]) {
        let (family, key) = (text(&row, "family"), text(&row, "key"));
        assert_eq!(text(&row, "id"), format!("policy:{family}.{key}"));
        if families.last().map(String::as_str) != Some(family) {
            assert!(!families.iter().any(|seen| seen == family), "{family}");
            families.push(family.to_owned());
            sequence.push(family.to_owned());
        }
        sequence.push(key.to_owned());
    }
    assert_eq!(sequence, table);
}

#[test]
fn catalog_marks_guard_and_loosening_rows() {
    let catalog = catalog();
    for row in rows(&catalog, &["job", "side-job"]) {
        let agent = if text(&row, "id") == "job:pre-tool-use" {
            "never"
        } else {
            "confirm"
        };
        assert_eq!(text(&row, "agent"), agent, "{row}");
    }
    let mut loosening = Vec::new();
    for row in rows(&catalog, &["policy"]) {
        match row.get("loosens") {
            Some(loosens) => {
                assert_eq!(text(&row, "agent"), "confirm", "{row}");
                for value in strings(loosens) {
                    assert!(strings(&row["values"]).contains(&value), "{row}");
                    loosening.push(format!("{}={value}", &text(&row, "id")["policy:".len()..]));
                }
            }
            None => assert_eq!(text(&row, "agent"), "apply", "{row}"),
        }
    }
    assert_eq!(
        loosening,
        [
            "stop_audit.review=off",
            "pre_compact.handoff=preserve",
            "merge_gate.mode=off",
            "merge_gate.missing_sanitize_list=silent",
            "delegation.mode=force_claude",
            "delegation.mode=select",
            "delegation.mode=per_project",
            "delegation.mode=unrestricted",
            "delegation.mode=user_command_priority",
            "context_pull.facts=all",
            "closing_check.mode=off"
        ]
    );
    // Every row's class, counted: 19 apply, 20 confirm, 2 never.
    let all = rows(&catalog, &["job", "side-job", "policy", "deny-list"]);
    assert_eq!(
        all.len(),
        catalog["settings"].as_array().unwrap().len(),
        "every row kind is counted"
    );
    let count = |class: &str| all.iter().filter(|row| text(row, "agent") == class).count();
    assert_eq!(
        (count("apply"), count("confirm"), count("never")),
        (19, 20, 2)
    );
    let deny = rows(&catalog, &["deny-list"]);
    let marks: Vec<(&str, &str)> = deny
        .iter()
        .map(|row| (text(row, "id"), text(row, "agent")))
        .collect();
    assert_eq!(
        marks,
        [
            ("deny-list:add-row", "confirm"),
            ("deny-list:remove-or-downgrade", "never")
        ]
    );
    // The row form the guard reads, checked against its source text.
    assert_eq!(
        strings(&deny[0]["fields"]),
        ["id", "pattern", "severity", "reason"]
    );
    assert_eq!(strings(&deny[0]["severity"]), ["block", "warn", "suggest"]);
    let guard = fs::read_to_string(crate_dir().join("src/pre_tool_use.rs")).unwrap();
    for needle in [
        "\"id:\"",
        "[\"pattern:\", \"severity:\", \"reason:\"]",
        "\"block\" =>",
        "\"warn\" =>",
        "\"suggest\" =>",
    ] {
        assert!(guard.contains(needle), "{needle}");
    }
}

#[test]
fn catalog_has_no_host_path_or_repo_name() {
    let bytes = render();
    assert!(bytes.is_ascii());
    let rendered = String::from_utf8(bytes).unwrap();
    // Split so that the repository's own public-surface scan does not match this file.
    for needle in [
        concat!("/", "Users/"),
        concat!("/", "home/"),
        concat!("/", "Volumes/"),
        "/tmp/",
        ":\\",
        "~/",
        "file:",
    ] {
        assert!(!rendered.contains(needle), "{needle}");
    }
    let catalog = catalog();
    let files = catalog["files"].as_object().unwrap();
    let mut names: Vec<&str> = files.keys().map(String::as_str).collect();
    names.sort_unstable();
    assert_eq!(names, ["deny_list", "jobs", "policy", "requests"]);
    for path in files.values().map(|path| path.as_str().unwrap()) {
        assert!(
            path.starts_with("harness/") || path.starts_with(".ai-harness/"),
            "{path}"
        );
    }
    // Every value is generic: no string starts at a root or a home, and no row names a
    // repository other than through these project-relative files.
    let mut pending = vec![&catalog];
    while let Some(value) = pending.pop() {
        match value {
            Value::String(item) => assert!(!item.starts_with(['/', '~']), "{item}"),
            Value::Array(items) => pending.extend(items),
            Value::Object(members) => pending.extend(members.values()),
            _ => {}
        }
    }
}

#[test]
fn the_strict_insert_is_off_and_an_agent_may_apply_it() {
    let rows = rows(&catalog(), &["policy"]);
    let row = rows.iter().find(|row| row["family"] == "memory_write");
    let row = row.expect("no row for memory_write");
    assert_eq!(row["key"], "arguments");
    assert_eq!(row["values"], serde_json::json!(["strict"]));
    assert_eq!(row["default"], Value::Null);
    assert_eq!(row["loosens"], Value::Null);
    assert_eq!(row["agent"], "apply");
}

#[test]
fn the_limits_of_a_pull_are_unset_and_an_agent_may_apply_them() {
    let rows = rows(&catalog(), &["policy"]);
    let rows = rows.iter().filter(|row| row["family"] == "context_pull");
    let rows: Vec<_> = rows
        .map(|row| serde_json::json!([row["key"], row["values"], row["default"], row["agent"]]))
        .collect();
    let wanted = serde_json::json!([
        ["max_query_bytes", "count", null, "apply"],
        ["max_results", "count", null, "apply"],
        ["max_answer_bytes", "count", null, "apply"],
        [
            "fail_when_only_outdated",
            ["false", "true"],
            "false",
            "apply"
        ],
        ["facts", ["all", "linked_documents"], "all", "confirm"]
    ]);
    assert_eq!(Value::Array(rows), wanted);
}

#[test]
fn the_document_lists_are_unset_and_an_agent_may_apply_them() {
    let rows = rows(&catalog(), &["policy"]);
    let rows = rows.iter().filter(|row| row["family"] == "documents");
    let rows: Vec<_> = rows
        .map(|row| serde_json::json!([row["key"], row["values"], row["default"], row["agent"]]))
        .collect();
    let wanted = serde_json::json!([
        ["check_paths", "paths", null, "apply"],
        ["memory_map_exclude", "paths", null, "apply"]
    ]);
    assert_eq!(Value::Array(rows), wanted);
}
