use handoff_packet::init_plan::{
    Conversion, ConversionOperation, apply_conversion, plan_conversion,
};
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use tempfile::TempDir;

const KIT: &str = "harness/project-agent-kit.json";
const DECLARATION: &str = "harness/project-hooks.json";
const CENTRAL: &[u8] =
    include_bytes!("../../../recipes/project-agent-kit/central/harness/project-hooks.json");
const FORM3: &[u8] = include_bytes!("fixtures/kit-record/form3.json");
const FORM4: &[u8] = include_bytes!("fixtures/kit-record/form4.json");
const DELETE: &[&str] = &[
    "scripts/render-hook-configs.py",
    ".claude/hooks/_lib/invocation_log.sh",
    ".claude/hooks/_lib/run-python.sh",
    ".claude/hooks/pre-compact.sh",
    ".claude/hooks/post-compact.sh",
    ".claude/hooks/compact-resume.sh",
    ".claude/settings.json",
    ".codex/hooks.json",
];
const PRUNE: &[&str] = &[".claude/hooks/_lib", ".claude/hooks", ".codex", ".claude"];
const HOST: &str = "host: compaction hooks of this project now run only where `project-hooks capabilities` prints mir-project-hooks-plugin-v1\n";
const USAGE: &str = concat!(
    "usage: mir-init plan [<target>] [--provider-revision <40 or 64 hex>] [--json]\n",
    "       mir-init apply <target>\n",
);

fn write(root: &Path, path: &str, bytes: impl AsRef<[u8]>) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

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

fn stock() -> (TempDir, PathBuf) {
    let tree = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let target = tree.path().join("target");
    let crate_root = Path::new(env!("CARGO_MANIFEST_DIR"));
    copy_tree(&crate_root.join("../../templates/common-harness"), &target);
    copy_tree(&crate_root.join("tests/fixtures/kit-stock"), &target);
    write(&target, ".git/keep", "synthetic work tree\n");
    write(&target, KIT, FORM3);
    write(&target, ".githooks/pre-commit", "#!/bin/sh\nexit 0\n");
    write(&target, "scripts/verify.sh", "#!/bin/sh\nexit 0\n");
    write(&target, "CLAUDE.md", "# Project\nSee hook_render.\n");
    write(&target, "HARNESS.md", "# Harness\nSee hook_parity.\n");
    write(&target, "README.md", "project-owned text\n");
    write(tree.path(), "sibling/keep", "outside\n");
    (tree, target)
}

#[derive(Debug, PartialEq)]
enum Entry {
    Directory,
    File(Vec<u8>),
    Link(PathBuf),
}

type Snapshot = BTreeMap<PathBuf, (Entry, u32)>;

fn snapshot(root: &Path) -> Snapshot {
    fn collect(root: &Path, path: &Path, entries: &mut Snapshot) {
        let metadata = fs::symlink_metadata(path).unwrap();
        let entry = if metadata.is_symlink() {
            Entry::Link(fs::read_link(path).unwrap())
        } else if metadata.is_dir() {
            for entry in path.read_dir().unwrap() {
                collect(root, &entry.unwrap().path(), entries);
            }
            Entry::Directory
        } else {
            Entry::File(fs::read(path).unwrap())
        };
        #[cfg(unix)]
        let mode = {
            use std::os::unix::fs::PermissionsExt;
            metadata.permissions().mode() & 0o7777
        };
        #[cfg(not(unix))]
        let mode = u32::from(metadata.permissions().readonly());
        entries.insert(path.strip_prefix(root).unwrap().to_owned(), (entry, mode));
    }
    let mut entries = BTreeMap::new();
    collect(root, root, &mut entries);
    entries
}

fn assert_tree(tree: &TempDir, expected: &Snapshot) {
    let actual = snapshot(tree.path());
    assert_eq!(
        actual.keys().collect::<Vec<_>>(),
        expected.keys().collect::<Vec<_>>()
    );
    for (path, (expected_entry, expected_mode)) in expected {
        let (actual_entry, actual_mode) = &actual[path];
        assert!(
            actual_entry == expected_entry,
            "entry differs at {}",
            path.display()
        );
        assert_eq!(actual_mode, expected_mode, "{}", path.display());
    }
}

fn execute_prefix(target: &Path, operations: &[ConversionOperation]) {
    for operation in operations {
        let path = target.join(operation.path);
        match operation.op {
            "write" => fs::write(path, operation.bytes.as_ref().unwrap()).unwrap(),
            "delete" => fs::remove_file(path).unwrap(),
            "prune" => fs::remove_dir(path).unwrap(),
            op => panic!("unexpected operation {op}"),
        }
    }
}

fn stock_result() -> Snapshot {
    let (tree, target) = stock();
    write(&target, KIT, FORM4);
    write(&target, DECLARATION, CENTRAL);
    for path in DELETE {
        fs::remove_file(target.join(path)).unwrap();
    }
    for path in PRUNE {
        fs::remove_dir(target.join(path)).unwrap();
    }
    snapshot(tree.path())
}

fn run(tree: &TempDir, args: &[impl AsRef<OsStr>]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_mir-init"))
        .current_dir(tree.path())
        .args(args)
        .output()
        .unwrap()
}

fn apply(tree: &TempDir) -> Output {
    run(tree, &["apply", "target"])
}

fn check(output: Output, code: i32, stdout: &str, stderr: &str) {
    assert_eq!(output.status.code(), Some(code), "{output:?}");
    assert_eq!(String::from_utf8(output.stdout).unwrap(), stdout);
    assert_eq!(String::from_utf8(output.stderr).unwrap(), stderr);
}

fn lines(label: &str, operations: &[ConversionOperation]) -> String {
    operations
        .iter()
        .map(|operation| format!("{label}: {} {}\n", operation.op, operation.path))
        .collect()
}

#[test]
fn stock_apply_and_second_run() {
    let (tree, target) = stock();
    let paths = [("write", KIT), ("write", DECLARATION)]
        .into_iter()
        .chain(DELETE.iter().map(|&path| ("delete", path)))
        .chain(PRUNE.iter().map(|&path| ("prune", path)));
    let mut stdout: String = paths
        .map(|(op, path)| format!("applied: {op} {path}\n"))
        .collect();
    stdout.push_str(
        "conversion: converted\nnote: reference CLAUDE.md:2\nnote: reference HARNESS.md:2\n",
    );
    stdout.push_str(HOST);
    check(apply(&tree), 0, &stdout, "");
    assert_eq!(fs::read(target.join(KIT)).unwrap(), FORM4);
    assert_eq!(fs::read(target.join(DECLARATION)).unwrap(), CENTRAL);
    let expected = stock_result();
    assert_tree(&tree, &expected);
    check(apply(&tree), 0, "conversion: converted\n", "");
    assert_tree(&tree, &expected);
}

#[cfg(unix)]
#[test]
fn target_spelled_through_a_link_or_a_parent_component_is_resolved_once() {
    let expected = stock_result();
    for spelling in ["alias/target", "target/../target"] {
        let (tree, _target) = stock();
        std::os::unix::fs::symlink(".", tree.path().join("alias")).unwrap();
        let output = run(&tree, &["apply", spelling]);
        assert_eq!(output.status.code(), Some(0), "{spelling}: {output:?}");
        fs::remove_file(tree.path().join("alias")).unwrap();
        assert_tree(&tree, &expected);
    }
}

#[test]
fn every_prefix_resumes_with_the_remaining_suffix() {
    let (_tree, target) = stock();
    let count = plan_conversion(&target).unwrap().operations.len();
    assert_eq!(count, 14);
    let expected = stock_result();
    for prefix in 0..=count {
        let (tree, target) = stock();
        let conversion = plan_conversion(&target).unwrap();
        execute_prefix(&target, &conversion.operations[..prefix]);
        let after = plan_conversion(&target).unwrap();
        assert_eq!(
            after.operations,
            conversion.operations[prefix..],
            "prefix {prefix}"
        );
        let output = apply(&tree);
        assert_eq!(output.status.code(), Some(0), "prefix {prefix}: {output:?}");
        assert!(output.stderr.is_empty());
        assert_tree(&tree, &expected);
    }
}

#[cfg(unix)]
#[test]
fn stops_at_failed_delete_and_resumes() {
    use std::os::unix::fs::PermissionsExt;

    let (tree, target) = stock();
    let (expected_tree, expected_target) = stock();
    let conversion = plan_conversion(&target).unwrap();
    let index = 3;
    let directory = target.join(".claude/hooks/_lib");
    let original = fs::metadata(&directory).unwrap().permissions();
    fs::set_permissions(&directory, fs::Permissions::from_mode(0o555)).unwrap();
    execute_prefix(&expected_target, &conversion.operations[..index]);
    let output = apply(&tree);
    fs::set_permissions(&directory, original).unwrap();

    assert_tree(&tree, &snapshot(expected_tree.path()));
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        lines("applied", &conversion.operations[..index])
            + &lines("failed", &conversion.operations[index..=index])
            + &lines("remaining", &conversion.operations[index + 1..])
    );
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.starts_with("mir-init: apply: "), "{stderr}");
    assert_eq!(stderr.lines().count(), 1);
    let output = apply(&tree);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert!(output.stderr.is_empty());
    assert_tree(&tree, &stock_result());
}

fn stale_plan(path: &str, change: impl Fn(&TempDir, &Path), cause: &str) {
    let (tree, target) = stock();
    let (expected_tree, expected_target) = stock();
    let conversion = plan_conversion(&target).unwrap();
    let index = conversion
        .operations
        .iter()
        .position(|op| op.path == path)
        .unwrap();
    execute_prefix(&expected_target, &conversion.operations[..index]);
    change(&expected_tree, &expected_target);
    change(&tree, &target);

    let result = apply_conversion(&target, &conversion);
    // Link snapshots contain absolute paths, so normalize their expected destination.
    let mut expected = snapshot(expected_tree.path());
    for (entry, _) in expected.values_mut() {
        if let Entry::Link(path) = entry {
            *path = tree
                .path()
                .join(path.strip_prefix(expected_tree.path()).unwrap());
        }
    }
    assert_tree(&tree, &expected);
    let error = result.expect_err("the stale operation must stop the run");
    assert_eq!(error.applied, index);
    assert_eq!(error.operation, Some(index));
    assert!(error.cause.to_string().contains(cause), "{}", error.cause);
}

#[test]
fn rechecks_delete_bytes() {
    stale_plan(
        DELETE[0],
        |_, target| write(target, DELETE[0], "local bytes\n"),
        "file digest changed",
    );
}

#[cfg(unix)]
fn link_outside(tree: &TempDir, target: &Path, path: &str) {
    let outside = tree.path().join("outside");
    fs::rename(target.join(path), &outside).unwrap();
    std::os::unix::fs::symlink(outside, target.join(path)).unwrap();
}

#[cfg(unix)]
#[test]
fn rechecks_delete_leaf_link() {
    stale_plan(
        DELETE[0],
        |tree, target| link_outside(tree, target, DELETE[0]),
        "operation target must be a regular file",
    );
}

#[cfg(unix)]
#[test]
fn rechecks_delete_parent_link() {
    stale_plan(
        DELETE[0],
        |tree, target| link_outside(tree, target, "scripts"),
        "cannot prove operation parent",
    );
}

#[test]
fn rechecks_kit_record() {
    stale_plan(
        KIT,
        |_, target| write(target, KIT, "{}\n"),
        "write pre-image changed",
    );
}

#[test]
fn rechecks_declaration() {
    stale_plan(
        DECLARATION,
        |_, target| write(target, DECLARATION, "{}\n"),
        "write pre-image changed",
    );
}

#[test]
fn rechecks_prune_emptiness() {
    stale_plan(
        PRUNE[0],
        |_, target| write(target, ".claude/hooks/_lib/local.sh", "keep\n"),
        "prune target is not empty",
    );
}

#[test]
fn preconditions_and_usage_leave_the_tree_untouched() {
    let (tree, target) = stock();
    write(&target, ".mir/bootstrap-receipt.json", "{");
    let before = snapshot(tree.path());
    check(
        apply(&tree),
        3,
        "",
        "mir-init: apply: target is blocked (malformed-marker)\n",
    );
    assert_tree(&tree, &before);

    let (tree, target) = stock();
    fs::remove_file(target.join(KIT)).unwrap();
    let before = snapshot(tree.path());
    check(
        apply(&tree),
        1,
        "",
        "mir-init: apply: no Project Agent Kit record in target\n",
    );
    assert_tree(&tree, &before);

    let (tree, target) = stock();
    fs::remove_dir_all(target.join(".git")).unwrap();
    for git in [None, Some(tree.path().join(".git"))] {
        if let Some(git) = git {
            fs::create_dir(git).unwrap();
        }
        let before = snapshot(tree.path());
        check(
            apply(&tree),
            1,
            "",
            "mir-init: apply: target is not the root of a Git work tree\n",
        );
        assert_tree(&tree, &before);
    }

    let (tree, target) = stock();
    write(&target, DELETE[0], "local copy\n");
    write(&target, ".claude/settings.json", "{}\n");
    let before = snapshot(tree.path());
    check(
        apply(&tree),
        1,
        "conversion: refused\nrefusal: copy-changed scripts/render-hook-configs.py\nrefusal: generated-changed .claude/settings.json\n",
        "mir-init: apply: conversion refused\n",
    );
    assert_tree(&tree, &before);
    for args in [
        &["apply"][..],
        &["apply", "target", "--json"],
        &["apply", "--json"],
    ] {
        check(run(&tree, args), 2, "", USAGE);
        assert_tree(&tree, &before);
    }
}

#[cfg(unix)]
#[test]
fn preserves_existing_mode_and_creates_declaration_at_0644() {
    use std::os::unix::fs::PermissionsExt;

    let (tree, target) = stock();
    fs::set_permissions(target.join(KIT), fs::Permissions::from_mode(0o600)).unwrap();
    fs::remove_file(target.join(DECLARATION)).unwrap();
    let conversion = plan_conversion(&target).unwrap();
    assert_eq!(conversion.operations[1].path, DECLARATION);
    assert_eq!(conversion.operations[1].op, "write");
    let output = apply(&tree);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert!(output.stderr.is_empty());
    let mut expected = stock_result();
    expected.get_mut(&Path::new("target").join(KIT)).unwrap().1 = 0o600;
    expected
        .get_mut(&Path::new("target").join(DECLARATION))
        .unwrap()
        .1 = 0o644;
    assert_tree(&tree, &expected);
}

#[test]
fn earlier_plan_accepts_operations_already_done() {
    let (tree, target) = stock();
    let conversion: Conversion = plan_conversion(&target).unwrap();
    let expected = stock_result();
    execute_prefix(&target, &conversion.operations);
    assert_tree(&tree, &expected);
    assert_eq!(
        apply_conversion(&target, &conversion).unwrap(),
        conversion.operations.len()
    );
    assert_tree(&tree, &expected);
}

#[test]
fn reports_when_fresh_plan_is_not_converted() {
    let (tree, target) = stock();
    let conversion = plan_conversion(&target).unwrap();
    execute_prefix(&target, &conversion.operations);
    write(&target, "scripts/verify.sh", "hook_render\n");
    let before = snapshot(tree.path());
    let error = apply_conversion(&target, &conversion).unwrap_err();
    assert_eq!(error.applied, conversion.operations.len());
    assert_eq!(error.operation, None);
    assert!(
        error
            .cause
            .to_string()
            .contains("final plan is not converted")
    );
    assert_tree(&tree, &before);
}
