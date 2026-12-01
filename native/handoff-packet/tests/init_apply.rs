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
    "usage: mir-init plan [<target>] [--provider-revision <40 or 64 hex>] [--json] [--except <job>]...\n",
    "       mir-init apply <target> [--except <job>]...\n",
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
            "mkdir" => fs::create_dir(path).unwrap(),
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

const HANDOFF: &str = "tasks/handoffs/session-handoff-LATEST.md";
const IGNORE: &str = ".mir/\n";
const IGNORE_NOTE: &str = "note: ignore-missing .gitignore\n";
const HANDOFF_NOTE: &str = "note: handoff-snapshot tasks/handoffs/session-handoff-LATEST.md\n";
const OPT_IN: &[(&str, &str)] = &[
    ("mkdir", "harness"),
    ("write", DECLARATION),
    ("write", ".gitignore"),
];

fn unadopted() -> (TempDir, PathBuf) {
    let tree = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let target = tree.path().join("target");
    fs::create_dir_all(target.join(".git")).unwrap();
    (tree, target)
}

fn opt_in_operations(target: &Path, expected: &[(&str, &str)]) -> Conversion {
    let conversion = plan_conversion(target).unwrap();
    let actual: Vec<_> = conversion
        .operations
        .iter()
        .map(|op| (op.op, op.path))
        .collect();
    assert_eq!(actual, expected);
    assert_eq!(
        conversion.state,
        if expected.is_empty() {
            "converted"
        } else {
            "convertible"
        }
    );
    assert!(conversion.refusals.is_empty());
    conversion
}

fn expected_opt_in(mut before: Snapshot, mkdir: bool, ignore: bool) -> Snapshot {
    let mode = |unix_mode| if cfg!(unix) { unix_mode } else { 0 };
    if mkdir {
        before.insert("target/harness".into(), (Entry::Directory, mode(0o755)));
    }
    before.insert(
        Path::new("target").join(DECLARATION),
        (Entry::File(CENTRAL.to_vec()), mode(0o644)),
    );
    if ignore {
        before.insert(
            "target/.gitignore".into(),
            (Entry::File(IGNORE.as_bytes().to_vec()), mode(0o644)),
        );
    }
    before
}

#[test]
fn empty_opt_in_and_second_run() {
    let (tree, target) = unadopted();
    let before = snapshot(tree.path());
    let conversion = opt_in_operations(&target, OPT_IN);
    assert_eq!(conversion.operations[0].sha256, None);
    assert!(conversion.notes.is_empty());
    assert_tree(&tree, &before);
    check(
        apply(&tree),
        0,
        &(lines("applied", &conversion.operations) + "conversion: converted\n" + HOST),
        "",
    );
    let expected = expected_opt_in(before, true, true);
    assert_tree(&tree, &expected);
    opt_in_operations(&target, &[]);
    check(apply(&tree), 0, "conversion: converted\n", "");
    assert_tree(&tree, &expected);
}

#[test]
fn existing_opt_in_preserves_content() {
    let (tree, target) = unadopted();
    write(&target, ".gitignore", "local/*\n.mir/\r\n");
    write(&target, "src/main.txt", "source\n");
    write(&target, "scripts/local.sh", "hook_render\n");
    let expected = expected_opt_in(snapshot(tree.path()), true, false);
    let conversion = opt_in_operations(&target, &OPT_IN[..2]);
    assert!(conversion.notes.is_empty());
    check(
        apply(&tree),
        0,
        &(lines("applied", &conversion.operations) + "conversion: converted\n" + HOST),
        "",
    );
    assert_tree(&tree, &expected);
}

#[test]
fn existing_harness_and_literal_ignore_lines() {
    for (entry, note) in [
        (".mir", ""),
        (".mir/", ""),
        ("/.mir", ""),
        ("/.mir/", ""),
        (".mir/*", ""),
        ("/.mir/*", ""),
        (".mir/runtime", ""),
        (".mir/runtime/", ""),
        ("/.mir/runtime", ""),
        ("/.mir/runtime/", ""),
        (".mir/*.db", IGNORE_NOTE),
        (".mirror", IGNORE_NOTE),
        ("# .mir/", IGNORE_NOTE),
        (" .mir/", IGNORE_NOTE),
    ] {
        let (tree, target) = unadopted();
        fs::create_dir(target.join("harness")).unwrap();
        write(&target, ".gitignore", format!("*~\n{entry} \t\r\n"));
        let expected = expected_opt_in(snapshot(tree.path()), false, false);
        let conversion = opt_in_operations(&target, &OPT_IN[1..2]);
        assert_eq!(
            conversion
                .notes
                .iter()
                .map(|note| format!("{note}\n"))
                .collect::<String>(),
            note,
            "{entry:?}",
        );
        check(
            apply(&tree),
            0,
            &(lines("applied", &conversion.operations) + "conversion: converted\n" + note + HOST),
            "",
        );
        assert_tree(&tree, &expected);
    }
}

#[test]
fn hand_written_handoff_snapshot_note() {
    let begin = "<!-- mir:runtime-snapshot:begin -->";
    let end = "<!-- mir:runtime-snapshot:end -->";
    for (markers, note) in [
        (String::new(), HANDOFF_NOTE),
        (format!("{begin}\n{end}\n"), ""),
        (format!("{begin}\n"), HANDOFF_NOTE),
        (format!("{end}\n"), HANDOFF_NOTE),
    ] {
        let (tree, target) = unadopted();
        write(&target, HANDOFF, format!("# Local handoff\n{markers}"));
        let expected = expected_opt_in(snapshot(tree.path()), true, true);
        let conversion = opt_in_operations(&target, OPT_IN);
        assert_eq!(
            conversion
                .notes
                .iter()
                .map(|note| format!("{note}\n"))
                .collect::<String>(),
            note,
        );
        check(
            apply(&tree),
            0,
            &(lines("applied", &conversion.operations) + "conversion: converted\n" + note + HOST),
            "",
        );
        assert_tree(&tree, &expected);
    }
}

fn assert_opt_in_refused(tree: &TempDir, target: &Path, refusals: &[(&str, &str, Option<&str>)]) {
    let before = snapshot(tree.path());
    let conversion = plan_conversion(target).unwrap();
    let actual: Vec<_> = conversion
        .refusals
        .iter()
        .map(|refusal| {
            (
                refusal.code,
                refusal.path.as_deref().unwrap(),
                refusal.detail.as_deref(),
            )
        })
        .collect();
    assert_eq!(actual, refusals);
    assert_eq!(conversion.state, "refused");
    assert!(conversion.operations.is_empty());
    let mut stdout = String::from("conversion: refused\n");
    stdout.extend(
        conversion
            .refusals
            .iter()
            .map(|refusal| format!("{refusal}\n")),
    );
    check(
        apply(tree),
        1,
        &stdout,
        "mir-init: apply: conversion refused\n",
    );
    assert_tree(tree, &before);
}

#[test]
fn refuses_other_declaration_bytes() {
    let schema_one = include_bytes!("../../../templates/common-harness/harness/project-hooks.json");
    let duplicate_except =
        br#"{"schema_version":4,"delivery":"plugin","jobs":"all","except":["pre-compact","pre-compact"]}"#;
    let oversized = [CENTRAL, &vec![b' '; 65_537 - CENTRAL.len()]].concat();
    for bytes in [&schema_one[..], &duplicate_except[..], &oversized] {
        let (tree, target) = unadopted();
        write(&target, DECLARATION, bytes);
        assert_opt_in_refused(
            &tree,
            &target,
            &[("declaration-changed", DECLARATION, None)],
        );
    }
}

#[test]
fn former_schema_three_declaration_is_refused_without_writes() {
    let (tree, target) = unadopted();
    let previous = concat!(
        r#"{"schema_version": 3, "delivery": "plugin", "events": ["PreCompact", "PostCompact", "SessionStart:compact"]}"#,
        "\n",
    );
    write(&target, DECLARATION, previous);
    let before = snapshot(tree.path());

    let planned = run(&tree, &["plan", "target", "--json"]);
    assert!(planned.status.success(), "{planned:?}");
    let plan: serde_json::Value = serde_json::from_slice(&planned.stdout).unwrap();
    assert_eq!(
        plan["conversion"]["refusals"],
        serde_json::json!([{"code": "declaration-changed", "path": DECLARATION}]),
    );
    check(
        apply(&tree),
        1,
        "conversion: refused\nrefusal: declaration-changed harness/project-hooks.json\n",
        "mir-init: apply: conversion refused\n",
    );
    assert_tree(&tree, &before);
}

#[test]
fn refuses_wrong_type_and_reports_all_offending_paths() {
    let (tree, target) = unadopted();
    write(&target, "harness", "file");
    write(&target, "tasks", "file");
    write(&target, ".gitignore", vec![b'x'; 1_048_577]);
    assert_opt_in_refused(
        &tree,
        &target,
        &[
            ("linked", "harness", None),
            ("too-large", ".gitignore", None),
            ("linked", "tasks", None),
        ],
    );
}

#[cfg(unix)]
#[test]
fn refuses_linked_opt_in_paths() {
    use std::os::unix::fs::symlink;

    for (path, directory) in [
        ("harness", true),
        (DECLARATION, false),
        (".gitignore", false),
        ("tasks/handoffs", true),
    ] {
        let (tree, target) = unadopted();
        let destination = tree.path().join("outside");
        if directory {
            fs::create_dir(&destination).unwrap();
        } else {
            fs::write(&destination, CENTRAL).unwrap();
        }
        let link = target.join(path);
        fs::create_dir_all(link.parent().unwrap()).unwrap();
        symlink(destination, link).unwrap();
        assert_opt_in_refused(&tree, &target, &[("linked", path, None)]);
    }
}

#[test]
fn refuses_opt_in_duplicate_delivery() {
    for path in [
        ".claude/settings.json",
        ".claude/settings.local.json",
        ".codex/hooks.json",
    ] {
        for (event, groups) in [
            ("PreCompact", "[]"),
            ("PostCompact", "[]"),
            ("SessionStart", r#"[{"matcher":"startup|compact"}]"#),
        ] {
            let (tree, target) = unadopted();
            write(
                &target,
                path,
                format!(r#"{{"hooks":{{"{event}":{groups}}}}}"#),
            );
            assert_opt_in_refused(&tree, &target, &[("duplicate-delivery", path, Some(event))]);
        }
    }
}

#[test]
fn accepts_startup_registration_and_non_json() {
    let (tree, target) = unadopted();
    write(
        &target,
        ".claude/settings.json",
        r#"{"hooks":{"SessionStart":[{"matcher":"startup"}]}}"#,
    );
    write(&target, ".codex/hooks.json", "not JSON\n");
    let expected = expected_opt_in(snapshot(tree.path()), true, true);
    let conversion = opt_in_operations(&target, OPT_IN);
    check(
        apply(&tree),
        0,
        &(lines("applied", &conversion.operations) + "conversion: converted\n" + HOST),
        "",
    );
    assert_tree(&tree, &expected);
}

#[test]
fn kit_refuses_duplicate_delivery_in_local_settings() {
    let (tree, target) = stock();
    let path = ".claude/settings.local.json";
    write(&target, path, r#"{"hooks":{"PreCompact":[]}}"#);
    assert_opt_in_refused(
        &tree,
        &target,
        &[("duplicate-delivery", path, Some("PreCompact"))],
    );
}

#[test]
fn central_opt_in_leaves_existing_files_and_reports_duplicates_as_attention() {
    let (tree, target) = unadopted();
    write(&target, DECLARATION, CENTRAL);
    opt_in_operations(&target, &OPT_IN[2..]);
    write(&target, ".gitignore", IGNORE);
    for path in [None, Some(".claude/settings.local.json")] {
        if let Some(path) = path {
            write(&target, path, r#"{"hooks":{"PreCompact":[]}}"#);
        }
        let expected = snapshot(tree.path());
        opt_in_operations(&target, &[]);
        let output = run(&tree, &["plan", "target", "--json"]);
        assert_eq!(output.status.code(), Some(0));
        let plan: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(
            plan["attention"],
            path.map_or_else(|| serde_json::json!([]), |path| {
                serde_json::json!([{"kind": "duplicate-delivery", "path": path, "event": "PreCompact"}])
            }),
        );
        check(apply(&tree), 0, "conversion: converted\n", "");
        assert_tree(&tree, &expected);
    }
}

#[test]
fn every_opt_in_prefix_resumes_with_the_remaining_suffix() {
    for existing in [false, true] {
        let operations = if existing { &OPT_IN[..2] } else { OPT_IN };
        for prefix in 0..=operations.len() {
            let (tree, target) = unadopted();
            if existing {
                write(&target, ".gitignore", IGNORE);
                write(&target, "README.md", "existing\n");
            }
            let expected = expected_opt_in(snapshot(tree.path()), true, !existing);
            let conversion = opt_in_operations(&target, operations);
            execute_prefix(&target, &conversion.operations[..prefix]);
            let after = opt_in_operations(&target, &operations[prefix..]);
            assert_eq!(after.operations, conversion.operations[prefix..]);
            let output = apply(&tree);
            assert_eq!(output.status.code(), Some(0), "prefix {prefix}: {output:?}");
            assert_tree(&tree, &expected);
        }
    }
}

fn stale_opt_in(index: usize, change: impl Fn(&TempDir, &Path), cause: &str) {
    let (tree, target) = unadopted();
    let conversion = opt_in_operations(&target, OPT_IN);
    execute_prefix(&target, &conversion.operations[..index]);
    change(&tree, &target);
    let expected = snapshot(tree.path());
    let error = apply_conversion(&target, &conversion).unwrap_err();
    assert_eq!(error.operation, Some(index));
    assert_eq!(error.applied, index);
    assert!(error.cause.to_string().contains(cause), "{}", error.cause);
    assert_tree(&tree, &expected);
}

#[test]
fn stale_opt_in_mkdir_refuses_file() {
    stale_opt_in(
        0,
        |_, target| write(target, "harness", "local"),
        "mkdir target must be a directory",
    );
}

#[cfg(unix)]
#[test]
fn stale_opt_in_mkdir_refuses_link() {
    stale_opt_in(
        0,
        |tree, target| {
            let directory = tree.path().join("outside");
            fs::create_dir(&directory).unwrap();
            std::os::unix::fs::symlink(directory, target.join("harness")).unwrap();
        },
        "mkdir target must be a directory",
    );
}

#[test]
fn stale_opt_in_write_refuses_changed_preimage() {
    stale_opt_in(
        1,
        |_, target| write(target, DECLARATION, "{}\n"),
        "write pre-image changed",
    );
    stale_opt_in(
        2,
        |_, target| write(target, ".gitignore", "local\n"),
        "write pre-image changed",
    );
}

#[test]
fn stale_opt_in_mkdir_accepts_existing_directory() {
    let (tree, target) = unadopted();
    let conversion = opt_in_operations(&target, OPT_IN);
    fs::create_dir(target.join("harness")).unwrap();
    let expected = expected_opt_in(snapshot(tree.path()), false, true);
    assert_eq!(
        apply_conversion(&target, &conversion).unwrap(),
        OPT_IN.len()
    );
    assert_tree(&tree, &expected);
}

#[test]
fn declared_opt_in_apply_preserves_the_declaration() {
    let except_pre =
        br#"{"schema_version":4,"delivery":"plugin","jobs":"all","except":["pre-compact"]}"#;
    let trailing_space = [CENTRAL, b" "].concat();
    for bytes in [&except_pre[..], &trailing_space] {
        let (tree, target) = unadopted();
        write(&target, DECLARATION, bytes);
        let mut expected = snapshot(tree.path());
        check(
            apply(&tree),
            0,
            &(String::from("applied: write .gitignore\nconversion: converted\n") + HOST),
            "",
        );
        expected.insert(
            "target/.gitignore".into(),
            (
                Entry::File(IGNORE.as_bytes().to_vec()),
                if cfg!(unix) { 0o644 } else { 0 },
            ),
        );
        assert_tree(&tree, &expected);
        opt_in_operations(&target, &[]);
        check(apply(&tree), 0, "conversion: converted\n", "");
        assert_tree(&tree, &expected);
    }
}

#[test]
fn except_pre_compact_keeps_the_local_registration_and_applies_the_plan() {
    const EXCEPT_PRE: &[u8] =
        b"{\"schema_version\": 4, \"delivery\": \"plugin\", \"jobs\": \"all\", \"except\": [\"pre-compact\"]}\n";
    let (tree, target) = unadopted();
    let settings = ".claude/settings.local.json";
    let registration = r#"{"hooks":{"PreCompact":[]}}"#;
    write(&target, "README.md", "# Project\n");
    write(&target, settings, registration);
    assert_opt_in_refused(
        &tree,
        &target,
        &[("duplicate-delivery", settings, Some("PreCompact"))],
    );

    let output = run(
        &tree,
        &["plan", "target", "--except", "pre-compact", "--json"],
    );
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty());
    let planned: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(planned["conversion"]["state"], "convertible");
    let operations = planned["conversion"]["operations"].as_array().unwrap();
    let actual: Vec<_> = operations
        .iter()
        .map(|op| (op["op"].as_str().unwrap(), op["path"].as_str().unwrap()))
        .collect();
    assert_eq!(actual, OPT_IN);
    assert_eq!(
        operations[1]["sha256"],
        "6153fb45eb0dc3344906c3bfb0c8cab556cec30f47bb885ced1b29a419e363c1",
    );
    let applied: String = actual
        .iter()
        .map(|(op, path)| format!("applied: {op} {path}\n"))
        .collect();

    check(
        run(&tree, &["apply", "target", "--except", "pre-compact"]),
        0,
        &(applied + "conversion: converted\n" + HOST),
        "",
    );
    assert_eq!(fs::read(target.join(DECLARATION)).unwrap(), EXCEPT_PRE);
    assert_eq!(
        fs::read_to_string(target.join(settings)).unwrap(),
        registration
    );
    let before = snapshot(tree.path());
    check(
        run(&tree, &["apply", "target", "--except", "pre-compact"]),
        0,
        "conversion: converted\n",
        "",
    );
    check(apply(&tree), 0, "conversion: converted\n", "");
    assert_tree(&tree, &before);
}

#[test]
fn except_differs_adds_to_refusals_and_preserves_present_declarations() {
    for (bytes, other_refusal) in [
        (CENTRAL, ""),
        (&b"{\"schema_version\":4,\"delivery\":\"plugin\",\"jobs\":\"all\",\"except\":[\"post-compact\"]}"[..], ""),
        (&b"{\"schema_version\":3,\"delivery\":\"local\"}"[..], "refusal: declaration-changed harness/project-hooks.json\n"),
    ] {
        let (tree, target) = unadopted();
        write(&target, DECLARATION, bytes);
        let before = snapshot(tree.path());
        check(
            run(&tree, &["apply", "target", "--except", "pre-compact"]),
            1,
            &format!("conversion: refused\n{other_refusal}refusal: except-differs harness/project-hooks.json\n"),
            "mir-init: apply: conversion refused\n",
        );
        assert_tree(&tree, &before);
    }
}

#[test]
fn kit_with_pending_operations_refuses_except() {
    let (tree, target) = stock();
    fs::remove_file(target.join(DECLARATION)).unwrap();
    let before = snapshot(tree.path());
    let output = run(
        &tree,
        &["plan", "target", "--except", "pre-compact", "--json"],
    );
    assert!(output.status.success(), "{output:?}");
    let planned: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        planned["conversion"],
        serde_json::json!({
            "state": "refused",
            "operations": [],
            "refusals": [{"code": "declaration-jobs", "path": DECLARATION}],
            "notes": [
                {"kind": "reference", "path": "CLAUDE.md", "line": 2},
                {"kind": "reference", "path": "HARNESS.md", "line": 2},
            ],
        }),
    );
    check(
        run(&tree, &["apply", "target", "--except", "pre-compact"]),
        1,
        "conversion: refused\nrefusal: declaration-jobs harness/project-hooks.json\n",
        "mir-init: apply: conversion refused\n",
    );
    assert_tree(&tree, &before);
}
