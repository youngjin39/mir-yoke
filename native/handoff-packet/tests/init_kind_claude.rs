#[path = "../src/digest.rs"]
mod digest;

use handoff_packet::init_plan::{
    ConversionOperation, InitPlan, apply_conversion, plan_for_host, plan_for_kind, plan_with,
};
use handoff_packet::repo_kind::{self, RepoKind};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

const SETTINGS: &str = ".claude/settings.json";
const DECLARATION: &str = "harness/project-hooks.json";
const RECORD: &str = "harness/project-kind.json";
const IGNORE: &str = ".gitignore";
const RENDERER: &str = "scripts/render-hook-configs.py";
const CENTRAL: &[u8] =
    include_bytes!("../../../recipes/project-agent-kit/central/harness/project-hooks.json");
const MARKETPLACE: &str = include_str!("../../../.claude-plugin/marketplace.json");
// A test-only kind; it goes through the shipped validator and the planner the binary calls.
const TRIAL: &[u8] = br#"{"schema_version":1,"id":"trial","label":"Trial","capability_profile":"code_app","plugins":["mir-code","mir-core","mir-lifecycle-hooks"],"mcp_tools_off":[],"except":[],"policy":{}}"#;
// One registration the conversion removes: the stop job in its rendered Claude form.
const STOP_REGISTRATION: &str = r#"{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"bash \"${CLAUDE_PROJECT_DIR}/.claude/hooks/mir-stop.sh\"","timeout":30}]}]},"projectSetting":"keep"}"#;

fn write(root: &Path, path: &str, bytes: impl AsRef<[u8]>) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

fn read(target: &Path, path: &str) -> String {
    fs::read_to_string(target.join(path)).unwrap()
}

fn unadopted() -> (TempDir, PathBuf) {
    let tree = tempfile::tempdir().unwrap();
    let target = tree.path().join("target");
    fs::create_dir_all(target.join(".git")).unwrap();
    (tree, target)
}

/// A repository that already holds the central declaration and plans as converted.
fn declared() -> (TempDir, PathBuf) {
    let (tree, target) = unadopted();
    write(&target, DECLARATION, CENTRAL);
    write(&target, IGNORE, ".mir/\n");
    let plan = plan_for_host(&target, None, &[], false);
    assert_eq!(state(&plan), "converted", "{}", plan.render_text());
    (tree, target)
}

fn trial() -> RepoKind {
    repo_kind::validate("trial", TRIAL).unwrap()
}

fn plan(target: &Path) -> InitPlan {
    plan_for_kind(target, None, &[], Some(&trial()), false)
}

fn state(plan: &InitPlan) -> &'static str {
    plan.conversion().unwrap().state
}

fn operations(plan: &InitPlan) -> Vec<(&'static str, &'static str)> {
    let conversion = plan.conversion().unwrap();
    (conversion.operations.iter())
        .map(|operation| (operation.op, operation.path))
        .collect()
}

fn apply(target: &Path, plan: &InitPlan) -> usize {
    let applied = apply_conversion(target, plan.conversion().unwrap()).unwrap();
    let after = plan_for_host(target, None, &[], false);
    assert_eq!(state(&after), "converted", "{}", after.render_text());
    applied
}

/// Every shipped plugin's key, from the shipped marketplace, with the trial kind's value.
fn switches() -> Vec<(String, bool)> {
    let shipped: Value = serde_json::from_str(MARKETPLACE).unwrap();
    let marketplace = shipped["name"].as_str().unwrap();
    let kind = trial();
    let switches: Vec<_> = (shipped["plugins"].as_array().unwrap().iter())
        .map(|plugin| plugin["name"].as_str().unwrap())
        .map(|name| {
            let on = kind.plugins.iter().any(|plugin| plugin == name);
            (format!("{name}@{marketplace}"), on)
        })
        .collect();
    assert!(switches.iter().any(|(_, on)| *on) && switches.iter().any(|(_, on)| !*on));
    switches
}

fn key(plugin: &str) -> String {
    let (key, _) = switches()
        .into_iter()
        .find(|(key, _)| key.starts_with(&format!("{plugin}@")))
        .unwrap();
    key
}

fn enabled(switches: &[(String, bool)]) -> Value {
    Value::Object(
        (switches.iter())
            .map(|(key, on)| (key.clone(), Value::from(*on)))
            .collect(),
    )
}

/// The `kind-default` line of a write of these switches.
fn default_line(switches: &[(String, bool)]) -> String {
    let summary: Vec<_> = (switches.iter())
        .map(|(key, on)| format!("{key}={on}"))
        .collect();
    format!(
        "kind-default: {SETTINGS} enabledPlugins {}\n",
        summary.join(",")
    )
}

fn kind_json(plan: &InitPlan) -> Value {
    serde_json::to_value(plan).unwrap()["kind"].clone()
}

/// Where `operation` stands in `operations`; it must be there.
fn position(operations: &[(&str, &str)], operation: (&str, &str)) -> usize {
    (operations.iter())
        .position(|planned| *planned == operation)
        .unwrap_or_else(|| panic!("{operation:?} not in {operations:?}"))
}

/// The tree's settings file holding exactly every switch, as a new file.
fn fresh_settings() -> String {
    let lines: Vec<_> = (switches().iter())
        .map(|(key, on)| format!("\n    \"{key}\": {on}"))
        .collect();
    format!(
        "{{\n  \"enabledPlugins\": {{{}\n  }}\n}}\n",
        lines.join(",")
    )
}

/// The refusals' codes and paths.
fn refusals(plan: &InitPlan) -> Value {
    serde_json::to_value(&plan.conversion().unwrap().refusals).unwrap()
}

#[test]
fn enabled_plugins_inserted_when_absent() {
    let (_tree, target) = unadopted();
    let before = "{\n  \"permissions\": {\n    \"allow\": [\"Bash(ls)\"]\n  }\n}\n";
    write(&target, SETTINGS, before);
    let planned = plan(&target);
    let text = planned.render_text();
    assert!(text.contains(&default_line(&switches())), "{text}");
    assert_eq!(
        operations(&planned),
        [
            ("mkdir", "harness"),
            ("write", RECORD),
            ("write", SETTINGS),
            ("mkdir", ".codex"),
            ("write", ".codex/config.toml"),
            ("write", DECLARATION),
            ("write", IGNORE),
        ]
    );
    assert_eq!(apply(&target, &planned), 7);
    let lines: Vec<_> = (switches().iter())
        .map(|(key, on)| format!("\n    \"{key}\": {on}"))
        .collect();
    let expected = format!(
        "{{\n  \"enabledPlugins\": {{{}\n  }},{}",
        lines.join(","),
        &before[1..]
    );
    assert_eq!(read(&target, SETTINGS), expected);
    let settings: Value = serde_json::from_str(&read(&target, SETTINGS)).unwrap();
    assert_eq!(settings["enabledPlugins"], enabled(&switches()));
    assert_eq!(settings["permissions"], json!({"allow": ["Bash(ls)"]}));
}

#[test]
fn existing_entry_kept() {
    let (_tree, target) = unadopted();
    let code = key("mir-code");
    // The kind turns this plugin on; the repository's own `false` stays.
    write(
        &target,
        SETTINGS,
        format!("{{\"enabledPlugins\": {{\"{code}\": false, \"other@elsewhere\": true}}}}\n"),
    );
    let planned = plan(&target);
    let label = format!("{SETTINGS} enabledPlugins.{code}");
    let text = planned.render_text();
    assert!(
        text.contains(&format!("kind-skipped: {label} exists\n")),
        "{text}"
    );
    let absent: Vec<_> = switches()
        .into_iter()
        .filter(|(key, _)| *key != code)
        .collect();
    assert!(text.contains(&default_line(&absent)), "{text}");
    assert_eq!(kind_json(&planned)["skipped"], json!([label]));
    apply(&target, &planned);
    let after = read(&target, SETTINGS);
    assert_eq!(after.matches(&format!("\"{code}\"")).count(), 1, "{after}");
    let settings: Value = serde_json::from_str(&after).unwrap();
    let mut expected = enabled(&absent);
    expected[&code] = json!(false);
    expected["other@elsewhere"] = json!(true);
    assert_eq!(settings["enabledPlugins"], expected);

    // Every key present: no write of the settings file at all.
    let (_tree, target) = unadopted();
    let all = enabled(
        &switches()
            .into_iter()
            .map(|(key, _)| (key, false))
            .collect::<Vec<_>>(),
    );
    write(
        &target,
        SETTINGS,
        json!({"enabledPlugins": all}).to_string(),
    );
    let planned = plan(&target);
    assert!(!operations(&planned).contains(&("write", SETTINGS)));
    assert!(!planned.render_text().contains("kind-default: .claude"));
    assert_eq!(
        kind_json(&planned)["skipped"].as_array().unwrap().len(),
        switches().len()
    );
}

#[test]
fn composes_with_registration_removal() {
    let fixture = || {
        let (tree, target) = unadopted();
        write(&target, SETTINGS, STOP_REGISTRATION);
        (tree, target)
    };
    // The twin converts without a kind: the registration editor's own result.
    let (_twin_tree, twin) = fixture();
    let twin_plan = plan_for_host(&twin, None, &[], false);
    assert!(operations(&twin_plan).contains(&("write", SETTINGS)));
    apply(&twin, &twin_plan);
    let removed = read(&twin, SETTINGS);
    assert!(!removed.contains("mir-stop.sh"), "{removed}");

    let (_tree, target) = fixture();
    let planned = plan(&target);
    let writes = operations(&planned)
        .into_iter()
        .filter(|operation| *operation == ("write", SETTINGS))
        .count();
    assert_eq!(writes, 2, "{}", planned.render_text());
    // The switches go before the declaration and keep the registration; the conversion's edit
    // stays after it, chained on the first write's bytes.
    let ops = operations(&planned);
    let first = position(&ops, ("write", SETTINGS));
    let declaration = position(&ops, ("write", DECLARATION));
    let second = first + 1 + position(&ops[first + 1..], ("write", SETTINGS));
    assert!(first < declaration && declaration < second, "{ops:?}");
    let conversion = planned.conversion().unwrap();
    let bytes = |index: usize| {
        String::from_utf8(conversion.operations[index].bytes.clone().unwrap()).unwrap()
    };
    let switched = bytes(first);
    assert!(switched.ends_with(&STOP_REGISTRATION[1..]), "{switched}");
    assert!(switched.contains("mir-stop.sh"), "{switched}");
    assert!(!bytes(second).contains("mir-stop.sh"));
    apply(&target, &planned);
    let after = read(&target, SETTINGS);
    // The members are inserted after the opening brace of the edited bytes.
    assert!(after.starts_with("{\"enabledPlugins\":{"), "{after}");
    assert!(after.ends_with(&removed[1..]), "{after}");
    let mut settings: Value = serde_json::from_str(&after).unwrap();
    assert_eq!(settings["enabledPlugins"], enabled(&switches()));
    settings.as_object_mut().unwrap().remove("enabledPlugins");
    assert_eq!(settings, serde_json::from_str::<Value>(&removed).unwrap());
}

#[test]
fn renderer_present_refuses() {
    let (tree, target) = unadopted();
    write(&target, RENDERER, "# synthetic renderer\n");
    // Without a kind the same tree converts.
    assert_eq!(
        state(&plan_for_host(&target, None, &[], false)),
        "convertible"
    );
    let planned = plan(&target);
    let conversion = planned.conversion().unwrap();
    assert_eq!(conversion.state, "refused");
    assert!(conversion.operations.is_empty());
    assert_eq!(
        serde_json::to_value(&conversion.refusals).unwrap(),
        json!([{"code": "kind-settings-rendered", "path": SETTINGS}])
    );
    let text = planned.render_text();
    assert!(
        text.ends_with(
            "conversion: refused\nrefusal: kind-settings-rendered .claude/settings.json\n"
        ),
        "{text}"
    );
    assert!(!target.join(RECORD).exists() && !target.join(".claude").exists());
    drop(tree);

    // A repository with a declaration only records its kind, renderer or not.
    let (_tree, target) = declared();
    write(&target, RENDERER, "# synthetic renderer\n");
    let planned = plan(&target);
    assert_eq!(state(&planned), "convertible", "{}", planned.render_text());
    assert_eq!(operations(&planned), [("write", RECORD)]);
}

#[test]
fn settings_file_created_when_absent() {
    let (_tree, target) = unadopted();
    let planned = plan(&target);
    // The switches go before the declaration: a rerun after the declaration write would only
    // record.
    assert_eq!(
        operations(&planned),
        [
            ("mkdir", "harness"),
            ("write", RECORD),
            ("mkdir", ".claude"),
            ("write", SETTINGS),
            ("mkdir", ".codex"),
            ("write", ".codex/config.toml"),
            ("write", DECLARATION),
            ("write", IGNORE),
        ]
    );
    assert!(planned.render_text().contains(&default_line(&switches())));
    assert_eq!(apply(&target, &planned), 8);
    let lines: Vec<_> = (switches().iter())
        .map(|(key, on)| format!("\n    \"{key}\": {on}"))
        .collect();
    assert_eq!(
        read(&target, SETTINGS),
        format!(
            "{{\n  \"enabledPlugins\": {{{}\n  }}\n}}\n",
            lines.join(",")
        )
    );
}

#[test]
fn record_only_step_writes_no_switch() {
    let (_tree, target) = declared();
    let settings = "{\"permissions\": {}}\n";
    write(&target, SETTINGS, settings);
    let planned = plan(&target);
    let text = planned.render_text();
    assert!(
        text.contains(concat!(
            "kind-skipped: harness/project-hooks.json exists\n",
            "kind-skipped: .claude/settings.json exists\n",
            "conversion: convertible\n",
        )),
        "{text}"
    );
    assert!(!text.contains("kind-default"), "{text}");
    assert_eq!(operations(&planned), [("write", RECORD)]);
    assert_eq!(apply(&target, &planned), 1);
    assert_eq!(read(&target, SETTINGS), settings);

    // Without a settings file nothing about it is listed or created.
    let (_tree, target) = declared();
    let planned = plan(&target);
    assert!(!planned.render_text().contains(".claude"));
    assert_eq!(operations(&planned), [("write", RECORD)]);
    apply(&target, &planned);
    assert!(!target.join(".claude").exists());
}

#[test]
fn other_members_keep_their_bytes() {
    // Tabs, CRLF, a `1.0` and no final newline: a re-serializer would change each of them.
    let (_tree, target) = unadopted();
    let before = "{\r\n\t\"a\": 1.0,\r\n\t\"enabledPlugins\": {\r\n\t\t\"x@y\": true\r\n\t},\r\n\t\"z\": [1,2]\r\n}";
    write(&target, SETTINGS, before);
    let planned = plan(&target);
    apply(&target, &planned);
    let at = before.find("\"enabledPlugins\": {").unwrap() + "\"enabledPlugins\": {".len();
    let inserted: String = (switches().iter())
        .map(|(key, on)| format!("\r\n\t\t\"{key}\": {on},"))
        .collect();
    assert_eq!(
        read(&target, SETTINGS),
        format!("{}{inserted}{}", &before[..at], &before[at..])
    );

    // A new member in a one-line document keeps every byte around it.
    let (_tree, target) = unadopted();
    let before = "{\t\"a\":1.0}";
    write(&target, SETTINGS, before);
    let planned = plan(&target);
    apply(&target, &planned);
    let after = read(&target, SETTINGS);
    assert!(after.starts_with("{\t\"enabledPlugins\":{"), "{after}");
    assert!(after.ends_with("},\t\"a\":1.0}"), "{after}");
    let settings: Value = serde_json::from_str(&after).unwrap();
    assert_eq!(settings["enabledPlugins"], enabled(&switches()));
}

const KIT: &str = "harness/project-agent-kit.json";
const FORM3: &[u8] = include_bytes!("fixtures/kit-record/form3.json");
const STOCK_WRAPPER: &str = include_str!("../../../templates/common-harness/scripts/mir.sh");
const COMPACT: [&str; 3] = ["pre-compact", "post-compact", "compact-resume"];

fn copy_tree(source: &Path, target: &Path) {
    fs::create_dir_all(target).unwrap();
    for entry in source.read_dir().unwrap() {
        let entry = entry.unwrap();
        let path = target.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &path);
        } else {
            fs::copy(entry.path(), path).unwrap();
        }
    }
}

/// A stock Kit copy, built as the conversion tests build it.
fn stock() -> (TempDir, PathBuf) {
    let (tree, target) = unadopted();
    let crate_root = Path::new(env!("CARGO_MANIFEST_DIR"));
    copy_tree(&crate_root.join("../../templates/common-harness"), &target);
    copy_tree(&crate_root.join("tests/fixtures/kit-stock"), &target);
    write(&target, KIT, FORM3);
    (tree, target)
}

#[test]
fn stock_kit_conversion_with_kind_writes_fresh_settings() {
    let (_tree, target) = stock();
    let rendered = fs::read(target.join(SETTINGS)).unwrap();
    // Without a kind the conversion deletes the renderer and the rendered file.
    let without = operations(&plan_for_host(&target, None, &[], true));
    for operation in [
        ("delete", RENDERER),
        ("delete", SETTINGS),
        ("prune", ".claude"),
    ] {
        assert!(without.contains(&operation), "{without:?}");
    }
    let planned = plan_for_kind(&target, None, &[], Some(&trial()), true);
    assert_eq!(state(&planned), "convertible", "{}", planned.render_text());
    let with = operations(&planned);
    assert!(with.contains(&("delete", RENDERER)), "{with:?}");
    assert!(!with.contains(&("delete", SETTINGS)), "{with:?}");
    assert!(!with.contains(&("prune", ".claude")), "{with:?}");
    let writes = with
        .iter()
        .filter(|operation| **operation == ("write", SETTINGS));
    assert_eq!(writes.count(), 1, "{with:?}");
    // The write moves from where the delete stood to right after the record, ahead of the
    // declaration: a rerun after the declaration write only records.
    assert_eq!(
        position(&with, ("write", SETTINGS)),
        position(&with, ("write", RECORD)) + 1,
        "{with:?}"
    );
    assert!(
        position(&with, ("write", SETTINGS)) < position(&with, ("write", DECLARATION)),
        "{with:?}"
    );
    assert!(planned.render_text().contains(&default_line(&switches())));

    apply(&target, &planned);
    let fresh = fresh_settings();
    assert_eq!(read(&target, SETTINGS), fresh);
    assert_ne!(fresh.as_bytes(), rendered);
    assert!(!target.join(RENDERER).exists());
    let after = plan_for_host(&target, None, &[], false);
    assert_eq!(state(&after), "converted", "{}", after.render_text());
    assert_eq!(
        kind_json(&after),
        json!({"id": "trial", "state": "recorded"})
    );
}

#[test]
fn renderer_kept_by_partial_kit_still_refuses() {
    // A partial Kit: project variants of two compact copies and a wrapper rendered from the
    // record's revision; its route keeps the renderer.
    let (_tree, target) = stock();
    let record: Value = serde_json::from_slice(FORM3).unwrap();
    let revision = record["provider"]["revision"].as_str().unwrap();
    write(
        &target,
        "scripts/mir.sh",
        STOCK_WRAPPER.replace("{{MIR_YOKE_REVISION}}", revision),
    );
    for path in [
        ".claude/hooks/pre-compact.sh",
        ".claude/hooks/compact-resume.sh",
    ] {
        let mut bytes = fs::read(target.join(path)).unwrap();
        *bytes.last_mut().unwrap() ^= 1;
        write(&target, path, bytes);
    }
    let without = plan_for_host(&target, None, &COMPACT, true);
    assert_eq!(state(&without), "convertible", "{}", without.render_text());
    assert!(!operations(&without).contains(&("delete", RENDERER)));

    let planned = plan_for_kind(&target, None, &COMPACT, Some(&trial()), true);
    let conversion = planned.conversion().unwrap();
    assert_eq!(conversion.state, "refused");
    assert!(conversion.operations.is_empty());
    assert_eq!(
        serde_json::to_value(&conversion.refusals).unwrap(),
        json!([{"code": "kind-settings-rendered", "path": SETTINGS}])
    );
}

#[test]
fn own_settings_of_a_kit_project_take_the_switches_and_keep_their_bytes() {
    let (_tree, target) = stock();
    let members =
        "\"permissions\": {\"allow\": [\"Bash(ls:*)\"]}, \"env\": {\"MODE\": \"sample\"}}\n";
    write(&target, SETTINGS, format!("{{{members}"));
    let planned = plan_for_kind(&target, None, &[], Some(&trial()), true);
    assert_eq!(state(&planned), "convertible", "{}", planned.render_text());
    apply(&target, &planned);
    let settings = read(&target, SETTINGS);
    assert!(settings.ends_with(members), "{settings}");
    let value: Value = serde_json::from_str(&settings).unwrap();
    let fresh: Value = serde_json::from_str(&fresh_settings()).unwrap();
    assert_eq!(value["enabledPlugins"], fresh["enabledPlugins"]);
    let after = plan_for_host(&target, None, &[], false);
    assert_eq!(state(&after), "converted", "{}", after.render_text());
}

#[test]
fn kit_replan_after_kind_apply_reads_converted() {
    let (_tree, target) = stock();
    let planned = plan_for_kind(&target, None, &[], Some(&trial()), true);
    apply(&target, &planned);
    // Each CLI folder keeps only the switch file the kind wrote.
    for (folder, file) in [(".claude", "settings.json"), (".codex", "config.toml")] {
        let entries: Vec<_> = (fs::read_dir(target.join(folder)).unwrap())
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(entries, [file], "{folder}");
    }
    assert_eq!(fs::read(target.join(DECLARATION)).unwrap(), CENTRAL);
    let after = plan_for_host(&target, None, &[], false);
    assert_eq!(state(&after), "converted", "{}", after.render_text());
    assert!(after.conversion().unwrap().refusals.is_empty());

    // The same kind again is the record-only step: nothing to write, still converted.
    let again = plan_for_kind(&target, None, &[], Some(&trial()), false);
    assert_eq!(state(&again), "converted", "{}", again.render_text());
    assert!(
        again.render_text().contains(concat!(
            "kind: trial recorded\n",
            "kind-skipped: harness/project-hooks.json exists\n",
            "kind-skipped: .claude/settings.json exists\n",
            "kind-skipped: .codex/config.toml exists\n",
        )),
        "{}",
        again.render_text()
    );

    // A settings file with the member `hooks` is still a changed generated file.
    write(
        &target,
        SETTINGS,
        "{\"enabledPlugins\": {}, \"hooks\": {}}\n",
    );
    let changed = plan_for_host(&target, None, &[], false);
    assert_eq!(
        serde_json::to_value(&changed.conversion().unwrap().refusals).unwrap(),
        json!([{"code": "generated-changed", "path": SETTINGS}])
    );
}

/// Every entry under `root`: a file with its bytes, a folder or a link as `None`.
fn snapshot(root: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
    fn collect(root: &Path, folder: &Path, entries: &mut BTreeMap<PathBuf, Option<Vec<u8>>>) {
        for entry in folder.read_dir().unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            let relative = path.strip_prefix(root).unwrap().to_owned();
            let kind = entry.file_type().unwrap();
            if kind.is_dir() {
                entries.insert(relative, None);
                collect(root, &path, entries);
            } else if kind.is_file() {
                entries.insert(relative, Some(fs::read(&path).unwrap()));
            } else {
                entries.insert(relative, None);
            }
        }
    }
    let mut entries = BTreeMap::new();
    collect(root, root, &mut entries);
    entries
}

/// The first operations of a plan, done without apply's proofs: what an apply that stopped
/// after them leaves.
fn execute_prefix(target: &Path, operations: &[ConversionOperation]) {
    for operation in operations {
        let path = target.join(operation.path);
        match operation.op {
            "mkdir" => fs::create_dir(path).unwrap(),
            "write" => fs::write(path, operation.bytes.as_ref().unwrap()).unwrap(),
            "delete" => fs::remove_file(path).unwrap(),
            "prune" => fs::remove_dir(path).unwrap(),
            op => panic!("unexpected operation {op}"),
        }
    }
}

#[test]
fn every_prefix_of_kit_kind_plan_converges_on_rerun() {
    let kit_plan = |target: &Path| plan_for_kind(target, None, &[], Some(&trial()), true);
    let (_tree, target) = stock();
    let planned = kit_plan(&target);
    assert_eq!(state(&planned), "convertible", "{}", planned.render_text());
    let count = planned.conversion().unwrap().operations.len();
    apply(&target, &planned);
    let expected = snapshot(&target);
    // The uninterrupted run: both switch files, the record and the declaration.
    let file = |path: &str| expected[Path::new(path)].clone().unwrap();
    assert_eq!(file(SETTINGS), fresh_settings().into_bytes());
    let config = String::from_utf8(file(".codex/config.toml")).unwrap();
    assert!(config.starts_with("[plugins."), "{config}");
    assert_eq!(file(RECORD), b"{\"schema_version\":1,\"kind\":\"trial\"}\n");
    assert_eq!(file(DECLARATION), CENTRAL);

    for prefix in 0..=count {
        let (_tree, target) = stock();
        let planned = kit_plan(&target);
        execute_prefix(&target, &planned.conversion().unwrap().operations[..prefix]);
        // The same command again finishes the conversion.
        let rerun = kit_plan(&target);
        match state(&rerun) {
            "convertible" => {
                if let Err(error) = apply_conversion(&target, rerun.conversion().unwrap()) {
                    panic!("prefix {prefix}: {error:?}\n{}", rerun.render_text());
                }
            }
            "converted" => {}
            other => panic!("prefix {prefix}: {other}\n{}", rerun.render_text()),
        }
        assert!(
            snapshot(&target) == expected,
            "prefix {prefix}: tree differs"
        );
    }
}

#[test]
fn kit_without_settings_keeps_claude_folder() {
    // A stock Kit whose `.claude` holds only the hook copies the conversion deletes.
    let (_tree, target) = stock();
    fs::remove_file(target.join(SETTINGS)).unwrap();
    let without = operations(&plan_for_host(&target, None, &[], true));
    assert!(without.contains(&("prune", ".claude")), "{without:?}");
    let planned = plan_for_kind(&target, None, &[], Some(&trial()), true);
    assert_eq!(state(&planned), "convertible", "{}", planned.render_text());
    let with = operations(&planned);
    assert!(!with.contains(&("prune", ".claude")), "{with:?}");
    assert!(!with.contains(&("mkdir", ".claude")), "{with:?}");
    apply(&target, &planned);
    assert_eq!(read(&target, SETTINGS), fresh_settings());
    let entries: Vec<_> = (fs::read_dir(target.join(".claude")).unwrap())
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(entries, ["settings.json"]);
}

#[test]
fn renderer_present_without_new_switch_is_not_refused() {
    let (_tree, target) = unadopted();
    write(&target, RENDERER, "# synthetic renderer\n");
    let before = json!({"enabledPlugins": enabled(&switches())}).to_string();
    write(&target, SETTINGS, &before);
    let planned = plan(&target);
    assert_eq!(state(&planned), "convertible", "{}", planned.render_text());
    assert!(refusals(&planned).as_array().unwrap().is_empty());
    assert!(!operations(&planned).contains(&("write", SETTINGS)));
    apply(&target, &planned);
    assert_eq!(read(&target, SETTINGS), before);
}

#[test]
fn refused_conversion_gains_no_claude_line() {
    let fixture = |renderer: bool| {
        let (tree, target) = unadopted();
        // A handoff that is no UTF-8 refuses the conversion itself.
        write(
            &target,
            "tasks/handoffs/session-handoff-LATEST.md",
            b"\xff\n",
        );
        if renderer {
            write(&target, RENDERER, "# synthetic renderer\n");
        }
        (tree, target)
    };
    for renderer in [false, true] {
        let (_tree, target) = fixture(renderer);
        let without = plan_for_host(&target, None, &[], false);
        assert_eq!(state(&without), "refused", "{}", without.render_text());
        let planned = plan(&target);
        // The same refusals: the renderer the conversion would delete adds none.
        assert_eq!(
            refusals(&planned),
            refusals(&without),
            "renderer {renderer}"
        );
        let text = planned.render_text();
        assert!(!text.contains("kind-default: .claude"), "{text}");
        assert!(!text.contains(".codex"), "{text}");
    }
}

#[test]
fn unreadable_settings_refused() {
    let cases: [(&str, &[u8]); 8] = [
        ("array", b"[]\n"),
        ("member array", b"{\"enabledPlugins\":[]}\n"),
        ("byte order mark", b"\xef\xbb\xbf{}\n"),
        ("utf-8", b"{\"a\": \"\xff\"}\n"),
        // The text search finds the first member, the parser keeps the last.
        (
            "duplicate, first no object",
            b"{\"enabledPlugins\": 1, \"enabledPlugins\": {}}\n",
        ),
        (
            "duplicate, first empty",
            b"{\"enabledPlugins\": {}, \"enabledPlugins\": {\"x@y\": true}}\n",
        ),
        (
            "duplicate, last empty",
            b"{\"enabledPlugins\": {\"x@y\": true}, \"enabledPlugins\": {}}\n",
        ),
        // A first member that is no object is never edited as one (here a two-byte character
        // would end inside the slice the editor takes).
        (
            "duplicate, first a string",
            b"{\"enabledPlugins\": \"\", \"\xc3\xa9\": 1, \"enabledPlugins\": {}}\n",
        ),
    ];
    for (case, bytes) in cases {
        let (_tree, target) = unadopted();
        write(&target, SETTINGS, bytes);
        // Control: without a kind the same tree converts.
        let without = plan_for_host(&target, None, &[], false);
        assert_eq!(state(&without), "convertible", "{case}");
        let planned = plan(&target);
        let conversion = planned.conversion().unwrap();
        assert_eq!(conversion.state, "refused", "{case}");
        assert!(conversion.operations.is_empty(), "{case}");
        assert_eq!(
            refusals(&planned),
            json!([{"code": "kind-settings-unreadable", "path": SETTINGS}]),
            "{case}"
        );
        let text = planned.render_text();
        assert!(
            text.ends_with(
                "conversion: refused\nrefusal: kind-settings-unreadable .claude/settings.json\n"
            ),
            "{case}: {text}"
        );
        assert!(!text.contains("kind-default: .claude"), "{case}: {text}");
        assert_eq!(fs::read(target.join(SETTINGS)).unwrap(), bytes, "{case}");
        assert!(!target.join(RECORD).exists(), "{case}");
    }

    // The proof of the edited bytes keeps today's valid documents.
    for before in [
        "{}",
        "{\"enabledPlugins\": {}}\n",
        "{\"enabledPlugins\":{\"x@y\":true}}",
    ] {
        let (_tree, target) = unadopted();
        write(&target, SETTINGS, before);
        let planned = plan(&target);
        assert_eq!(state(&planned), "convertible", "{}", planned.render_text());
        apply(&target, &planned);
        let settings: Value = serde_json::from_str(&read(&target, SETTINGS)).unwrap();
        let mut expected = enabled(&switches());
        if before.contains("x@y") {
            expected["x@y"] = json!(true);
        }
        assert_eq!(settings["enabledPlugins"], expected, "{before}");
    }
}

#[test]
fn record_only_step_lists_no_deleted_settings() {
    // A Kit whose declaration is already the central one: the kind only records, and the
    // rendered settings file the conversion deletes is not listed as kept.
    let (_tree, target) = stock();
    write(&target, DECLARATION, CENTRAL);
    let planned = plan_for_kind(&target, None, &[], Some(&trial()), true);
    assert_eq!(state(&planned), "convertible", "{}", planned.render_text());
    assert!(operations(&planned).contains(&("delete", SETTINGS)));
    let text = planned.render_text();
    assert!(
        text.contains("kind-skipped: harness/project-hooks.json exists\n"),
        "{text}"
    );
    assert!(
        !text.contains("kind-skipped: .claude/settings.json"),
        "{text}"
    );
    assert!(!text.contains("kind-default"), "{text}");
}

const GUARD: &str = ".claude/hooks/pre-tool-use.sh";
const GUARD_COMMAND: &str = r#"bash "${CLAUDE_PROJECT_DIR}/.claude/hooks/pre-tool-use.sh""#;
// Synthetic bytes for a guard version that only the caller's extra index holds.
const EXTRA_ONLY: &[u8] = b"#!/bin/sh\n# A guard version outside the public index.\nexit 0\n";

/// A project whose own guard copy is registered for Claude and goes with the conversion.
fn guarded() -> (TempDir, PathBuf) {
    let (tree, target) = unadopted();
    write(&target, "README.md", "# Project\n");
    write(&target, GUARD, EXTRA_ONLY);
    let settings = json!({"hooks": {"PreToolUse": [{
        "matcher": "^(Bash|apply_patch|Edit|Write)$",
        "hooks": [{"type": "command", "command": GUARD_COMMAND, "timeout": 30}]
    }]}});
    write(
        &target,
        SETTINGS,
        serde_json::to_vec_pretty(&settings).unwrap(),
    );
    (tree, target)
}

fn guard_plan(target: &Path) -> InitPlan {
    let index = format!("{GUARD}\t{}\n", digest::sha256(EXTRA_ONLY));
    plan_with(
        target,
        None,
        &[],
        Some(&trial()),
        false,
        index.as_bytes(),
        false,
    )
}

#[test]
fn every_prefix_of_guard_kind_plan_keeps_a_guard_and_converges() {
    let (_tree, target) = guarded();
    let planned = guard_plan(&target);
    let text = planned.render_text();
    assert_eq!(state(&planned), "convertible", "{text}");
    let ops = operations(&planned);
    // The switches before the declaration; the registration edit and the guard delete after it.
    let first = position(&ops, ("write", SETTINGS));
    let declaration = position(&ops, ("write", DECLARATION));
    let second = first + 1 + position(&ops[first + 1..], ("write", SETTINGS));
    let delete = position(&ops, ("delete", GUARD));
    assert!(first < declaration, "{text}");
    assert!(declaration < second && declaration < delete, "{text}");
    let declared = planned.conversion().unwrap().operations[declaration]
        .bytes
        .clone()
        .unwrap();
    let count = ops.len();
    apply(&target, &planned);
    let expected = snapshot(&target);
    assert!(!expected.contains_key(Path::new(GUARD)));
    let settings = String::from_utf8(expected[Path::new(SETTINGS)].clone().unwrap()).unwrap();
    assert!(!settings.contains("pre-tool-use.sh"), "{settings}");
    let value: Value = serde_json::from_str(&settings).unwrap();
    assert_eq!(value["enabledPlugins"], enabled(&switches()));

    for prefix in 0..=count {
        let (_tree, target) = guarded();
        let planned = guard_plan(&target);
        execute_prefix(&target, &planned.conversion().unwrap().operations[..prefix]);
        // A guard at every prefix: the local script with its registration, or the declaration.
        let local =
            target.join(GUARD).is_file() && read(&target, SETTINGS).contains("pre-tool-use.sh");
        let served = fs::read(target.join(DECLARATION)).is_ok_and(|bytes| bytes == declared);
        assert!(local || served, "prefix {prefix}: no guard left");
        // The same command again finishes the conversion with the same tree.
        let rerun = guard_plan(&target);
        match state(&rerun) {
            "convertible" => {
                if let Err(error) = apply_conversion(&target, rerun.conversion().unwrap()) {
                    panic!("prefix {prefix}: {error:?}\n{}", rerun.render_text());
                }
            }
            "converted" => {}
            other => panic!("prefix {prefix}: {other}\n{}", rerun.render_text()),
        }
        assert!(
            snapshot(&target) == expected,
            "prefix {prefix}: tree differs"
        );
    }
}

/// A plan of writes only: no script to delete, `harness` and `.codex` already there, and a
/// served job's registration to remove.
fn writes_only() -> (TempDir, PathBuf) {
    let (tree, target) = unadopted();
    write(&target, SETTINGS, STOP_REGISTRATION);
    fs::create_dir_all(target.join("harness")).unwrap();
    fs::create_dir_all(target.join(".codex")).unwrap();
    (tree, target)
}

#[test]
fn writes_only_kind_plan_applies_chained_settings_write() {
    let (_tree, target) = writes_only();
    let planned = plan(&target);
    let ops = operations(&planned);
    assert!(ops.iter().all(|(op, _)| *op == "write"), "{ops:?}");
    let settings_writes = ops
        .iter()
        .filter(|operation| **operation == ("write", SETTINGS));
    assert_eq!(settings_writes.count(), 2, "{ops:?}");
    assert_eq!(apply(&target, &planned), ops.len());
    let after = read(&target, SETTINGS);
    assert!(!after.contains("mir-stop.sh"), "{after}");
    let settings: Value = serde_json::from_str(&after).unwrap();
    assert_eq!(settings["enabledPlugins"], enabled(&switches()));
}

#[test]
fn writes_only_kind_plan_refused_when_document_changed() {
    // The first settings write is still proven against the disk: nothing is written.
    let (_tree, target) = writes_only();
    let planned = plan(&target);
    write(&target, SETTINGS, format!("{STOP_REGISTRATION}\n"));
    let before = snapshot(&target);
    let error = apply_conversion(&target, planned.conversion().unwrap()).unwrap_err();
    assert_eq!((error.applied, error.operation), (0, None), "{error:?}");
    assert_eq!(
        error.cause.to_string(),
        ".claude/settings.json: write pre-image changed"
    );
    assert!(snapshot(&target) == before);
}
