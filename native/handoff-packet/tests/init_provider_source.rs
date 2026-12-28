use handoff_packet::central_receipt::{Issue, issue_with_console};
use handoff_packet::init_plan::{InitPlan, plan_for_host};
use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

const ORIGIN: &str = "https://github.com/youngjin39/mir-yoke.git";
const HOOKS: &[&str] = &[
    ".claude/hooks/pre-compact.sh",
    ".claude/hooks/post-compact.sh",
    ".claude/hooks/compact-resume.sh",
    ".claude/hooks/mir-stop.sh",
    ".claude/hooks/stop-failure-audit.sh",
    ".claude/hooks/user-prompt-submit.sh",
    ".claude/hooks/session-end.sh",
    ".claude/hooks/post-edit-check.sh",
    ".claude/hooks/post-edit-self-ingest.sh",
    ".claude/hooks/pre-tool-use.sh",
    ".claude/hooks/_lib/bootstrap-gate.sh",
    ".claude/hooks/_lib/invocation_log.sh",
    ".claude/hooks/_lib/run-python.sh",
    ".claude/hooks/_lib/tier_dispatch.sh",
    ".claude/hooks/pre-commit-verification.sh",
    ".claude/hooks/tdd-guard.sh",
];

fn git(root: &Path, args: &[&str]) {
    assert!(
        Command::new("git")
            .current_dir(root)
            .args(args)
            .status()
            .unwrap()
            .success()
    );
}

fn fixture() -> TempDir {
    let tree = tempfile::tempdir().unwrap();
    let root = tree.path();
    git(root, &["init", "-q"]);
    git(root, &["remote", "add", "origin", ORIGIN]);
    let put = |path: &str, bytes: &[u8]| {
        let file = root.join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, bytes).unwrap();
    };
    put(
        ".mir/repo-profile.toml",
        br#"[repo]
slug = "mir-yoke"
repository_type = "public_harness_template"
"#,
    );
    put(".gitignore", b".mir/\n");
    put(".claude/settings.json", b"{}");
    put(".codex/hooks.json", b"{}");
    put(
        "harness/project-hooks.json",
        include_bytes!("../../../recipes/project-agent-kit/central/harness/project-hooks.json"),
    );
    let repository = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    // An older checkout of the provider still holds the scripts that are in the archive now.
    let archive = repository.join("docs/_archive/before-mir-central");
    for path in HOOKS {
        let live = repository.join(path);
        let source = if live.is_file() {
            live
        } else {
            archive.join(path)
        };
        put(path, &fs::read(source).unwrap());
    }
    tree
}

fn assert_sources(plan: &InitPlan) {
    let text = plan.render_text();
    let data = json!(plan);
    assert!(!text.contains("operation: delete "), "{text}");
    for path in HOOKS {
        let states: Vec<_> = data["managed"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|entry| entry["path"] == *path)
            .map(|entry| &entry["state"])
            .collect();
        assert_eq!(states, ["source"], "{path}");
        assert!(text.contains(&format!("managed: {path} source\n")));
    }
}

#[test]
fn provider_keeps_hook_sources() {
    let tree = fixture();
    let root = tree.path();
    fs::create_dir(root.join("scripts")).unwrap();
    fs::write(
        root.join("scripts/check.py"),
        "hooks = ['.claude/hooks/mir-stop.sh', 'run-python.sh']\n",
    )
    .unwrap();
    let plan = plan_for_host(root, None, &[], false);
    let text = plan.render_text();
    let data = json!(plan);
    assert_eq!(data["conversion"]["state"], "converted", "{text}");
    assert_eq!(data["conversion"]["operations"], json!([]));
    assert_eq!(data["conversion"]["notes"], json!([]));
    assert!(text.contains("conversion: converted\n"));
    assert_sources(&plan);
}

#[test]
fn provider_keeps_unpublished_sources() {
    let tree = fixture();
    let root = tree.path();
    for path in HOOKS {
        fs::write(root.join(path), "# unpublished change\n").unwrap();
    }
    let plan = plan_for_host(root, None, &[], false);
    let text = plan.render_text();
    assert_eq!(plan.conversion().unwrap().state, "converted", "{text}");
    assert_sources(&plan);
}

#[test]
fn only_the_supply_origin_prevents_deletion() {
    let tree = fixture();
    let root = tree.path();
    git(
        root,
        &[
            "remote",
            "set-url",
            "origin",
            "https://example.invalid/other.git",
        ],
    );
    let deletes = || {
        let plan = plan_for_host(root, None, &[], false);
        plan.conversion()
            .unwrap()
            .operations
            .iter()
            .filter(|op| op.op == "delete")
            .map(|op| op.path)
            .collect::<Vec<_>>()
    };
    let copies = deletes();
    for path in HOOKS {
        assert!(copies.contains(path), "{path}: {copies:?}");
    }
    git(root, &["remote", "set-url", "origin", ORIGIN]);
    assert_eq!(deletes().len(), 0);
}

#[test]
fn provider_keeps_registration_rules() {
    let tree = fixture();
    let root = tree.path();
    let settings = json!({"hooks": {"Stop": [{"hooks": [{
        "type": "command", "command": r#"bash "${CLAUDE_PROJECT_DIR}/.claude/hooks/mir-stop.sh""#
    }]}]}});
    fs::write(root.join(".claude/settings.json"), settings.to_string()).unwrap();
    let plan = plan_for_host(root, None, &[], false);
    let data = json!(plan);
    assert_eq!(
        data["attention"],
        json!([{
            "kind": "duplicate-delivery", "path": ".claude/settings.json", "event": "Stop"
        }]),
        "{}",
        plan.render_text()
    );
    assert_eq!(data["conversion"]["state"], "convertible");
    assert!(
        plan.render_text()
            .contains("operation: write .claude/settings.json\n")
    );
    assert_sources(&plan);
}

#[test]
fn provider_edits_guard_registration_and_checks_unserved_events() {
    let tree = fixture();
    let root = tree.path();
    let group = json!({"matcher": "^(Bash|apply_patch|Edit|Write)$", "hooks": [{
        "type": "command", "command": r#"bash "${CLAUDE_PROJECT_DIR}/.claude/hooks/pre-tool-use.sh""#
    }]});
    let settings = root.join(".claude/settings.json");
    fs::write(
        &settings,
        json!({"hooks":{"PreToolUse":[group]}}).to_string(),
    )
    .unwrap();
    let plan = plan_for_host(root, None, &[], false);
    assert!(
        plan.render_text()
            .contains("operation: write .claude/settings.json\n")
    );
    assert_sources(&plan);
    fs::write(
        &settings,
        json!({"hooks":{"PermissionRequest":[group]}}).to_string(),
    )
    .unwrap();
    let plan = plan_for_host(root, None, &[], false);
    assert_eq!(
        json!(plan)["conversion"]["refusals"],
        json!([{
            "code": "guard-event-unserved", "path": ".claude/settings.json", "detail": "PermissionRequest"
        }])
    );
}

#[test]
fn provider_receives_central_receipt() {
    let tree = fixture();
    let root = tree.path();
    assert_eq!(
        issue_with_console(root, None, false, None).unwrap(),
        Issue::Issued
    );
    let receipt: Value =
        serde_json::from_slice(&fs::read(root.join(".mir/bootstrap-receipt.json")).unwrap())
            .unwrap();
    assert_eq!(receipt["mode"], "central_form");
    assert_eq!(receipt["status"], "ready");
}
