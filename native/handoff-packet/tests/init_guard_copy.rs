#[path = "../src/digest.rs"]
mod digest;

use handoff_packet::init_plan::{
    Conversion, ConversionOperation, apply_conversion, plan_for_host, plan_with_guard_index,
};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::TempDir;

const GUARD: &str = ".claude/hooks/pre-tool-use.sh";
const CLAUDE: &str = ".claude/settings.json";
const CLAUDE_LOCAL: &str = ".claude/settings.local.json";
const CODEX: &str = ".codex/hooks.json";
const DECLARATION: &str = "harness/project-hooks.json";
const STOP: &str = ".claude/hooks/mir-stop.sh";
const STOP_BYTES: &[u8] =
    include_bytes!("../../../docs/_archive/before-mir-central/.claude/hooks/mir-stop.sh");
const DOUBLE: &str = "double-pre-tool-guard";
const INVALID: &str = "guard-index-invalid";
const MATCHER: &str = "^(Bash|apply_patch|Edit|Write)$";
const CLAUDE_COMMAND: &str = r#"bash "${CLAUDE_PROJECT_DIR}/.claude/hooks/pre-tool-use.sh""#;
const UNBRACED_COMMAND: &str = r#"bash "$CLAUDE_PROJECT_DIR/.claude/hooks/pre-tool-use.sh""#;
const CODEX_COMMAND: &str = concat!(
    r#"project_root="$(git rev-parse --show-toplevel)" && "#,
    r#"CLAUDE_PROJECT_DIR="$project_root" bash "$project_root/.claude/hooks/pre-tool-use.sh""#,
);
const STOP_COMMAND: &str = r#"bash "${CLAUDE_PROJECT_DIR}/.claude/hooks/mir-stop.sh""#;
// The newest and the oldest guard this repository published.
const NEWEST: &str = "656d9160";
const OLDEST: &str = "f7082d34";
// Synthetic bytes for a guard version that only the caller's extra index holds.
const EXTRA_ONLY: &[u8] = b"#!/bin/sh\n# A guard version outside the public index.\nexit 0\n";

fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

// Any git failure, including a missing git or a checkout without history, fails the test.
fn git(args: &[&str]) -> Vec<u8> {
    let output = Command::new("git")
        .arg("-C")
        .arg(repository())
        .arg("--no-optional-locks")
        .args(args)
        .output()
        .unwrap_or_else(|error| panic!("git {args:?} could not start: {error}"));
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

// The guard bytes a commit of this repository shipped.
fn shipped_guard(commit: &str) -> Vec<u8> {
    assert_eq!(
        String::from_utf8(git(&["rev-parse", "--is-shallow-repository"]))
            .unwrap()
            .trim(),
        "false",
        "the shipped guard versions need a full clone"
    );
    git(&["cat-file", "blob", &format!("{commit}:{GUARD}")])
}

fn write(root: &Path, path: &str, bytes: impl AsRef<[u8]>) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

// A project with a Git root and no declaration yet: the guard is served after conversion.
fn project() -> (TempDir, PathBuf) {
    let tree = tempfile::tempdir().unwrap();
    let target = tree.path().join("target");
    fs::create_dir_all(target.join(".git")).unwrap();
    write(&target, "README.md", "# Project\n");
    (tree, target)
}

fn group(command: &str) -> Value {
    json!({"matcher": MATCHER, "hooks": [{"type": "command", "command": command, "timeout": 30}]})
}

// One group per event, each running the given command.
fn settings(events: &[(&str, &str)]) -> Vec<u8> {
    let mut hooks = serde_json::Map::new();
    for &(event, command) in events {
        hooks.insert(event.into(), json!([group(command)]));
    }
    serde_json::to_vec_pretty(&json!({ "hooks": hooks })).unwrap()
}

fn refusals(conversion: &Conversion) -> Vec<(&str, Option<&str>)> {
    conversion
        .refusals
        .iter()
        .map(|refusal| (refusal.code, refusal.path.as_deref()))
        .collect()
}

fn operations(conversion: &Conversion) -> Vec<(&str, &str)> {
    conversion
        .operations
        .iter()
        .map(|operation| (operation.op, operation.path))
        .collect()
}

fn names_guard(root: &Path, path: &str) -> bool {
    fs::read_to_string(root.join(path))
        .unwrap()
        .contains("pre-tool-use.sh")
}

fn assert_converted(target: &Path, except: &[&str]) {
    let planned = plan_for_host(target, None, except, false);
    let conversion = planned.conversion().unwrap();
    assert_eq!(
        conversion.state,
        "converted",
        "{except:?}: {}",
        planned.render_text()
    );
    assert!(conversion.operations.is_empty(), "{except:?}");
    assert!(conversion.refusals.is_empty(), "{except:?}");
}

// Plans, expects the guard script deleted with the given registrations rewritten, applies, and
// expects the guard gone from every rewritten document and a converted re-plan.
fn assert_removed(target: &Path, guard: &[u8], extra: &[u8], rewritten: &[&str]) {
    let planned = plan_with_guard_index(target, None, &[], false, extra);
    let text = planned.render_text();
    let conversion = planned.conversion().unwrap();
    assert_eq!(conversion.state, "convertible", "{text}");
    assert_eq!(refusals(conversion), [], "{text}");
    for &path in rewritten {
        assert!(
            operations(conversion).contains(&("write", path)),
            "{path}: {text}"
        );
    }
    let delete = conversion
        .operations
        .iter()
        .find(|operation| operation.path == GUARD)
        .unwrap_or_else(|| panic!("no guard operation: {text}"));
    assert_eq!(delete.op, "delete");
    assert_eq!(
        delete.sha256.as_deref(),
        Some(digest::sha256(guard).as_str())
    );
    assert!(
        text.contains("operation: delete .claude/hooks/pre-tool-use.sh\n"),
        "{text}"
    );
    apply_conversion(target, conversion).unwrap();
    assert!(!target.join(GUARD).exists());
    for &path in rewritten {
        let _: Value = serde_json::from_slice(&fs::read(target.join(path)).unwrap()).unwrap();
        assert!(!names_guard(target, path), "{path}");
    }
    assert_converted(target, &[]);
}

#[test]
fn shipped_guard_removed_with_registrations() {
    let guard = shipped_guard(NEWEST);
    let (_tree, target) = project();
    write(&target, GUARD, &guard);
    write(&target, CLAUDE, settings(&[("PreToolUse", CLAUDE_COMMAND)]));
    write(&target, CODEX, settings(&[("PreToolUse", CODEX_COMMAND)]));
    assert_removed(&target, &guard, b"", &[CLAUDE, CODEX]);
}

// The plugin's guard job runs on `PreToolUse` only: a guard also registered on another guard
// event keeps its registration and its copy, and the plan refuses at that document.
#[test]
fn guard_on_unserved_event_refused() {
    const UNSERVED: &str = "guard-event-unserved";
    let guard = shipped_guard(NEWEST);
    let (tree, target) = project();
    write(&target, GUARD, &guard);
    let both = settings(&[
        ("PreToolUse", CLAUDE_COMMAND),
        ("PermissionRequest", CLAUDE_COMMAND),
    ]);
    write(&target, CLAUDE, &both);
    write(&target, CODEX, settings(&[("PreToolUse", CODEX_COMMAND)]));
    let planned = plan_for_host(&target, None, &[], false);
    let text = planned.render_text();
    let conversion = planned.conversion().unwrap();
    assert_eq!(conversion.state, "refused", "{text}");
    assert!(conversion.operations.is_empty(), "{text}");
    // The published copy would go, so it is no second guard.
    assert_eq!(refusals(conversion), [(UNSERVED, Some(CLAUDE))], "{text}");
    assert!(
        text.contains("refusal: guard-event-unserved .claude/settings.json PermissionRequest\n"),
        "{text}"
    );
    let output = Command::new(env!("CARGO_BIN_EXE_mir-init"))
        .current_dir(tree.path())
        .env("MIR_CAPABILITY_HOME", tree.path().join("capabilities"))
        .args(["apply", "target"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(fs::read(target.join(GUARD)).unwrap(), guard);
    assert_eq!(fs::read(target.join(CLAUDE)).unwrap(), both);
    assert!(!target.join(DECLARATION).exists());
    // Excepting the guard keeps it local, as before.
    let (_tree, target) = project();
    write(&target, GUARD, &guard);
    write(&target, CLAUDE, &both);
    assert_kept(&target, &["pre-tool-use"], &guard, &both);

    // A changed copy registered only there is also a second guard.
    let mut changed = guard.clone();
    changed.extend_from_slice(b"\n# Local change\n");
    let (_tree, target) = project();
    write(&target, GUARD, &changed);
    write(
        &target,
        CODEX,
        settings(&[("PermissionRequest", CODEX_COMMAND)]),
    );
    let planned = plan_for_host(&target, None, &[], false);
    let text = planned.render_text();
    assert_eq!(
        refusals(planned.conversion().unwrap()),
        [
            (UNSERVED, Some(CODEX)),
            (DOUBLE, Some(CODEX)),
            (DOUBLE, Some(DECLARATION))
        ],
        "{text}"
    );
}

#[test]
fn oldest_public_guard_removed() {
    let guard = shipped_guard(OLDEST);
    let (_tree, target) = project();
    write(&target, GUARD, &guard);
    // The registration form that commit shipped.
    write(
        &target,
        CLAUDE,
        settings(&[("PreToolUse", UNBRACED_COMMAND)]),
    );
    assert_removed(&target, &guard, b"", &[CLAUDE]);
}

#[test]
fn changed_guard_still_double_refused() {
    let mut guard = shipped_guard(NEWEST);
    guard.extend_from_slice(b"\n# Local change\n");
    let (_tree, target) = project();
    write(&target, GUARD, &guard);
    let registration = settings(&[("PreToolUse", CLAUDE_COMMAND)]);
    write(&target, CLAUDE, &registration);
    let planned = plan_for_host(&target, None, &[], false);
    let text = planned.render_text();
    let conversion = planned.conversion().unwrap();
    assert_eq!(conversion.state, "refused", "{text}");
    assert!(conversion.operations.is_empty());
    assert_eq!(
        refusals(conversion),
        [(DOUBLE, Some(CLAUDE)), (DOUBLE, Some(DECLARATION))],
        "{text}"
    );
    assert_eq!(fs::read(target.join(GUARD)).unwrap(), guard);
    assert_eq!(fs::read(target.join(CLAUDE)).unwrap(), registration);
}

#[test]
fn unproved_guard_form_refuses_all() {
    let guard = shipped_guard(NEWEST);
    let unquoted = "bash $CLAUDE_PROJECT_DIR/.claude/hooks/pre-tool-use.sh";
    let published = settings(&[("PreToolUse", CLAUDE_COMMAND), ("Stop", STOP_COMMAND)]);
    let unproved = settings(&[("PreToolUse", unquoted), ("Stop", STOP_COMMAND)]);
    // A document no editor can read, naming the guard: the published one without its last brace.
    let mut unreadable = settings(&[("PreToolUse", CLAUDE_COMMAND)]);
    unreadable.pop();
    for (bytes, refusal) in [
        (published, None),
        (unproved, Some("registration-unproved")),
        (unreadable, Some("registration-unreadable")),
    ] {
        let (_tree, target) = project();
        write(&target, GUARD, &guard);
        write(&target, STOP, STOP_BYTES);
        write(&target, CLAUDE, &bytes);
        let planned = plan_for_host(&target, None, &[], false);
        let text = planned.render_text();
        let conversion = planned.conversion().unwrap();
        let Some(code) = refusal else {
            // Control: the published form goes with the stop-audit copy in one package.
            assert_eq!(conversion.state, "convertible", "{text}");
            for operation in [("write", CLAUDE), ("delete", STOP), ("delete", GUARD)] {
                assert!(
                    operations(conversion).contains(&operation),
                    "{operation:?}: {text}"
                );
            }
            continue;
        };
        assert_eq!(conversion.state, "refused", "{code}: {text}");
        assert!(conversion.operations.is_empty(), "{code}");
        assert!(
            refusals(conversion).contains(&(code, Some(CLAUDE))),
            "{code}: {text}"
        );
        if code == "registration-unproved" {
            assert!(
                text.contains(
                    "refusal: registration-unproved .claude/settings.json pre-tool-use\n"
                ),
                "{text}"
            );
        }
        assert_eq!(fs::read(target.join(CLAUDE)).unwrap(), bytes);
        assert_eq!(fs::read(target.join(GUARD)).unwrap(), guard);
        assert_eq!(fs::read(target.join(STOP)).unwrap(), STOP_BYTES);
    }
}

#[test]
fn local_settings_guard_reference_refuses() {
    let guard = shipped_guard(NEWEST);
    const KEPT: &str = ".claude/hooks/sample-check.sh";
    for (path, line) in [(CLAUDE_LOCAL, "2"), (KEPT, "2")] {
        let (_tree, target) = project();
        write(&target, GUARD, &guard);
        if path == CLAUDE_LOCAL {
            // Never edited by the conversion, so its registration would outlive the script.
            write(
                &target,
                CLAUDE_LOCAL,
                "{\n\"hooks\": {\"PreToolUse\": [{\"hooks\": [{\"type\": \"command\", \"command\": \"bash .claude/hooks/pre-tool-use.sh\"}]}]}\n}\n",
            );
        } else {
            write(&target, CLAUDE, settings(&[("PreToolUse", CLAUDE_COMMAND)]));
            write(
                &target,
                KEPT,
                "#!/bin/sh\nbash .claude/hooks/pre-tool-use.sh \"$@\"\n",
            );
        }
        let planned = plan_for_host(&target, None, &[], false);
        let text = planned.render_text();
        let conversion = planned.conversion().unwrap();
        assert_eq!(conversion.state, "refused", "{path}: {text}");
        assert!(conversion.operations.is_empty(), "{path}");
        assert!(
            conversion
                .refusals
                .iter()
                .any(|refusal| refusal.code == "reference"
                    && refusal.path.as_deref() == Some(path)
                    && refusal.detail.as_deref() == Some(line)),
            "{path}: {text}"
        );
        assert!(
            text.contains(&format!("refusal: reference {path}:{line}\n")),
            "{text}"
        );
        assert_eq!(fs::read(target.join(GUARD)).unwrap(), guard);
    }
}

// Excepted through the command line or the declaration: the guard, its registration and the
// hook tree stay whole.
fn assert_kept(target: &Path, except: &[&str], guard: &[u8], registration: &[u8]) {
    let planned = plan_for_host(target, None, except, false);
    let text = planned.render_text();
    let conversion = planned.conversion().unwrap();
    assert_eq!(conversion.state, "convertible", "{text}");
    assert_eq!(refusals(conversion), [], "{text}");
    assert!(
        conversion
            .operations
            .iter()
            .all(|operation| !operation.path.starts_with(".claude")),
        "{text}"
    );
    apply_conversion(target, conversion).unwrap();
    assert_eq!(fs::read(target.join(GUARD)).unwrap(), guard);
    assert_eq!(fs::read(target.join(CLAUDE)).unwrap(), registration);
    for except in [&[][..], &["pre-tool-use"][..]] {
        assert_converted(target, except);
    }
}

#[test]
fn cli_except_keeps_guard() {
    let guard = shipped_guard(NEWEST);
    let (_tree, target) = project();
    write(&target, GUARD, &guard);
    let registration = settings(&[("PreToolUse", CLAUDE_COMMAND)]);
    write(&target, CLAUDE, &registration);
    // A shipped stop-audit copy no document registers and a shipped guard helper.
    write(&target, STOP, STOP_BYTES);
    write(&target, PYTHON, shipped_helper(PYTHON));
    // Control: without the exception the plan changes the hook tree and the settings document.
    let planned = plan_for_host(&target, None, &[], false);
    let text = planned.render_text();
    let control = planned.conversion().unwrap();
    assert_eq!(control.state, "convertible", "{text}");
    for operation in [
        ("write", CLAUDE),
        ("delete", STOP),
        ("delete", GUARD),
        ("delete", PYTHON),
        ("prune", LIB),
    ] {
        assert!(
            operations(control).contains(&operation),
            "{operation:?}: {text}"
        );
    }
    assert_kept(&target, &["pre-tool-use"], &guard, &registration);
    assert_eq!(fs::read(target.join(STOP)).unwrap(), STOP_BYTES);
    assert_eq!(
        fs::read(target.join(PYTHON)).unwrap(),
        shipped_helper(PYTHON)
    );
}

#[test]
fn declaration_except_keeps_guard() {
    let guard = shipped_guard(NEWEST);
    let (_tree, target) = project();
    write(&target, GUARD, &guard);
    let registration = settings(&[("PreToolUse", CLAUDE_COMMAND)]);
    write(&target, CLAUDE, &registration);
    write(
        &target,
        DECLARATION,
        r#"{"schema_version":4,"delivery":"plugin","jobs":"all","except":["pre-tool-use"]}"#,
    );
    assert_kept(&target, &[], &guard, &registration);
}

fn extra_row(path: &str, bytes: &[u8]) -> String {
    format!("{path}\t{}\n", digest::sha256(bytes))
}

#[test]
fn extra_index_version_removed() {
    let (_tree, target) = project();
    write(&target, GUARD, EXTRA_ONLY);
    write(&target, CLAUDE, settings(&[("PreToolUse", CLAUDE_COMMAND)]));
    // Rows for other covered paths are accepted beside the guard's.
    let extra = format!(
        "{}{}",
        extra_row(".claude/hooks/tdd-guard.sh", b"synthetic helper\n"),
        extra_row(GUARD, EXTRA_ONLY)
    );
    assert_removed(&target, EXTRA_ONLY, extra.as_bytes(), &[CLAUDE]);
}

#[test]
fn extra_index_other_path_refused() {
    const OWN: &str = "scripts/own.sh";
    let own = b"#!/bin/sh\nexit 0\n";
    // Control: the guard's row alone removes the copy, so each refusal below comes from the
    // second row.
    let (_tree, target) = project();
    write(&target, GUARD, EXTRA_ONLY);
    write(&target, CLAUDE, settings(&[("PreToolUse", CLAUDE_COMMAND)]));
    write(&target, OWN, own);
    let planned = plan_with_guard_index(
        &target,
        None,
        &[],
        false,
        extra_row(GUARD, EXTRA_ONLY).as_bytes(),
    );
    let conversion = planned.conversion().unwrap();
    assert_eq!(conversion.state, "convertible", "{}", planned.render_text());
    assert!(operations(conversion).contains(&("delete", GUARD)));
    for other in [
        OWN,
        STOP,
        "../outside.sh",
        ".claude/hooks/pre-tool-use.sh.bak",
    ] {
        let (_tree, target) = project();
        write(&target, GUARD, EXTRA_ONLY);
        write(&target, CLAUDE, settings(&[("PreToolUse", CLAUDE_COMMAND)]));
        write(&target, OWN, own);
        let extra = format!("{}{}", extra_row(GUARD, EXTRA_ONLY), extra_row(other, own));
        let planned = plan_with_guard_index(&target, None, &[], false, extra.as_bytes());
        let text = planned.render_text();
        let conversion = planned.conversion().unwrap();
        assert_eq!(conversion.state, "refused", "{other}: {text}");
        assert!(conversion.operations.is_empty(), "{other}");
        assert!(
            refusals(conversion).contains(&(INVALID, None)),
            "{other}: {text}"
        );
    }
}

#[test]
fn extra_index_malformed_refused() {
    // A project without any guard copy: only the extra index can refuse.
    let (_tree, target) = project();
    let plain = plan_for_host(&target, None, &[], false);
    let plain = plain.conversion().unwrap();
    assert_eq!(plain.state, "convertible");
    let row = extra_row(GUARD, EXTRA_ONLY);
    let digest = row.trim_end().split_once('\t').unwrap().1.to_owned();
    // Control: an empty extra index and a well formed one change nothing.
    for extra in [&b""[..], row.as_bytes()] {
        let planned = plan_with_guard_index(&target, None, &[], false, extra);
        assert_eq!(planned.conversion(), Some(plain));
    }
    for extra in [
        row.trim_end().to_owned(),
        row.replace('\n', "\r\n"),
        row.to_uppercase()
            .replacen(".CLAUDE/HOOKS/PRE-TOOL-USE.SH", GUARD, 1),
        format!("{GUARD}\t{}\n", &digest[1..]),
        format!("{GUARD}\t{digest}\tsha256\n"),
        format!("{row}\n"),
        format!("\n{row}"),
        format!("./{GUARD}\t{digest}\n"),
        format!("{GUARD} {digest}\n"),
    ]
    .into_iter()
    .map(String::into_bytes)
    .chain([b"\xff\n".to_vec()])
    {
        let planned = plan_with_guard_index(&target, None, &[], false, &extra);
        let text = planned.render_text();
        let conversion = planned.conversion().unwrap();
        assert_eq!(conversion.state, "refused", "{extra:?}: {text}");
        assert!(conversion.operations.is_empty(), "{extra:?}");
        assert_eq!(refusals(conversion), [(INVALID, None)], "{extra:?}");
        assert!(text.contains("refusal: guard-index-invalid\n"), "{text}");
    }
}

#[test]
fn without_extra_index_private_version_double_refused() {
    let (_tree, target) = project();
    write(&target, GUARD, EXTRA_ONLY);
    let registration = settings(&[("PreToolUse", CLAUDE_COMMAND)]);
    write(&target, CLAUDE, &registration);
    // No extra index, then one that holds another version of the guard.
    let other = extra_row(GUARD, b"#!/bin/sh\n# Another synthetic version.\nexit 0\n");
    for extra in [&b""[..], other.as_bytes()] {
        let planned = plan_with_guard_index(&target, None, &[], false, extra);
        let text = planned.render_text();
        let conversion = planned.conversion().unwrap();
        assert_eq!(conversion.state, "refused", "{text}");
        assert!(conversion.operations.is_empty());
        assert_eq!(
            refusals(conversion),
            [(DOUBLE, Some(CLAUDE)), (DOUBLE, Some(DECLARATION))],
            "{text}"
        );
    }
    let planned = plan_for_host(&target, None, &[], false);
    assert_eq!(
        refusals(planned.conversion().unwrap()),
        [(DOUBLE, Some(CLAUDE)), (DOUBLE, Some(DECLARATION))]
    );
    assert_eq!(fs::read(target.join(GUARD)).unwrap(), EXTRA_ONLY);
    assert_eq!(fs::read(target.join(CLAUDE)).unwrap(), registration);
}

const HOOKS: &str = ".claude/hooks";
const LIB: &str = ".claude/hooks/_lib";
const BOOTSTRAP: &str = ".claude/hooks/_lib/bootstrap-gate.sh";
const INVOCATION: &str = ".claude/hooks/_lib/invocation_log.sh";
const PYTHON: &str = ".claude/hooks/_lib/run-python.sh";
const TIER: &str = ".claude/hooks/_lib/tier_dispatch.sh";
const VERIFY: &str = ".claude/hooks/pre-commit-verification.sh";
const KEPT_NOTE: &str = "guard-helper-kept";

// A helper as the commit of the newest shipped guard holds it.
fn shipped_helper(path: &str) -> Vec<u8> {
    git(&["cat-file", "blob", &format!("{NEWEST}:{path}")])
}

// The newest shipped guard with its registration, beside the given helpers as that commit
// shipped them.
fn guarded_project(helpers: &[&str]) -> (TempDir, PathBuf) {
    let guard = shipped_guard(NEWEST);
    let (tree, target) = project();
    write(&target, GUARD, &guard);
    write(&target, CLAUDE, settings(&[("PreToolUse", CLAUDE_COMMAND)]));
    for &helper in helpers {
        write(&target, helper, shipped_helper(helper));
    }
    (tree, target)
}

// Each kept helper with the first file that names it.
fn kept_notes(conversion: &Conversion) -> Vec<(&str, &str)> {
    conversion
        .notes
        .iter()
        .filter(|note| note.kind == KEPT_NOTE)
        .map(|note| {
            (
                note.path.as_deref().unwrap(),
                note.detail.as_deref().unwrap(),
            )
        })
        .collect()
}

fn position(conversion: &Conversion, operation: (&str, &str)) -> usize {
    operations(conversion)
        .iter()
        .position(|&found| found == operation)
        .unwrap_or_else(|| panic!("no {operation:?}"))
}

#[test]
fn unreferenced_helpers_deleted_and_lib_pruned() {
    let helpers = [BOOTSTRAP, INVOCATION, PYTHON, TIER, VERIFY];
    let (_tree, target) = guarded_project(&helpers);
    let planned = plan_for_host(&target, None, &[], false);
    let text = planned.render_text();
    let conversion = planned.conversion().unwrap();
    assert_eq!(conversion.state, "convertible", "{text}");
    assert_eq!(refusals(conversion), [], "{text}");
    // Helpers that name each other still go: a helper that goes keeps nothing.
    assert_eq!(kept_notes(conversion), [], "{text}");
    for helper in helpers {
        let delete = conversion
            .operations
            .iter()
            .find(|operation| operation.path == helper)
            .unwrap_or_else(|| panic!("{helper}: {text}"));
        assert_eq!(delete.op, "delete", "{helper}");
        assert_eq!(
            delete.sha256.as_deref(),
            Some(digest::sha256(&shipped_helper(helper)).as_str()),
            "{helper}"
        );
    }
    // Each folder goes after every file in it, the inner folder first.
    let inner = position(conversion, ("prune", LIB));
    assert!(inner < position(conversion, ("prune", HOOKS)), "{text}");
    for path in helpers.into_iter().chain([GUARD]) {
        assert!(
            position(conversion, ("delete", path)) < inner,
            "{path}: {text}"
        );
    }
    assert!(
        text.contains("operation: prune .claude/hooks/_lib\noperation: prune .claude/hooks\n"),
        "{text}"
    );
    apply_conversion(&target, conversion).unwrap();
    assert!(!target.join(HOOKS).exists());
    assert!(target.join(CLAUDE).is_file());
    assert_converted(&target, &[]);
}

#[test]
fn helper_sourced_by_kept_session_start_kept_with_note() {
    const START: &str = ".claude/hooks/session-start.sh";
    let start = "#!/bin/sh\n. \"$(dirname \"$0\")/_lib/bootstrap-gate.sh\"\n";
    let (_tree, target) = guarded_project(&[BOOTSTRAP, PYTHON, TIER]);
    write(&target, START, start);
    let planned = plan_for_host(&target, None, &[], false);
    let text = planned.render_text();
    let conversion = planned.conversion().unwrap();
    assert_eq!(conversion.state, "convertible", "{text}");
    assert_eq!(refusals(conversion), [], "{text}");
    assert_eq!(kept_notes(conversion), [(BOOTSTRAP, START)], "{text}");
    assert!(
        text.contains(
            "note: guard-helper-kept .claude/hooks/_lib/bootstrap-gate.sh .claude/hooks/session-start.sh\n"
        ),
        "{text}"
    );
    let planned_operations = operations(conversion);
    for operation in [("delete", GUARD), ("delete", PYTHON), ("delete", TIER)] {
        assert!(
            planned_operations.contains(&operation),
            "{operation:?}: {text}"
        );
    }
    // Folders that keep a file stay.
    for operation in [
        ("delete", BOOTSTRAP),
        ("delete", START),
        ("prune", LIB),
        ("prune", HOOKS),
    ] {
        assert!(
            !planned_operations.contains(&operation),
            "{operation:?}: {text}"
        );
    }
    apply_conversion(&target, conversion).unwrap();
    assert_eq!(
        fs::read(target.join(BOOTSTRAP)).unwrap(),
        shipped_helper(BOOTSTRAP)
    );
    assert_eq!(fs::read_to_string(target.join(START)).unwrap(), start);
    assert!(!target.join(PYTHON).exists());
    assert!(!target.join(TIER).exists());
    assert_converted(&target, &[]);
}

#[test]
fn helper_fixpoint_follows_deleted_referrers() {
    // A kept helper keeps the helpers it names, though they sort before it.
    const CHECK: &str = "scripts/check.sh";
    let (_tree, target) = guarded_project(&[PYTHON, TIER, VERIFY]);
    write(
        &target,
        CHECK,
        "#!/bin/sh\nbash .claude/hooks/pre-commit-verification.sh\n",
    );
    let planned = plan_for_host(&target, None, &[], false);
    let text = planned.render_text();
    let conversion = planned.conversion().unwrap();
    assert_eq!(conversion.state, "convertible", "{text}");
    assert_eq!(refusals(conversion), [], "{text}");
    assert_eq!(
        kept_notes(conversion),
        [(VERIFY, CHECK), (PYTHON, VERIFY), (TIER, VERIFY)],
        "{text}"
    );
    let planned_operations = operations(conversion);
    for path in [PYTHON, TIER, VERIFY] {
        assert!(
            !planned_operations.contains(&("delete", path)),
            "{path}: {text}"
        );
    }
    assert!(!planned_operations.contains(&("prune", LIB)), "{text}");

    // A file the plan deletes keeps nothing: the stop-audit copy and a helper that goes both
    // name the launcher, which goes with them.
    let (_tree, target) = guarded_project(&[INVOCATION, PYTHON]);
    write(&target, STOP, STOP_BYTES);
    write(
        &target,
        CLAUDE,
        settings(&[("PreToolUse", CLAUDE_COMMAND), ("Stop", STOP_COMMAND)]),
    );
    assert!(
        String::from_utf8_lossy(STOP_BYTES).contains("/run-python.sh"),
        "the stop-audit copy no longer names the launcher"
    );
    let planned = plan_for_host(&target, None, &[], false);
    let text = planned.render_text();
    let conversion = planned.conversion().unwrap();
    assert_eq!(conversion.state, "convertible", "{text}");
    assert_eq!(refusals(conversion), [], "{text}");
    assert_eq!(kept_notes(conversion), [], "{text}");
    let planned_operations = operations(conversion);
    for operation in [
        ("delete", STOP),
        ("delete", INVOCATION),
        ("delete", PYTHON),
        ("prune", LIB),
        ("prune", HOOKS),
    ] {
        assert!(
            planned_operations.contains(&operation),
            "{operation:?}: {text}"
        );
    }
    apply_conversion(&target, conversion).unwrap();
    assert!(!target.join(HOOKS).exists());
    assert_converted(&target, &[]);
}

#[test]
fn changed_unreferenced_helper_refused() {
    let mut changed = shipped_helper(TIER);
    changed.extend_from_slice(b"\n# Local change\n");
    let (_tree, target) = guarded_project(&[PYTHON]);
    write(&target, TIER, &changed);
    let planned = plan_for_host(&target, None, &[], false);
    let text = planned.render_text();
    let conversion = planned.conversion().unwrap();
    assert_eq!(conversion.state, "refused", "{text}");
    assert!(conversion.operations.is_empty(), "{text}");
    assert!(
        refusals(conversion).contains(&("copy-changed", Some(TIER))),
        "{text}"
    );
    assert!(
        !refusals(conversion).contains(&("copy-changed", Some(PYTHON))),
        "{text}"
    );
    assert!(
        text.contains("refusal: copy-changed .claude/hooks/_lib/tier_dispatch.sh pre-tool-use\n"),
        "{text}"
    );
    assert_eq!(fs::read(target.join(TIER)).unwrap(), changed);
    assert_eq!(
        fs::read(target.join(PYTHON)).unwrap(),
        shipped_helper(PYTHON)
    );
    assert_eq!(fs::read(target.join(GUARD)).unwrap(), shipped_guard(NEWEST));

    // Control: the same changed copy named by a file that stays is kept, not refused.
    const DISPATCH: &str = "scripts/dispatch.sh";
    let (_tree, target) = guarded_project(&[PYTHON]);
    write(&target, TIER, &changed);
    write(
        &target,
        DISPATCH,
        "#!/bin/sh\n. .claude/hooks/_lib/tier_dispatch.sh\n",
    );
    let planned = plan_for_host(&target, None, &[], false);
    let text = planned.render_text();
    let conversion = planned.conversion().unwrap();
    assert_eq!(conversion.state, "convertible", "{text}");
    assert_eq!(refusals(conversion), [], "{text}");
    assert!(kept_notes(conversion).contains(&(TIER, DISPATCH)), "{text}");
}

#[test]
fn helper_named_in_githooks_kept() {
    const HOOK: &str = ".githooks/pre-commit";
    let (_tree, target) = guarded_project(&[INVOCATION, VERIFY]);
    write(
        &target,
        HOOK,
        "#!/bin/sh\nexec bash .claude/hooks/pre-commit-verification.sh \"$@\"\n",
    );
    let planned = plan_for_host(&target, None, &[], false);
    let text = planned.render_text();
    let conversion = planned.conversion().unwrap();
    assert_eq!(conversion.state, "convertible", "{text}");
    assert_eq!(refusals(conversion), [], "{text}");
    assert_eq!(kept_notes(conversion), [(VERIFY, HOOK)], "{text}");
    let planned_operations = operations(conversion);
    for operation in [("delete", INVOCATION), ("prune", LIB)] {
        assert!(
            planned_operations.contains(&operation),
            "{operation:?}: {text}"
        );
    }
    for operation in [("delete", VERIFY), ("prune", HOOKS)] {
        assert!(
            !planned_operations.contains(&operation),
            "{operation:?}: {text}"
        );
    }
    apply_conversion(&target, conversion).unwrap();
    assert_eq!(
        fs::read(target.join(VERIFY)).unwrap(),
        shipped_helper(VERIFY)
    );
    assert!(!target.join(LIB).exists());
    assert!(target.join(HOOKS).is_dir());
    assert_converted(&target, &[]);
}

#[test]
fn helper_matched_only_by_extra_index_deleted() {
    // The guard is a public version; only the helper needs the extra index.
    let helper = b"#!/bin/sh\n# A helper version outside the public index.\nexit 0\n";
    let (_tree, target) = guarded_project(&[]);
    write(&target, TIER, helper);
    let planned = plan_with_guard_index(&target, None, &[], false, b"");
    let text = planned.render_text();
    let conversion = planned.conversion().unwrap();
    assert_eq!(conversion.state, "refused", "{text}");
    assert!(
        refusals(conversion).contains(&("copy-changed", Some(TIER))),
        "{text}"
    );

    let extra = extra_row(TIER, helper);
    let planned = plan_with_guard_index(&target, None, &[], false, extra.as_bytes());
    let text = planned.render_text();
    let conversion = planned.conversion().unwrap();
    assert_eq!(conversion.state, "convertible", "{text}");
    assert_eq!(refusals(conversion), [], "{text}");
    let delete = conversion
        .operations
        .iter()
        .find(|operation| operation.path == TIER)
        .unwrap_or_else(|| panic!("no helper operation: {text}"));
    assert_eq!(delete.op, "delete");
    assert_eq!(
        delete.sha256.as_deref(),
        Some(digest::sha256(helper).as_str())
    );
    for operation in [("delete", GUARD), ("prune", LIB), ("prune", HOOKS)] {
        assert!(
            operations(conversion).contains(&operation),
            "{operation:?}: {text}"
        );
    }
    apply_conversion(&target, conversion).unwrap();
    assert!(!target.join(HOOKS).exists());
    assert_converted(&target, &[]);
}

const TDD: &str = ".claude/hooks/tdd-guard.sh";
const TDD_COMMAND: &str = r#"bash "${CLAUDE_PROJECT_DIR}/.claude/hooks/tdd-guard.sh""#;

#[test]
fn helper_registered_in_settings_kept_with_note() {
    // An old helper registered directly, beside the guard registration the conversion removes.
    for (path, guard_command) in [(CLAUDE, CLAUDE_COMMAND), (CODEX, CODEX_COMMAND)] {
        let (_tree, target) = guarded_project(&[TDD]);
        write(
            &target,
            path,
            settings(&[("PreToolUse", guard_command), ("PostToolUse", TDD_COMMAND)]),
        );
        let planned = plan_for_host(&target, None, &[], false);
        let text = planned.render_text();
        let conversion = planned.conversion().unwrap();
        assert_eq!(conversion.state, "convertible", "{path}: {text}");
        assert_eq!(refusals(conversion), [], "{path}: {text}");
        assert_eq!(kept_notes(conversion), [(TDD, path)], "{path}: {text}");
        assert!(
            text.contains(&format!("note: guard-helper-kept {TDD} {path}\n")),
            "{text}"
        );
        let planned_operations = operations(conversion);
        assert!(
            planned_operations.contains(&("write", path)),
            "{path}: {text}"
        );
        for operation in [("delete", TDD), ("prune", HOOKS)] {
            assert!(
                !planned_operations.contains(&operation),
                "{path} {operation:?}: {text}"
            );
        }
        apply_conversion(&target, conversion).unwrap();
        assert_eq!(fs::read(target.join(TDD)).unwrap(), shipped_helper(TDD));
        let written = fs::read_to_string(target.join(path)).unwrap();
        assert!(written.contains("tdd-guard.sh"), "{path}");
        assert!(!names_guard(&target, path), "{path}");
        assert_converted(&target, &[]);
    }
}

#[test]
fn helper_named_only_by_removed_guard_registration_deleted() {
    let (_tree, target) = guarded_project(&[TIER]);
    // The helper is named only inside the guard action, which the conversion removes whole.
    let registration = serde_json::to_vec_pretty(&json!({"hooks": {"PreToolUse": [{
        "matcher": MATCHER,
        "hooks": [{
            "type": "command",
            "command": CLAUDE_COMMAND,
            "timeout": 30,
            "statusMessage": "Guard with .claude/hooks/_lib/tier_dispatch.sh"
        }]
    }]}}))
    .unwrap();
    write(&target, CLAUDE, &registration);
    let planned = plan_for_host(&target, None, &[], false);
    let text = planned.render_text();
    let conversion = planned.conversion().unwrap();
    assert_eq!(conversion.state, "convertible", "{text}");
    assert_eq!(refusals(conversion), [], "{text}");
    assert_eq!(kept_notes(conversion), [], "{text}");
    let written = conversion
        .operations
        .iter()
        .find(|operation| operation.op == "write" && operation.path == CLAUDE)
        .and_then(|operation| operation.bytes.as_deref())
        .unwrap_or_else(|| panic!("no settings write: {text}"));
    assert!(
        !String::from_utf8_lossy(written).contains("tier_dispatch.sh"),
        "{text}"
    );
    for operation in [("delete", TIER), ("prune", LIB), ("prune", HOOKS)] {
        assert!(
            operations(conversion).contains(&operation),
            "{operation:?}: {text}"
        );
    }
    apply_conversion(&target, conversion).unwrap();
    assert!(!target.join(HOOKS).exists());
    assert_converted(&target, &[]);
}

#[test]
fn lib_folder_pruned_when_emptied() {
    // The only commit of this repository that shipped the old code-path helper.
    const LIB_HELPER: &str = ".claude/hooks/lib/code-path-config.py";
    let helper = git(&["cat-file", "blob", &format!("f9480514:{LIB_HELPER}")]);
    let (_tree, target) = guarded_project(&[]);
    write(&target, LIB_HELPER, &helper);
    let planned = plan_for_host(&target, None, &[], false);
    let text = planned.render_text();
    let conversion = planned.conversion().unwrap();
    assert_eq!(conversion.state, "convertible", "{text}");
    assert_eq!(refusals(conversion), [], "{text}");
    let delete = position(conversion, ("delete", LIB_HELPER));
    let inner = position(conversion, ("prune", ".claude/hooks/lib"));
    assert!(delete < inner, "{text}");
    assert!(inner < position(conversion, ("prune", HOOKS)), "{text}");
    assert!(!operations(conversion).contains(&("prune", LIB)), "{text}");
    apply_conversion(&target, conversion).unwrap();
    assert!(!target.join(HOOKS).exists());
    assert_converted(&target, &[]);
}

// Applies one planned operation as apply does, without its checks: an interrupted apply.
fn execute(target: &Path, operation: &ConversionOperation) {
    let path = target.join(operation.path);
    match operation.op {
        "mkdir" => fs::create_dir(path).unwrap(),
        "write" => fs::write(path, operation.bytes.as_ref().unwrap()).unwrap(),
        "delete" => fs::remove_file(path).unwrap(),
        "prune" => fs::remove_dir(path).unwrap(),
        op => panic!("unexpected operation {op}"),
    }
}

// The guard route without a kind (the kind pass moves the settings edit; its own prefix test
// covers that route): every prefix of the plan leaves a guard, the local script with all its
// registrations or the declaration that serves the plugin's guard, and a rerun finishes.
#[test]
fn guard_route_without_kind_keeps_a_guard_at_every_prefix() {
    let fixture = || {
        let (tree, target) = guarded_project(&[INVOCATION, PYTHON, VERIFY]);
        write(&target, STOP, STOP_BYTES);
        write(
            &target,
            CLAUDE,
            settings(&[("PreToolUse", CLAUDE_COMMAND), ("Stop", STOP_COMMAND)]),
        );
        write(&target, CODEX, settings(&[("PreToolUse", CODEX_COMMAND)]));
        (tree, target)
    };
    let (_tree, target) = fixture();
    let planned = plan_for_host(&target, None, &[], false);
    let text = planned.render_text();
    let conversion = planned.conversion().unwrap();
    assert_eq!(conversion.state, "convertible", "{text}");
    assert_eq!(refusals(conversion), [], "{text}");
    // `mkdir harness` and the declaration first; every registration edit and delete after them.
    assert_eq!(
        operations(conversion)[..2],
        [("mkdir", "harness"), ("write", DECLARATION)],
        "{text}"
    );
    for operation in [
        ("write", CLAUDE),
        ("write", CODEX),
        ("delete", STOP),
        ("delete", GUARD),
        ("delete", PYTHON),
        ("prune", HOOKS),
    ] {
        assert!(position(conversion, operation) > 1, "{operation:?}: {text}");
    }
    let declaration = conversion.operations[1].bytes.clone().unwrap();
    for prefix in 0..=conversion.operations.len() {
        let (_tree, target) = fixture();
        let first = plan_for_host(&target, None, &[], false);
        let first = first.conversion().unwrap();
        assert_eq!(operations(first), operations(conversion), "prefix {prefix}");
        for operation in &first.operations[..prefix] {
            execute(&target, operation);
        }
        let local = target.join(GUARD).is_file()
            && names_guard(&target, CLAUDE)
            && names_guard(&target, CODEX);
        let served = fs::read(target.join(DECLARATION)).is_ok_and(|bytes| bytes == declaration);
        assert!(local || served, "prefix {prefix}: no guard left");

        let rerun = plan_for_host(&target, None, &[], false);
        let text = rerun.render_text();
        let rerun = rerun.conversion().unwrap();
        assert_eq!(refusals(rerun), [], "prefix {prefix}: {text}");
        if prefix < conversion.operations.len() {
            assert_eq!(rerun.state, "convertible", "prefix {prefix}: {text}");
            apply_conversion(&target, rerun).unwrap();
        } else {
            assert_eq!(rerun.state, "converted", "prefix {prefix}: {text}");
        }
        assert!(!target.join(HOOKS).exists(), "prefix {prefix}");
        assert!(!names_guard(&target, CLAUDE), "prefix {prefix}");
        assert!(!names_guard(&target, CODEX), "prefix {prefix}");
        assert_eq!(fs::read(target.join(DECLARATION)).unwrap(), declaration);
        assert_converted(&target, &[]);
    }
}

// Once the guard script is gone (an apply stopped after its delete), its helpers and the hook
// folders they leave still go; a helper neither index holds is then the project's own.
#[test]
fn helpers_left_after_guard_delete_go_on_rerun() {
    let (_tree, target) = guarded_project(&[INVOCATION, PYTHON, VERIFY]);
    fs::remove_file(target.join(GUARD)).unwrap();
    let mut changed = shipped_helper(TIER);
    changed.extend_from_slice(b"\n# Local change\n");
    write(&target, TIER, &changed);
    let planned = plan_for_host(&target, None, &[], false);
    let text = planned.render_text();
    let conversion = planned.conversion().unwrap();
    assert_eq!(conversion.state, "convertible", "{text}");
    assert_eq!(refusals(conversion), [], "{text}");
    for operation in [
        ("delete", INVOCATION),
        ("delete", VERIFY),
        ("write", CLAUDE),
    ] {
        assert!(
            operations(conversion).contains(&operation),
            "{operation:?}: {text}"
        );
    }
    // The changed helper is the project's own: it stays and keeps the launcher it names, so
    // its folder and the hook folder stay.
    assert_eq!(kept_notes(conversion), [(PYTHON, TIER)], "{text}");
    for operation in [
        ("delete", TIER),
        ("delete", PYTHON),
        ("prune", LIB),
        ("prune", HOOKS),
    ] {
        assert!(
            !operations(conversion).contains(&operation),
            "{operation:?}: {text}"
        );
    }
    apply_conversion(&target, conversion).unwrap();
    assert_eq!(fs::read(target.join(TIER)).unwrap(), changed);
    assert!(!names_guard(&target, CLAUDE));
    assert_converted(&target, &[]);

    // Without it, an emptied helper folder and the hook folder go as well.
    let (_tree, target) = guarded_project(&[INVOCATION]);
    fs::remove_file(target.join(GUARD)).unwrap();
    fs::remove_file(target.join(INVOCATION)).unwrap();
    let planned = plan_for_host(&target, None, &[], false);
    let text = planned.render_text();
    let conversion = planned.conversion().unwrap();
    assert_eq!(conversion.state, "convertible", "{text}");
    assert!(
        text.contains("operation: prune .claude/hooks/_lib\noperation: prune .claude/hooks\n"),
        "{text}"
    );
    apply_conversion(&target, conversion).unwrap();
    assert!(!target.join(HOOKS).exists());
    assert_converted(&target, &[]);
}

// A registration of the guard script while no script exists runs nothing: with the guard
// served it goes when the editor proves its form, and an unproved form stays as before.
#[test]
fn absent_guard_registration_removed_when_served() {
    let (_tree, target) = project();
    write(
        &target,
        CLAUDE,
        settings(&[
            ("PreToolUse", CLAUDE_COMMAND),
            ("PostToolUse", "bash scripts/own-check.sh"),
        ]),
    );
    let planned = plan_for_host(&target, None, &[], false);
    let text = planned.render_text();
    let conversion = planned.conversion().unwrap();
    assert_eq!(conversion.state, "convertible", "{text}");
    assert!(
        operations(conversion).contains(&("write", CLAUDE)),
        "{text}"
    );
    apply_conversion(&target, conversion).unwrap();
    assert!(!names_guard(&target, CLAUDE));
    assert!(
        fs::read_to_string(target.join(CLAUDE))
            .unwrap()
            .contains("scripts/own-check.sh")
    );
    assert_converted(&target, &[]);

    // Excepted, the registration stays.
    let (_tree, target) = project();
    let registration = settings(&[("PreToolUse", CLAUDE_COMMAND)]);
    write(&target, CLAUDE, &registration);
    let planned = plan_for_host(&target, None, &["pre-tool-use"], false);
    let conversion = planned.conversion().unwrap();
    assert!(!operations(conversion).contains(&("write", CLAUDE)));

    let unquoted = settings(&[(
        "PreToolUse",
        "bash $CLAUDE_PROJECT_DIR/.claude/hooks/pre-tool-use.sh",
    )]);
    for (path, bytes) in [(CLAUDE, unquoted), (CLAUDE_LOCAL, registration)] {
        let (_tree, target) = project();
        write(&target, path, &bytes);
        let planned = plan_for_host(&target, None, &[], false);
        let text = planned.render_text();
        let conversion = planned.conversion().unwrap();
        assert_eq!(conversion.state, "convertible", "{path}: {text}");
        assert_eq!(refusals(conversion), [], "{path}: {text}");
        assert!(
            conversion
                .operations
                .iter()
                .all(|operation| operation.path != path),
            "{path}: {text}"
        );
    }
}

// A linked local settings document is never read through its link, so it is refused while
// the guard is served beside a guard script.
#[cfg(unix)]
#[test]
fn linked_local_settings_refused_when_guard_served() {
    let (tree, target) = guarded_project(&[]);
    let outside = tree.path().join("outside.json");
    fs::write(&outside, settings(&[("PreToolUse", CLAUDE_COMMAND)])).unwrap();
    std::os::unix::fs::symlink(&outside, target.join(CLAUDE_LOCAL)).unwrap();
    let planned = plan_for_host(&target, None, &[], false);
    let text = planned.render_text();
    let conversion = planned.conversion().unwrap();
    assert_eq!(conversion.state, "refused", "{text}");
    assert!(conversion.operations.is_empty());
    assert!(
        refusals(conversion).contains(&("registration-unreadable", Some(CLAUDE_LOCAL))),
        "{text}"
    );
    // The same refusal with the guard excepted: a registration behind the link would stay
    // unseen while the guard's helpers are removed.
    let planned = plan_for_host(&target, None, &["pre-tool-use"], false);
    let text = planned.render_text();
    let conversion = planned.conversion().unwrap();
    assert_eq!(conversion.state, "refused", "{text}");
    assert!(conversion.operations.is_empty());
    assert!(
        refusals(conversion).contains(&("registration-unreadable", Some(CLAUDE_LOCAL))),
        "{text}"
    );
}

// A guard script that is a link is never read through it, so it stays. One that resolves to a
// regular file runs wherever that file is: its registration is double-refused like a changed
// guard, and with the guard excepted the hook tree it may call stays whole. One that resolves
// to nothing runs nothing: it counts as no guard and nothing of it is touched.
#[cfg(unix)]
#[test]
fn linked_guard_stays_with_its_helpers() {
    let helpers = [BOOTSTRAP, INVOCATION];
    let (tree, target) = guarded_project(&helpers);
    let guard = shipped_guard(NEWEST);
    let outside = tree.path().join("outside.sh");
    fs::write(&outside, &guard).unwrap();
    fs::remove_file(target.join(GUARD)).unwrap();
    std::os::unix::fs::symlink(&outside, target.join(GUARD)).unwrap();
    let planned = plan_for_host(&target, None, &[], false);
    let text = planned.render_text();
    let conversion = planned.conversion().unwrap();
    assert_eq!(conversion.state, "refused", "{text}");
    assert!(conversion.operations.is_empty(), "{text}");
    assert_eq!(
        refusals(conversion),
        [(DOUBLE, Some(CLAUDE)), (DOUBLE, Some(DECLARATION))],
        "{text}"
    );
    // Excepted: the local guard stays the only guard, so nothing under the hook tree goes.
    let planned = plan_for_host(&target, None, &["pre-tool-use"], false);
    let text = planned.render_text();
    let conversion = planned.conversion().unwrap();
    assert_eq!(conversion.state, "convertible", "{text}");
    assert_eq!(refusals(conversion), [], "{text}");
    assert!(
        conversion
            .operations
            .iter()
            .all(|operation| !operation.path.starts_with(".claude")),
        "{text}"
    );
    // A link to nothing: no guard is counted and the plan touches neither the link, its
    // registration nor a helper.
    fs::remove_file(&outside).unwrap();
    let planned = plan_for_host(&target, None, &[], false);
    let text = planned.render_text();
    let conversion = planned.conversion().unwrap();
    assert_eq!(conversion.state, "convertible", "{text}");
    assert_eq!(refusals(conversion), [], "{text}");
    assert!(
        conversion
            .operations
            .iter()
            .all(|operation| !operation.path.starts_with(".claude")),
        "{text}"
    );
    // Control: the same bytes as a regular file convert, helpers included.
    fs::remove_file(target.join(GUARD)).unwrap();
    write(&target, GUARD, &guard);
    let planned = plan_for_host(&target, None, &[], false);
    let text = planned.render_text();
    let conversion = planned.conversion().unwrap();
    assert_eq!(conversion.state, "convertible", "{text}");
    for path in helpers.into_iter().chain([GUARD]) {
        position(conversion, ("delete", path));
    }
}

// Callers outside the hook folders keep a helper: the places the job-reference scan walks,
// the Git hooks, Husky, a top-level Makefile and `scripts` at any depth.
#[test]
fn helper_callers_searched_beyond_the_hook_folders() {
    let call = "#!/bin/sh\nbash .claude/hooks/pre-commit-verification.sh\n";
    for (caller, text) in [
        (".git/hooks/pre-commit", call),
        (".husky/pre-push", call),
        (
            "Makefile",
            "check:\n\tbash .claude/hooks/pre-commit-verification.sh\n",
        ),
        ("scripts/ci/nested/check.sh", call),
        (
            "docs/guide/hooks.md",
            "Run pre-commit-verification.sh first.\n",
        ),
    ] {
        let (_tree, target) = guarded_project(&[VERIFY]);
        write(&target, caller, text);
        let planned = plan_for_host(&target, None, &[], false);
        let text = planned.render_text();
        let conversion = planned.conversion().unwrap();
        assert_eq!(conversion.state, "convertible", "{caller}: {text}");
        assert_eq!(
            kept_notes(conversion),
            [(VERIFY, caller)],
            "{caller}: {text}"
        );
        assert!(
            !operations(conversion).contains(&("delete", VERIFY)),
            "{caller}: {text}"
        );
        assert!(
            !operations(conversion).contains(&("prune", HOOKS)),
            "{caller}: {text}"
        );
    }
    // A sample Git hook runs nothing.
    let (_tree, target) = guarded_project(&[VERIFY]);
    write(&target, ".git/hooks/pre-commit.sample", call);
    let planned = plan_for_host(&target, None, &[], false);
    let conversion = planned.conversion().unwrap();
    assert_eq!(kept_notes(conversion), [], "{}", planned.render_text());
    assert!(operations(conversion).contains(&("delete", VERIFY)));

    // A candidate over the size limit cannot be read, so it keeps every helper.
    const LARGE: &str = "scripts/large.sh";
    let (_tree, target) = guarded_project(&[VERIFY, PYTHON]);
    write(&target, LARGE, vec![b'#'; 1_048_577]);
    let planned = plan_for_host(&target, None, &[], false);
    let text = planned.render_text();
    let conversion = planned.conversion().unwrap();
    assert_eq!(conversion.state, "convertible", "{text}");
    assert_eq!(
        kept_notes(conversion),
        [(PYTHON, LARGE), (VERIFY, LARGE)],
        "{text}"
    );
    assert!(
        operations(conversion).contains(&("delete", GUARD)),
        "{text}"
    );
    for path in [PYTHON, VERIFY] {
        assert!(
            !operations(conversion).contains(&("delete", path)),
            "{text}"
        );
    }
}

// A caller the search cannot follow is read like a caller it cannot read: a link (never read
// through, here to a file that names no helper), a `.git` that is a file, a linked folder, a
// folder below the depth bound or a folder in the hook folder that is not walked. Each keeps
// every helper.
#[cfg(unix)]
#[test]
fn helper_callers_that_cannot_be_followed_keep_every_helper() {
    use std::os::unix::fs::symlink;
    const OTHER: &str = "tools/hook.sh";
    let project = || {
        let (tree, target) = guarded_project(&[VERIFY, PYTHON]);
        write(&target, OTHER, "#!/bin/sh\nexit 0\n");
        (tree, target)
    };
    // Control: the same project deletes both helpers.
    let (_tree, target) = project();
    let planned = plan_for_host(&target, None, &[], false);
    let text = planned.render_text();
    let conversion = planned.conversion().unwrap();
    assert_eq!(conversion.state, "convertible", "{text}");
    assert_eq!(kept_notes(conversion), [], "{text}");
    for path in [GUARD, PYTHON, VERIFY] {
        assert!(
            operations(conversion).contains(&("delete", path)),
            "{path}: {text}"
        );
    }

    type Arrange = fn(&Path);
    let cases: [(&str, Arrange); 6] = [
        (".git/hooks/pre-commit", |target| {
            fs::create_dir_all(target.join(".git/hooks")).unwrap();
            symlink("../../tools/hook.sh", target.join(".git/hooks/pre-commit")).unwrap();
        }),
        (".git", |target| {
            fs::remove_dir(target.join(".git")).unwrap();
            fs::write(target.join(".git"), "gitdir: ../elsewhere\n").unwrap();
        }),
        (".husky", |target| {
            symlink("tools", target.join(".husky")).unwrap()
        }),
        ("Makefile", |target| {
            symlink("tools/hook.sh", target.join("Makefile")).unwrap()
        }),
        ("scripts/a/b/c/d/e/f/g/h/i", |target| {
            write(
                target,
                "scripts/a/b/c/d/e/f/g/h/i/deep.sh",
                "#!/bin/sh\nexit 0\n",
            )
        }),
        (".claude/hooks/own", |target| {
            write(target, ".claude/hooks/own/check.sh", "#!/bin/sh\nexit 0\n")
        }),
    ];
    for (by, setup) in cases {
        let (_tree, target) = project();
        setup(&target);
        let planned = plan_for_host(&target, None, &[], false);
        let text = planned.render_text();
        let conversion = planned.conversion().unwrap();
        assert_eq!(conversion.state, "convertible", "{by}: {text}");
        assert_eq!(
            kept_notes(conversion),
            [(PYTHON, by), (VERIFY, by)],
            "{by}: {text}"
        );
        assert!(
            operations(conversion).contains(&("delete", GUARD)),
            "{by}: {text}"
        );
        for path in [PYTHON, VERIFY] {
            assert!(
                !operations(conversion).contains(&("delete", path)),
                "{by} {path}: {text}"
            );
        }
    }
}
