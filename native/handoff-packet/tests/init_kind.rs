use handoff_packet::init_plan::{
    Conversion, InitPlan, PlanOptions, apply_conversion, plan_for_host, plan_for_kind,
    plan_with_options,
};
use handoff_packet::repo_kind::{self, RepoKind};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use tempfile::TempDir;

const DECLARATION: &str = "harness/project-hooks.json";
const POLICY: &str = "harness/project-policy.json";
const RECORD: &str = "harness/project-kind.json";
const IGNORE: &str = ".gitignore";
const CENTRAL: &[u8] =
    include_bytes!("../../../recipes/project-agent-kit/central/harness/project-hooks.json");
const HOST: &str = "host: plugin jobs of this project run only where `project-hooks capabilities` prints mir-project-hooks-plugin-v2\n";
// The pinned opt-in plan of an empty Git root, as tests/mir_init.rs pins it.
const EMPTY_TEXT: &str = concat!(
    "case: empty\nroute: new-project\ngit: root\n",
    "conversion: convertible\n",
    "operation: mkdir harness\n",
    "operation: write harness/project-hooks.json\n",
    "operation: write .gitignore\n",
);
const EMPTY_JSON: &str = concat!(
    r#"{"schema":"mir.init-plan@1","case":"empty","reason":null,"git":"root","route":"new-project","channels":[],"managed":[],"attention":[],"conversion":"#,
    r#"{"state":"convertible","operations":["#,
    r#"{"op":"mkdir","path":"harness"},"#,
    r#"{"op":"write","path":"harness/project-hooks.json","sha256":"43c323033ad43fc838580c7d18c9d869e8cc8c301ae4a9799bc41036016e2329"},"#,
    r#"{"op":"write","path":".gitignore","sha256":"008a476f5d364818ba002998ab1d86dc51219de9fd746971721178c290df055e"}"#,
    r#"],"refusals":[],"notes":[]},"knowledge":{"claude":"unset","codex":"unset","binding":"absent"}}"#,
    "\n",
);
// A test-only kind with non-empty defaults. It goes through the shipped validator and the same
// planner the binary calls after it resolves `--kind`; the binary does not know it.
const TRIAL: &[u8] = br#"{"schema_version":1,"id":"trial","label":"Trial","capability_profile":"code_app","plugins":["mir-code","mir-core","mir-lifecycle-hooks","mir-mcp"],"mcp_tools_off":[],"except":["post-edit-check"],"policy":{"stop_audit":{"review":"off"}}}"#;
const TRIAL_DECLARATION: &str = "{\"schema_version\": 4, \"delivery\": \"plugin\", \"jobs\": \"all\", \"except\": [\"post-edit-check\"]}\n";
const TRIAL_RECORD: &str = "{\"schema_version\":1,\"kind\":\"trial\"}\n";
const APP_RECORD: &str = "{\"schema_version\":1,\"kind\":\"app\"}\n";
const RECEIPT: &str = ".mir/bootstrap-receipt.json";
const ISSUED: &str = "receipt: issued\n";
const MARKETPLACE: &str = include_str!("../../../.claude-plugin/marketplace.json");
// The operations of both CLI plugin switches on a tree without either folder.
const SWITCH_OPERATIONS: &str = concat!(
    "operation: mkdir .claude\n",
    "operation: write .claude/settings.json\n",
    "operation: mkdir .codex\n",
    "operation: write .codex/config.toml\n",
);

type Snapshot = BTreeMap<PathBuf, Option<Vec<u8>>>;
type Arrange = Box<dyn Fn(&Path)>;

fn write(root: &Path, path: &str, bytes: impl AsRef<[u8]>) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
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

fn app() -> &'static RepoKind {
    repo_kind::find("app").unwrap()
}

fn plan(target: &Path, except: &[&str], kind: &RepoKind) -> InitPlan {
    plan_for_kind(target, None, except, Some(kind), false)
}

fn state(plan: &InitPlan) -> &'static str {
    plan.conversion().unwrap().state
}

fn operations(conversion: &Conversion) -> Vec<(&'static str, &'static str)> {
    conversion
        .operations
        .iter()
        .map(|operation| (operation.op, operation.path))
        .collect()
}

fn kind_json(plan: &InitPlan) -> Value {
    serde_json::to_value(plan).unwrap()["kind"].clone()
}

fn read(target: &Path, path: &str) -> String {
    fs::read_to_string(target.join(path)).unwrap()
}

/// The summary both CLI switch lines print for `kind`: every shipped plugin, in marketplace order.
fn switch_summary(kind: &RepoKind) -> String {
    let shipped: Value = serde_json::from_str(MARKETPLACE).unwrap();
    let marketplace = shipped["name"].as_str().unwrap();
    let switches: Vec<_> = (shipped["plugins"].as_array().unwrap().iter())
        .map(|plugin| plugin["name"].as_str().unwrap())
        .map(|name| {
            let on = kind.plugins.iter().any(|plugin| plugin == name);
            format!("{name}@{marketplace}={on}")
        })
        .collect();
    switches.join(",")
}

/// The `kind-default` lines of both CLI switch files for `kind`.
fn switch_defaults(kind: &RepoKind) -> String {
    let summary = switch_summary(kind);
    format!(
        "kind-default: .claude/settings.json enabledPlugins {summary}\nkind-default: .codex/config.toml plugins {summary}\n"
    )
}

fn snapshot(root: &Path) -> Snapshot {
    fn collect(root: &Path, path: &Path, entries: &mut Snapshot) {
        let metadata = fs::symlink_metadata(path).unwrap();
        let entry = if metadata.is_symlink() {
            Some(
                fs::read_link(path)
                    .unwrap()
                    .into_os_string()
                    .into_encoded_bytes(),
            )
        } else if metadata.is_dir() {
            for entry in path.read_dir().unwrap() {
                collect(root, &entry.unwrap().path(), entries);
            }
            None
        } else {
            Some(fs::read(path).unwrap())
        };
        let relative = path.strip_prefix(root).unwrap();
        // The receipt embeds the absolute root and has its own tests (tests/mir_init_options.rs,
        // tests/central_receipt_issue.rs): leave out only it and its folder entry, not other files.
        if relative == Path::new("target").join(RECEIPT) || relative == Path::new("target/.mir") {
            return;
        }
        entries.insert(relative.to_owned(), entry);
    }
    let mut entries = BTreeMap::new();
    collect(root, root, &mut entries);
    entries
}

/// The snapshot taken before an apply, plus the kind record it may add.
fn with_record(mut before: Snapshot, target: &Path, tree: &Path, record: &str) -> Snapshot {
    let path = target.strip_prefix(tree).unwrap().join(RECORD);
    before.insert(path, Some(record.as_bytes().to_vec()));
    before
}

// Runs mir-init with a disposable home and recording provider stand-ins first on PATH that
// must stay unused; the account console is looked up only in a scratch folder.
fn run(tree: &TempDir, args: &[&str]) -> Output {
    let scratch = tempfile::tempdir().unwrap();
    let home = scratch.path().canonicalize().unwrap();
    let marker = home.join("provider-ran");
    let script = format!("#!/bin/sh\ntouch '{}'\nexit 97\n", marker.display());
    for name in ["bin/codex", "bin/claude"] {
        write(&home, name, &script);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(home.join(name), fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
    let path = std::env::join_paths(std::iter::once(home.join("bin")).chain(
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()),
    ))
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_mir-init"))
        .current_dir(tree.path())
        .env("MIR_CAPABILITY_HOME", scratch.path().join("capabilities"))
        .env("HOME", &home)
        .env("PATH", path)
        .args(args)
        .output()
        .unwrap();
    assert!(!marker.exists(), "a provider stand-in ran");
    output
}

fn check(output: Output, code: i32, stdout: &str, stderr: &str) {
    assert_eq!(output.status.code(), Some(code), "{output:?}");
    assert_eq!(String::from_utf8(output.stdout).unwrap(), stdout);
    assert_eq!(String::from_utf8(output.stderr).unwrap(), stderr);
}

fn stdout(tree: &TempDir, args: &[&str]) -> String {
    let output = run(tree, args);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn unknown_kind_lists_known() {
    let known: Vec<_> = repo_kind::all()
        .iter()
        .map(|kind| kind.id.as_str())
        .collect();
    assert!(known.contains(&"app"), "{known:?}");
    let (tree, target) = unadopted();
    let before = snapshot(tree.path());
    // A kind only a test validates is unknown to the binary too.
    for id in ["nope", "trial"] {
        for verb in ["plan", "apply"] {
            let output = run(&tree, &[verb, "target", "--kind", id]);
            assert_eq!(output.status.code(), Some(2), "{output:?}");
            assert!(output.stdout.is_empty(), "{output:?}");
            let stderr = String::from_utf8(output.stderr).unwrap();
            let first = stderr.lines().next().unwrap();
            assert_eq!(
                first,
                format!(
                    "mir-init: unknown kind '{id}' (known: {})",
                    known.join(", ")
                )
            );
            assert!(stderr.contains("\nusage: mir-init plan "), "{stderr}");
        }
    }
    for args in [
        &["plan", "target", "--kind"][..],
        &["plan", "target", "--kind", "app", "--kind", "app"],
        &["apply", "target", "--kind", "app", "--kind", "documents"],
    ] {
        let output = run(&tree, args);
        assert_eq!(output.status.code(), Some(2), "{args:?}: {output:?}");
        assert!(output.stdout.is_empty(), "{output:?}");
        assert!(output.stderr.starts_with(b"usage: mir-init "), "{output:?}");
    }
    assert_eq!(snapshot(tree.path()), before);
    assert!(fs::symlink_metadata(target.join(RECEIPT)).is_err());
}

#[test]
fn declaration_gets_kind_excepts_when_absent() {
    // The kind's policy passes the plan's table; one the table would refuse does not validate.
    let refused = String::from_utf8(TRIAL.to_vec())
        .unwrap()
        .replace("\"off\"", "\"on\"");
    assert!(repo_kind::validate("trial", refused.as_bytes()).is_err());
    let (_tree, target) = unadopted();
    let kind = trial();
    let planned = plan(&target, &[], &kind);
    assert_eq!(
        planned.render_text(),
        format!(
            "{}{}{}{SWITCH_OPERATIONS}{}",
            concat!(
                "case: empty\nroute: new-project\ngit: root\n",
                "kind: trial to-write\n",
                "kind-default: harness/project-hooks.json except post-edit-check\n",
            ),
            switch_defaults(&kind),
            concat!(
                "conversion: convertible\n",
                "operation: mkdir harness\n",
                "operation: write harness/project-kind.json\n",
            ),
            concat!(
                "operation: write harness/project-hooks.json\n",
                "operation: write .gitignore\n",
            ),
        )
    );
    let summary = switch_summary(&kind);
    assert_eq!(
        kind_json(&planned),
        json!({
            "id": "trial",
            "state": "to-write",
            "defaults": [
                {"path": DECLARATION, "detail": "except post-edit-check"},
                {"path": ".claude/settings.json", "detail": format!("enabledPlugins {summary}")},
                {"path": ".codex/config.toml", "detail": format!("plugins {summary}")},
            ]
        })
    );
    assert_eq!(
        apply_conversion(&target, planned.conversion().unwrap()).unwrap(),
        8
    );
    assert_eq!(read(&target, DECLARATION), TRIAL_DECLARATION);
    assert_eq!(read(&target, RECORD), TRIAL_RECORD);
    // This pass writes no policy file; a later pass adds it.
    assert!(!target.join(POLICY).exists());

    // A shipped kind through the binary: its empty list keeps the central bytes.
    let (tree, target) = unadopted();
    assert_eq!(
        stdout(&tree, &["plan", "target", "--kind", "app"]),
        format!(
            "{}{}{}{SWITCH_OPERATIONS}{}",
            concat!(
                "case: empty\nroute: new-project\ngit: root\n",
                "kind: app to-write\n",
                "kind-default: harness/project-hooks.json except none\n",
            ),
            switch_defaults(app()),
            concat!(
                "conversion: convertible\n",
                "operation: mkdir harness\n",
                "operation: write harness/project-kind.json\n",
            ),
            concat!(
                "operation: write harness/project-hooks.json\n",
                "operation: write .gitignore\n",
            ),
        )
    );
    check(
        run(&tree, &["apply", "target", "--kind", "app"]),
        0,
        &format!(
            "{}{HOST}{ISSUED}",
            concat!(
                "applied: mkdir harness\n",
                "applied: write harness/project-kind.json\n",
                "applied: mkdir .claude\n",
                "applied: write .claude/settings.json\n",
                "applied: mkdir .codex\n",
                "applied: write .codex/config.toml\n",
                "applied: write harness/project-hooks.json\n",
                "applied: write .gitignore\n",
                "conversion: converted\n",
            )
        ),
        "",
    );
    assert_eq!(fs::read(target.join(DECLARATION)).unwrap(), CENTRAL);
    assert_eq!(read(&target, RECORD), APP_RECORD);
    assert!(!target.join(POLICY).exists());
}

#[test]
fn existing_declaration_records_kind_only() {
    let (tree, target) = declared();
    let before = snapshot(tree.path());
    let kind = trial();
    let planned = plan(&target, &[], &kind);
    assert_eq!(
        kind_json(&planned),
        json!({
            "id": "trial",
            "state": "to-write",
            "skipped": [DECLARATION]
        })
    );
    let text = planned.render_text();
    assert!(
        text.contains(concat!(
            "kind: trial to-write\n",
            "kind-skipped: harness/project-hooks.json exists\n",
            "conversion: convertible\n",
            "operation: write harness/project-kind.json\n",
        )),
        "{text}"
    );
    let conversion = planned.conversion().unwrap();
    assert_eq!(operations(conversion), [("write", RECORD)]);
    assert_eq!(apply_conversion(&target, conversion).unwrap(), 1);
    assert_eq!(
        snapshot(tree.path()),
        with_record(before, &target, tree.path(), TRIAL_RECORD)
    );

    let (tree, target) = declared();
    let before = snapshot(tree.path());
    check(
        run(&tree, &["apply", "target", "--kind", "app"]),
        0,
        &format!("applied: write harness/project-kind.json\nconversion: converted\n{HOST}{ISSUED}"),
        "",
    );
    assert_eq!(
        snapshot(tree.path()),
        with_record(before, &target, tree.path(), APP_RECORD)
    );
}

#[test]
fn explicit_except_replaces_kind_except() {
    let (_tree, target) = unadopted();
    let planned = plan(&target, &["session-end"], &trial());
    let text = planned.render_text();
    assert!(
        !text.contains("kind-default: harness/project-hooks.json"),
        "{text}"
    );
    apply_conversion(&target, planned.conversion().unwrap()).unwrap();
    // Replaced as a whole, not merged with the kind's post-edit-check.
    assert_eq!(
        read(&target, DECLARATION),
        "{\"schema_version\": 4, \"delivery\": \"plugin\", \"jobs\": \"all\", \"except\": [\"session-end\"]}\n"
    );

    let (tree, target) = unadopted();
    let output = run(
        &tree,
        &[
            "apply",
            "--except",
            "post-compact",
            "target",
            "--kind",
            "app",
        ],
    );
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(
        read(&target, DECLARATION),
        "{\"schema_version\": 4, \"delivery\": \"plugin\", \"jobs\": \"all\", \"except\": [\"post-compact\"]}\n"
    );
    assert_eq!(read(&target, RECORD), APP_RECORD);
}

#[test]
fn later_plan_shows_recorded_kind() {
    let (tree, target) = unadopted();
    stdout(&tree, &["apply", "target", "--kind", "app"]);
    let text = stdout(&tree, &["plan", "target"]);
    assert!(
        text.ends_with("kind: app recorded\nconversion: converted\n"),
        "{text}"
    );
    assert!(!text.contains("kind-"), "{text}");
    let json: Value = serde_json::from_str(&stdout(&tree, &["plan", "target", "--json"])).unwrap();
    assert_eq!(json["kind"], json!({"id": "app", "state": "recorded"}));
    assert_eq!(json["conversion"]["state"], "converted");

    // The same kind again plans nothing and applies nothing.
    let text = stdout(&tree, &["plan", "target", "--kind", "app"]);
    assert!(
        text.ends_with(concat!(
            "kind: app recorded\n",
            "kind-skipped: harness/project-hooks.json exists\n",
            "kind-skipped: .claude/settings.json exists\n",
            "kind-skipped: .codex/config.toml exists\n",
            "conversion: converted\n",
        )),
        "{text}"
    );
    let before = snapshot(tree.path());
    // The first apply issued the receipt; nothing it records changed since.
    check(
        run(&tree, &["apply", "target", "--kind", "app"]),
        0,
        "conversion: converted\nreceipt: unchanged\n",
        "",
    );
    assert_eq!(snapshot(tree.path()), before);
    assert_eq!(read(&target, RECORD), APP_RECORD);
}

#[test]
fn kind_differs_refuses() {
    let (tree, target) = declared();
    write(
        &target,
        RECORD,
        "{\"schema_version\":1,\"kind\":\"documents\"}\n",
    );
    let before = snapshot(tree.path());
    let text = stdout(&tree, &["plan", "target", "--kind", "app"]);
    assert!(
        text.ends_with(concat!(
            "kind: documents recorded\n",
            "conversion: refused\n",
            "refusal: kind-differs harness/project-kind.json\n",
        )),
        "{text}"
    );
    check(
        run(&tree, &["apply", "target", "--kind", "app"]),
        1,
        "conversion: refused\nrefusal: kind-differs harness/project-kind.json\n",
        "mir-init: apply: conversion refused\n",
    );
    assert_eq!(snapshot(tree.path()), before);
    assert!(fs::symlink_metadata(target.join(RECEIPT)).is_err());
    // The recorded kind itself, and no kind at all, are not refused.
    let text = stdout(&tree, &["plan", "target", "--kind", "documents"]);
    assert!(
        text.ends_with(concat!(
            "kind: documents recorded\n",
            "kind-skipped: harness/project-hooks.json exists\n",
            "conversion: converted\n",
        )),
        "{text}"
    );
    let text = stdout(&tree, &["plan", "target"]);
    assert!(
        text.ends_with("kind: documents recorded\nconversion: converted\n"),
        "{text}"
    );

    // A differing record also drops every write the plan would otherwise make.
    let (_tree, target) = unadopted();
    write(
        &target,
        RECORD,
        "{\"schema_version\":1,\"kind\":\"other\"}\n",
    );
    let planned = plan(&target, &[], &trial());
    let conversion = planned.conversion().unwrap();
    assert_eq!(conversion.state, "refused");
    assert!(conversion.operations.is_empty());
    assert_eq!(
        serde_json::to_value(&conversion.refusals).unwrap(),
        json!([{"code": "kind-differs", "path": RECORD}])
    );
    assert_eq!(
        kind_json(&planned),
        json!({"id": "other", "state": "recorded"})
    );
}

#[test]
fn no_kind_keeps_plan_bytes() {
    let (tree, target) = unadopted();
    assert_eq!(stdout(&tree, &["plan", "target"]), EMPTY_TEXT);
    assert_eq!(stdout(&tree, &["plan", "target", "--json"]), EMPTY_JSON);
    assert_eq!(
        plan_for_kind(&target, None, &[], None, false),
        plan_for_host(&target, None, &[], false)
    );
    let output = run(&tree, &["apply", "target"]);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert!(!target.join(RECORD).exists());
    assert_eq!(fs::read(target.join(DECLARATION)).unwrap(), CENTRAL);

    let (_tree, target) = declared();
    let json = serde_json::to_value(plan_for_host(&target, None, &[], false)).unwrap();
    assert!(json.get("kind").is_none(), "{json}");
    // A harness that is a file holds no record either.
    let (_tree, target) = unadopted();
    write(&target, "harness", "not a folder\n");
    let planned = plan_for_host(&target, None, &[], false);
    assert!(kind_json(&planned).is_null());
    assert!(!planned.render_text().contains("kind"));
}

#[test]
fn kind_never_overwrites_existing_files() {
    let fixture = || {
        let (tree, target) = unadopted();
        write(
            &target,
            DECLARATION,
            "{\"schema_version\": 4, \"delivery\": \"plugin\", \"jobs\": \"all\", \"except\": [\"session-end\"]}\n",
        );
        write(
            &target,
            POLICY,
            "{\"schema_version\":1,\"stop_audit\":{\"review\":\"environment\"}}\n",
        );
        write(
            &target,
            ".claude/settings.json",
            "{\"enabledPlugins\":{\"mir-code@mir-yoke\":true}}\n",
        );
        write(
            &target,
            ".codex/config.toml",
            "[plugins.\"mir-code@mir-yoke\"]\nenabled = true\n",
        );
        write(&target, IGNORE, ".mir/\n");
        let planned = plan_for_host(&target, None, &[], false);
        assert_eq!(state(&planned), "converted", "{}", planned.render_text());
        (tree, target)
    };

    let (tree, target) = fixture();
    let before = snapshot(tree.path());
    let kind = trial();
    let planned = plan(&target, &[], &kind);
    let text = planned.render_text();
    assert!(
        text.contains("kind-skipped: harness/project-hooks.json exists\n"),
        "{text}"
    );
    let conversion = planned.conversion().unwrap();
    assert_eq!(operations(conversion), [("write", RECORD)]);
    apply_conversion(&target, conversion).unwrap();
    assert_eq!(
        snapshot(tree.path()),
        with_record(before, &target, tree.path(), TRIAL_RECORD)
    );

    let (tree, target) = fixture();
    let before = snapshot(tree.path());
    let output = run(&tree, &["apply", "target", "--kind", "app"]);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(
        snapshot(tree.path()),
        with_record(before, &target, tree.path(), APP_RECORD)
    );
}

#[test]
fn unreadable_record_is_a_note() {
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut cases: Vec<(&str, Arrange)> = vec![
        (
            "not json",
            Box::new(|target: &Path| write(target, RECORD, "not json\n")),
        ),
        (
            "array",
            Box::new(|target: &Path| write(target, RECORD, "[1,\"app\"]\n")),
        ),
        (
            "version",
            Box::new(|target: &Path| {
                write(target, RECORD, "{\"schema_version\":2,\"kind\":\"app\"}\n")
            }),
        ),
        (
            "member",
            Box::new(|target: &Path| {
                write(
                    target,
                    RECORD,
                    "{\"schema_version\":1,\"kind\":\"app\",\"label\":\"App\"}\n",
                )
            }),
        ),
        (
            "id",
            Box::new(|target: &Path| {
                write(
                    target,
                    RECORD,
                    "{\"schema_version\":1,\"kind\":\"App kind\"}\n",
                )
            }),
        ),
        (
            "folder",
            Box::new(|target: &Path| fs::create_dir(target.join(RECORD)).unwrap()),
        ),
    ];
    #[cfg(unix)]
    cases.push((
        "link",
        Box::new(|target: &Path| {
            let outside = target.parent().unwrap().join("record.json");
            fs::write(&outside, APP_RECORD).unwrap();
            std::os::unix::fs::symlink(outside, target.join(RECORD)).unwrap();
        }),
    ));
    for (case, setup) in cases {
        let (tree, target) = declared();
        setup(&target);
        let planned = plan_for_host(&target, None, &[], false);
        let text = planned.render_text();
        assert!(
            text.ends_with("kind: unreadable\nconversion: converted\n"),
            "{case}: {text}"
        );
        assert_eq!(
            kind_json(&planned),
            json!({"state": "unreadable"}),
            "{case}"
        );

        // With a kind, the unreadable record is left alone and nothing is refused.
        let planned = plan(&target, &[], app());
        let text = planned.render_text();
        assert!(
            text.ends_with(concat!(
                "kind: unreadable\n",
                "kind-skipped: harness/project-hooks.json exists\n",
                "conversion: converted\n",
            )),
            "{case}: {text}"
        );
        let before = snapshot(tree.path());
        check(
            run(&tree, &["apply", "target", "--kind", "app"]),
            0,
            "conversion: converted\nreceipt: issued\n",
            "",
        );
        assert_eq!(snapshot(tree.path()), before, "{case}");
    }
}

#[test]
fn unreadable_record_refuses_writes_beyond_record() {
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut cases: Vec<(&str, Arrange)> = vec![
        (
            "not json",
            Box::new(|target: &Path| write(target, RECORD, "not json\n")),
        ),
        (
            "array",
            Box::new(|target: &Path| write(target, RECORD, "[1,\"app\"]\n")),
        ),
        (
            "version",
            Box::new(|target: &Path| {
                write(target, RECORD, "{\"schema_version\":2,\"kind\":\"app\"}\n")
            }),
        ),
    ];
    #[cfg(unix)]
    cases.push((
        "link",
        Box::new(|target: &Path| {
            let outside = target.parent().unwrap().join("record.json");
            fs::write(&outside, APP_RECORD).unwrap();
            fs::create_dir_all(target.join("harness")).unwrap();
            std::os::unix::fs::symlink(outside, target.join(RECORD)).unwrap();
        }),
    ));
    const REFUSED: &str = concat!(
        "conversion: refused\n",
        "refusal: kind-record-unreadable harness/project-kind.json\n",
    );
    for (case, setup) in cases {
        // No declaration: the kind would write one and both switch files.
        let (tree, target) = unadopted();
        setup(&target);
        // Control: without a kind the same tree converts.
        let without = plan_for_host(&target, None, &[], false);
        assert_eq!(state(&without), "convertible", "{case}");
        let planned = plan(&target, &[], app());
        let conversion = planned.conversion().unwrap();
        assert_eq!(conversion.state, "refused", "{case}");
        assert!(conversion.operations.is_empty(), "{case}");
        assert_eq!(
            serde_json::to_value(&conversion.refusals).unwrap(),
            json!([{"code": "kind-record-unreadable", "path": RECORD}]),
            "{case}"
        );
        assert_eq!(
            kind_json(&planned),
            json!({"state": "unreadable"}),
            "{case}"
        );
        let text = planned.render_text();
        assert!(
            text.ends_with(&format!("kind: unreadable\n{REFUSED}")),
            "{case}: {text}"
        );
        let before = snapshot(tree.path());
        check(
            run(&tree, &["apply", "target", "--kind", "app"]),
            1,
            REFUSED,
            "mir-init: apply: conversion refused\n",
        );
        assert_eq!(snapshot(tree.path()), before, "{case}");
        assert!(
            fs::symlink_metadata(target.join(RECEIPT)).is_err(),
            "{case}"
        );

        // A declaration with the explicit switch opt-in would write both switch files.
        let (tree, target) = declared();
        setup(&target);
        let before = snapshot(tree.path());
        let options = PlanOptions {
            kind: Some(app()),
            switch_plugins: true,
            ..PlanOptions::default()
        };
        let planned = plan_with_options(&target, None, &options);
        assert_eq!(
            serde_json::to_value(&planned.conversion().unwrap().refusals).unwrap(),
            json!([{"code": "kind-record-unreadable", "path": RECORD}]),
            "{case}"
        );
        check(
            run(
                &tree,
                &["apply", "target", "--kind", "app", "--switch-plugins"],
            ),
            1,
            REFUSED,
            "mir-init: apply: conversion refused\n",
        );
        assert_eq!(snapshot(tree.path()), before, "{case}");
    }
}

#[test]
fn apply_resumes_after_record_write_prefix() {
    let (_tree, target) = unadopted();
    let kind = trial();
    let planned = plan(&target, &[], &kind);
    let conversion = planned.conversion().unwrap();
    assert_eq!(
        operations(conversion),
        [
            ("mkdir", "harness"),
            ("write", RECORD),
            ("mkdir", ".claude"),
            ("write", ".claude/settings.json"),
            ("mkdir", ".codex"),
            ("write", ".codex/config.toml"),
            ("write", DECLARATION),
            ("write", IGNORE),
        ]
    );
    // A folder where the declaration goes stops the apply right after the switch writes.
    fs::create_dir_all(target.join(DECLARATION)).unwrap();
    let error = apply_conversion(&target, conversion).unwrap_err();
    assert_eq!((error.applied, error.operation), (6, Some(6)), "{error:?}");
    assert_eq!(read(&target, RECORD), TRIAL_RECORD);
    assert!(!target.join(IGNORE).exists());

    // The rerun finds its own kind recorded and plans everything still missing.
    fs::remove_dir(target.join(DECLARATION)).unwrap();
    let planned = plan(&target, &[], &kind);
    let text = planned.render_text();
    assert!(
        text.contains(concat!(
            "kind: trial recorded\n",
            "kind-default: harness/project-hooks.json except post-edit-check\n",
        )),
        "{text}"
    );
    let conversion = planned.conversion().unwrap();
    assert_eq!(
        operations(conversion),
        [("write", DECLARATION), ("write", IGNORE)]
    );
    assert_eq!(apply_conversion(&target, conversion).unwrap(), 2);
    assert_eq!(read(&target, RECORD), TRIAL_RECORD);
    assert_eq!(read(&target, DECLARATION), TRIAL_DECLARATION);
    let planned = plan_for_host(&target, None, &[], false);
    assert_eq!(state(&planned), "converted");
    assert!(planned.render_text().contains("kind: trial recorded\n"));
}
