#[path = "../src/digest.rs"]
mod digest;

use handoff_packet::init_plan::{apply_conversion, plan_for_host};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

const MANIFEST: &str = "config/bootstrap-adoption.json";
const RECEIPT: &str = ".mir/bootstrap-receipt.json";
const SETTINGS: &str = ".claude/settings.json";
const README: &str = "README.md";
const STOP: &str = ".claude/hooks/mir-stop.sh";
const STOP_BYTES: &[u8] =
    include_bytes!("../../../docs/_archive/before-mir-central/.claude/hooks/mir-stop.sh");
const REVISION: &str = "1111111111111111111111111111111111111111";
const MISSING: &str = "note: receipt-missing config/bootstrap-adoption.json";
const NOT_READY: &str = "note: receipt-not-ready .mir/bootstrap-receipt.json";
const SETTINGS_EVIDENCE: &str = "note: receipt-evidence .claude/settings.json";
const SETTINGS_STALE: &str = "note: receipt-stale .claude/settings.json";
const MANIFEST_STALE: &str = "note: receipt-stale config/bootstrap-adoption.json";

fn write(root: &Path, path: &str, bytes: impl AsRef<[u8]>) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

fn unadopted() -> (TempDir, PathBuf) {
    let tree = tempfile::tempdir().unwrap();
    let target = tree.path().join("target");
    fs::create_dir_all(target.join(".git")).unwrap();
    write(&target, README, "# Project\n");
    (tree, target)
}

fn manifest(target: &Path) {
    write(
        target,
        MANIFEST,
        json!({"schema_version": 1, "mir_yoke_source_commit": REVISION}).to_string(),
    );
}

fn sha(target: &Path, path: &str) -> String {
    digest::sha256(&fs::read(target.join(path)).unwrap())
}

// An adoption receipt pinning the manifest and these evidence rows, in this order.
fn receipt(target: &Path, status: &str, rows: &[(&str, String)], extra: Value) {
    let mut receipt = json!({
        "mode": "existing_repository_adoption",
        "status": status,
        "source": {"mir_yoke_commit": REVISION},
        "manifest": {"path": MANIFEST, "sha256": sha(target, MANIFEST)},
        "evidence": rows
            .iter()
            .map(|(path, sha256)| json!({"path": path, "sha256": sha256}))
            .collect::<Vec<_>>(),
    });
    receipt
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    write(target, RECEIPT, receipt.to_string());
}

// A Claude settings file with an untouched notification hook and, optionally, the shipped Stop
// registration that conversion removes.
fn settings(stop: bool) -> Value {
    let mut hooks = json!({
        "Notification": [{"hooks": [{"type": "command", "command": "true"}]}]
    });
    if stop {
        hooks["Stop"] = json!([{"hooks": [{
            "type": "command",
            "command": r#"bash "${CLAUDE_PROJECT_DIR}/.claude/hooks/mir-stop.sh""#,
            "timeout": 30
        }]}]);
    }
    json!({"hooks": hooks, "projectSetting": "keep"})
}

// A ready adoption whose settings evidence the conversion will edit.
fn ready_with_shipped_stop() -> (TempDir, PathBuf) {
    let (tree, target) = unadopted();
    write(&target, STOP, STOP_BYTES);
    write(&target, SETTINGS, settings(true).to_string());
    manifest(&target);
    let rows = [
        (README, sha(&target, README)),
        (SETTINGS, sha(&target, SETTINGS)),
    ];
    receipt(&target, "ready", &rows, json!({}));
    (tree, target)
}

fn receipt_notes(target: &Path) -> Vec<String> {
    let plan = plan_for_host(target, None, &[], false);
    plan.conversion()
        .unwrap()
        .notes
        .iter()
        .map(ToString::to_string)
        .filter(|note| note.starts_with("note: receipt-"))
        .collect()
}

#[test]
fn layerless_target_has_no_receipt_note() {
    let (_tree, target) = unadopted();
    let plan = serde_json::to_value(plan_for_host(&target, None, &[], false)).unwrap();
    assert_eq!(plan["conversion"]["notes"], json!([]));
    assert_eq!(plan["conversion"]["state"], "convertible");
}

#[test]
fn manifest_without_receipt_notes_missing() {
    let (_tree, target) = unadopted();
    manifest(&target);
    assert_eq!(receipt_notes(&target), [MISSING]);
    let plan = serde_json::to_value(plan_for_host(&target, None, &[], false)).unwrap();
    assert_eq!(
        plan["conversion"]["notes"],
        json!([{"kind": "receipt-missing", "path": MANIFEST}])
    );
    assert!(
        plan_for_host(&target, None, &[], false)
            .render_text()
            .ends_with(&format!("{MISSING}\n"))
    );
}

#[test]
fn unready_receipt_notes_not_ready() {
    let (_tree, target) = unadopted();
    manifest(&target);
    let rows = [(README, sha(&target, README))];
    receipt(&target, "not_ready", &rows, json!({}));
    // Changed evidence is no stale note while the receipt is not ready.
    write(&target, README, "# Changed\n");
    assert_eq!(receipt_notes(&target), [NOT_READY]);
    // A receipt without a status is not ready either.
    receipt(&target, "ready", &rows, json!({}));
    let mut value: Value =
        serde_json::from_slice(&fs::read(target.join(RECEIPT)).unwrap()).unwrap();
    value.as_object_mut().unwrap().remove("status");
    write(&target, RECEIPT, value.to_string());
    assert_eq!(receipt_notes(&target), [NOT_READY]);
}

#[test]
fn planned_settings_edit_notes_evidence() {
    let (_tree, target) = ready_with_shipped_stop();
    let plan = plan_for_host(&target, None, &[], false);
    let conversion = plan.conversion().unwrap();
    assert_eq!(conversion.state, "convertible", "{}", plan.render_text());
    let operations: Vec<_> = conversion
        .operations
        .iter()
        .map(|operation| (operation.op, operation.path))
        .collect();
    assert!(operations.contains(&("write", SETTINGS)), "{operations:?}");
    assert!(operations.contains(&("delete", STOP)), "{operations:?}");
    // Only the edited evidence is noted; the files still match, so nothing is stale yet.
    assert_eq!(receipt_notes(&target), [SETTINGS_EVIDENCE]);
}

#[test]
fn apply_then_final_plan_notes_stale() {
    let (_tree, target) = ready_with_shipped_stop();
    let plan = plan_for_host(&target, None, &[], false);
    let conversion = plan.conversion().unwrap();
    apply_conversion(&target, conversion).unwrap();
    let plan = plan_for_host(&target, None, &[], false);
    assert_eq!(
        plan.conversion().unwrap().state,
        "converted",
        "{}",
        plan.render_text()
    );
    // README, the first row, still matches; the edited settings, the second row, do not.
    assert_eq!(receipt_notes(&target), [SETTINGS_STALE]);
}

#[test]
fn settings_preference_change_is_not_stale() {
    let (_tree, target) = unadopted();
    let hooks = json!({"Notification": [{"hooks": [{"type": "command", "command": "true"}]}]});
    write(
        &target,
        SETTINGS,
        json!({"hooks": hooks, "model": "first"}).to_string(),
    );
    manifest(&target);
    // The receipt pins the settings by the sorted compact form of their hooks only.
    let hook_hash = digest::sha256(format!("{}\n", json!({"hooks": hooks})).as_bytes());
    let rows = [(README, sha(&target, README)), (SETTINGS, hook_hash)];
    receipt(&target, "ready", &rows, json!({}));
    write(
        &target,
        SETTINGS,
        json!({"hooks": hooks, "model": "second"}).to_string(),
    );
    assert_eq!(receipt_notes(&target), Vec::<String>::new());
    // A hook change is stale, and so is a changed manifest.
    write(
        &target,
        SETTINGS,
        json!({"hooks": {"Notification": []}, "model": "second"}).to_string(),
    );
    assert_eq!(receipt_notes(&target), [SETTINGS_STALE]);
    write(&target, MANIFEST, json!({"schema_version": 1}).to_string());
    assert_eq!(receipt_notes(&target), [MANIFEST_STALE, SETTINGS_STALE]);
}

#[test]
fn refused_plan_has_no_receipt_note() {
    // Each would be noted missing on a plan that is not refused.
    let (_tree, target) = unadopted();
    manifest(&target);
    assert_eq!(receipt_notes(&target), [MISSING]);
    write(&target, "harness/project-hooks.json", "{}");
    let plan = plan_for_host(&target, None, &[], false);
    assert_eq!(plan.conversion().unwrap().state, "refused");
    assert_eq!(receipt_notes(&target), Vec::<String>::new());
    let (_tree, target) = unadopted();
    manifest(&target);
    write(
        &target,
        "harness/project-policy.json",
        r#"{"schema_version":1,"stop_audit":{"review":"on"}}"#,
    );
    let plan = plan_for_host(&target, None, &[], false);
    assert_eq!(plan.conversion().unwrap().state, "refused");
    assert_eq!(receipt_notes(&target), Vec::<String>::new());
}

#[test]
fn planner_starts_no_evaluator() {
    let (tree, target) = unadopted();
    let marker = tree.path().join("evaluator-ran");
    let script = format!("#!/bin/sh\ntouch '{}'\necho ready\n", marker.display());
    write(&target, ".mir/bin/bootstrap-gate", &script);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(
            target.join(".mir/bin/bootstrap-gate"),
            fs::Permissions::from_mode(0o755),
        )
        .unwrap();
    }
    manifest(&target);
    let rows = [(README, sha(&target, README))];
    // The pin matches the script, so an evaluating planner would run it.
    let pin =
        json!({"path": ".mir/bin/bootstrap-gate", "sha256": digest::sha256(script.as_bytes())});
    receipt(&target, "ready", &rows, json!({"native_evaluator": pin}));
    assert_eq!(receipt_notes(&target), Vec::<String>::new());
    assert!(!marker.exists(), "the planner ran the pinned evaluator");
}

// A receipt in the converted form, which names neither a source commit nor a CLI.
fn central(status: &str) -> Value {
    json!({
        "schema_version": 1,
        "mode": "central_form",
        "status": status,
        "project_root": "/synthetic/target",
        "declaration": {"path": "harness/project-hooks.json", "sha256": "0".repeat(64)},
        "policy": null,
        "plugin": null,
        "console": null,
        "observed": {}
    })
}

#[test]
fn central_receipt_gets_its_channel() {
    let (_tree, target) = unadopted();
    write(&target, RECEIPT, central("ready").to_string());
    let plan = plan_for_host(&target, Some(REVISION), &[], false);
    assert_eq!(
        serde_json::to_value(&plan).unwrap()["channels"],
        json!([{"channel": "central-receipt", "marker": RECEIPT,
                "revision": null, "relation": "unknown"}])
    );
    assert!(
        plan.render_text()
            .contains("\nchannel: central-receipt .mir/bootstrap-receipt.json - unknown\n"),
        "{}",
        plan.render_text()
    );
}

#[test]
fn central_receipt_gets_no_note() {
    let (_tree, target) = unadopted();
    write(&target, RECEIPT, central("ready").to_string());
    let plan = plan_for_host(&target, None, &[], false);
    assert_eq!(plan.conversion().unwrap().state, "convertible");
    assert_eq!(receipt_notes(&target), Vec::<String>::new());
    // Its hooks refresh it, so even a pending one is not noted; any other pending one is.
    write(&target, RECEIPT, central("pending").to_string());
    assert_eq!(receipt_notes(&target), Vec::<String>::new());
    let mut other = central("pending");
    other.as_object_mut().unwrap().remove("mode");
    write(&target, RECEIPT, other.to_string());
    assert_eq!(receipt_notes(&target), [NOT_READY]);
}

#[test]
fn central_receipt_beside_manifest_is_not_ready() {
    let (_tree, target) = unadopted();
    manifest(&target);
    write(&target, RECEIPT, central("ready").to_string());
    // The manifest makes it an adoption receipt for the gate, which is then invalid.
    assert_eq!(receipt_notes(&target), [NOT_READY]);
    let plan = serde_json::to_value(plan_for_host(&target, None, &[], false)).unwrap();
    assert_eq!(plan["conversion"]["state"], "convertible");
    assert_eq!(
        plan["channels"][1],
        json!({"channel": "central-receipt", "marker": RECEIPT,
               "revision": null, "relation": "unknown"})
    );
}

const OTHER: &str = "2222222222222222222222222222222222222222";

/// A central receipt with this `plugin` member (`None` leaves the member out), planned with
/// `provider`: the plan as JSON and as text.
fn central_plan(plugin: Option<Value>, provider: Option<&str>) -> (Value, String) {
    let (_tree, target) = unadopted();
    let mut receipt = central("ready");
    let object = receipt.as_object_mut().unwrap();
    match plugin {
        Some(plugin) => object.insert("plugin".to_owned(), plugin),
        None => object.remove("plugin"),
    };
    write(&target, RECEIPT, receipt.to_string());
    let plan = plan_for_host(&target, provider, &[], false);
    (serde_json::to_value(&plan).unwrap(), plan.render_text())
}

fn installed(commit: Value) -> Value {
    json!({"commit": commit, "package_sha256": "0".repeat(64)})
}

/// The receipt's channel line, and that the plan is the converted repository's update.
fn central_channel(plan: &Value, text: &str, revision: Option<&str>, relation: &str) {
    assert_eq!(plan["case"], "adopted", "{text}");
    assert_eq!(plan["route"], "update", "{text}");
    assert_eq!(
        plan["channels"],
        json!([{"channel": "central-receipt", "marker": RECEIPT,
                "revision": revision, "relation": relation}]),
        "{text}"
    );
    let line = format!(
        "\nchannel: central-receipt {RECEIPT} {} {relation}\n",
        revision.unwrap_or("-")
    );
    assert!(text.contains(&line), "{text}");
}

#[test]
fn central_receipt_plugin_commit_same() {
    let (plan, text) = central_plan(Some(installed(json!(REVISION))), Some(REVISION));
    central_channel(&plan, &text, Some(REVISION), "same");
}

#[test]
fn central_receipt_plugin_commit_different() {
    let (plan, text) = central_plan(Some(installed(json!(REVISION))), Some(OTHER));
    central_channel(&plan, &text, Some(REVISION), "different");
    // The revision decides nothing else: case, route, managed copies and conversion match.
    let (same, _) = central_plan(Some(installed(json!(REVISION))), Some(REVISION));
    for field in ["case", "route", "managed", "attention", "conversion"] {
        assert_eq!(plan[field], same[field], "{field}");
    }
}

#[test]
fn central_receipt_plugin_commit_without_provider_unknown() {
    let (plan, text) = central_plan(Some(installed(json!(REVISION))), None);
    central_channel(&plan, &text, Some(REVISION), "unknown");
}

#[test]
fn central_receipt_null_plugin_has_no_revision() {
    for (case, plugin) in [("null", Some(Value::Null)), ("missing", None)] {
        let (plan, text) = central_plan(plugin, Some(REVISION));
        assert_eq!(plan["reason"], Value::Null, "{case}: {text}");
        central_channel(&plan, &text, None, "unknown");
    }
}

#[test]
fn central_receipt_non_string_commit_has_no_revision() {
    // None of these is a malformed marker: the receipt notes speak for an unusable receipt.
    let plugins = [
        installed(json!(7)),
        installed(Value::Null),
        installed(json!({"sha": REVISION})),
        json!({"package_sha256": "0".repeat(64)}),
        json!(REVISION),
    ];
    for plugin in plugins {
        let (plan, text) = central_plan(Some(plugin.clone()), Some(REVISION));
        assert_eq!(plan["reason"], Value::Null, "{plugin}: {text}");
        central_channel(&plan, &text, None, "unknown");
    }
}
