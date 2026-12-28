use handoff_packet::init_plan::{apply_conversion, plan};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const DECLARATION: &str = "harness/project-hooks.json";
const GUARD: &str = ".claude/hooks/pre-tool-use.sh";
const CLAUDE: &str = ".claude/settings.json";
const CLAUDE_LOCAL: &str = ".claude/settings.local.json";
const CODEX: &str = ".codex/hooks.json";
const DOUBLE: &str = "double-pre-tool-guard";
const CURRENT: &[u8] = include_bytes!("../../../.claude/hooks/pre-tool-use.sh");
const OLDER: &[u8] = include_bytes!("fixtures/w1/pre-tool-use.reference.sh");
const STOP: &str = ".claude/hooks/mir-stop.sh";
const STOP_BYTES: &[u8] =
    include_bytes!("../../../docs/_archive/before-mir-central/.claude/hooks/mir-stop.sh");
const CENTRAL: &[u8] =
    include_bytes!("../../../recipes/project-agent-kit/central/harness/project-hooks.json");

fn entries() -> Value {
    serde_json::from_str(include_str!("fixtures/guard-plan/entries.json")).unwrap()
}

fn write(root: &Path, path: &str, bytes: impl AsRef<[u8]>) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

fn declaration(root: &Path, name: &str) {
    let bytes = if name == "central" {
        CENTRAL.to_vec()
    } else {
        let value = &entries()["declarations"][name];
        assert!(value.is_object(), "missing declaration {name}");
        serde_json::to_vec(value).unwrap()
    };
    write(root, DECLARATION, bytes);
}

fn registration(root: &Path, path: &str, event: &str, stop_peer: bool) -> Vec<u8> {
    let runtime = if path == CODEX { "codex" } else { "claude" };
    let data = entries();
    let command = data["commands"][runtime].as_str().unwrap();
    registration_with_command(root, path, event, stop_peer, command)
}

fn registration_with_command(
    root: &Path,
    path: &str,
    event: &str,
    stop_peer: bool,
    command: &str,
) -> Vec<u8> {
    let data = entries();
    let mut group = data["group"].clone();
    group["hooks"][0]["command"] = json!(command);
    let mut document = json!({"hooks": {event: [group]}});
    if stop_peer {
        document["hooks"]["Stop"] = data["stop"].clone();
    }
    let bytes = serde_json::to_vec_pretty(&document).unwrap();
    write(root, path, &bytes);
    bytes
}

// Guard bytes in no index: a copy that is not a shipped version, so the guard stays registered.
fn local_change(bytes: &[u8]) -> Vec<u8> {
    let mut changed = bytes.to_vec();
    changed.extend_from_slice(b"\n# Local change\n");
    changed
}

fn git_init(root: &Path) {
    let output = Command::new("git")
        .current_dir(root)
        .args(["init", "--quiet", "--template="])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
}

fn assert_double(root: &Path, settings: &[&str]) {
    let planned = plan(root, None);
    let conversion = planned.conversion().unwrap();
    assert_eq!(conversion.state, "refused", "{}", planned.render_text());
    assert!(conversion.operations.is_empty());
    let mut paths: Vec<_> = conversion
        .refusals
        .iter()
        .filter(|entry| entry.code == DOUBLE)
        .map(|entry| entry.path.as_deref().unwrap())
        .collect();
    paths.sort_unstable();
    let mut expected = settings.to_vec();
    expected.push(DECLARATION);
    expected.sort_unstable();
    assert_eq!(paths, expected);
    for path in expected {
        assert!(
            planned
                .render_text()
                .contains(&format!("refusal: {DOUBLE} {path}"))
        );
    }
}

#[test]
fn plan_reports_double_guard_without_converting() {
    // A shipped copy goes with its registrations instead (the test after this one).
    let changed = local_change(CURRENT);
    let older = local_change(OLDER);
    for (selection, script, registrations) in [
        ("all", &changed[..], &[(CLAUDE, "PreToolUse")][..]),
        ("explicit", &changed[..], &[(CODEX, "PreToolUse")][..]),
        (
            "central",
            &changed[..],
            &[
                (CLAUDE, "PreToolUse"),
                (CODEX, "PreToolUse"),
                (CLAUDE_LOCAL, "PermissionRequest"),
            ][..],
        ),
        ("all", &older[..], &[(CODEX, "PermissionRequest")][..]),
        ("all", &changed[..], &[(CLAUDE, "PreToolUse")][..]),
    ] {
        let tree = tempfile::tempdir().unwrap();
        let root = tree.path();
        git_init(root);
        declaration(root, selection);
        write(root, GUARD, script);
        for &(path, event) in registrations {
            registration(root, path, event, false);
        }

        let paths: Vec<_> = registrations.iter().map(|(path, _)| *path).collect();
        assert_double(root, &paths);
    }
}

// The same rows with the bytes this repository shipped: the copy is planned for deletion with
// its registration, so no guard is served twice.
#[test]
fn shipped_guard_planned_for_deletion_with_registrations() {
    for (selection, script, path, event) in [
        ("all", CURRENT, CLAUDE, "PreToolUse"),
        ("explicit", CURRENT, CODEX, "PreToolUse"),
        ("all", OLDER, CODEX, "PreToolUse"),
    ] {
        let tree = tempfile::tempdir().unwrap();
        let root = tree.path();
        git_init(root);
        declaration(root, selection);
        write(root, GUARD, script);
        registration(root, path, event, false);
        let planned = plan(root, None);
        let text = planned.render_text();
        let conversion = planned.conversion().unwrap();
        assert_eq!(
            conversion.state, "convertible",
            "{selection} {path} {event}: {text}"
        );
        assert!(!text.contains(DOUBLE), "{text}");
        let operations: Vec<_> = conversion
            .operations
            .iter()
            .map(|operation| (operation.op, operation.path))
            .collect();
        for operation in [("delete", GUARD), ("write", path)] {
            assert!(operations.contains(&operation), "{operation:?}: {text}");
        }
        apply_conversion(root, conversion).unwrap();
        assert!(!root.join(GUARD).exists());
        assert!(
            !fs::read_to_string(root.join(path))
                .unwrap()
                .contains("pre-tool-use.sh"),
            "{path}"
        );
    }
}

#[test]
fn historical_registrations_count_for_both_events() {
    for (path, command) in [
        (CLAUDE, "bash .claude/hooks/pre-tool-use.sh"), // a3634c32
        (CLAUDE_LOCAL, ".claude/hooks/pre-tool-use.sh"), // 72882eb6
        (CODEX, ".claude/hooks/pre-tool-use.sh"),       // a3634c32 and 72882eb6
    ] {
        for event in ["PreToolUse", "PermissionRequest"] {
            let tree = tempfile::tempdir().unwrap();
            let root = tree.path();
            git_init(root);
            declaration(root, "all");
            write(root, GUARD, local_change(OLDER));
            registration_with_command(root, path, event, false, command);
            assert_double(root, &[path]);
        }
    }
}

#[test]
fn git_dependent_codex_registration_requires_target_git_root() {
    let tree = tempfile::tempdir().unwrap();
    let root = tree.path();
    declaration(root, "explicit");
    write(root, GUARD, CURRENT);
    registration(root, CODEX, "PreToolUse", false);
    let planned = plan(root, None);
    assert_eq!(planned.git(), "none");
    assert!(!planned.render_text().contains(DOUBLE));
    assert_eq!(planned.conversion().unwrap().state, "convertible");
}

#[test]
fn registered_guard_requires_a_script() {
    let tree = tempfile::tempdir().unwrap();
    let root = tree.path();
    declaration(root, "all");
    registration(root, CLAUDE, "PreToolUse", false);
    let planned = plan(root, None);
    assert!(!planned.render_text().contains(DOUBLE));
    assert_eq!(planned.conversion().unwrap().state, "convertible");
}

#[test]
fn guard_script_size_does_not_limit_detection() {
    let tree = tempfile::tempdir().unwrap();
    let root = tree.path();
    declaration(root, "all");
    registration(root, CLAUDE, "PreToolUse", false);
    let mut script = CURRENT.to_vec();
    script.extend(b"# padding\n".repeat(105_000));
    write(root, GUARD, script);
    assert_double(root, &[CLAUDE]);
}

#[cfg(unix)]
#[test]
fn linked_guard_counts_with_a_regular_target() {
    use std::os::unix::fs::symlink;

    let tree = tempfile::tempdir().unwrap();
    let root = tree.path().join("project");
    declaration(&root, "all");
    registration(&root, CLAUDE, "PreToolUse", false);
    let guard = root.join(GUARD);
    fs::create_dir_all(guard.parent().unwrap()).unwrap();
    symlink("../../local-guard.sh", &guard).unwrap();
    assert!(!plan(&root, None).render_text().contains(DOUBLE));
    write(&root, "local-guard.sh", CURRENT);
    assert_double(&root, &[CLAUDE]);
    fs::remove_file(&guard).unwrap();
    write(tree.path(), "outside-guard.sh", CURRENT);
    // The registration runs the script wherever the link leads.
    symlink(tree.path().join("outside-guard.sh"), &guard).unwrap();
    assert_double(&root, &[CLAUDE]);
    fs::remove_file(tree.path().join("outside-guard.sh")).unwrap();
    assert!(!plan(&root, None).render_text().contains(DOUBLE));
    // A folder behind the link runs nothing either.
    fs::remove_file(&guard).unwrap();
    symlink(tree.path(), &guard).unwrap();
    assert!(!plan(&root, None).render_text().contains(DOUBLE));
}

#[test]
fn guard_declaration_exception_preserves_local() {
    for (selection, path) in [
        ("except", CLAUDE),
        ("explicit-except", CODEX),
        ("unselected-except", CLAUDE),
    ] {
        let tree = tempfile::tempdir().unwrap();
        let root = tree.path();
        git_init(root);
        declaration(root, selection);
        write(root, GUARD, CURRENT);
        write(root, STOP, STOP_BYTES);
        // A kept registration document may not deliver a served job too (a Stop peer would be
        // refused as a duplicate delivery).
        let before = registration(root, path, "PreToolUse", false);

        let planned = plan(root, None);
        assert!(!planned.render_text().contains(DOUBLE));
        let conversion = planned.conversion().unwrap();
        assert_eq!(conversion.state, "convertible", "{selection}");
        apply_conversion(root, conversion).unwrap();
        assert!(
            fs::read(root.join(path)).unwrap() == before,
            "{selection} changed the settings bytes"
        );
        assert_eq!(fs::read(root.join(GUARD)).unwrap(), CURRENT);
        assert_eq!(fs::read(root.join(STOP)).unwrap(), STOP_BYTES);
        assert_eq!(fs::read(root.join(".gitignore")).unwrap(), b".mir/\n");
    }
}

#[test]
fn excepted_guard_retains_kit_hook_files_and_directories() {
    const LAUNCHER: &str = ".claude/hooks/_lib/run-python.sh";
    const LOGGER: &str = ".claude/hooks/_lib/invocation_log.sh";
    const RENDERER: &str = "scripts/render-hook-configs.py";
    let tree = tempfile::tempdir().unwrap();
    let root = tree.path();
    declaration(root, "except");
    let settings = registration(root, CLAUDE_LOCAL, "PreToolUse", false);
    write(root, GUARD, CURRENT);
    write(
        root,
        "harness/project-agent-kit.json",
        include_bytes!("fixtures/kit-record/form5.json"),
    );
    write(
        root,
        "scripts/mir.sh",
        include_bytes!("../../../recipes/project-agent-kit/central/scripts/mir.sh"),
    );
    let copies = [
        (
            LAUNCHER,
            &include_bytes!("../../../templates/common-harness/.claude/hooks/_lib/run-python.sh")[..],
        ),
        (
            LOGGER,
            &include_bytes!(
                "../../../templates/common-harness/.claude/hooks/_lib/invocation_log.sh"
            )[..],
        ),
    ];
    for (path, bytes) in copies {
        write(root, path, bytes);
    }
    write(
        root,
        RENDERER,
        include_bytes!("../../../templates/common-harness/scripts/render-hook-configs.py"),
    );

    let planned = plan(root, None);
    let conversion = planned.conversion().unwrap();
    assert_eq!(conversion.state, "convertible", "{}", planned.render_text());
    assert!(
        conversion
            .operations
            .iter()
            .all(|op| !op.path.starts_with(".claude"))
    );
    apply_conversion(root, conversion).unwrap();
    for (path, bytes) in copies {
        assert_eq!(fs::read(root.join(path)).unwrap(), bytes, "{path}");
    }
    assert_eq!(fs::read(root.join(GUARD)).unwrap(), CURRENT);
    assert_eq!(fs::read(root.join(CLAUDE_LOCAL)).unwrap(), settings);
    assert!(!root.join(RENDERER).exists());
}

#[cfg(unix)]
#[test]
fn excepted_guard_link_target_refuses_kit_cleanup() {
    const RENDERER: &str = "scripts/render-hook-configs.py";
    let tree = tempfile::tempdir().unwrap();
    let root = tree.path();
    declaration(root, "except");
    registration(root, CLAUDE_LOCAL, "PreToolUse", false);
    write(
        root,
        "harness/project-agent-kit.json",
        include_bytes!("fixtures/kit-record/form5.json"),
    );
    write(
        root,
        "scripts/mir.sh",
        include_bytes!("../../../recipes/project-agent-kit/central/scripts/mir.sh"),
    );
    write(
        root,
        RENDERER,
        include_bytes!("../../../templates/common-harness/scripts/render-hook-configs.py"),
    );
    fs::create_dir_all(root.join(".claude/hooks")).unwrap();
    std::os::unix::fs::symlink("../../scripts/render-hook-configs.py", root.join(GUARD)).unwrap();

    let planned = plan(root, None);
    let conversion = planned.conversion().unwrap();
    assert_eq!(conversion.state, "refused", "{}", planned.render_text());
    assert!(conversion.operations.is_empty());
    assert!(
        conversion
            .refusals
            .iter()
            .any(|refusal| refusal.code == "reference" && refusal.path.as_deref() == Some(RENDERER))
    );
    assert!(root.join(RENDERER).is_file());
}

#[test]
fn excepted_guard_retains_opt_in_script_with_split_command_word() {
    let tree = tempfile::tempdir().unwrap();
    let root = tree.path();
    declaration(root, "except");
    write(root, GUARD, CURRENT);
    write(root, STOP, STOP_BYTES);
    let mut settings: Value =
        serde_json::from_slice(&registration(root, CLAUDE, "PreToolUse", true)).unwrap();
    settings["hooks"]["Stop"][0]["hooks"][0]["command"] =
        json!(r#"bash "${CLAUDE_PROJECT_DIR}/.claude/hooks/mir-"stop.sh"#);
    let settings = serde_json::to_vec(&settings).unwrap();
    write(root, CLAUDE, &settings);
    let planned = plan(root, None);
    let conversion = planned.conversion().unwrap();
    assert_eq!(conversion.state, "convertible", "{}", planned.render_text());
    apply_conversion(root, conversion).unwrap();
    assert_eq!(fs::read(root.join(STOP)).unwrap(), STOP_BYTES);
    assert_eq!(fs::read(root.join(CLAUDE)).unwrap(), settings);
}

fn snapshot(root: &Path, dir: &Path) -> Vec<(PathBuf, Option<Vec<u8>>)> {
    let mut result = Vec::new();
    for entry in fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        let relative = path.strip_prefix(root).unwrap().to_path_buf();
        if entry.file_type().unwrap().is_dir() {
            result.push((relative, None));
            result.extend(snapshot(root, &path));
        } else {
            result.push((relative, Some(fs::read(path).unwrap())));
        }
    }
    result.sort_unstable();
    result
}

#[test]
fn undeclared_guard_refuses_proposed_declaration_and_apply() {
    let tree = tempfile::tempdir().unwrap();
    let root = tree.path();
    git_init(root);
    write(root, GUARD, local_change(CURRENT));
    registration(root, CLAUDE, "PreToolUse", false);
    let before = snapshot(root, root);

    assert_double(root, &[CLAUDE]);
    let planned = plan(root, None);
    let error = apply_conversion(root, planned.conversion().unwrap()).unwrap_err();
    assert_eq!(error.applied, 0);
    assert_eq!(snapshot(root, root), before);
}

#[test]
fn guard_controls_keep_the_existing_plan_bytes() {
    for (selection, expected_text, expected_json) in [
        (
            None,
            &include_bytes!("fixtures/guard-plan/absent.txt")[..],
            &include_bytes!("fixtures/guard-plan/absent.json")[..],
        ),
        (
            Some("invalid"),
            &include_bytes!("fixtures/guard-plan/invalid.txt")[..],
            &include_bytes!("fixtures/guard-plan/invalid.json")[..],
        ),
        (
            Some("unselected"),
            &include_bytes!("fixtures/guard-plan/unselected.txt")[..],
            &include_bytes!("fixtures/guard-plan/unselected.json")[..],
        ),
    ] {
        let tree = tempfile::tempdir().unwrap();
        let root = tree.path();
        if let Some(name) = selection {
            declaration(root, name);
            write(root, GUARD, CURRENT);
            registration(root, CLAUDE, "PreToolUse", false);
        }
        let planned = plan(root, None);
        assert_eq!(
            planned.render_text().as_bytes(),
            expected_text,
            "{selection:?}"
        );
        let actual_json = format!("{}\n", serde_json::to_string(&planned).unwrap());
        assert_eq!(actual_json.as_bytes(), expected_json, "{selection:?}");
    }
}

#[test]
fn guard_registration_counts_any_command_form_on_a_guard_event() {
    for (event, field, replacement, counted) in [
        ("PostToolUse", "matcher", None, false),
        ("PreToolUse", "matcher", Some("Bash"), true),
        (
            "PreToolUse",
            "command",
            Some("bash ./.claude/hooks/pre-tool-use.sh"),
            true,
        ),
        ("PreToolUse", "commandWindows", Some("echo other"), true),
        ("PreToolUse", "type", Some("prompt"), false),
    ] {
        let tree = tempfile::tempdir().unwrap();
        let root = tree.path();
        declaration(root, "all");
        write(root, GUARD, local_change(CURRENT));
        let mut value: Value =
            serde_json::from_slice(&registration(root, CLAUDE, event, false)).unwrap();
        if let Some(replacement) = replacement {
            let group = &mut value["hooks"][event][0];
            let fields = if field == "matcher" {
                group
            } else {
                &mut group["hooks"][0]
            };
            fields[field] = json!(replacement);
        }
        write(root, CLAUDE, serde_json::to_vec(&value).unwrap());

        if counted {
            assert_double(root, &[CLAUDE]);
            continue;
        }
        let planned = plan(root, None);
        assert!(!planned.render_text().contains(DOUBLE), "{event} {field}");
        assert_eq!(planned.conversion().unwrap().state, "convertible");
    }
}

#[test]
fn guard_selection_keeps_the_nine_job_projection() {
    let tree = tempfile::tempdir().unwrap();
    let root = tree.path();
    declaration(root, "explicit");
    let planned = plan(root, None);
    let value = serde_json::to_value(&planned).unwrap();
    assert_eq!(
        value["declared"],
        json!({
            "jobs": [
                {"job": "pre-compact", "served": false},
                {"job": "post-compact", "served": false},
                {"job": "compact-resume", "served": false},
                {"job": "stop-audit", "served": false},
                {"job": "stop-failure-audit", "served": false},
                {"job": "prompt-submit", "served": false},
                {"job": "session-end", "served": false},
                {"job": "post-edit-check", "served": false},
                {"job": "post-edit-memory-sync", "served": false}
            ],
            "unknown": ["pre-tool-use"]
        })
    );
    declaration(root, "central");
    let value = serde_json::to_value(plan(root, None)).unwrap();
    assert!(value.get("declared").is_none());
    assert_eq!(
        value["managed"],
        json!([{"path": DECLARATION, "state": "central"}])
    );
}
