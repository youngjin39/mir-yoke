use handoff_packet::init_plan::{Conversion, apply_conversion, plan_for_host};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

const DECLARATION: &str = "harness/project-hooks.json";
const GUARD: &str = ".claude/hooks/pre-tool-use.sh";
const CLAUDE: &str = ".claude/settings.json";
const CLAUDE_LOCAL: &str = ".claude/settings.local.json";
const CODEX: &str = ".codex/hooks.json";
const STOP: &str = ".claude/hooks/mir-stop.sh";
const STOP_BYTES: &[u8] =
    include_bytes!("../../../docs/_archive/before-mir-central/.claude/hooks/mir-stop.sh");
const DOUBLE: &str = "double-pre-tool-guard";
const PUBLISHED_MATCHER: &str = "^(Bash|apply_patch|Edit|Write)$";
const WIDE_MATCHER: &str = "Bash|Edit|Write|MultiEdit|apply_patch|Read";
const SERVED: &str = r#"{"schema_version":4,"delivery":"plugin","jobs":"all","except":[]}"#;
const OWN_START: &str = "bash .claude/hooks/sample-session-start.sh";

fn write(root: &Path, path: &str, bytes: impl AsRef<[u8]>) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

// A project with a Git root and its own guard script.
fn project() -> (TempDir, PathBuf) {
    let tree = tempfile::tempdir().unwrap();
    let target = tree.path().join("target");
    fs::create_dir_all(target.join(".git")).unwrap();
    write(&target, GUARD, "#!/bin/sh\nexit 0\n");
    (tree, target)
}

fn group(matcher: Option<&str>, kind: &str, command: &str) -> Value {
    let mut group = json!({"hooks": [{"type": kind, "command": command, "timeout": 30}]});
    if let Some(matcher) = matcher {
        group["matcher"] = json!(matcher);
    }
    group
}

fn settings(event: &str, group: Value) -> Vec<u8> {
    serde_json::to_vec_pretty(&json!({"hooks": {event: [group]}})).unwrap()
}

fn refusals(conversion: &Conversion) -> Vec<(&str, Option<&str>)> {
    conversion
        .refusals
        .iter()
        .map(|refusal| (refusal.code, refusal.path.as_deref()))
        .collect()
}

fn assert_double(target: &Path, except: &[&str], path: &str) {
    let planned = plan_for_host(target, None, except, false);
    let text = planned.render_text();
    let conversion = planned.conversion().unwrap();
    assert_eq!(conversion.state, "refused", "{path}: {text}");
    assert!(conversion.operations.is_empty(), "{path}");
    let mut doubles: Vec<_> = refusals(conversion)
        .into_iter()
        .filter(|(code, _)| *code == DOUBLE)
        .map(|(_, path)| path.unwrap())
        .collect();
    doubles.sort_unstable();
    let mut expected = vec![path, DECLARATION];
    expected.sort_unstable();
    assert_eq!(doubles, expected, "{text}");
    for path in expected {
        assert!(
            text.contains(&format!("refusal: {DOUBLE} {path}\n")),
            "{text}"
        );
    }
}

fn assert_not_double(target: &Path, except: &[&str]) {
    let planned = plan_for_host(target, None, except, false);
    let text = planned.render_text();
    assert!(!text.contains(DOUBLE), "{except:?}: {text}");
    assert_eq!(planned.conversion().unwrap().state, "convertible", "{text}");
}

fn notes(target: &Path, except: &[&str]) -> Value {
    serde_json::to_value(plan_for_host(target, None, except, false)).unwrap()["conversion"]["notes"]
        .clone()
}

fn own_start_note() -> Value {
    json!({"kind": "own-session-start", "path": CODEX})
}

fn has_own_start(target: &Path, except: &[&str]) -> bool {
    notes(target, except)
        .as_array()
        .unwrap()
        .contains(&own_start_note())
}

// Each form names the guard script, but none is a published registration.
fn unpublished_forms() -> [(&'static str, &'static str, Value); 3] {
    [
        (
            CLAUDE,
            "PreToolUse",
            group(
                Some(WIDE_MATCHER),
                "command",
                r#"bash "${CLAUDE_PROJECT_DIR}/.claude/hooks/pre-tool-use.sh""#,
            ),
        ),
        (
            CLAUDE_LOCAL,
            "PermissionRequest",
            group(
                Some(PUBLISHED_MATCHER),
                "command",
                r#""$CLAUDE_PROJECT_DIR"/.claude/hooks/pre-tool-use.sh"#,
            ),
        ),
        (
            CODEX,
            "PreToolUse",
            group(
                None,
                "command",
                r#"project_root="$(git rev-parse --show-toplevel)"; "$project_root/.claude/hooks/pre-tool-use.sh""#,
            ),
        ),
    ]
}

#[test]
fn unpublished_guard_counted_when_served() {
    for (path, event, registration) in unpublished_forms() {
        // Served by the declaration.
        let (_tree, target) = project();
        write(&target, path, settings(event, registration.clone()));
        write(&target, DECLARATION, SERVED);
        assert_double(&target, &[], path);

        // Served by the central declaration a project without one would receive.
        let (_tree, target) = project();
        write(&target, path, settings(event, registration));
        assert_double(&target, &[], path);
        assert_double(&target, &["session-start"], path);

        // Without the script the registration runs nothing.
        fs::remove_file(target.join(GUARD)).unwrap();
        assert_not_double(&target, &[]);
    }
}

// A shipped stop-audit copy beside the guard: the excepted guard keeps the hook tree and the
// settings document whole, exactly as a published guard is kept. The document registers no job
// the new declaration serves, so nothing kept there is delivered twice.
#[test]
fn unpublished_guard_kept_with_cli_except() {
    let (_tree, target) = project();
    write(&target, STOP, STOP_BYTES);
    let document = json!({"hooks": {"PreToolUse": [group(
        Some(WIDE_MATCHER),
        "command",
        r#""$CLAUDE_PROJECT_DIR"/.claude/hooks/pre-tool-use.sh"#,
    )]}});
    let before = serde_json::to_vec_pretty(&document).unwrap();
    write(&target, CLAUDE, &before);
    let guard = fs::read(target.join(GUARD)).unwrap();
    // Control: without the exception the guard would run twice.
    assert_double(&target, &[], CLAUDE);

    let planned = plan_for_host(&target, None, &["pre-tool-use"], false);
    let conversion = planned.conversion().unwrap();
    assert_eq!(conversion.state, "convertible", "{}", planned.render_text());
    assert_eq!(refusals(conversion), []);
    apply_conversion(&target, conversion).unwrap();
    assert_eq!(fs::read(target.join(CLAUDE)).unwrap(), before);
    assert_eq!(fs::read(target.join(GUARD)).unwrap(), guard);
    assert_eq!(fs::read(target.join(STOP)).unwrap(), STOP_BYTES);
    for except in [&[][..], &["pre-tool-use"][..]] {
        let planned = plan_for_host(&target, None, except, false);
        let conversion = planned.conversion().unwrap();
        assert_eq!(
            conversion.state,
            "converted",
            "{except:?}: {}",
            planned.render_text()
        );
        assert_eq!(refusals(conversion), [], "{except:?}");
    }
}

#[test]
fn prompt_type_action_not_counted() {
    let command = "bash .claude/hooks/pre-tool-use.sh";
    for (path, event) in [(CLAUDE, "PreToolUse"), (CODEX, "PermissionRequest")] {
        let (_tree, target) = project();
        write(
            &target,
            path,
            settings(event, group(Some(WIDE_MATCHER), "prompt", command)),
        );
        assert_not_double(&target, &[]);
        // Control: the same action as a command is the project's guard.
        write(
            &target,
            path,
            settings(event, group(Some(WIDE_MATCHER), "command", command)),
        );
        assert_double(&target, &[], path);
    }
}

#[test]
fn codex_session_start_noted_when_served() {
    for matcher in [None, Some("startup"), Some("startup|resume")] {
        for declaration in [None, Some(SERVED)] {
            let (_tree, target) = project();
            if let Some(bytes) = declaration {
                write(&target, DECLARATION, bytes);
            }
            write(
                &target,
                CODEX,
                settings("SessionStart", group(matcher, "command", OWN_START)),
            );
            assert_eq!(
                notes(&target, &[]),
                json!([own_start_note()]),
                "{matcher:?} {declaration:?}"
            );
            let text = plan_for_host(&target, None, &[], false).render_text();
            assert!(
                text.ends_with("note: own-session-start .codex/hooks.json\n"),
                "{text}"
            );
        }
    }
    // A compact-only group beside the project's own group does not hide it.
    let (_tree, target) = project();
    let document = json!({"hooks": {"SessionStart": [
        group(Some("^compact$"), "command", "bash scripts/sample-resume.sh"),
        group(Some("startup"), "command", OWN_START),
    ]}});
    write(&target, CODEX, document.to_string());
    assert!(has_own_start(&target, &[]));
}

#[test]
fn compact_only_or_claude_session_start_not_noted() {
    let (_tree, target) = project();
    write(
        &target,
        CODEX,
        settings(
            "SessionStart",
            group(
                Some("^compact$"),
                "command",
                "bash scripts/sample-resume.sh",
            ),
        ),
    );
    assert!(!has_own_start(&target, &[]));

    for path in [CLAUDE, CLAUDE_LOCAL] {
        let (_tree, target) = project();
        write(
            &target,
            path,
            settings("SessionStart", group(None, "command", OWN_START)),
        );
        assert!(!has_own_start(&target, &[]), "{path}");
        assert!(
            !plan_for_host(&target, None, &[], false)
                .render_text()
                .contains("own-session-start"),
            "{path}"
        );
    }
}

#[test]
fn session_start_note_absent_when_excepted() {
    let excepting =
        r#"{"schema_version":4,"delivery":"plugin","jobs":"all","except":["session-start"]}"#;
    let listed = r#"{"schema_version":4,"delivery":"plugin","jobs":["stop-audit"],"except":[]}"#;
    let (_tree, target) = project();
    write(
        &target,
        CODEX,
        settings("SessionStart", group(None, "command", OWN_START)),
    );
    // Control: served without an exception.
    assert!(has_own_start(&target, &[]));
    // The command line excepts it while no declaration exists.
    assert!(!has_own_start(&target, &["session-start"]));
    assert!(has_own_start(&target, &["pre-compact"]));
    // The declaration excepts it, or does not select it.
    for declaration in [excepting, listed] {
        write(&target, DECLARATION, declaration);
        assert!(!has_own_start(&target, &[]), "{declaration}");
    }
}

const RESUME: &str = ".claude/hooks/compact-resume.sh";
const RESUME_BYTES: &[u8] =
    include_bytes!("../../../docs/_archive/before-mir-central/.claude/hooks/compact-resume.sh");
const STOP_COMMAND: &str = r#"bash "${CLAUDE_PROJECT_DIR}/.claude/hooks/mir-stop.sh""#;
const CODEX_RESUME: &str = r#"project_root="$(git rev-parse --show-toplevel)" && CLAUDE_PROJECT_DIR="$project_root" bash "$project_root/.claude/hooks/compact-resume.sh""#;
const UNMATCHED_GUARD: &str = "bash .claude/hooks/pre-tool-use.sh";

// Shipped stop-audit and compact-resume copies, whose bytes the adoption index holds, with the
// published registrations the conversion removes. With `own`, both documents also hold the
// project's unmatched guard and Codex its own start group.
fn shipped(target: &Path, own: bool) {
    write(target, STOP, STOP_BYTES);
    write(target, RESUME, RESUME_BYTES);
    let mut claude = json!({"hooks": {"Stop": [group(None, "command", STOP_COMMAND)]}});
    let mut codex =
        json!({"hooks": {"SessionStart": [group(Some("^compact$"), "command", CODEX_RESUME)]}});
    if own {
        for document in [&mut claude, &mut codex] {
            document["hooks"]["PreToolUse"] = json!([group(None, "command", UNMATCHED_GUARD)]);
        }
        codex["hooks"]["SessionStart"]
            .as_array_mut()
            .unwrap()
            .insert(0, group(Some("startup"), "command", OWN_START));
    }
    write(target, CLAUDE, claude.to_string());
    write(target, CODEX, codex.to_string());
}

// No index holds guard bytes, so what the conversion deletes or unregisters is only the shipped
// copies; beside the project's unregistered guard script they count as no guard and no start.
#[test]
fn shipped_guard_copy_removed_by_conversion_not_counted() {
    let (_tree, target) = project();
    shipped(&target, false);
    assert_not_double(&target, &[]);
    assert!(!has_own_start(&target, &[]));
    let planned = plan_for_host(&target, None, &[], false);
    let conversion = planned.conversion().unwrap();
    let deleted: Vec<_> = conversion
        .operations
        .iter()
        .filter(|operation| operation.op == "delete")
        .map(|operation| operation.path)
        .collect();
    assert_eq!(deleted, [RESUME, STOP], "{}", planned.render_text());
    apply_conversion(&target, conversion).unwrap();
    assert_eq!(
        fs::read(target.join(GUARD)).unwrap(),
        b"#!/bin/sh\nexit 0\n"
    );
    let replanned = plan_for_host(&target, None, &[], false);
    assert_eq!(
        replanned.conversion().unwrap().state,
        "converted",
        "{}",
        replanned.render_text()
    );
}

// The adoption fixture's shape: the project's own guard, registered without a matcher in both
// documents, beside the shipped copies is still a second guard, and its start group a note.
#[test]
fn own_guard_beside_shipped_copies_still_refused() {
    let (_tree, target) = project();
    shipped(&target, true);
    let planned = plan_for_host(&target, None, &[], false);
    let text = planned.render_text();
    let conversion = planned.conversion().unwrap();
    assert_eq!(conversion.state, "refused", "{text}");
    let mut doubles: Vec<_> = refusals(conversion)
        .into_iter()
        .filter(|(code, _)| *code == DOUBLE)
        .map(|(_, path)| path.unwrap())
        .collect();
    doubles.sort_unstable();
    let mut expected = [CLAUDE, CODEX, DECLARATION];
    expected.sort_unstable();
    assert_eq!(doubles, expected, "{text}");
    assert!(has_own_start(&target, &[]));
    // Excepting the guard keeps both documents whole, so their shipped registrations would
    // deliver stop-audit and compact-resume beside the new declaration.
    let planned = plan_for_host(&target, None, &["pre-tool-use"], false);
    assert_eq!(
        refusals(planned.conversion().unwrap()),
        [
            ("duplicate-delivery", Some(CLAUDE)),
            ("duplicate-delivery", Some(CODEX))
        ],
        "{}",
        planned.render_text()
    );
}

// The project's own pre-merge gate registered on `PreToolUse` beside the served side job: a note
// for each document that keeps it, the same form as the session-start note.
#[test]
fn own_pre_merge_gate_noted_when_served() {
    let gate = "bash .claude/hooks/pre-merge-gate.sh";
    let excepting =
        r#"{"schema_version":4,"delivery":"plugin","jobs":"all","except":["pre-merge-gate"]}"#;
    for path in [CLAUDE, CLAUDE_LOCAL, CODEX] {
        let (_tree, target) = project();
        write(
            &target,
            path,
            settings("PreToolUse", group(Some("^Bash$"), "command", gate)),
        );
        let note = json!({"kind": "own-pre-merge-gate", "path": path});
        assert_eq!(notes(&target, &[]), json!([note.clone()]), "{path}");
        let text = plan_for_host(&target, None, &[], false).render_text();
        assert!(
            text.ends_with(&format!("note: own-pre-merge-gate {path}\n")),
            "{text}"
        );
        // Not served: excepted by the command line, then by the declaration.
        let excepted = |except: &[&str]| notes(&target, except).as_array().unwrap().contains(&note);
        assert!(!excepted(&["pre-merge-gate"]), "{path}");
        write(&target, DECLARATION, excepting);
        assert!(!excepted(&[]), "{path}");
    }
}
