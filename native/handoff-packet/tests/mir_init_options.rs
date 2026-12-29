//! The command line of `mir-init`: the receipt line of `apply`, `--guard-index`,
//! `--switch-plugins` and the usage text that names every option.
#![cfg(unix)]

#[path = "../src/digest.rs"]
mod digest;

use handoff_packet::repo_kind;
use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use tempfile::TempDir;

const USAGE: &str = concat!(
    "usage: mir-init plan [<target>] [--provider-revision <40 or 64 hex>] [--json] [--except <job>]... [--kind <id> [--switch-plugins]] [--guard-index <file>] [--keep-wrapper] [--tests] [--renew]\n",
    "       mir-init apply <target> [--except <job>]... [--kind <id> [--switch-plugins]] [--guard-index <file>] [--keep-wrapper] [--tests [--tests-plan <sha256>]] [--renew --renew-plan <sha256>]\n",
    "       mir-init guide [<target>] [--except <job>]...\n",
    "       mir-init account <plan|apply|restore> ... (see mir-init account --help)\n",
);
const HOST: &str = "host: plugin jobs of this project run only where `project-hooks capabilities` prints mir-project-hooks-plugin-v2\n";
const DECLARATION: &str = "harness/project-hooks.json";
const CENTRAL: &[u8] =
    include_bytes!("../../../recipes/project-agent-kit/central/harness/project-hooks.json");
const RECEIPT: &str = ".mir/bootstrap-receipt.json";
const RECORD: &str = "harness/project-kind.json";
const CLAUDE: &str = ".claude/settings.json";
const CODEX_CONFIG: &str = ".codex/config.toml";
const GUARD: &str = ".claude/hooks/pre-tool-use.sh";
const MATCHER: &str = "^(Bash|apply_patch|Edit|Write)$";
const CLAUDE_COMMAND: &str = r#"bash "${CLAUDE_PROJECT_DIR}/.claude/hooks/pre-tool-use.sh""#;
// Synthetic bytes for a guard version that only the caller's extra index holds.
const EXTRA_ONLY: &[u8] = b"#!/bin/sh\n# A guard version outside the public index.\nexit 0\n";
const MARKETPLACE: &str = include_str!("../../../.claude-plugin/marketplace.json");
// The output of the opt-in apply of an empty Git root up to its conversion line.
const OPT_IN_APPLIED: &str = concat!(
    "applied: mkdir harness\n",
    "applied: write harness/project-hooks.json\n",
    "applied: write .gitignore\n",
    "conversion: converted\n",
);

fn write(root: &Path, path: &str, bytes: impl AsRef<[u8]>) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

// An empty Git root in a temporary folder whose path holds no link.
fn unadopted() -> (TempDir, PathBuf) {
    let tree = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let target = tree.path().join("target");
    fs::create_dir_all(target.join(".git")).unwrap();
    (tree, target)
}

// A repository that already holds the central declaration and plans as converted.
fn declared() -> (TempDir, PathBuf) {
    let (tree, target) = unadopted();
    write(&target, DECLARATION, CENTRAL);
    write(&target, ".gitignore", ".mir/\n");
    (tree, target)
}

// A project whose guard copy is a version only an extra index names, registered for Claude.
fn guarded() -> (TempDir, PathBuf) {
    let (tree, target) = unadopted();
    write(&target, "README.md", "# Project\n");
    write(&target, GUARD, EXTRA_ONLY);
    let settings = json!({"hooks": {"PreToolUse": [{
        "matcher": MATCHER,
        "hooks": [{"type": "command", "command": CLAUDE_COMMAND, "timeout": 30}]
    }]}});
    write(
        &target,
        CLAUDE,
        serde_json::to_vec_pretty(&settings).unwrap(),
    );
    (tree, target)
}

// Runs mir-init in the test's folder. The account console is looked up only in a scratch
// folder of that temporary folder, which holds none; HOME is disposable and recording provider
// stand-ins come first on PATH and must stay unused.
fn run(tree: &TempDir, args: &[&str]) -> Output {
    let scratch = tempfile::tempdir().unwrap();
    let home = scratch.path().canonicalize().unwrap();
    let marker = home.join("provider-ran");
    let script = format!("#!/bin/sh\ntouch '{}'\nexit 97\n", marker.display());
    for name in ["bin/codex", "bin/claude"] {
        write(&home, name, &script);
        fs::set_permissions(home.join(name), fs::Permissions::from_mode(0o755)).unwrap();
    }
    let path = std::env::join_paths(std::iter::once(home.join("bin")).chain(
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()),
    ))
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_mir-init"))
        .current_dir(tree.path())
        .env("MIR_CAPABILITY_HOME", tree.path().join("capabilities"))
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

// The standard output of a run that succeeds without diagnostics.
fn stdout(tree: &TempDir, args: &[&str]) -> String {
    let output = run(tree, args);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn extra_row(path: &str, bytes: &[u8]) -> String {
    format!("{path}\t{}\n", digest::sha256(bytes))
}

#[test]
fn apply_prints_receipt_issued() {
    let (tree, target) = unadopted();
    check(
        run(&tree, &["apply", "target"]),
        0,
        &format!("{OPT_IN_APPLIED}{HOST}receipt: issued\n"),
        "",
    );
    let receipt: Value = serde_json::from_slice(&fs::read(target.join(RECEIPT)).unwrap()).unwrap();
    let root = fs::canonicalize(&target).unwrap();
    assert_eq!(receipt["mode"], "central_form");
    assert_eq!(receipt["status"], "ready");
    assert_eq!(receipt["project_root"], root.to_str().unwrap());
    assert_eq!(receipt["declaration"]["path"], DECLARATION);
    assert_eq!(receipt["declaration"]["sha256"], digest::sha256(CENTRAL));
    // The scratch capability home holds no console.
    assert_eq!(receipt["console"], Value::Null);
}

#[test]
fn second_apply_prints_receipt_unchanged() {
    let (tree, target) = unadopted();
    stdout(&tree, &["apply", "target"]);
    let path = target.join(RECEIPT);
    let bytes = fs::read(&path).unwrap();
    let modified = fs::metadata(&path).unwrap().modified().unwrap();
    check(
        run(&tree, &["apply", "target"]),
        0,
        "conversion: converted\nreceipt: unchanged\n",
        "",
    );
    assert_eq!(fs::read(&path).unwrap(), bytes);
    assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), modified);
}

#[test]
fn apply_with_guard_excepted_prints_not_issued() {
    let (tree, target) = unadopted();
    let text = stdout(&tree, &["apply", "target", "--except", "pre-tool-use"]);
    assert!(text.starts_with(OPT_IN_APPLIED), "{text}");
    assert!(
        text.ends_with(&format!("{HOST}receipt: not issued (guard-excepted)\n")),
        "{text}"
    );
    assert!(!target.join(".mir").exists());
}

#[test]
fn apply_exit_code_ignores_receipt_refusal() {
    let (tree, target) = declared();
    // A linked receipt folder: the writer refuses, the converted target still exits 0.
    let outside = tree.path().join("outside-mir");
    fs::create_dir(&outside).unwrap();
    std::os::unix::fs::symlink(&outside, target.join(".mir")).unwrap();
    check(
        run(&tree, &["apply", "target"]),
        0,
        "conversion: converted\nreceipt: not issued (linked-mir)\n",
        "",
    );
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
}

#[test]
fn guard_index_file_removes_listed_copy() {
    let (tree, target) = guarded();
    let index = tree.path().join("guard-index.tsv");
    fs::write(&index, extra_row(GUARD, EXTRA_ONLY)).unwrap();
    let index = index.to_str().unwrap();
    // Control: without the file the copy is a second guard.
    let plain = stdout(&tree, &["plan", "target"]);
    assert!(
        plain.contains("refusal: double-pre-tool-guard .claude/settings.json\n"),
        "{plain}"
    );
    let planned = stdout(&tree, &["plan", "target", "--guard-index", index]);
    assert!(planned.contains("conversion: convertible\n"), "{planned}");
    assert!(
        planned.contains("operation: delete .claude/hooks/pre-tool-use.sh\n"),
        "{planned}"
    );
    let applied = stdout(&tree, &["apply", "target", "--guard-index", index]);
    assert!(
        applied.contains("applied: delete .claude/hooks/pre-tool-use.sh\n"),
        "{applied}"
    );
    assert!(applied.ends_with("receipt: issued\n"), "{applied}");
    assert!(!target.join(GUARD).exists());
    let settings = fs::read_to_string(target.join(CLAUDE)).unwrap();
    assert!(!settings.contains("pre-tool-use.sh"), "{settings}");
}

#[test]
fn guard_index_missing_or_directory_is_usage_error() {
    let (tree, target) = unadopted();
    let folder = tree.path().join("index-folder");
    fs::create_dir(&folder).unwrap();
    let large = tree.path().join("large.tsv");
    fs::write(&large, vec![b'\n'; 1_048_577]).unwrap();
    let missing = tree.path().join("missing.tsv");
    for path in [&missing, &folder, &large] {
        let path = path.to_str().unwrap();
        for verb in ["plan", "apply"] {
            check(
                run(&tree, &[verb, "target", "--guard-index", path]),
                2,
                "",
                &format!(
                    "mir-init: --guard-index: {path}: not a regular file of at most 1 MiB\n{USAGE}"
                ),
            );
        }
    }
    check(
        run(&tree, &["plan", "target", "--guard-index"]),
        2,
        "",
        USAGE,
    );
    // Control: a file of exactly 1 MiB is read; its rows are the planner's to refuse.
    let limit = tree.path().join("limit.tsv");
    fs::write(&limit, vec![b'\n'; 1_048_576]).unwrap();
    let text = stdout(
        &tree,
        &["plan", "target", "--guard-index", limit.to_str().unwrap()],
    );
    assert!(text.contains("refusal: guard-index-invalid\n"), "{text}");
    assert!(!target.join("harness").exists());
}

#[test]
fn guard_index_link_is_usage_error() {
    let (tree, target) = guarded();
    let index = tree.path().join("guard-index.tsv");
    fs::write(&index, extra_row(GUARD, EXTRA_ONLY)).unwrap();
    let link = tree.path().join("index-link.tsv");
    std::os::unix::fs::symlink(&index, &link).unwrap();
    let link = link.to_str().unwrap();
    for verb in ["plan", "apply"] {
        check(
            run(&tree, &[verb, "target", "--guard-index", link]),
            2,
            "",
            &format!(
                "mir-init: --guard-index: {link}: not a regular file of at most 1 MiB\n{USAGE}"
            ),
        );
    }
    assert!(target.join(GUARD).exists());
    assert!(!target.join("harness").exists());
    // Control: the file the link names is read.
    let planned = stdout(
        &tree,
        &["plan", "target", "--guard-index", index.to_str().unwrap()],
    );
    assert!(planned.contains("conversion: convertible\n"), "{planned}");
}

#[test]
fn guard_index_malformed_refuses_plan() {
    let (tree, target) = unadopted();
    let index = tree.path().join("guard-index.tsv");
    fs::write(&index, "not an index\n").unwrap();
    let index = index.to_str().unwrap();
    let planned = stdout(&tree, &["plan", "target", "--guard-index", index]);
    assert!(
        planned.contains("conversion: refused\nrefusal: guard-index-invalid\n"),
        "{planned}"
    );
    check(
        run(&tree, &["apply", "target", "--guard-index", index]),
        1,
        "conversion: refused\nrefusal: guard-index-invalid\n",
        "mir-init: apply: conversion refused\n",
    );
    assert!(!target.join("harness").exists());
}

#[test]
fn guard_index_repeated_is_usage_error() {
    let (tree, target) = unadopted();
    let index = tree.path().join("guard-index.tsv");
    fs::write(&index, "").unwrap();
    let index = index.to_str().unwrap();
    for verb in ["plan", "apply"] {
        check(
            run(
                &tree,
                &[
                    verb,
                    "target",
                    "--guard-index",
                    index,
                    "--guard-index",
                    index,
                ],
            ),
            2,
            "",
            USAGE,
        );
    }
    // Control: once is accepted, and an empty index adds no rows.
    assert_eq!(
        stdout(&tree, &["plan", "target", "--guard-index", index]),
        stdout(&tree, &["plan", "target"])
    );
    assert!(!target.join("harness").exists());
}

#[test]
fn switch_plugins_writes_switches_on_declared_repository() {
    let (tree, target) = declared();
    let args = ["target", "--kind", "app", "--switch-plugins"];
    let planned = stdout(&tree, &[&["plan"][..], &args].concat());
    for line in [
        "kind-skipped: harness/project-hooks.json exists\n",
        "operation: write harness/project-kind.json\n",
        "operation: write .claude/settings.json\n",
        "operation: write .codex/config.toml\n",
    ] {
        assert!(planned.contains(line), "{line}: {planned}");
    }
    let applied = stdout(&tree, &[&["apply"][..], &args].concat());
    for line in [
        "applied: write .claude/settings.json\n",
        "applied: write .codex/config.toml\n",
    ] {
        assert!(applied.contains(line), "{line}: {applied}");
    }
    assert!(
        applied.ends_with(&format!("{HOST}receipt: issued\n")),
        "{applied}"
    );
    assert_eq!(fs::read(target.join(DECLARATION)).unwrap(), CENTRAL);
    // Every shipped plugin is switched, on exactly when the kind names it.
    let app = repo_kind::find("app").unwrap();
    let settings: Value = serde_json::from_slice(&fs::read(target.join(CLAUDE)).unwrap()).unwrap();
    let config = fs::read_to_string(target.join(CODEX_CONFIG)).unwrap();
    let shipped: Value = serde_json::from_str(MARKETPLACE).unwrap();
    let marketplace = shipped["name"].as_str().unwrap();
    for plugin in shipped["plugins"].as_array().unwrap() {
        let name = plugin["name"].as_str().unwrap();
        let key = format!("{name}@{marketplace}");
        let on = app.plugins.iter().any(|plugin| plugin == name);
        assert_eq!(settings["enabledPlugins"][key.as_str()], json!(on), "{key}");
        assert!(
            config.contains(&format!("[plugins.\"{key}\"]")),
            "{key}: {config}"
        );
    }
    // A second run finds every switch present.
    check(
        run(&tree, &[&["apply"][..], &args].concat()),
        0,
        "conversion: converted\nreceipt: unchanged\n",
        "",
    );
}

#[test]
fn switch_plugins_without_kind_is_usage_error() {
    let (tree, target) = declared();
    for verb in ["plan", "apply"] {
        check(
            run(&tree, &[verb, "target", "--switch-plugins"]),
            2,
            "",
            &format!("mir-init: --switch-plugins needs --kind\n{USAGE}"),
        );
    }
    check(
        run(
            &tree,
            &[
                "plan",
                "target",
                "--switch-plugins",
                "--switch-plugins",
                "--kind",
                "app",
            ],
        ),
        2,
        "",
        USAGE,
    );
    assert!(!target.join(RECORD).exists());
    assert!(!target.join(".mir").exists());
}

#[test]
fn without_switch_plugins_declared_repository_is_record_only() {
    let (tree, target) = declared();
    check(
        run(&tree, &["apply", "target", "--kind", "app"]),
        0,
        &format!(
            "applied: write harness/project-kind.json\nconversion: converted\n{HOST}receipt: issued\n"
        ),
        "",
    );
    assert!(target.join(RECORD).is_file());
    assert!(!target.join(CLAUDE).exists());
    assert!(!target.join(CODEX_CONFIG).exists());
}

#[test]
fn usage_names_every_option() {
    let (tree, _target) = unadopted();
    check(run(&tree, &["--help"]), 0, USAGE, "");
    let mut lines = USAGE.lines();
    let (plan, apply) = (lines.next().unwrap(), lines.next().unwrap());
    for option in [
        "--except <job>",
        "--kind <id>",
        "--switch-plugins",
        "--guard-index <file>",
        "--keep-wrapper",
        "--tests",
    ] {
        assert!(plan.contains(option), "{option}");
        assert!(apply.contains(option), "{option}");
    }
    for option in ["--provider-revision", "--json"] {
        assert!(plan.contains(option), "{option}");
    }
}
