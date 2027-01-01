#[path = "../src/digest.rs"]
mod digest;
#[cfg(unix)]
#[path = "support/umask.rs"]
mod umask;

use handoff_packet::init_plan::{
    Conversion, ConversionOperation, apply_conversion, plan_conversion, plan_conversion_for_host,
    plan_for_host,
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
const WRAPPER: &str = "scripts/mir.sh";
const ACCOUNT_WRAPPER: &[u8] =
    include_bytes!("../../../recipes/project-agent-kit/central/scripts/mir.sh");
const STOCK_WRAPPER: &str = include_str!("../../../templates/common-harness/scripts/mir.sh");
const REVISION: &str = "0123456789abcdef0123456789abcdef01234567";
const FORM3: &[u8] = include_bytes!("fixtures/kit-record/form3.json");
#[cfg(unix)]
const FORM4: &[u8] = include_bytes!("fixtures/kit-record/form4.json");
const FORM5: &[u8] = include_bytes!("fixtures/kit-record/form5.json");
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
const HOST: &str = "host: plugin jobs of this project run only where `project-hooks capabilities` prints mir-project-hooks-plugin-v2\n";
const ISSUED: &str = "receipt: issued\n";
const UNCHANGED: &str = "conversion: converted\nreceipt: unchanged\n";
const RECEIPT: &str = ".mir/bootstrap-receipt.json";
const USAGE: &str = concat!(
    "usage: mir-init plan [<target>] [--provider-revision <40 or 64 hex>] [--json] [--except <job>]... [--kind <id> [--switch-plugins]] [--guard-index <file>] [--keep-wrapper] [--tests] [--renew]\n",
    "       mir-init apply <target> [--except <job>]... [--kind <id> [--switch-plugins]] [--guard-index <file>] [--keep-wrapper] [--tests [--tests-plan <sha256>]] [--renew --renew-plan <sha256>]\n",
    "       mir-init guide [<target>] [--except <job>]...\n",
    "       mir-init account <plan|apply|restore> ... (see mir-init account --help)\n",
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
    let console = "capabilities/active/plugins/mir-lifecycle-hooks/bin/mir";
    let console = format!("{console}{}", std::env::consts::EXE_SUFFIX);
    write(tree.path(), &console, "#!/bin/sh\nexit 0\n");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        fs::set_permissions(tree.path().join(console), fs::Permissions::from_mode(0o755)).unwrap();
    }
    let crate_root = Path::new(env!("CARGO_MANIFEST_DIR"));
    copy_tree(&crate_root.join("../../templates/common-harness"), &target);
    copy_tree(&crate_root.join("tests/fixtures/kit-stock"), &target);
    #[cfg(unix)]
    umask::settle(&target);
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
        let relative = path.strip_prefix(root).unwrap();
        // The receipt embeds the absolute root and has its own tests (tests/mir_init_options.rs,
        // tests/central_receipt_issue.rs): leave out only it and its folder entry, not other files.
        if relative == Path::new("target").join(RECEIPT) || relative == Path::new("target/.mir") {
            return;
        }
        entries.insert(relative.to_owned(), (entry, mode));
    }
    let mut entries = BTreeMap::new();
    collect(root, root, &mut entries);
    entries
}

// The snapshot leaves the receipt out, so a check that nothing was written asserts its absence.
fn assert_no_receipt(target: &Path) {
    assert!(
        fs::symlink_metadata(target.join(RECEIPT)).is_err(),
        "a receipt was written"
    );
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
    write(&target, KIT, FORM5);
    write(&target, DECLARATION, CENTRAL);
    write(&target, WRAPPER, ACCOUNT_WRAPPER);
    for path in DELETE {
        fs::remove_file(target.join(path)).unwrap();
    }
    for path in PRUNE {
        fs::remove_dir(target.join(path)).unwrap();
    }
    snapshot(tree.path())
}

fn run(tree: &TempDir, args: &[impl AsRef<OsStr>]) -> Output {
    run_with_home(tree, args, &tree.path().join("capabilities"))
}

fn run_with_home(tree: &TempDir, args: &[impl AsRef<OsStr>], home: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_mir-init"))
        .current_dir(tree.path())
        .env(
            "MIR_CAPABILITY_HOME",
            handoff_packet::supply::plain(home.to_owned()),
        )
        .args(args)
        .output()
        .unwrap()
}

fn kit_conversion(target: &Path) -> Conversion {
    plan_conversion_for_host(target, true).unwrap()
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

#[cfg(unix)]
#[test]
fn stock_apply_and_second_run() {
    let (tree, target) = stock();
    let paths = [("write", WRAPPER), ("write", KIT), ("write", DECLARATION)]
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
    stdout.push_str(ISSUED);
    check(apply(&tree), 0, &stdout, "");
    assert_eq!(fs::read(target.join(KIT)).unwrap(), FORM5);
    assert_eq!(fs::read(target.join(DECLARATION)).unwrap(), CENTRAL);
    let expected = stock_result();
    assert_tree(&tree, &expected);
    check(apply(&tree), 0, UNCHANGED, "");
    assert_tree(&tree, &expected);
}

#[test]
fn settings_without_a_hook_stay_and_the_project_gets_its_receipt() {
    let (tree, target) = stock();
    let own = "{\"permissions\": {\"allow\": [\"Bash(ls:*)\"]}, \"env\": {\"MODE\": \"sample\"}}\n";
    write(&target, ".claude/settings.json", own);
    for _ in 0..2 {
        let output = apply(&tree);
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        assert_eq!(
            fs::read(target.join(".claude/settings.json")).unwrap(),
            own.as_bytes()
        );
        assert!(target.join(RECEIPT).is_file());
    }
}

#[cfg(unix)]
#[test]
fn kit_forms_plan_wrapper_and_record_writes_and_repeat_cleanly() {
    let except_pre =
        br#"{"schema_version":4,"delivery":"plugin","jobs":"all","except":["pre-compact"]}"#;
    for (record, declaration) in [(FORM3, CENTRAL), (FORM4, CENTRAL), (FORM4, except_pre)] {
        let (tree, target) = stock();
        if record == FORM4 {
            write(&target, KIT, FORM4);
            write(&target, DECLARATION, declaration);
            for path in DELETE {
                fs::remove_file(target.join(path)).unwrap();
            }
            for path in PRUNE {
                fs::remove_dir(target.join(path)).unwrap();
            }
        }
        let conversion = kit_conversion(&target);
        let writes: Vec<_> = conversion
            .operations
            .iter()
            .filter(|op| op.path == WRAPPER)
            .collect();
        assert_eq!(writes.len(), 1);
        assert_eq!(writes[0].op, "write");
        assert_eq!(writes[0].bytes.as_deref(), Some(ACCOUNT_WRAPPER));
        assert_eq!(writes[0].sha256, Some(digest::sha256(ACCOUNT_WRAPPER)));
        assert_eq!(conversion.operations[0].path, WRAPPER);
        assert_eq!(conversion.operations[1].path, KIT);
        assert_eq!(conversion.operations[1].bytes.as_deref(), Some(FORM5));
        if record == FORM4 {
            assert_eq!(conversion.operations.len(), 2);
        }

        let output = apply(&tree);
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        assert_eq!(fs::read(target.join(KIT)).unwrap(), FORM5);
        assert_eq!(fs::read(target.join(WRAPPER)).unwrap(), ACCOUNT_WRAPPER);
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(target.join(WRAPPER))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o7777, 0o755);
        let mut expected = stock_result();
        expected
            .get_mut(Path::new("target").join(DECLARATION).as_path())
            .unwrap()
            .0 = Entry::File(declaration.to_vec());
        assert_tree(&tree, &expected);
        check(apply(&tree), 0, UNCHANGED, "");
        assert_tree(&tree, &expected);
    }
}

#[test]
fn kit_without_console_refuses_plan_and_leaves_tree_unchanged() {
    let (tree, target) = stock();
    fs::remove_file(target.join(DECLARATION)).unwrap();
    let home = tree.path().join("missing-capabilities");
    let before = snapshot(tree.path());
    let text = run_with_home(&tree, &["plan", "target"], &home);
    assert_eq!(text.status.code(), Some(0), "{text:?}");
    let text = String::from_utf8(text.stdout).unwrap();
    assert!(
        text.lines()
            .any(|line| line == "refusal: console-unavailable scripts/mir.sh"),
        "{text}"
    );
    assert!(
        !text.lines().any(|line| line.starts_with("operation: ")),
        "{text}"
    );

    let json = run_with_home(&tree, &["plan", "target", "--json"], &home);
    assert_eq!(json.status.code(), Some(0), "{json:?}");
    let json: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
    assert_eq!(json["conversion"]["operations"], serde_json::json!([]));
    assert_eq!(
        json["conversion"]["refusals"],
        serde_json::json!([
            {"code": "console-unavailable", "path": WRAPPER}
        ])
    );
    assert_tree(&tree, &before);

    check(
        run_with_home(&tree, &["apply", "target"], &home),
        1,
        "conversion: refused\nrefusal: console-unavailable scripts/mir.sh\n",
        "mir-init: apply: conversion refused\n",
    );
    assert_tree(&tree, &before);
    assert_no_receipt(&target);
}

#[cfg(unix)]
#[test]
fn interrupted_kit_conversion_completes_the_missing_write() {
    for (existing, pending, unavailable) in
        [(FORM4, KIT, "convertible"), (FORM5, WRAPPER, "refused")]
    {
        let (tree, target) = stock();
        write(&target, KIT, existing);
        write(&target, DECLARATION, CENTRAL);
        if pending == KIT {
            write(&target, WRAPPER, ACCOUNT_WRAPPER);
        }
        for path in DELETE {
            fs::remove_file(target.join(path)).unwrap();
        }
        for path in PRUNE {
            fs::remove_dir(target.join(path)).unwrap();
        }
        let before = snapshot(tree.path());
        let without_console = plan_conversion_for_host(&target, false).unwrap();
        assert_eq!(without_console.state, unavailable);
        if pending == WRAPPER {
            assert!(without_console.operations.is_empty());
            assert_eq!(without_console.refusals[0].path.as_deref(), Some(WRAPPER));
            let missing_home = tree.path().join("missing-capabilities");
            check(
                run_with_home(&tree, &["apply", "target"], &missing_home),
                1,
                "conversion: refused\nrefusal: console-unavailable scripts/mir.sh\n",
                "mir-init: apply: conversion refused\n",
            );
        } else {
            assert_eq!(without_console.operations.len(), 1);
            assert_eq!(without_console.operations[0].path, KIT);
        }
        assert_tree(&tree, &before);
        assert_no_receipt(&target);

        let conversion = kit_conversion(&target);
        assert_eq!(conversion.state, "convertible");
        assert_eq!(conversion.operations.len(), 1);
        assert_eq!(conversion.operations[0].path, pending);
        let missing_home = tree.path().join("missing-capabilities");
        let output = if pending == KIT {
            run_with_home(&tree, &["apply", "target"], &missing_home)
        } else {
            apply(&tree)
        };
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        assert_tree(&tree, &stock_result());
        for available in [false, true] {
            let repeat = plan_conversion_for_host(&target, available).unwrap();
            assert_eq!(repeat.state, "converted");
            assert!(repeat.operations.is_empty());
        }
        check(
            run_with_home(&tree, &["apply", "target"], &missing_home),
            0,
            // The first apply of the pending wrapper ran with a console, this one without.
            if pending == KIT {
                UNCHANGED
            } else {
                "conversion: converted\nreceipt: issued\n"
            },
            "",
        );
    }
}

#[cfg(unix)]
#[test]
fn rendered_kit_wrappers_apply_with_the_present_bytes_as_preimage() {
    for (revision, record, edit_comments) in [
        (REVISION.to_owned(), FORM3, false),
        (format!("{REVISION}{}", "a".repeat(24)), FORM4, true),
    ] {
        let (tree, target) = stock();
        write(
            &target,
            KIT,
            std::str::from_utf8(record)
                .unwrap()
                .replace(REVISION, &revision),
        );
        let mut wrapper = STOCK_WRAPPER.replace("{{MIR_YOKE_REVISION}}", &revision);
        if edit_comments {
            let (shebang, rest) = wrapper.split_once('\n').unwrap();
            let (_, body) = rest.split_once('\n').unwrap();
            wrapper = format!("{shebang}\n# Rendered wrapper.\n{body}");
            wrapper = wrapper.replace("\nexport HOME=", "\n \t# Extra comment.\n\nexport HOME=");
        }
        write(&target, WRAPPER, &wrapper);

        let before = snapshot(tree.path());
        let conversion = kit_conversion(&target);
        assert_eq!(conversion.state, "convertible", "{:?}", conversion.refusals);
        assert_eq!(conversion.operations[0].path, WRAPPER);
        assert_eq!(
            conversion.operations[0].bytes.as_deref(),
            Some(ACCOUNT_WRAPPER)
        );
        assert_eq!(conversion.operations[1].path, KIT);
        assert_tree(&tree, &before);

        write(&target, WRAPPER, format!("{wrapper}# After planning.\n"));
        let changed = snapshot(tree.path());
        let error = apply_conversion(&target, &conversion).unwrap_err();
        assert_eq!(error.applied, 0);
        assert!(error.cause.to_string().contains("write pre-image changed"));
        assert_tree(&tree, &changed);

        let output = apply(&tree);
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        assert_eq!(fs::read(target.join(WRAPPER)).unwrap(), ACCOUNT_WRAPPER);
        assert_eq!(fs::read(target.join(KIT)).unwrap(), FORM5);
    }
}

#[test]
fn rejects_changed_rendered_kit_wrappers_without_writes() {
    let rendered = STOCK_WRAPPER.replace("{{MIR_YOKE_REVISION}}", REVISION);
    let (_, body) = STOCK_WRAPPER.split_once("\nset -eu\n").unwrap();
    for (case, wrapper) in [
        (
            "other revision",
            rendered.replace(REVISION, &"a".repeat(40)),
        ),
        (
            "changed command",
            rendered.replacen("set -eu", "set -ex", 1),
        ),
        (
            "extra command",
            rendered.replacen("set -eu\n", "set -eu\n:\n", 1),
        ),
        ("CRLF", rendered.replace('\n', "\r\n")),
        (
            "no final LF",
            rendered.strip_suffix('\n').unwrap().to_owned(),
        ),
        (
            "changed shebang",
            rendered.replacen("#!/bin/sh", "#!/bin/ash", 1),
        ),
        (
            "continued comment",
            rendered.replacen("\nset -eu", "\n# continued \\\nset -eu", 1),
        ),
        (
            "placeholder",
            format!("#!/bin/sh\n# Unindexed placeholder.\nset -eu\n{body}"),
        ),
    ] {
        let (tree, target) = stock();
        write(&target, WRAPPER, wrapper);
        // Git gives a clone on Windows CR LF, so there it is the same text and no change of the
        // project. Bash cannot run it: the conversion writes the present wrapper with LF.
        if case == "CRLF" && cfg!(windows) {
            assert_eq!(kit_conversion(&target).state, "convertible", "{case}");
            let output = apply(&tree);
            assert_eq!(output.status.code(), Some(0), "{case}: {output:?}");
            assert_eq!(fs::read(target.join(WRAPPER)).unwrap(), ACCOUNT_WRAPPER);
            assert_eq!(
                fs::read(target.join(".gitattributes")).unwrap(),
                b"scripts/mir.sh text eol=lf\n"
            );
            continue;
        }
        let before = snapshot(tree.path());
        let conversion = kit_conversion(&target);
        assert_eq!(conversion.state, "refused", "{case}");
        assert!(conversion.operations.is_empty(), "{case}");
        assert_eq!(conversion.refusals.len(), 1, "{case}");
        assert_eq!(conversion.refusals[0].code, "copy-changed", "{case}");
        assert_eq!(
            conversion.refusals[0].path.as_deref(),
            Some(WRAPPER),
            "{case}"
        );
        check(
            apply(&tree),
            1,
            "conversion: refused\nrefusal: copy-changed scripts/mir.sh\n",
            "mir-init: apply: conversion refused\n",
        );
        assert_tree(&tree, &before);
        assert_no_receipt(&target);
    }
}

#[test]
fn changed_kit_wrapper_refuses_without_writes() {
    let (tree, target) = stock();
    write(&target, WRAPPER, "local wrapper\n");
    let before = snapshot(tree.path());
    check(
        apply(&tree),
        1,
        "conversion: refused\nrefusal: copy-changed scripts/mir.sh\n",
        "mir-init: apply: conversion refused\n",
    );
    assert_tree(&tree, &before);
    assert_no_receipt(&target);
    assert_eq!(fs::read(target.join(KIT)).unwrap(), FORM3);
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

#[cfg(unix)]
#[test]
fn every_prefix_resumes_with_the_remaining_suffix() {
    let (_tree, target) = stock();
    let count = kit_conversion(&target).operations.len();
    assert_eq!(count, 15);
    let expected = stock_result();
    for prefix in 0..=count {
        let (tree, target) = stock();
        let conversion = kit_conversion(&target);
        execute_prefix(&target, &conversion.operations[..prefix]);
        let after = kit_conversion(&target);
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
    let conversion = kit_conversion(&target);
    let index = conversion
        .operations
        .iter()
        .position(|op| op.path == DELETE[1])
        .unwrap();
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
    let conversion = kit_conversion(&target);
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
        DELETE[1],
        |tree, target| link_outside(tree, target, ".claude/hooks/_lib"),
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
fn rechecks_wrapper() {
    stale_plan(
        WRAPPER,
        |_, target| write(target, WRAPPER, "local wrapper\n"),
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
    assert_eq!(fs::read(target.join(RECEIPT)).unwrap(), b"{");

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
        assert_no_receipt(&target);
    }

    let (tree, target) = stock();
    write(&target, WRAPPER, ACCOUNT_WRAPPER);
    write(&target, DELETE[0], "local copy\n");
    write(&target, ".claude/settings.json", "{\"hooks\": {}}\n");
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
        assert_no_receipt(&target);
    }
}

#[cfg(unix)]
#[test]
fn preserves_existing_mode_and_creates_declaration_at_0644() {
    use std::os::unix::fs::PermissionsExt;

    let (tree, target) = stock();
    fs::set_permissions(target.join(KIT), fs::Permissions::from_mode(0o600)).unwrap();
    fs::remove_file(target.join(DECLARATION)).unwrap();
    let conversion = kit_conversion(&target);
    assert!(
        conversion
            .operations
            .iter()
            .any(|operation| { operation.path == DECLARATION && operation.op == "write" })
    );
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
    let conversion: Conversion = kit_conversion(&target);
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
    let conversion = kit_conversion(&target);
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
        &(lines("applied", &conversion.operations) + "conversion: converted\n" + HOST + ISSUED),
        "",
    );
    let expected = expected_opt_in(before, true, true);
    assert_tree(&tree, &expected);
    opt_in_operations(&target, &[]);
    check(apply(&tree), 0, UNCHANGED, "");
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
        &(lines("applied", &conversion.operations) + "conversion: converted\n" + HOST + ISSUED),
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
            &(lines("applied", &conversion.operations)
                + "conversion: converted\n"
                + note
                + HOST
                + ISSUED),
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
            &(lines("applied", &conversion.operations)
                + "conversion: converted\n"
                + note
                + HOST
                + ISSUED),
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
    assert_no_receipt(target);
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
    assert_no_receipt(&target);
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
fn accepts_startup_registration_and_keeps_local_settings() {
    let (tree, target) = unadopted();
    write(
        &target,
        ".claude/settings.json",
        r#"{"hooks":{"SessionStart":[{"matcher":"startup"}]}}"#,
    );
    write(&target, ".claude/settings.local.json", "not JSON\n");
    let expected = expected_opt_in(snapshot(tree.path()), true, true);
    let conversion = opt_in_operations(&target, OPT_IN);
    check(
        apply(&tree),
        0,
        &(lines("applied", &conversion.operations) + "conversion: converted\n" + HOST + ISSUED),
        "",
    );
    assert_tree(&tree, &expected);
}

#[test]
fn kit_refuses_duplicate_delivery_in_local_settings() {
    let (tree, target) = stock();
    write(&target, WRAPPER, ACCOUNT_WRAPPER);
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
        let receipt = if path.is_none() {
            "conversion: converted\nreceipt: issued\n"
        } else {
            UNCHANGED
        };
        check(apply(&tree), 0, receipt, "");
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
            &(String::from("applied: write .gitignore\nconversion: converted\n") + HOST + ISSUED),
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
        check(apply(&tree), 0, UNCHANGED, "");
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
        &(applied + "conversion: converted\n" + HOST + ISSUED),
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
        UNCHANGED,
        "",
    );
    check(apply(&tree), 0, UNCHANGED, "");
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
        assert_no_receipt(&target);
    }
}

#[test]
fn kit_with_pending_operations_refuses_except() {
    let (tree, target) = stock();
    write(&target, WRAPPER, ACCOUNT_WRAPPER);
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
    assert_no_receipt(&target);
}

const ADOPTION_JOBS: &[(&str, &str)] = &[
    ("PreCompact", "pre-compact.sh"),
    ("PostCompact", "post-compact.sh"),
    ("SessionStart", "compact-resume.sh"),
    ("Stop", "mir-stop.sh"),
    ("StopFailure", "stop-failure-audit.sh"),
    ("UserPromptSubmit", "user-prompt-submit.sh"),
    ("SessionEnd", "session-end.sh"),
    ("PostToolUse", "post-edit-check.sh"),
    ("PostToolUse", "post-edit-self-ingest.sh"),
];
const ADOPTION_SETTINGS: [&str; 2] = [".claude/settings.json", ".codex/hooks.json"];

fn adoption_path(script: &str) -> String {
    format!(".claude/hooks/{script}")
}

// `guard` adds an unmatched registration of the guard script.
fn adoption_settings(codex: bool, copies: &[&str], guard: bool) -> serde_json::Value {
    use serde_json::json;
    let mut hooks = json!({
        "SessionStart": [{"matcher":"startup", "hooks":[
            {"type":"command", "command":"bash .claude/hooks/session-start.sh"}
        ]}]
    });
    if guard {
        hooks["PreToolUse"] = json!([{"hooks":[
            {"type":"command", "command":"bash .claude/hooks/pre-tool-use.sh"}
        ]}]);
    }
    for &(event, script) in ADOPTION_JOBS {
        if !copies.contains(&script) || (codex && event == "StopFailure") {
            continue;
        }
        let command = if codex {
            format!(
                r#"project_root="$(git rev-parse --show-toplevel)" && CLAUDE_PROJECT_DIR="$project_root" bash "$project_root/.claude/hooks/{script}""#
            )
        } else {
            format!(r#"bash "${{CLAUDE_PROJECT_DIR}}/.claude/hooks/{script}""#)
        };
        let timeout = match (event, codex) {
            ("PreCompact" | "PostCompact" | "SessionEnd", false)
            | ("PreCompact" | "PostCompact", true) => 60,
            ("SessionEnd", true) => 3,
            _ => 30,
        };
        let action = json!({"type":"command", "command":command, "timeout":timeout});
        if event == "PostToolUse"
            && let Some(groups) = hooks
                .get_mut(event)
                .and_then(serde_json::Value::as_array_mut)
        {
            groups[0]["hooks"].as_array_mut().unwrap().push(action);
            continue;
        }
        let mut group = json!({"hooks":[action]});
        match event {
            "SessionStart" => {
                group["matcher"] = json!("^compact$");
                hooks[event].as_array_mut().unwrap().push(group);
            }
            "PostToolUse" => {
                group["matcher"] = json!("^(Bash|apply_patch|Edit|Write)$");
                hooks[event] = json!([group]);
            }
            _ => hooks[event] = json!([group]),
        }
    }
    json!({"hooks":hooks,"projectSetting":"keep"})
}

// The last bytes this repository shipped. A script that left the package is in the archive.
fn shipped_bytes(path: &str) -> Vec<u8> {
    let repository = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let live = repository.join(path);
    if live.is_file() {
        return fs::read(live).unwrap();
    }
    fs::read(
        repository
            .join("docs/_archive/before-mir-central")
            .join(path),
    )
    .unwrap()
}

fn write_shipped(root: &Path, script: &str) {
    let path = adoption_path(script);
    write(root, &path, shipped_bytes(&path));
}

fn adoption_fixture() -> (TempDir, PathBuf) {
    let (tree, target) = unadopted();
    let scripts: Vec<_> = ADOPTION_JOBS.iter().map(|&(_, script)| script).collect();
    for script in &scripts {
        write_shipped(&target, script);
    }
    for (index, path) in ADOPTION_SETTINGS.iter().enumerate() {
        write(
            &target,
            path,
            adoption_settings(index == 1, &scripts, true).to_string(),
        );
    }
    // The unmatched pre-tool-use registration names a script this project does not hold, so it
    // runs nothing and is no second guard; the conversion that serves the guard removes it with
    // the served jobs' registrations.
    for script in ["session-start.sh", "_lib/helper.sh"] {
        write(&target, &adoption_path(script), "#!/bin/sh\nexit 0\n");
    }
    (tree, target)
}

fn expected_adoption(tree: &TempDir, target: &Path, declaration: &[u8], kept: &[&str]) -> Snapshot {
    let mut expected = expected_opt_in(snapshot(tree.path()), true, true);
    expected
        .get_mut(&PathBuf::from("target").join(DECLARATION))
        .unwrap()
        .0 = Entry::File(declaration.to_vec());
    for (index, path) in ADOPTION_SETTINGS.iter().enumerate() {
        expected
            .get_mut(&PathBuf::from("target").join(path))
            .unwrap()
            .0 = Entry::File(
            adoption_settings(index == 1, kept, false)
                .to_string()
                .into_bytes(),
        );
    }
    for &(_, script) in ADOPTION_JOBS {
        if !kept.contains(&script) {
            let relative = PathBuf::from("target").join(adoption_path(script));
            assert!(target.join(adoption_path(script)).is_file());
            expected.remove(&relative).unwrap();
        }
    }
    expected
}

// The registration edits follow `mkdir harness` and the declaration write.
fn adoption_operations() -> Vec<(&'static str, String)> {
    let opt_in = |operations: &[(&'static str, &str)]| {
        operations
            .iter()
            .map(|&(op, path)| (op, path.to_owned()))
            .collect::<Vec<_>>()
    };
    opt_in(&OPT_IN[..2])
        .into_iter()
        .chain(
            ADOPTION_SETTINGS
                .iter()
                .map(|path| ("write", (*path).to_owned())),
        )
        .chain(opt_in(&OPT_IN[2..]))
        .chain(
            ADOPTION_JOBS
                .iter()
                .map(|&(_, script)| ("delete", adoption_path(script))),
        )
        .collect()
}

#[test]
fn adoption_converts_both_documents_and_only_shipped_copies() {
    let (tree, target) = adoption_fixture();
    let operations = adoption_operations();
    let pairs: Vec<_> = operations
        .iter()
        .map(|(op, path)| (*op, path.as_str()))
        .collect();
    let conversion = opt_in_operations(&target, &pairs);
    let output = run(&tree, &["plan", "target", "--json"]);
    assert!(output.status.success());
    let plan: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        plan["conversion"],
        serde_json::to_value(&conversion).unwrap()
    );
    for &(_, script) in ADOPTION_JOBS {
        let path = adoption_path(script);
        assert!(
            plan["managed"]
                .as_array()
                .unwrap()
                .contains(&serde_json::json!({"path":path,"state":"shipped"}))
        );
    }
    let expected = expected_adoption(&tree, &target, CENTRAL, &[]);
    // The Codex document's own start group stays beside the declaration.
    check(
        apply(&tree),
        0,
        &(lines("applied", &conversion.operations)
            + "conversion: converted\n"
            + "note: own-session-start .codex/hooks.json\n"
            + HOST
            + ISSUED),
        "",
    );
    assert_tree(&tree, &expected);
    opt_in_operations(&target, &[]);
}

#[test]
fn adoption_resumes_after_every_operation_prefix() {
    let operations = adoption_operations();
    let pairs: Vec<_> = operations
        .iter()
        .map(|(op, path)| (*op, path.as_str()))
        .collect();
    for count in 0..=pairs.len() {
        let (tree, target) = adoption_fixture();
        let expected = expected_adoption(&tree, &target, CENTRAL, &[]);
        let first = opt_in_operations(&target, &pairs);
        execute_prefix(&target, &first.operations[..count]);
        opt_in_operations(&target, &pairs[count..]);
        assert!(apply(&tree).status.success(), "prefix {count}");
        assert_tree(&tree, &expected);
        opt_in_operations(&target, &[]);
    }
}

#[test]
fn adoption_checks_dependencies_of_kept_hooks() {
    let (tree, target) = adoption_fixture();
    let before = snapshot(tree.path());
    check(
        run(&tree, &["apply", "target", "--except", "session-end"]),
        1,
        "conversion: refused\nrefusal: reference .claude/hooks/session-end.sh:9\n",
        "mir-init: apply: conversion refused\n",
    );
    assert_tree(&tree, &before);
    assert_no_receipt(&target);

    let except = ["--except", "session-end", "--except", "pre-compact"];
    let declaration = b"{\"schema_version\": 4, \"delivery\": \"plugin\", \"jobs\": \"all\", \"except\": [\"pre-compact\", \"session-end\"]}\n";
    let expected = expected_adoption(
        &tree,
        &target,
        declaration,
        &["session-end.sh", "pre-compact.sh"],
    );
    let output = run(&tree, &[&["apply", "target"][..], &except].concat());
    assert!(output.status.success(), "{output:?}");
    assert_tree(&tree, &expected);
    opt_in_operations(&target, &[]);
}

#[test]
fn adoption_changed_copy_refuses_apply_and_names_job_in_json() {
    let (tree, target) = adoption_fixture();
    let path = ".claude/hooks/mir-stop.sh";
    let mut bytes = fs::read(target.join(path)).unwrap();
    bytes[0] ^= 1;
    write(&target, path, bytes);
    assert_opt_in_refused(
        &tree,
        &target,
        &[("copy-changed", path, Some("stop-audit"))],
    );
    let plan = run(&tree, &["plan", "target", "--json"]);
    assert!(plan.status.success());
    let plan: serde_json::Value = serde_json::from_slice(&plan.stdout).unwrap();
    assert_eq!(
        plan["conversion"],
        serde_json::json!({
            "state":"refused", "operations":[],
            "notes":[{"kind":"own-session-start","path":".codex/hooks.json"}],
            "refusals":[{"code":"copy-changed","path":path,"detail":"stop-audit"}]
        })
    );
    assert!(
        plan["managed"]
            .as_array()
            .unwrap()
            .contains(&serde_json::json!({"path":path,"state":"changed"}))
    );
}

#[test]
fn adoption_refuses_unproved_registrations_and_leaves_scripts() {
    let (tree, target) = unadopted();
    let path = ADOPTION_SETTINGS[0];
    write_shipped(&target, "mir-stop.sh");
    write_shipped(&target, "user-prompt-submit.sh");
    let compound = r#"{"type":"command","command":"echo sample && bash ./user-prompt-submit.sh && bash ./mir-stop.sh"}"#;
    write(
        &target,
        path,
        format!(r#"{{"hooks":{{"Stop":[{{"hooks":[{compound},{compound}]}}]}}}}"#),
    );
    assert_opt_in_refused(
        &tree,
        &target,
        &[
            ("registration-unproved", path, Some("prompt-submit")),
            ("registration-unproved", path, Some("stop-audit")),
        ],
    );
}

#[test]
fn adoption_refuses_to_edit_generated_documents() {
    for (key, mark) in [
        ("generated_by", "scripts/generate_codex_derivatives.sh"),
        (
            "description",
            "GENERATED FILE: edit config/project-hooks.json and run scripts/generate_codex_derivatives.sh. Extra notes.",
        ),
        (
            "description",
            "GENERATED FILE: edit harness/project-hooks.json and run the declared hook_render command.",
        ),
        (
            "//",
            "GENERATED FILE: edit harness/project-hooks.json and run the declared hook_render command.",
        ),
        (
            "description",
            "GENERATED FILE: edit .claude/settings.json and rerun scripts/generate_codex_derivatives.sh",
        ),
    ] {
        let (tree, target) = unadopted();
        let path = ADOPTION_SETTINGS[1];
        write_shipped(&target, "mir-stop.sh");
        let mut settings = adoption_settings(true, &["mir-stop.sh"], true);
        settings[key] = if key == "//" {
            serde_json::json!([mark])
        } else {
            mark.into()
        };
        write(&target, path, settings.to_string());
        assert_opt_in_refused(
            &tree,
            &target,
            &[
                ("registration-generated", path, None),
                ("duplicate-delivery", path, Some("Stop")),
            ],
        );
        settings["hooks"].as_object_mut().unwrap().remove("Stop");
        write(&target, path, settings.to_string());
        // The generated document keeps the guard registration: no script, no second guard.
        let mut expected = OPT_IN.to_vec();
        expected.extend([
            ("delete", ".claude/hooks/mir-stop.sh"),
            ("prune", ".claude/hooks"),
        ]);
        opt_in_operations(&target, &expected);
    }
}

#[test]
fn adoption_manual_generated_route_never_writes_the_generated_document() {
    // The state after the operator removed the job from the source and ran the project's generator,
    // and the state in which the unmarked source still registers it: only the source may be edited.
    for source_copies in [&[][..], &["mir-stop.sh"][..]] {
        let (tree, target) = unadopted();
        let generated_path = ADOPTION_SETTINGS[1];
        write_shipped(&target, "mir-stop.sh");
        let mut generated = adoption_settings(true, &[], true);
        generated["description"] =
            "GENERATED FILE: edit .claude/settings.json and rerun scripts/generate_codex_derivatives.sh"
                .into();
        let generated_bytes = generated.to_string();
        write(&target, generated_path, &generated_bytes);
        let source = adoption_settings(false, source_copies, true).to_string();
        write(&target, ADOPTION_SETTINGS[0], &source);

        let plan = run(&tree, &["plan", "target", "--json"]);
        assert!(plan.status.success());
        let plan: serde_json::Value = serde_json::from_slice(&plan.stdout).unwrap();
        assert_eq!(plan["conversion"]["state"], "convertible");
        assert!(apply(&tree).status.success());
        assert_eq!(
            fs::read(target.join(generated_path)).unwrap(),
            generated_bytes.as_bytes()
        );
        // The source loses the registration of the absent guard script either way.
        let after = fs::read_to_string(target.join(ADOPTION_SETTINGS[0])).unwrap();
        assert_eq!(after, adoption_settings(false, &[], false).to_string());
        assert!(!after.contains("mir-stop.sh"));
        assert!(!target.join(".claude/hooks/mir-stop.sh").exists());
        assert_eq!(plan_conversion(&target).unwrap().state, "converted");
    }
}

#[test]
fn adoption_refuses_a_registration_in_a_generated_source_document() {
    let (tree, target) = unadopted();
    let path = ADOPTION_SETTINGS[0];
    write_shipped(&target, "mir-stop.sh");
    let mut settings = adoption_settings(true, &["mir-stop.sh"], true);
    settings["description"] = "GENERATED FILE: edit third-source.json".into();
    write(&target, path, settings.to_string());
    assert_opt_in_refused(
        &tree,
        &target,
        &[
            ("registration-generated", path, None),
            ("duplicate-delivery", path, Some("Stop")),
        ],
    );
}

#[test]
fn adoption_handles_script_and_registration_independently() {
    let (tree, target) = unadopted();
    write(
        &target,
        ADOPTION_SETTINGS[0],
        adoption_settings(false, &["mir-stop.sh"], true).to_string(),
    );
    let mut expected = OPT_IN[..2].to_vec();
    expected.push(("write", ADOPTION_SETTINGS[0]));
    expected.extend(&OPT_IN[2..]);
    opt_in_operations(&target, &expected);
    assert!(apply(&tree).status.success());
    assert_eq!(
        fs::read_to_string(target.join(ADOPTION_SETTINGS[0])).unwrap(),
        adoption_settings(false, &[], false).to_string()
    );

    let (tree, target) = unadopted();
    write_shipped(&target, "mir-stop.sh");
    let mut expected = OPT_IN.to_vec();
    expected.extend([
        ("delete", ".claude/hooks/mir-stop.sh"),
        ("prune", ".claude/hooks"),
    ]);
    opt_in_operations(&target, &expected);
    assert!(apply(&tree).status.success());
    assert!(!target.join(".claude/hooks/mir-stop.sh").exists());
}

#[test]
fn adoption_catalogue_is_sorted_unique_and_covers_the_current_scripts() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let table = fs::read_to_string(root.join("data/adoption-hook-digests.tsv")).unwrap();
    let rows: Vec<_> = table
        .lines()
        .map(|line| line.split_once('\t').unwrap())
        .collect();
    assert!(rows.windows(2).all(|pair| pair[0] < pair[1]));
    for &(path, digest) in &rows {
        assert_eq!(digest.len(), 64);
        assert!(
            digest
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        );
        assert!(
            ADOPTION_JOBS
                .iter()
                .any(|&(_, script)| adoption_path(script) == path)
        );
    }
    for &(_, script) in ADOPTION_JOBS {
        let path = adoption_path(script);
        let digest = digest::sha256(&shipped_bytes(&path));
        assert!(rows.contains(&(path.as_str(), digest.as_str())), "{path}");
    }
}

#[test]
fn adoption_keeps_a_script_that_local_settings_still_call() {
    // The route never edits the local settings file, so a script it names must stay.
    let registration = adoption_settings(false, &["pre-compact.sh"], true).to_string();
    for declared in [false, true] {
        let (tree, target) = unadopted();
        if declared {
            write(&target, DECLARATION, CENTRAL);
            write(&target, ".gitignore", ".mir/\n");
        }
        write_shipped(&target, "pre-compact.sh");
        write(&target, ".claude/settings.local.json", &registration);
        let mut refusals = vec![("reference", ".claude/settings.local.json", Some("1"))];
        if !declared {
            refusals.insert(
                0,
                (
                    "duplicate-delivery",
                    ".claude/settings.local.json",
                    Some("PreCompact"),
                ),
            );
        }
        assert_opt_in_refused(&tree, &target, &refusals);
    }
}

#[test]
fn adoption_edits_a_declared_project_and_leaves_local_only_registrations_as_attention() {
    let (tree, target) = unadopted();
    write(&target, DECLARATION, CENTRAL);
    write(&target, ".gitignore", ".mir/\n");
    let registration = adoption_settings(false, &["pre-compact.sh"], true).to_string();
    write(&target, ".claude/settings.local.json", &registration);
    // No script to delete: the local registration is reported, as before this route edited anything.
    let conversion = plan_conversion(&target).unwrap();
    assert_eq!(conversion.state, "converted");
    assert!(conversion.refusals.is_empty() && conversion.operations.is_empty());

    // The same registration in the tracked document is removed.
    write(&target, ".claude/settings.json", &registration);
    let conversion = plan_conversion(&target).unwrap();
    assert_eq!(conversion.state, "convertible");
    let operations: Vec<_> = conversion
        .operations
        .iter()
        .map(|operation| (operation.op, operation.path))
        .collect();
    assert_eq!(operations, [("write", ".claude/settings.json")]);
    check(
        apply(&tree),
        0,
        &(String::from("applied: write .claude/settings.json\nconversion: converted\n")
            + HOST
            + ISSUED),
        "",
    );
    assert_eq!(plan_conversion(&target).unwrap().state, "converted");
}

#[test]
fn adoption_refuses_unreadable_hook_documents_that_name_a_served_script() {
    for path in ADOPTION_SETTINGS {
        let (tree, target) = unadopted();
        // Unparsable text delivers nothing: opt-in proceeds as it did before this route.
        write(&target, path, "not JSON\n");
        assert_eq!(plan_conversion(&target).unwrap().state, "convertible");
        write(
            &target,
            path,
            "not JSON: bash .claude/hooks/pre-compact.sh\n",
        );
        // A script of an excepted job stays local, so its name blocks nothing.
        let output = run(
            &tree,
            &["plan", "target", "--except", "pre-compact", "--json"],
        );
        let plan: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(plan["conversion"]["state"], "convertible");
        assert_opt_in_refused(&tree, &target, &[("registration-unreadable", path, None)]);
        fs::remove_file(target.join(path)).unwrap();
        fs::create_dir(target.join(path)).unwrap();
        assert_opt_in_refused(&tree, &target, &[("registration-unreadable", path, None)]);
    }
}

#[test]
fn adoption_refuses_non_regular_script_copies() {
    let (tree, target) = unadopted();
    let path = ".claude/hooks/mir-stop.sh";
    fs::create_dir_all(target.join(path)).unwrap();
    assert_opt_in_refused(
        &tree,
        &target,
        &[("copy-changed", path, Some("stop-audit"))],
    );
    #[cfg(unix)]
    {
        fs::remove_dir(target.join(path)).unwrap();
        write_shipped(tree.path(), "mir-stop.sh");
        std::os::unix::fs::symlink(tree.path().join(path), target.join(path)).unwrap();
        assert_opt_in_refused(
            &tree,
            &target,
            &[("copy-changed", path, Some("stop-audit"))],
        );
    }
}

#[test]
fn adoption_checks_libraries_and_executables_and_reports_prose() {
    let (tree, target) = unadopted();
    write_shipped(&target, "mir-stop.sh");
    write(
        &target,
        "README.md",
        "my-mir-stop.sh\nUse mir-stop.sh.\nUse `mir-stop.sh`.\n",
    );
    for path in [
        ".claude/hooks/_lib/helper.sh",
        "scripts/verify.sh",
        ".githooks/pre-commit",
    ] {
        write(
            &target,
            path,
            "my-mir-stop.sh\nrun 'mir-stop.sh'\nrun 'mir-stop.sh'\n",
        );
        assert_opt_in_refused(&tree, &target, &[("reference", path, Some("2"))]);
        fs::remove_file(target.join(path)).unwrap();
    }
    let output = run(&tree, &["plan", "target"]);
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(
        text.ends_with(
            "operation: delete .claude/hooks/mir-stop.sh\noperation: prune .claude/hooks/_lib\noperation: prune .claude/hooks\nnote: reference README.md:3\n"
        ),
        "{text}"
    );
}

#[test]
fn adoption_with_existing_subset_only_converts_served_jobs() {
    let (tree, target) = unadopted();
    let declaration =
        r#"{"schema_version":4,"delivery":"plugin","jobs":["stop-audit"],"except":[]}"#;
    write(&target, DECLARATION, declaration);
    write_shipped(&target, "mir-stop.sh");
    let kept = ".claude/hooks/pre-compact.sh";
    write(&target, kept, "# project-owned hook\n");
    write(
        &target,
        ADOPTION_SETTINGS[0],
        adoption_settings(false, &["mir-stop.sh", "pre-compact.sh"], true).to_string(),
    );
    let conversion = opt_in_operations(
        &target,
        &[
            ("write", ADOPTION_SETTINGS[0]),
            ("write", ".gitignore"),
            ("delete", ".claude/hooks/mir-stop.sh"),
        ],
    );
    check(
        apply(&tree),
        0,
        &(lines("applied", &conversion.operations)
            + "conversion: converted\n"
            + HOST
            + "receipt: not issued (guard-excepted)\n"),
        "",
    );
    assert_eq!(
        fs::read_to_string(target.join(DECLARATION)).unwrap(),
        declaration
    );
    assert_eq!(
        fs::read_to_string(target.join(kept)).unwrap(),
        "# project-owned hook\n"
    );
    assert_eq!(
        fs::read_to_string(target.join(ADOPTION_SETTINGS[0])).unwrap(),
        adoption_settings(false, &["pre-compact.sh"], true).to_string()
    );
}

const COMPACT: [&str; 3] = ["pre-compact", "post-compact", "compact-resume"];
const LOCAL_DEFINITION: &str = "harness/local-hooks.json";
#[cfg(unix)]
const PARTIAL: &[u8] = include_bytes!("fixtures/kit-record/partial.json");
#[cfg(unix)]
const COMPACT_DECLARATION: &[u8] = b"{\"schema_version\": 4, \"delivery\": \"plugin\", \"jobs\": \"all\", \"except\": [\"pre-compact\", \"post-compact\", \"compact-resume\"]}\n";
const PARTIAL_ORDER: [&str; 4] = [LOCAL_DEFINITION, WRAPPER, KIT, DECLARATION];

fn flip_last_byte(root: &Path, path: &str) {
    let mut bytes = fs::read(root.join(path)).unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    write(root, path, bytes);
}

// A Kit copy whose compact scripts are project variants and whose wrapper is rendered from
// the record's revision: the partial route.
fn partial_kit() -> (TempDir, PathBuf) {
    let (tree, target) = stock();
    let wrapper = STOCK_WRAPPER.replace("{{MIR_YOKE_REVISION}}", REVISION);
    write(&target, WRAPPER, wrapper);
    flip_last_byte(&target, ".claude/hooks/pre-compact.sh");
    flip_last_byte(&target, ".claude/hooks/compact-resume.sh");
    (tree, target)
}

#[cfg(unix)]
fn partial_result() -> Snapshot {
    let (tree, target) = partial_kit();
    let legacy = fs::read(target.join(DECLARATION)).unwrap();
    write(&target, LOCAL_DEFINITION, legacy);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let local = target.join(LOCAL_DEFINITION);
        fs::set_permissions(local, fs::Permissions::from_mode(0o644)).unwrap();
    }
    write(&target, WRAPPER, ACCOUNT_WRAPPER);
    write(&target, KIT, PARTIAL);
    write(&target, DECLARATION, COMPACT_DECLARATION);
    snapshot(tree.path())
}

// Runs mir-init with the three compact exceptions, a disposable home and recording provider
// stand-ins first on PATH that must stay unused.
#[cfg(unix)]
fn run_partial(tree: &TempDir, command: &str, except: &[&str]) -> Output {
    use std::os::unix::fs::PermissionsExt;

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
    let mut run = Command::new(env!("CARGO_BIN_EXE_mir-init"));
    run.current_dir(tree.path())
        .env("MIR_CAPABILITY_HOME", tree.path().join("capabilities"))
        .env("HOME", &home)
        .env("PATH", path)
        .args([command, "target"]);
    for job in except {
        run.args(["--except", job]);
    }
    let output = run.output().unwrap();
    assert!(!marker.exists(), "a provider stand-in ran");
    output
}

fn partial_plan(target: &Path) -> handoff_packet::init_plan::InitPlan {
    plan_for_host(target, None, &COMPACT, true)
}

#[cfg(unix)]
fn refusals(conversion: &Conversion) -> Vec<(&str, Option<&str>)> {
    conversion
        .refusals
        .iter()
        .map(|refusal| (refusal.code, refusal.path.as_deref()))
        .collect()
}

// Adds a Claude registration of the stop-audit job, which the declaration serves.
#[cfg(unix)]
fn add_stop_registration(target: &Path) {
    let path = ".claude/settings.json";
    let mut document: serde_json::Value =
        serde_json::from_slice(&fs::read(target.join(path)).unwrap()).unwrap();
    document["hooks"]["Stop"] = serde_json::json!([{"hooks": [{
        "type": "command",
        "command": "bash \"${CLAUDE_PROJECT_DIR}/.claude/hooks/mir-stop.sh\""
    }]}]);
    write(target, path, serde_json::to_vec_pretty(&document).unwrap());
}

#[cfg(unix)]
#[test]
fn kit_partial_apply_changes_planned_paths_only_and_rerun_reads_converted() {
    let expected = partial_result();
    let (tree, target) = partial_kit();
    let before = snapshot(tree.path());
    let planned = partial_plan(&target);
    let conversion = planned.conversion().unwrap();
    let paths: Vec<_> = conversion.operations.iter().map(|op| op.path).collect();
    assert_eq!(paths, PARTIAL_ORDER);
    check(
        run_partial(&tree, "apply", &COMPACT),
        0,
        &(lines("applied", &conversion.operations) + "conversion: converted\n" + HOST + ISSUED),
        "",
    );
    assert_tree(&tree, &expected);
    // The paths whose entry differs from the tree before apply are exactly the planned ones.
    let changed: Vec<_> = expected
        .keys()
        .chain(before.keys())
        .filter(|path| before.get(*path) != expected.get(*path))
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .cloned()
        .collect();
    let mut planned_paths: Vec<_> = PARTIAL_ORDER
        .iter()
        .map(|path| Path::new("target").join(path))
        .collect();
    planned_paths.sort();
    assert_eq!(changed, planned_paths);
    for except in [&[][..], &COMPACT] {
        check(run_partial(&tree, "apply", except), 0, UNCHANGED, "");
        let repeat = plan_for_host(&target, None, except, false);
        let repeat = repeat.conversion().unwrap();
        assert_eq!(repeat.state, "converted", "{except:?}");
        assert!(repeat.operations.is_empty() && repeat.refusals.is_empty());
    }
    assert_tree(&tree, &expected);

    // The end replan of apply still runs: a served job registered after planning is reported.
    let (_tree, target) = partial_kit();
    let planned = partial_plan(&target);
    let conversion = planned.conversion().unwrap();
    add_stop_registration(&target);
    let error = apply_conversion(&target, conversion).unwrap_err();
    assert_eq!((error.applied, error.operation), (4, None));
    assert!(
        error
            .cause
            .to_string()
            .contains("final plan is not converted")
    );
    for (path, bytes) in [(WRAPPER, ACCOUNT_WRAPPER), (KIT, PARTIAL)] {
        assert_eq!(fs::read(target.join(path)).unwrap(), bytes, "{path}");
    }
    let fresh = partial_plan(&target);
    assert_eq!(
        refusals(fresh.conversion().unwrap()),
        [("duplicate-delivery", Some(".claude/settings.json"))]
    );
}

#[cfg(unix)]
#[test]
fn kit_partial_apply_resumes_from_each_interrupted_prefix() {
    let expected = partial_result();
    for prefix in 0..=PARTIAL_ORDER.len() {
        let (tree, target) = partial_kit();
        let planned = partial_plan(&target);
        let conversion = planned.conversion().unwrap();
        assert_eq!(conversion.operations.len(), PARTIAL_ORDER.len());
        execute_prefix(&target, &conversion.operations[..prefix]);
        let replanned = partial_plan(&target);
        let after = replanned.conversion().unwrap();
        assert_eq!(refusals(after), [], "prefix {prefix}");
        assert_eq!(
            after.operations,
            conversion.operations[prefix..],
            "prefix {prefix}"
        );
        // Without exceptions a form-3 record takes the stock route, which refuses the changed
        // compact copies; a partial record still needs the compact set, which only the written
        // declaration supplies.
        let bare = plan_for_host(&target, None, &[], true);
        let bare = bare.conversion().unwrap();
        let bare_state = match prefix {
            0..=2 => "refused",
            3 => {
                assert_eq!(
                    refusals(bare),
                    [("declaration-jobs", Some(DECLARATION))],
                    "prefix {prefix}"
                );
                "refused"
            }
            _ => {
                assert!(bare.refusals.is_empty(), "prefix {prefix}");
                "converted"
            }
        };
        assert_eq!(bare.state, bare_state, "prefix {prefix}");
        assert!(bare.operations.is_empty(), "prefix {prefix}");
        for (except, state) in [(&COMPACT[..], after.state), (&[][..], bare_state)] {
            let output = run_partial(&tree, "plan", except);
            assert_eq!(output.status.code(), Some(0), "{output:?}");
            let text = String::from_utf8(output.stdout).unwrap();
            assert!(
                text.contains(&format!("conversion: {state}\n")),
                "prefix {prefix} {except:?}: {text}"
            );
        }
        let stdout = if prefix < PARTIAL_ORDER.len() {
            lines("applied", &after.operations) + "conversion: converted\n" + HOST + ISSUED
        } else {
            "conversion: converted\nreceipt: issued\n".into()
        };
        check(run_partial(&tree, "apply", &COMPACT), 0, &stdout, "");
        assert_tree(&tree, &expected);
    }

    // A moved definition with other bytes is never taken as done, at any prefix before the
    // declaration write; a partial record never proves a rendered wrapper.
    for prefix in 0..PARTIAL_ORDER.len() {
        for (path, bytes) in [
            (LOCAL_DEFINITION, "{}\n".to_owned()),
            (
                WRAPPER,
                STOCK_WRAPPER.replace("{{MIR_YOKE_REVISION}}", REVISION),
            ),
        ] {
            if path == WRAPPER && prefix < 3 {
                continue;
            }
            let (tree, target) = partial_kit();
            let planned = partial_plan(&target);
            execute_prefix(&target, &planned.conversion().unwrap().operations[..prefix]);
            write(&target, path, bytes);
            let before = snapshot(tree.path());
            let replanned = partial_plan(&target);
            let after = replanned.conversion().unwrap();
            assert_eq!(after.state, "refused", "prefix {prefix} {path}");
            assert_eq!(refusals(after), [("copy-changed", Some(path))]);
            let output = run_partial(&tree, "apply", &COMPACT);
            assert_eq!(output.status.code(), Some(1), "{output:?}");
            assert_tree(&tree, &before);
            assert_no_receipt(&target);
        }
    }
}

// After three of the four operations the record is already in the partial form, which keeps
// the partial route, while the legacy definition is still in place: only the exact compact
// set from the command line may write the declaration.
#[cfg(unix)]
#[test]
fn kit_partial_resume_requires_the_compact_exceptions() {
    let (tree, target) = partial_kit();
    let legacy = fs::read(target.join(DECLARATION)).unwrap();
    let planned = partial_plan(&target);
    let operations = &planned.conversion().unwrap().operations;
    assert_eq!(operations.len(), PARTIAL_ORDER.len());
    execute_prefix(&target, &operations[..3]);
    assert_eq!(fs::read(target.join(KIT)).unwrap(), PARTIAL);
    assert_eq!(fs::read(target.join(DECLARATION)).unwrap(), legacy);
    assert_eq!(fs::read(target.join(LOCAL_DEFINITION)).unwrap(), legacy);
    let before = snapshot(tree.path());

    let jobs = ("declaration-jobs", Some(DECLARATION));
    let other_sets: [&[&str]; 5] = [
        &[],
        &COMPACT[..2],
        &[
            "pre-compact",
            "post-compact",
            "compact-resume",
            "stop-audit",
        ],
        &["stop-audit"],
        &["pre-compact", "post-compact", "session-end"],
    ];
    for except in other_sets {
        let planned = plan_for_host(&target, None, except, true);
        let conversion = planned.conversion().unwrap();
        assert_eq!(conversion.state, "refused", "{except:?}");
        assert!(conversion.operations.is_empty(), "{except:?}");
        // A set given on the command line also differs from the legacy definition.
        if except.is_empty() {
            assert_eq!(refusals(conversion), [jobs]);
        } else {
            assert_eq!(
                refusals(conversion),
                [jobs, ("except-differs", Some(DECLARATION))],
                "{except:?}"
            );
        }
    }
    assert_tree(&tree, &before);
    check(
        run_partial(&tree, "apply", &[]),
        1,
        "conversion: refused\nrefusal: declaration-jobs harness/project-hooks.json\n",
        "mir-init: apply: conversion refused\n",
    );
    assert_tree(&tree, &before);
    assert_no_receipt(&target);

    // The exact compact set names only the remaining declaration write.
    let replanned = partial_plan(&target);
    let after = replanned.conversion().unwrap();
    assert_eq!(refusals(after), []);
    assert_eq!(after.operations, operations[3..]);
    assert_eq!(after.operations.len(), 1);
    assert_eq!(after.operations[0].path, DECLARATION);
    assert_eq!(
        after.operations[0].bytes.as_deref(),
        Some(COMPACT_DECLARATION)
    );
}

#[test]
fn kit_partial_apply_refuses_stale_preimage_without_writes() {
    for (index, path) in PARTIAL_ORDER.into_iter().enumerate() {
        let (tree, target) = partial_kit();
        let planned = partial_plan(&target);
        let conversion = planned.conversion().unwrap();
        assert_eq!(conversion.operations[index].path, path);
        if path == LOCAL_DEFINITION {
            write(&target, path, "{}\n");
        } else {
            flip_last_byte(&target, path);
        }
        let before = snapshot(tree.path());
        let error = apply_conversion(&target, conversion).unwrap_err();
        assert_tree(&tree, &before);
        assert_eq!((error.applied, error.operation), (0, None), "{path}");
        let cause = error.cause.to_string();
        assert!(
            cause.contains("write pre-image changed") && cause.contains(path),
            "{cause}"
        );
    }
}

#[cfg(unix)]
const PARTIAL_PROJECT: &[u8] = include_bytes!("fixtures/kit-record/partial-project.json");
#[cfg(unix)]
const OWN_WRAPPER: &str = "#!/bin/sh\nexec python3 -B scripts/own_console.py \"$@\"\n";
#[cfg(unix)]
const KEEP_APPLY: [&str; 9] = [
    "apply",
    "target",
    "--except",
    "pre-compact",
    "--except",
    "post-compact",
    "--except",
    "compact-resume",
    "--keep-wrapper",
];

#[test]
fn mir_init_rejects_repeated_keep_wrapper() {
    let (tree, target) = stock();
    let before = snapshot(tree.path());
    for args in [
        &["plan", "target", "--keep-wrapper", "--keep-wrapper"][..],
        &["apply", "target", "--keep-wrapper", "--keep-wrapper"],
    ] {
        check(run(&tree, args), 2, "", USAGE);
        assert_tree(&tree, &before);
        assert_no_receipt(&target);
    }
}

// Runs mir-init with a capability home that holds no console, a disposable HOME and recording
// provider stand-ins first on PATH that must stay unused.
#[cfg(unix)]
fn run_keep(tree: &TempDir, args: &[&str]) -> Output {
    use std::os::unix::fs::PermissionsExt;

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
        .env(
            "MIR_CAPABILITY_HOME",
            tree.path().join("missing-capabilities"),
        )
        .env("HOME", &home)
        .env("PATH", path)
        .args(args)
        .output()
        .unwrap();
    assert!(!marker.exists(), "a provider stand-in ran");
    output
}

// A partial Kit copy that keeps its own console wrapper.
#[cfg(unix)]
fn own_wrapper() -> (TempDir, PathBuf) {
    let (tree, target) = partial_kit();
    write(&target, WRAPPER, OWN_WRAPPER);
    (tree, target)
}

#[cfg(unix)]
#[test]
fn apply_project_wrapper_resumes_from_each_prefix() {
    use handoff_packet::init_plan::plan_with;

    // No console is needed when the project keeps its own wrapper.
    let keep = |target: &Path| plan_with(target, None, &COMPACT, None, false, b"", true);
    let (tree, target) = own_wrapper();
    let planned = keep(&target);
    let conversion = planned.conversion().unwrap();
    let paths: Vec<_> = conversion.operations.iter().map(|op| op.path).collect();
    assert_eq!(paths, [LOCAL_DEFINITION, KIT, DECLARATION]);
    check(
        run_keep(&tree, &KEEP_APPLY),
        0,
        &(lines("applied", &conversion.operations)
            + "conversion: converted\nnote: wrapper-kept scripts/mir.sh\n"
            + HOST
            + ISSUED),
        "",
    );
    assert_eq!(fs::read(target.join(KIT)).unwrap(), PARTIAL_PROJECT);
    assert_eq!(
        fs::read(target.join(WRAPPER)).unwrap(),
        OWN_WRAPPER.as_bytes()
    );
    let expected = snapshot(tree.path());
    // The record alone carries the choice once it is written.
    check(run_keep(&tree, &["apply", "target"]), 0, UNCHANGED, "");
    assert_tree(&tree, &expected);

    let count = conversion.operations.len();
    for prefix in 0..=count {
        let (tree, target) = own_wrapper();
        let planned = keep(&target);
        let conversion = planned.conversion().unwrap();
        execute_prefix(&target, &conversion.operations[..prefix]);
        let resumed = keep(&target);
        assert_eq!(
            resumed.conversion().unwrap().operations,
            conversion.operations[prefix..],
            "prefix {prefix}"
        );
        let output = run_keep(&tree, &KEEP_APPLY);
        assert_eq!(output.status.code(), Some(0), "prefix {prefix}: {output:?}");
        assert!(output.stderr.is_empty(), "prefix {prefix}: {output:?}");
        assert_tree(&tree, &expected);
    }
}
