use handoff_packet::init_plan::{InitPlan, apply_conversion, plan_for_host, plan_for_kind};
use handoff_packet::repo_kind::{self, RepoKind};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;
use toml_edit::Document;

const CONFIG: &str = ".codex/config.toml";
const SETTINGS: &str = ".claude/settings.json";
const DECLARATION: &str = "harness/project-hooks.json";
const RECORD: &str = "harness/project-kind.json";
const IGNORE: &str = ".gitignore";
const CENTRAL: &[u8] =
    include_bytes!("../../../recipes/project-agent-kit/central/harness/project-hooks.json");
const MARKETPLACE: &str = include_str!("../../../.claude-plugin/marketplace.json");
// A test-only kind; it goes through the shipped validator and the planner the binary calls.
const TRIAL: &[u8] = br#"{"schema_version":1,"id":"trial","label":"Trial","capability_profile":"code_app","plugins":["mir-code","mir-core","mir-lifecycle-hooks"],"mcp_tools_off":[],"except":[],"policy":{}}"#;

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

/// Every shipped plugin's key, from the shipped marketplace, with the kind's value.
fn switches_of(kind: &RepoKind) -> Vec<(String, bool)> {
    let shipped: Value = serde_json::from_str(MARKETPLACE).unwrap();
    let marketplace = shipped["name"].as_str().unwrap();
    (shipped["plugins"].as_array().unwrap().iter())
        .map(|plugin| plugin["name"].as_str().unwrap())
        .map(|name| {
            let on = kind.plugins.iter().any(|plugin| plugin == name);
            (format!("{name}@{marketplace}"), on)
        })
        .collect()
}

fn switches() -> Vec<(String, bool)> {
    let switches = switches_of(&trial());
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

fn summary(switches: &[(String, bool)]) -> String {
    let summary: Vec<_> = (switches.iter())
        .map(|(key, on)| format!("{key}={on}"))
        .collect();
    summary.join(",")
}

/// The `kind-default` line of a write of these switches.
fn default_line(switches: &[(String, bool)]) -> String {
    format!("kind-default: {CONFIG} plugins {}\n", summary(switches))
}

/// The appended tables, one blank line between them.
fn tables(switches: &[(String, bool)]) -> String {
    let tables: Vec<_> = (switches.iter())
        .map(|(key, on)| format!("[plugins.\"{key}\"]\nenabled = {on}\n"))
        .collect();
    tables.join("\n")
}

fn parse(text: &str) -> Document {
    text.parse::<Document>().unwrap()
}

/// The `enabled` value of every `plugins` table.
fn codex_switches(text: &str) -> BTreeMap<String, bool> {
    let document = parse(text);
    (document["plugins"].as_table().unwrap().iter())
        .map(|(key, item)| (key.to_owned(), item["enabled"].as_bool().unwrap()))
        .collect()
}

fn kind_json(plan: &InitPlan) -> Value {
    serde_json::to_value(plan).unwrap()["kind"].clone()
}

/// The summary of the `kind-default` line for `path` and `member`, if any.
fn default_summary(text: &str, path: &str, member: &str) -> Option<String> {
    let prefix = format!("kind-default: {path} {member} ");
    (text.lines())
        .find_map(|line| line.strip_prefix(&prefix))
        .map(str::to_owned)
}

#[test]
fn plugin_tables_inserted_when_absent() {
    let (_tree, target) = unadopted();
    let before = "model = \"m\"\n\n[plugins.\"other@elsewhere\"]\nenabled = true\n";
    write(&target, CONFIG, before);
    let planned = plan(&target);
    let text = planned.render_text();
    assert!(text.contains(&default_line(&switches())), "{text}");
    // The folder exists, so no mkdir; the write goes after the Claude switch, before the
    // declaration.
    assert_eq!(
        operations(&planned),
        [
            ("mkdir", "harness"),
            ("write", RECORD),
            ("mkdir", ".claude"),
            ("write", SETTINGS),
            ("write", CONFIG),
            ("write", DECLARATION),
            ("write", IGNORE),
        ]
    );
    assert_eq!(apply(&target, &planned), 7);
    let after = read(&target, CONFIG);
    assert_eq!(after, format!("{before}\n{}", tables(&switches())));
    let mut expected: BTreeMap<_, _> = switches().into_iter().collect();
    expected.insert("other@elsewhere".to_owned(), true);
    assert_eq!(codex_switches(&after), expected);
    assert_eq!(parse(&after)["model"].as_str(), Some("m"));
}

#[test]
fn existing_table_kept() {
    let (_tree, target) = unadopted();
    let code = key("mir-code");
    // The kind turns this plugin on; the repository's own table stays as it is.
    let before = format!("[plugins.\"{code}\"]\nenabled = false\nnote = \"mine\"\n");
    write(&target, CONFIG, &before);
    let planned = plan(&target);
    let label = format!("{CONFIG} plugins.{code}");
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
    let after = read(&target, CONFIG);
    assert_eq!(after, format!("{before}\n{}", tables(&absent)));
    assert_eq!(after.matches(&format!("[plugins.\"{code}\"]")).count(), 1);
    assert_eq!(
        parse(&after)["plugins"][&code]["note"].as_str(),
        Some("mine")
    );
    assert!(!codex_switches(&after)[&code]);

    // Every table present: no write of the configuration at all.
    let (_tree, target) = unadopted();
    let all: Vec<_> = (switches().into_iter())
        .map(|(key, on)| (key, !on))
        .collect();
    write(&target, CONFIG, tables(&all));
    let planned = plan(&target);
    assert!(!operations(&planned).contains(&("write", CONFIG)));
    assert!(!planned.render_text().contains("kind-default: .codex"));
    assert_eq!(
        kind_json(&planned)["skipped"].as_array().unwrap().len(),
        switches().len()
    );
    apply(&target, &planned);
    assert_eq!(read(&target, CONFIG), tables(&all));
}

#[test]
fn both_cli_lists_equal_kind_plugins() {
    let trial = trial();
    let mut kinds: Vec<&RepoKind> = repo_kind::all().iter().collect();
    kinds.push(&trial);
    for kind in kinds {
        let (_tree, target) = unadopted();
        let planned = plan_for_kind(&target, None, &[], Some(kind), false);
        let text = planned.render_text();
        let claude = default_summary(&text, SETTINGS, "enabledPlugins");
        let codex = default_summary(&text, CONFIG, "plugins");
        assert_eq!(
            claude,
            Some(summary(&switches_of(kind))),
            "{}: {text}",
            kind.id
        );
        assert_eq!(codex, claude, "{}: {text}", kind.id);
    }

    // The written files name the same plugins with the same values, on exactly the kind's.
    let (_tree, target) = unadopted();
    let planned = plan_for_kind(&target, None, &[], Some(&trial), false);
    apply(&target, &planned);
    let settings: Value = serde_json::from_str(&read(&target, SETTINGS)).unwrap();
    let claude: BTreeMap<_, _> = (settings["enabledPlugins"].as_object().unwrap().iter())
        .map(|(key, on)| (key.clone(), on.as_bool().unwrap()))
        .collect();
    let codex = codex_switches(&read(&target, CONFIG));
    assert_eq!(codex, claude);
    assert_eq!(codex, switches().into_iter().collect::<BTreeMap<_, _>>());
    let mut on: Vec<_> = (codex.iter())
        .filter(|(_, on)| **on)
        .map(|(key, _)| key.split('@').next().unwrap().to_owned())
        .collect();
    on.sort();
    let mut plugins = trial.plugins.clone();
    plugins.sort();
    assert_eq!(on, plugins);
}

#[test]
fn config_created_when_absent() {
    let (_tree, target) = unadopted();
    let planned = plan(&target);
    assert_eq!(
        operations(&planned),
        [
            ("mkdir", "harness"),
            ("write", RECORD),
            ("mkdir", ".claude"),
            ("write", SETTINGS),
            ("mkdir", ".codex"),
            ("write", CONFIG),
            ("write", DECLARATION),
            ("write", IGNORE),
        ]
    );
    assert!(planned.render_text().contains(&default_line(&switches())));
    assert_eq!(apply(&target, &planned), 8);
    // Only the tables.
    assert_eq!(read(&target, CONFIG), tables(&switches()));
}

#[test]
fn invalid_toml_refused() {
    let cases: [(&str, &[u8]); 3] = [
        ("syntax", b"[plugins\nenabled = true\n"),
        ("utf-8", b"model = \"\xff\"\n"),
        // Valid TOML, but no table can be added under `plugins`.
        ("not a table", b"plugins = 1\n"),
    ];
    for (case, bytes) in cases {
        let (_tree, target) = unadopted();
        write(&target, CONFIG, bytes);
        // Without a kind the same tree converts.
        assert_eq!(
            state(&plan_for_host(&target, None, &[], false)),
            "convertible",
            "{case}"
        );
        let planned = plan(&target);
        let conversion = planned.conversion().unwrap();
        assert_eq!(conversion.state, "refused", "{case}");
        assert!(conversion.operations.is_empty(), "{case}");
        assert_eq!(
            serde_json::to_value(&conversion.refusals).unwrap(),
            json!([{"code": "kind-settings-invalid", "path": CONFIG}]),
            "{case}"
        );
        let text = planned.render_text();
        assert!(
            text.ends_with(
                "conversion: refused\nrefusal: kind-settings-invalid .codex/config.toml\n"
            ),
            "{case}: {text}"
        );
        assert!(!text.contains("kind-default: .codex"), "{case}: {text}");
        assert_eq!(fs::read(target.join(CONFIG)).unwrap(), bytes, "{case}");
        assert!(!target.join(RECORD).exists(), "{case}");
    }

    // A conversion the Claude switch already refused gains no Codex line.
    let (_tree, target) = unadopted();
    write(
        &target,
        "scripts/render-hook-configs.py",
        "# synthetic renderer\n",
    );
    let text = plan(&target).render_text();
    assert!(text.contains("refusal: kind-settings-rendered"), "{text}");
    assert!(!text.contains(".codex"), "{text}");
}

#[test]
fn dotted_keys_kept_and_extended() {
    // A root dotted key under `plugins` counts as an existing table, and the appended tables
    // extend the same `plugins` table.
    let (_tree, target) = unadopted();
    let code = key("mir-code");
    let before = format!("model = \"m\"\nplugins.\"{code}\".enabled = false\n");
    write(&target, CONFIG, &before);
    let planned = plan(&target);
    assert_eq!(state(&planned), "convertible", "{}", planned.render_text());
    assert_eq!(
        kind_json(&planned)["skipped"],
        json!([format!("{CONFIG} plugins.{code}")])
    );
    let absent: Vec<_> = switches()
        .into_iter()
        .filter(|(key, _)| *key != code)
        .collect();
    apply(&target, &planned);
    let after = read(&target, CONFIG);
    assert_eq!(after, format!("{before}\n{}", tables(&absent)));
    let mut expected: BTreeMap<_, _> = absent.into_iter().collect();
    expected.insert(code, false);
    assert_eq!(codex_switches(&after), expected);
}

#[test]
fn comments_and_order_keep_their_bytes() {
    // Comments, CRLF, odd spacing, tables out of order and no final newline: a re-serializer
    // would change some of them.
    let (_tree, target) = unadopted();
    let before = concat!(
        "# top comment\r\n",
        "model   =  \"m\"   # why\r\n\r\n",
        "[z]\r\nb = 1\r\n\r\n",
        "[plugins.\"other@elsewhere\"]   # kept\r\nenabled = false\r\n\r\n",
        "[a]\r\nc = 'x'",
    );
    write(&target, CONFIG, before);
    let planned = plan(&target);
    apply(&target, &planned);
    let after = read(&target, CONFIG);
    assert_eq!(after, format!("{before}\n\n{}", tables(&switches())));
    let document = parse(&after);
    assert_eq!(document["a"]["c"].as_str(), Some("x"));
    assert!(!codex_switches(&after)["other@elsewhere"]);

    // An empty file gets the tables and no blank line before them.
    let (_tree, target) = unadopted();
    write(&target, CONFIG, "");
    let planned = plan(&target);
    assert!(!operations(&planned).contains(&("mkdir", ".codex")));
    apply(&target, &planned);
    assert_eq!(read(&target, CONFIG), tables(&switches()));
}

#[test]
fn record_only_step_writes_no_switch() {
    let (_tree, target) = declared();
    let config = "model = \"m\"\n";
    write(&target, CONFIG, config);
    let planned = plan(&target);
    let text = planned.render_text();
    assert!(
        text.contains(concat!(
            "kind-skipped: harness/project-hooks.json exists\n",
            "kind-skipped: .codex/config.toml exists\n",
            "conversion: convertible\n",
        )),
        "{text}"
    );
    assert!(!text.contains("kind-default"), "{text}");
    assert_eq!(operations(&planned), [("write", RECORD)]);
    assert_eq!(apply(&target, &planned), 1);
    assert_eq!(read(&target, CONFIG), config);

    // Without a configuration nothing about it is listed or created.
    let (_tree, target) = declared();
    let planned = plan(&target);
    assert!(!planned.render_text().contains(".codex"));
    assert_eq!(operations(&planned), [("write", RECORD)]);
    apply(&target, &planned);
    assert!(!target.join(".codex").exists());
}

const KIT: &str = "harness/project-agent-kit.json";
const FORM3: &[u8] = include_bytes!("fixtures/kit-record/form3.json");
const CODEX_HOOKS: &str = ".codex/hooks.json";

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
fn stock_kit_conversion_with_kind_writes_codex_tables() {
    let (_tree, target) = stock();
    assert!(!target.join(CONFIG).exists());
    // Without a kind the conversion deletes the rendered hooks file and prunes the folder.
    let without = operations(&plan_for_host(&target, None, &[], true));
    assert!(without.contains(&("delete", CODEX_HOOKS)), "{without:?}");
    assert!(without.contains(&("prune", ".codex")), "{without:?}");

    let planned = plan_for_kind(&target, None, &[], Some(&trial()), true);
    assert_eq!(state(&planned), "convertible", "{}", planned.render_text());
    let with = operations(&planned);
    assert!(with.contains(&("delete", CODEX_HOOKS)), "{with:?}");
    assert!(!with.contains(&("prune", ".codex")), "{with:?}");
    assert!(!with.contains(&("mkdir", ".codex")), "{with:?}");
    let writes = with
        .iter()
        .filter(|operation| **operation == ("write", CONFIG));
    assert_eq!(writes.count(), 1, "{with:?}");
    assert!(planned.render_text().contains(&default_line(&switches())));

    apply(&target, &planned);
    assert_eq!(read(&target, CONFIG), tables(&switches()));
    assert!(!target.join(CODEX_HOOKS).exists());
    let after = plan_for_host(&target, None, &[], false);
    assert_eq!(state(&after), "converted", "{}", after.render_text());
    assert_eq!(
        kind_json(&after),
        json!({"id": "trial", "state": "recorded"})
    );
}

// The first line the derivative generators write into the Codex configuration.
const GENERATED: &str = "# GENERATED FILE: edit the generator and rerun it\n\n";
const MARKER: &str = "# mir:codex-plugin-switches=1";
const GENERATORS: [&str; 2] = [
    "scripts/generate_codex_derivatives.py",
    "scripts/generate_codex_derivatives.sh",
];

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

/// The kind's plan is refused as generated, plans no write, and leaves the tree as it was.
fn assert_generated_refused(target: &Path, case: &str) {
    let before = snapshot(target);
    let planned = plan(target);
    let conversion = planned.conversion().unwrap();
    assert_eq!(conversion.state, "refused", "{case}");
    assert!(conversion.operations.is_empty(), "{case}");
    assert_eq!(
        serde_json::to_value(&conversion.refusals).unwrap(),
        json!([{"code": "kind-settings-generated", "path": CONFIG}]),
        "{case}"
    );
    let text = planned.render_text();
    assert!(
        text.ends_with(
            "conversion: refused\nrefusal: kind-settings-generated .codex/config.toml\n"
        ),
        "{case}: {text}"
    );
    assert!(!text.contains("kind-default: .codex"), "{case}: {text}");
    assert!(apply_conversion(target, conversion).is_err(), "{case}");
    assert_eq!(snapshot(target), before, "{case}");
    // The Claude switch is not written either.
    assert!(!target.join(SETTINGS).exists(), "{case}");
    assert!(!target.join(RECORD).exists(), "{case}");
}

#[test]
fn generated_config_refused() {
    let (_tree, target) = unadopted();
    write(&target, CONFIG, format!("{GENERATED}model = \"m\"\n"));
    // Without a kind the same tree converts.
    assert_eq!(
        state(&plan_for_host(&target, None, &[], false)),
        "convertible"
    );
    assert_generated_refused(&target, "header");
}

#[test]
fn generator_copy_refused() {
    for generator in GENERATORS {
        // No configuration file yet: the generator would still write it whole.
        let (_tree, target) = unadopted();
        write(&target, generator, "# synthetic generator\n");
        assert_generated_refused(&target, generator);
        assert!(!target.join(".codex").exists(), "{generator}");
    }
}

#[cfg(unix)]
#[test]
fn generator_link_refused() {
    // Any directory entry counts, a dangling link too.
    let (_tree, target) = unadopted();
    fs::create_dir_all(target.join("scripts")).unwrap();
    std::os::unix::fs::symlink("missing", target.join(GENERATORS[1])).unwrap();
    assert_generated_refused(&target, "dangling link");
}

fn assert_regeneration_deferred(target: &Path, before: Option<&str>) {
    let planned = plan(target);
    let text = planned.render_text();
    assert_eq!(state(&planned), "convertible", "{text}");
    assert!(planned.conversion().unwrap().refusals.is_empty(), "{text}");
    let ops = operations(&planned);
    assert!(!ops.contains(&("write", CONFIG)), "{ops:?}");
    assert!(ops.contains(&("write", SETTINGS)), "{ops:?}");
    assert!(ops.contains(&("write", RECORD)), "{ops:?}");
    assert_eq!(
        text.lines()
            .filter(|line| line.starts_with("kind-regenerate:"))
            .collect::<Vec<_>>(),
        ["kind-regenerate: .codex/config.toml"]
    );
    assert_eq!(kind_json(&planned)["regenerate"], json!([CONFIG]));

    apply(target, &planned);
    match before {
        Some(bytes) => assert_eq!(fs::read(target.join(CONFIG)).unwrap(), bytes.as_bytes()),
        None => assert!(!target.join(CONFIG).exists()),
    }
    let settings: Value = serde_json::from_str(&read(target, SETTINGS)).unwrap();
    let expected: BTreeMap<_, _> = switches().into_iter().collect();
    assert_eq!(settings["enabledPlugins"], json!(expected));
    assert_eq!(
        serde_json::from_str::<Value>(&read(target, RECORD)).unwrap(),
        json!({"schema_version": 1, "kind": "trial"})
    );
}

#[test]
fn marked_generator_defers_existing_config() {
    let (_tree, target) = unadopted();
    let before = format!("{GENERATED}model = 'm'");
    write(&target, CONFIG, &before);
    write(
        &target,
        GENERATORS[1],
        format!("#!/bin/sh\n \t{MARKER} \r\n"),
    );
    assert_regeneration_deferred(&target, Some(&before));
}

#[test]
fn marked_generator_defers_missing_config() {
    let (_tree, target) = unadopted();
    write(&target, GENERATORS[0], MARKER);
    assert_regeneration_deferred(&target, None);
}

#[test]
fn generator_marker_must_be_a_whole_line() {
    for line in [format!("# example: {MARKER}"), format!("{MARKER}0")] {
        let (_tree, target) = unadopted();
        write(&target, GENERATORS[1], &line);
        assert_generated_refused(&target, &line);
    }
}

#[cfg(unix)]
#[test]
fn marked_generator_link_refused() {
    let (_tree, target) = unadopted();
    write(&target, "scripts/other", MARKER);
    std::os::unix::fs::symlink("other", target.join(GENERATORS[1])).unwrap();
    assert_generated_refused(&target, "link to a marked file");
}

#[test]
fn oversized_marked_generator_refused() {
    let (_tree, target) = unadopted();
    write(&target, GENERATORS[1], format!("{MARKER}\n"));
    fs::OpenOptions::new()
        .write(true)
        .open(target.join(GENERATORS[1]))
        .unwrap()
        .set_len(1_048_577)
        .unwrap();
    assert_generated_refused(&target, "marked file over the plan read limit");
}

#[test]
fn marked_generator_with_every_switch_only_skipped() {
    let (_tree, target) = unadopted();
    write(
        &target,
        CONFIG,
        format!("{GENERATED}{}", tables(&switches())),
    );
    write(&target, GENERATORS[1], MARKER);
    let planned = plan(&target);
    assert_eq!(state(&planned), "convertible");
    assert!(!operations(&planned).contains(&("write", CONFIG)));
    let labels: Vec<_> = switches()
        .into_iter()
        .map(|(key, _)| format!("{CONFIG} plugins.{key}"))
        .collect();
    assert_eq!(kind_json(&planned)["skipped"], json!(labels));
    assert_no_regeneration(&planned);
}

#[test]
fn marked_generator_after_claude_refusal_has_no_notice() {
    let (_tree, target) = unadopted();
    write(&target, GENERATORS[1], MARKER);
    write(
        &target,
        "scripts/render-hook-configs.py",
        "# synthetic renderer\n",
    );
    let planned = plan(&target);
    let conversion = planned.conversion().unwrap();
    assert_eq!(conversion.state, "refused");
    assert!(conversion.operations.is_empty());
    assert_eq!(
        serde_json::to_value(&conversion.refusals).unwrap(),
        json!([{"code": "kind-settings-rendered", "path": SETTINGS}])
    );
    assert_no_regeneration(&planned);
}

fn assert_no_regeneration(plan: &InitPlan) {
    assert!(!plan.render_text().contains("kind-regenerate:"));
    assert!(kind_json(plan).get("regenerate").is_none());
}

#[test]
fn generated_config_with_every_switch_only_skipped() {
    // A generator that writes the tables itself keeps working.
    let (_tree, target) = unadopted();
    let all: Vec<_> = (switches().into_iter())
        .map(|(key, on)| (key, !on))
        .collect();
    let before = format!("{GENERATED}{}", tables(&all));
    write(&target, CONFIG, &before);
    write(&target, GENERATORS[0], "# synthetic generator\n");
    let planned = plan(&target);
    assert_eq!(state(&planned), "convertible", "{}", planned.render_text());
    assert!(planned.conversion().unwrap().refusals.is_empty());
    assert!(!operations(&planned).contains(&("write", CONFIG)));
    let labels: Vec<_> = (switches().into_iter())
        .map(|(key, _)| format!("{CONFIG} plugins.{key}"))
        .collect();
    assert_eq!(kind_json(&planned)["skipped"], json!(labels));
    apply(&target, &planned);
    assert_eq!(read(&target, CONFIG), before);
}

#[test]
fn record_only_step_on_generated_config_skips() {
    let (_tree, target) = declared();
    let config = format!("{GENERATED}model = \"m\"\n");
    write(&target, CONFIG, &config);
    let planned = plan(&target);
    let text = planned.render_text();
    assert!(planned.conversion().unwrap().refusals.is_empty(), "{text}");
    assert!(
        text.contains("kind-skipped: .codex/config.toml exists\nconversion: convertible\n"),
        "{text}"
    );
    assert_eq!(operations(&planned), [("write", RECORD)]);
    assert_eq!(apply(&target, &planned), 1);
    assert_eq!(read(&target, CONFIG), config);
}

#[test]
fn hand_written_config_with_later_header_line_gets_tables() {
    // Only the first line marks a generated file; `plugin_tables_inserted_when_absent` covers
    // a hand-written file without the line at all.
    let (_tree, target) = unadopted();
    let before = format!("model = \"m\"\n{GENERATED}");
    write(&target, CONFIG, &before);
    let planned = plan(&target);
    assert!(planned.conversion().unwrap().refusals.is_empty());
    assert!(planned.render_text().contains(&default_line(&switches())));
    apply(&target, &planned);
    assert_eq!(
        read(&target, CONFIG),
        format!("{before}\n{}", tables(&switches()))
    );
}

#[test]
fn byte_order_mark_before_header_refused() {
    // The TOML parser skips a leading byte order mark (toml_edit 0.20.2,
    // src/parser/document.rs), so a generated file behind one is still generated.
    let (_tree, target) = unadopted();
    write(
        &target,
        CONFIG,
        format!("\u{feff}{GENERATED}model = \"m\"\n"),
    );
    assert_eq!(
        state(&plan_for_host(&target, None, &[], false)),
        "convertible"
    );
    assert_generated_refused(&target, "byte order mark");

    // A hand-written file behind one gets the tables and keeps the mark.
    let (_tree, target) = unadopted();
    let before = "\u{feff}model = \"m\"\n";
    write(&target, CONFIG, before);
    let planned = plan(&target);
    assert!(planned.conversion().unwrap().refusals.is_empty());
    apply(&target, &planned);
    let after = read(&target, CONFIG);
    assert_eq!(after, format!("{before}\n{}", tables(&switches())));
    assert_eq!(
        codex_switches(&after),
        switches().into_iter().collect::<BTreeMap<_, _>>()
    );
}
