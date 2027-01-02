#[path = "../src/digest.rs"]
mod digest;

use handoff_packet::init_plan::{
    Conversion, InitPlan, PlanOptions, plan_conversion, plan_conversion_for_host, plan_for_host,
    plan_with, plan_with_guard_index, plan_with_options,
};
use handoff_packet::supply;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::env::consts::EXE_SUFFIX;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::TempDir;

const KIT: &str = "harness/project-agent-kit.json";
const DECLARATION: &str = "harness/project-hooks.json";
const CENTRAL: &[u8] =
    include_bytes!("../../../recipes/project-agent-kit/central/harness/project-hooks.json");
const WRAPPER: &str = "scripts/mir.sh";
const ACCOUNT_WRAPPER: &[u8] =
    include_bytes!("../../../recipes/project-agent-kit/central/scripts/mir.sh");
const FORM3: &[u8] = include_bytes!("fixtures/kit-record/form3.json");
const FORM5: &[u8] = include_bytes!("fixtures/kit-record/form5.json");
const COPIES: &[&str] = &[
    "scripts/render-hook-configs.py",
    ".claude/hooks/_lib/invocation_log.sh",
    ".claude/hooks/_lib/run-python.sh",
    ".claude/hooks/pre-compact.sh",
    ".claude/hooks/post-compact.sh",
    ".claude/hooks/compact-resume.sh",
];
const GENERATED: &[&str] = &[".claude/settings.json", ".codex/hooks.json"];
const PRUNES: &[&str] = &[".claude/hooks/_lib", ".claude/hooks", ".codex", ".claude"];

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
    let tree = tempfile::tempdir().unwrap();
    let target = tree.path().join("target");
    let crate_root = Path::new(env!("CARGO_MANIFEST_DIR"));
    copy_tree(&crate_root.join("../../templates/common-harness"), &target);
    copy_tree(&crate_root.join("tests/fixtures/kit-stock"), &target);
    fs::create_dir(target.join(".git")).unwrap();
    write(&target, KIT, FORM3);
    write(&target, ".githooks/pre-commit", "#!/bin/sh\nexit 0\n");
    write(&target, "scripts/verify.sh", "#!/bin/sh\nexit 0\n");
    write(&target, "CLAUDE.md", "# Project\nSee hook_render.\n");
    write(&target, "HARNESS.md", "# Harness\nSee hook_parity.\n");
    (tree, target)
}

#[derive(Debug, PartialEq)]
enum Entry {
    Directory,
    File(Vec<u8>),
    Link(PathBuf),
}

fn snapshot(root: &Path) -> BTreeMap<PathBuf, (Entry, u32)> {
    fn collect(path: &Path, entries: &mut BTreeMap<PathBuf, (Entry, u32)>) {
        let metadata = fs::symlink_metadata(path).unwrap();
        let entry = if metadata.is_symlink() {
            Entry::Link(fs::read_link(path).unwrap())
        } else if metadata.is_dir() {
            for entry in path.read_dir().unwrap() {
                collect(&entry.unwrap().path(), entries);
            }
            Entry::Directory
        } else {
            Entry::File(fs::read(path).unwrap())
        };
        #[cfg(unix)]
        let mode = {
            use std::os::unix::fs::MetadataExt;
            metadata.mode()
        };
        #[cfg(not(unix))]
        let mode = 0;
        entries.insert(path.to_owned(), (entry, mode));
    }
    let mut entries = BTreeMap::new();
    collect(root, &mut entries);
    entries
}

fn executable(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    #[cfg(not(unix))]
    let _ = path;
}

/// Puts the console of the account into a capability home.
fn add_console(home: &Path) {
    let console = format!("active/plugins/mir-lifecycle-hooks/bin/mir{EXE_SUFFIX}");
    write(home, &console, "#!/bin/sh\nexit 0\n");
    executable(&home.join(console));
}

/// Plans as the program does on this system.
fn plan_of_program(target: &Path, options: PlanOptions) -> InitPlan {
    let options = PlanOptions {
        wrapper_for_windows: cfg!(windows),
        ..options
    };
    plan_with_options(target, None, &options)
}

fn inspect(tree: &TempDir, target: &Path) -> (Value, String) {
    let before = snapshot(tree.path());
    let library = plan_for_host(target, None, &[], true);
    let text = library.render_text();
    let result = serde_json::to_value(&library).unwrap();
    assert_eq!(
        snapshot(tree.path()),
        before,
        "library plan changed the tree"
    );
    let capabilities = tempfile::tempdir().unwrap();
    let home = supply::plain(capabilities.path().canonicalize().unwrap());
    add_console(&home);
    let options = PlanOptions {
        console_available: true,
        ..PlanOptions::default()
    };
    let mut library = plan_of_program(target, options);
    library.enrich_knowledge(target);
    let json_text = serde_json::to_string(&library).unwrap();
    for (flag, expected) in [
        (None, library.render_text()),
        (Some("--json"), json_text + "\n"),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_mir-init"))
            .env("MIR_CAPABILITY_HOME", &home)
            .arg("plan")
            .arg(target)
            .args(flag)
            .output()
            .unwrap();
        assert_eq!(
            snapshot(tree.path()),
            before,
            "binary plan changed the tree"
        );
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        assert_eq!(String::from_utf8(output.stdout).unwrap(), expected);
        assert!(output.stderr.is_empty());
    }
    (result, text)
}

fn operations(target: &Path) -> Vec<Value> {
    let hashed =
        |op, path, bytes: &[u8]| json!({"op": op, "path": path, "sha256": digest::sha256(bytes)});
    [
        hashed("write", WRAPPER, ACCOUNT_WRAPPER),
        hashed("write", KIT, FORM5),
        hashed("write", DECLARATION, CENTRAL),
    ]
    .into_iter()
    .chain(
        COPIES
            .iter()
            .chain(GENERATED)
            .map(|path| hashed("delete", path, &fs::read(target.join(path)).unwrap())),
    )
    .chain(
        PRUNES
            .iter()
            .map(|path| json!({"op": "prune", "path": path})),
    )
    .collect()
}

fn library_conversion(tree: &TempDir, target: &Path) -> Conversion {
    let before = snapshot(tree.path());
    let conversion = plan_conversion_for_host(target, true).unwrap();
    assert_eq!(snapshot(tree.path()), before);
    conversion
}

fn execute(target: &Path, conversion: &Conversion, count: usize) {
    for operation in conversion.operations.iter().take(count) {
        let path = target.join(operation.path);
        match operation.op {
            "write" => fs::write(path, operation.bytes.as_ref().unwrap()).unwrap(),
            "delete" => fs::remove_file(path).unwrap(),
            "prune" => fs::remove_dir(path).unwrap(),
            op => panic!("unexpected operation {op}"),
        }
    }
}

#[test]
fn stock_operations_and_output() {
    let (tree, target) = stock();
    let (plan, text) = inspect(&tree, &target);
    let conversion = library_conversion(&tree, &target);
    assert_eq!(plan["conversion"]["state"], "convertible");
    assert_eq!(plan["conversion"]["operations"], json!(operations(&target)));
    assert_eq!(plan["conversion"]["refusals"], json!([]));
    assert_eq!(
        plan["conversion"],
        serde_json::to_value(&conversion).unwrap()
    );
    assert_eq!(
        conversion.operations[0].bytes.as_deref(),
        Some(ACCOUNT_WRAPPER)
    );
    assert_eq!(conversion.operations[1].bytes.as_deref(), Some(FORM5));
    assert_eq!(conversion.operations[2].bytes.as_deref(), Some(CENTRAL));
    assert!(
        conversion.operations[3..]
            .iter()
            .all(|op| op.bytes.is_none())
    );

    let raw = serde_json::to_string(&plan_for_host(&target, None, &[], true)).unwrap();
    assert!(raw.contains(r#"],"attention":[],"conversion":{"state":"convertible","operations":["#));
    let operation_lines: Vec<_> = text
        .lines()
        .filter(|line| line.starts_with("operation: "))
        .collect();
    let expected_lines: Vec<_> = conversion
        .operations
        .iter()
        .map(|operation| format!("operation: {} {}", operation.op, operation.path))
        .collect();
    assert_eq!(operation_lines, expected_lines);
    assert!(text.contains("\nconversion: convertible\n"));
    assert!(text.ends_with("note: reference CLAUDE.md:2\nnote: reference HARNESS.md:2\n"));
}

#[test]
fn simulated_execution_leaves_the_project_converted() {
    let (tree, target) = stock();
    let conversion = library_conversion(&tree, &target);
    let copy = tree.path().join("copy");
    copy_tree(&target, &copy);
    execute(&copy, &conversion, conversion.operations.len());
    let (plan, _) = inspect(&tree, &copy);
    assert_eq!(plan["conversion"]["state"], "converted");
    assert_eq!(plan["conversion"]["operations"], json!([]));
    assert_eq!(plan["attention"], json!([]));
    assert!(
        plan["managed"]
            .as_array()
            .unwrap()
            .contains(&json!({"path": DECLARATION, "state": "central"}))
    );
}

#[test]
fn interrupted_conversion_lists_only_remaining_operations() {
    let (tree, target) = stock();
    let conversion = library_conversion(&tree, &target);
    let expected = operations(&target);
    execute(&target, &conversion, 3);
    let (plan, text) = inspect(&tree, &target);
    assert_eq!(plan["conversion"]["state"], "convertible");
    assert_eq!(plan["conversion"]["operations"], json!(expected[3..]));
    let mut attention = Vec::new();
    for path in GENERATED {
        for event in ["PreCompact", "PostCompact", "SessionStart"] {
            attention.push(json!({"kind": "duplicate-delivery", "path": path, "event": event}));
            assert!(text.contains(&format!("attention: duplicate-delivery {path} {event}\n")));
        }
    }
    assert_eq!(plan["attention"], json!(attention));

    for path in COPIES.iter().chain(GENERATED) {
        fs::remove_file(target.join(path)).unwrap();
    }
    let (plan, _) = inspect(&tree, &target);
    assert_eq!(plan["conversion"]["state"], "convertible");
    assert_eq!(
        plan["conversion"]["operations"],
        json!(expected[3 + COPIES.len() + GENERATED.len()..])
    );
    assert_eq!(plan["attention"], json!([]));
}

#[test]
fn prune_preserves_project_files_and_their_parents() {
    for (protected, prunes) in [
        (".claude/hooks/own.sh", &[PRUNES[0], PRUNES[2]][..]),
        (".claude/skills/x/SKILL.md", &PRUNES[..3]),
    ] {
        let (tree, target) = stock();
        write(&target, protected, "# Local\n");
        let (plan, _) = inspect(&tree, &target);
        let expected: Vec<_> = prunes
            .iter()
            .map(|path| json!({"op": "prune", "path": path}))
            .collect();
        assert_eq!(
            plan["conversion"]["operations"].as_array().unwrap()
                [3 + COPIES.len() + GENERATED.len()..],
            expected
        );
    }
}

fn assert_refused(tree: &TempDir, target: &Path, expected: &[Value]) -> String {
    let (plan, text) = inspect(tree, target);
    assert_eq!(plan["conversion"]["state"], "refused", "{target:?}");
    assert_eq!(plan["conversion"]["refusals"], json!(expected));
    assert_eq!(plan["conversion"]["operations"], json!([]));
    text
}

fn changed(root: &Path, path: &str) {
    let mut bytes = fs::read(root.join(path)).unwrap();
    let last = bytes.last_mut().unwrap();
    *last ^= 1;
    write(root, path, bytes);
}

#[test]
fn refuses_record_format_and_content() {
    let source = std::str::from_utf8(FORM3).unwrap();
    let four_spaces = source
        .lines()
        .map(|line| {
            let spaces = line.len() - line.trim_start().len();
            format!("{}{}\n", " ".repeat(spaces), line)
        })
        .collect::<String>();
    for (bytes, detail) in [
        (four_spaces, "format"),
        (
            source.replacen("\"run-python\"", "\"run-other\"", 1),
            "content hook_render",
        ),
    ] {
        let (tree, target) = stock();
        write(&target, KIT, bytes);
        let text = assert_refused(
            &tree,
            &target,
            &[json!({"code": "record", "detail": detail})],
        );
        assert!(text.contains(&format!("refusal: record {detail}\n")));
    }
}

#[test]
fn refuses_each_changed_declaration_copy_and_rendering() {
    for (paths, code) in [
        (&[DECLARATION][..], "declaration-changed"),
        (COPIES, "copy-changed"),
        (GENERATED, "generated-changed"),
    ] {
        for path in paths {
            let (tree, target) = stock();
            changed(&target, path);
            let refusal = if *path == DECLARATION {
                json!({"code": code})
            } else {
                json!({"code": code, "path": path})
            };
            assert_refused(&tree, &target, &[refusal]);
        }
    }
}

#[test]
fn refusals_are_aggregated_in_table_order() {
    let (tree, target) = stock();
    changed(&target, GENERATED[0]);
    changed(&target, COPIES[0]);
    assert_refused(
        &tree,
        &target,
        &[
            json!({"code": "copy-changed", "path": COPIES[0]}),
            json!({"code": "generated-changed", "path": GENERATED[0]}),
        ],
    );
}

#[test]
fn the_registrations_of_the_earlier_renderer_are_still_known() {
    let (tree, target) = stock();
    let path = GENERATED[1];
    let present = fs::read_to_string(target.join(path)).unwrap();
    let earlier: String = (present.split_inclusive('\n'))
        .filter(|line| !line.contains("\"commandWindows\": "))
        .collect();
    assert_eq!(present.lines().count(), earlier.lines().count() + 3);
    for codex in [&present, &earlier] {
        write(&target, path, codex);
        let (plan, _) = inspect(&tree, &target);
        assert_eq!(plan["conversion"]["refusals"], json!([]));
        assert_eq!(plan["conversion"]["operations"], json!(operations(&target)));
    }
}

#[test]
fn settings_that_register_no_hook_are_the_projects_own() {
    let settings = GENERATED[0];
    for own in [
        "{\"permissions\": {\"deny\": [\"Read(./.env)\"]},\n \"env\": {\"MODE\": \"sample\"}}\n",
        "{\"enabledPlugins\": {}, \"model\": \"sample\"}\r\n",
        "{\"enabledPlugins\": {}}\n",
        "{}",
    ] {
        let (tree, target) = stock();
        write(&target, settings, own);
        // The file stays in place, so a check of the project may name it.
        write(
            &target,
            "scripts/check.sh",
            format!("#!/bin/sh\ntest -s {settings}\n"),
        );
        let conversion = library_conversion(&tree, &target);
        assert_eq!(conversion.refusals, [], "{own}");
        assert_eq!(conversion.state, "convertible", "{own}");
        assert!(
            (conversion.operations.iter())
                .all(|operation| ![settings, ".claude"].contains(&operation.path)),
            "{own}"
        );
        execute(&target, &conversion, conversion.operations.len());
        assert_eq!(fs::read(target.join(settings)).unwrap(), own.as_bytes());
        let (plan, _) = inspect(&tree, &target);
        assert_eq!(plan["conversion"]["state"], "converted", "{own}");

        // The other registration is still deleted or gone, and so is its name.
        write(
            &target,
            "scripts/check.sh",
            format!("#!/bin/sh\ntest -s {}\n", GENERATED[1]),
        );
        let reference = json!({"code": "reference", "path": "scripts/check.sh", "detail": "2"});
        assert_refused(&tree, &target, &[reference]);
    }
}

#[test]
fn own_settings_that_name_a_deleted_script_get_a_note() {
    const GUARD: &str = ".claude/hooks/pre-tool-use.sh";
    let settings = GENERATED[0];
    for (own, lines) in [
        (
            "{\"statusLine\": {\"type\": \"command\", \"command\": \"bash .claude/hooks/_lib/run-python.sh status.py\"}}",
            &[1][..],
        ),
        (
            "{\n  \"apiKeyHelper\": \"scripts/render-hook-configs.py\",\r\n  \"env\": {\"A\": \".claude/hooks/pre-compact.sh\"}\n}\n",
            &[2, 3],
        ),
        // Neither a hook of the project nor the name of a registration is a deleted script.
        (
            "{\"permissions\": {\"deny\": [\"Read(./.env)\", \"Edit(.codex/hooks.json)\"]},\n \"statusLine\": {\"type\": \"command\", \"command\": \"bash .claude/hooks/status.sh\"}}\n",
            &[],
        ),
    ] {
        let (tree, target) = stock();
        write(&target, settings, own);
        let notes: Vec<_> = (lines.iter())
            .map(|line| json!({"kind": "reference", "path": settings, "line": line}))
            .collect();
        let printed: String = (lines.iter())
            .map(|line| format!("note: reference {settings}:{line}\n"))
            .collect();
        // The note stays after the conversion, as long as the line names the script.
        for state in ["convertible", "converted"] {
            let (plan, text) = inspect(&tree, &target);
            let conversion = &plan["conversion"];
            assert_eq!(conversion["state"], state, "{own}");
            assert_eq!(conversion["refusals"], json!([]), "{own}");
            let found: Vec<_> = (conversion["notes"].as_array().unwrap().iter())
                .filter(|note| note["path"] == settings)
                .cloned()
                .collect();
            assert_eq!(found, notes, "{own}");
            let found: String = (text.split_inclusive('\n'))
                .filter(|line| line.starts_with("note: ") && line.contains(settings))
                .collect();
            assert_eq!(found, printed, "{own}");
            let conversion = library_conversion(&tree, &target);
            execute(&target, &conversion, conversion.operations.len());
        }
        assert_eq!(fs::read(target.join(settings)).unwrap(), own.as_bytes());
    }

    // A copy of the shared guard goes, too, and only the plan that deletes it says so.
    let (_tree, target) = stock();
    let guard = b"#!/bin/sh\nexit 0\n";
    write(&target, GUARD, guard);
    write(&target, settings, json!({"env": {"G": GUARD}}).to_string());
    let index = format!("{GUARD}\t{}\n", digest::sha256(guard));
    let plan = plan_with_guard_index(&target, None, &[], true, index.as_bytes());
    let conversion = plan.conversion().unwrap();
    assert!((conversion.operations.iter()).any(|o| (o.op, o.path) == ("delete", GUARD)));
    assert!(
        (conversion.notes.iter()).any(|note| note.path.as_deref() == Some(settings)),
        "{:?}",
        conversion.notes
    );

    // A helper that a guard of the project still names stays, so its name is no finding.
    let (tree, target) = stock();
    let helper = ".claude/hooks/_lib/run-python.sh";
    write(&target, GUARD, format!("#!/bin/sh\n. {helper}\n"));
    write(&target, settings, json!({"env": {"H": helper}}).to_string());
    let conversion = library_conversion(&tree, &target);
    assert!((conversion.operations.iter()).all(|o| o.path != helper));
    let notes: Vec<_> = (conversion.notes.iter())
        .filter(|note| [Some(helper), Some(settings)].contains(&note.path.as_deref()))
        .map(|note| note.kind)
        .collect();
    assert_eq!(notes, ["guard-helper-kept"]);
}

#[test]
fn settings_with_a_hooks_key_or_of_another_form_are_still_refused() {
    let settings = GENERATED[0];
    for changed in [
        "{\"permissions\": {}, \"hooks\": {}}\n",
        "{\"hooks\": null}\n",
        "{\"\\u0068ooks\": {}}\n",
        "[]\n",
        "{\"permissions\": {}\n",
    ] {
        let (tree, target) = stock();
        write(&target, settings, changed);
        write(
            &target,
            "scripts/check.sh",
            format!("#!/bin/sh\ntest -s {settings}\n"),
        );
        assert_refused(
            &tree,
            &target,
            &[
                json!({"code": "generated-changed", "path": settings}),
                json!({"code": "reference", "path": "scripts/check.sh", "detail": "2"}),
            ],
        );
    }
}

fn executable_reference(path: &str) {
    let (tree, target) = stock();
    write(
        &target,
        path,
        "#!/bin/sh\ncall render-hook-configs\ncall hook_render\n",
    );
    let text = assert_refused(
        &tree,
        &target,
        &[json!({
            "code": "reference", "path": path, "detail": "2"
        })],
    );
    assert!(text.contains(&format!("refusal: reference {path}:2\n")));
}

#[test]
fn refuses_git_hook_reference() {
    executable_reference(".githooks/pre-commit");
}

#[test]
fn refuses_script_reference() {
    executable_reference("scripts/verify.sh");
}

#[cfg(unix)]
fn replace_with_link(tree: &TempDir, target: &Path, path: &str) {
    use std::os::unix::fs::symlink;

    let outside = tree.path().join("outside");
    fs::rename(target.join(path), &outside).unwrap();
    symlink(outside, target.join(path)).unwrap();
}

#[cfg(unix)]
#[test]
fn refuses_linked_files_even_with_stock_bytes() {
    for path in [KIT, DECLARATION, COPIES[0], GENERATED[0]] {
        let (tree, target) = stock();
        replace_with_link(&tree, &target, path);
        assert_refused(&tree, &target, &[json!({"code": "linked", "path": path})]);
        if [DECLARATION, COPIES[0]].contains(&path) {
            let (plan, _) = inspect(&tree, &target);
            // The existing managed inventory follows links. It is informational.
            assert!(
                plan["managed"]
                    .as_array()
                    .unwrap()
                    .contains(&json!({"path": path, "state": "shipped"}))
            );
        }
    }
}

#[cfg(unix)]
#[test]
fn refuses_linked_directories_at_the_first_component() {
    for path in ["harness", "scripts", ".claude/hooks"] {
        let (tree, target) = stock();
        replace_with_link(&tree, &target, path);
        assert_refused(&tree, &target, &[json!({"code": "linked", "path": path})]);
    }
}

#[test]
fn prose_scan_reports_lines_depth_and_per_file_limit() {
    let (tree, target) = stock();
    write(
        &target,
        "docs/a/b.md",
        "# Topic\n\nSee .codex/hooks.json.\n",
    );
    write(&target, "docs/a/b/c/deep.md", "hook_render\n");
    write(
        &target,
        ".claude/skills/x/SKILL.md",
        "# Skill\nhook_parity\n",
    );
    write(&target, ".agents/skills/x/y/SKILL.md", "hook_render\n");
    write(&target, ".claude/agents/a.md", "hook_render\n");
    write(&target, "notes.md", b"hook_render\n\xff");
    write(
        &target,
        "many.md",
        "hook_render and hook_parity\n".repeat(25),
    );
    let (plan, _) = inspect(&tree, &target);
    assert_eq!(plan["conversion"]["state"], "convertible");
    assert_eq!(plan["conversion"]["refusals"], json!([]));
    let notes = plan["conversion"]["notes"].as_array().unwrap();
    for (path, line) in [
        ("CLAUDE.md", 2),
        ("HARNESS.md", 2),
        ("docs/a/b.md", 3),
        (".claude/skills/x/SKILL.md", 2),
        (".agents/skills/x/y/SKILL.md", 1),
        (".claude/agents/a.md", 1),
    ] {
        assert!(notes.contains(&json!({"kind": "reference", "path": path, "line": line})));
    }
    let many: Vec<_> = notes
        .iter()
        .filter(|note| note["path"] == "many.md")
        .collect();
    assert_eq!(many.len(), 20);
    assert_eq!(many[19]["line"], 20);
    assert_eq!(notes.len(), 26);
}

#[test]
fn detects_duplicate_delivery_without_a_kit_record() {
    let tree = tempfile::tempdir().unwrap();
    let target = tree.path().join("target");
    write(&target, DECLARATION, CENTRAL);
    write(
        &target,
        GENERATED[0],
        r#"{"hooks":{"PreCompact":[],"SessionStart":[{"matcher":"startup"}]}}"#,
    );
    let (plan, text) = inspect(&tree, &target);
    assert_eq!(plan["case"], "existing");
    assert_eq!(
        plan["conversion"],
        json!({
            "state": "convertible",
            "operations": [{"op": "write", "path": ".gitignore", "sha256": digest::sha256(b".mir/\n")}],
            "refusals": [],
            "notes": []
        })
    );
    assert_eq!(
        plan["attention"],
        json!([
            {"kind": "duplicate-delivery", "path": GENERATED[0], "event": "PreCompact"}
        ])
    );
    assert!(text.ends_with(concat!(
        "attention: duplicate-delivery .claude/settings.json PreCompact\n",
        "conversion: convertible\n",
        "operation: write .gitignore\n",
    )));
}

#[test]
fn refuses_oversize_and_wrong_type_conversion_paths() {
    let (tree, target) = stock();
    write(&target, COPIES[0], vec![b'x'; 1_048_577]);
    fs::remove_file(target.join(GENERATED[0])).unwrap();
    fs::create_dir(target.join(GENERATED[0])).unwrap();
    assert_refused(
        &tree,
        &target,
        &[
            json!({"code": "too-large", "path": COPIES[0]}),
            json!({"code": "linked", "path": GENERATED[0]}),
        ],
    );
}

#[test]
fn reference_scan_reports_its_file_limit() {
    let (tree, target) = stock();
    for index in 0..2_000 {
        write(&target, &format!("docs/{index:04}.md"), b"");
    }
    let (plan, text) = inspect(&tree, &target);
    assert_eq!(plan["conversion"]["state"], "convertible");
    assert!(
        plan["conversion"]["notes"]
            .as_array()
            .unwrap()
            .contains(&json!({"kind": "scan-limit"}))
    );
    assert!(text.ends_with("note: scan-limit\n"));
}

#[test]
fn library_conversion_respects_blocked_classification() {
    let (tree, target) = stock();
    write(&target, ".mir/bootstrap-receipt.json", "{");
    let before = snapshot(tree.path());
    assert!(plan_for_host(&target, None, &[], true).is_blocked());
    assert!(plan_conversion_for_host(&target, true).is_none());
    assert_eq!(snapshot(tree.path()), before);
}

const EXCEPT_PRE: &str = "{\"schema_version\":4,\"delivery\":\"plugin\",\"jobs\":\"all\",\"except\":[\"pre-compact\"]}\n";

#[test]
fn declared_opt_in_only_reports_events_served_by_the_declaration() {
    let tree = tempfile::tempdir().unwrap();
    let target = tree.path().join("target");
    write(&target, DECLARATION, EXCEPT_PRE);
    write(&target, ".gitignore", ".mir/\n");
    for (event, groups, served) in [
        ("PreCompact", "[]", false),
        ("PostCompact", "[]", true),
        ("SessionStart", r#"[{"matcher":"startup|compact"}]"#, true),
    ] {
        write(
            &target,
            GENERATED[0],
            format!(r#"{{"hooks":{{"{event}":{groups}}}}}"#),
        );
        let (plan, _) = inspect(&tree, &target);
        assert_eq!(
            plan["attention"],
            if served {
                json!([{"kind": "duplicate-delivery", "path": GENERATED[0], "event": event}])
            } else {
                json!([])
            }
        );
        assert_eq!(
            plan["conversion"],
            json!({"state": "converted", "operations": [], "refusals": [], "notes": []})
        );
    }
}

#[test]
fn local_kit_with_only_wrapper_and_record_writes_still_needs_all_jobs() {
    let (tree, target) = stock();
    for path in COPIES.iter().chain(GENERATED) {
        fs::remove_file(target.join(path)).unwrap();
    }
    for path in PRUNES {
        fs::remove_dir(target.join(path)).unwrap();
    }
    write(&target, DECLARATION, CENTRAL);
    let conversion = library_conversion(&tree, &target);
    assert_eq!(conversion.state, "convertible");
    assert_eq!(
        conversion
            .operations
            .iter()
            .map(|op| (op.op, op.path))
            .collect::<Vec<_>>(),
        [("write", WRAPPER), ("write", KIT)]
    );

    write(&target, DECLARATION, EXCEPT_PRE);
    assert_refused(
        &tree,
        &target,
        &[json!({"code": "declaration-jobs", "path": DECLARATION})],
    );
}

#[test]
fn kit_needs_all_jobs_until_conversion_is_complete() {
    let (tree, target) = stock();
    write(&target, DECLARATION, EXCEPT_PRE);
    assert_refused(
        &tree,
        &target,
        &[json!({"code": "declaration-jobs", "path": DECLARATION})],
    );
    let (plan, _) = inspect(&tree, &target);
    assert_eq!(plan["attention"].as_array().unwrap().len(), 4);
    assert!(
        plan["attention"]
            .as_array()
            .unwrap()
            .iter()
            .all(|entry| entry["event"] != "PreCompact")
    );

    let reordered = r#"{"jobs":"all","except":[],"delivery":"plugin","schema_version":4}"#;
    write(&target, DECLARATION, reordered);
    let conversion = library_conversion(&tree, &target);
    assert_eq!(conversion.state, "convertible");
    let mut expected = operations(&target);
    expected.remove(2);
    assert_eq!(
        serde_json::to_value(&conversion.operations).unwrap(),
        json!(expected)
    );
    execute(&target, &conversion, expected.len());
    assert_eq!(
        fs::read(target.join(DECLARATION)).unwrap(),
        reordered.as_bytes()
    );

    write(&target, DECLARATION, EXCEPT_PRE);
    write(
        &target,
        ".claude/settings.local.json",
        r#"{"hooks":{"PreCompact":[],"PostCompact":[]}}"#,
    );
    let (plan, _) = inspect(&tree, &target);
    assert_eq!(plan["conversion"]["state"], "refused");
    assert_eq!(
        plan["conversion"]["refusals"],
        json!([{"code": "duplicate-delivery", "path": ".claude/settings.local.json", "detail": "PostCompact"}])
    );
    assert_eq!(
        plan["attention"],
        json!([{"kind": "duplicate-delivery", "path": ".claude/settings.local.json", "event": "PostCompact"}])
    );
}

#[test]
fn kit_with_a_declaration_that_serves_all_jobs_refuses_a_local_registration_like_central() {
    let (tree, target) = stock();
    write(
        &target,
        ".claude/settings.local.json",
        r#"{"hooks":{"PreCompact":[]}}"#,
    );
    let expected = [
        json!({"code": "duplicate-delivery", "path": ".claude/settings.local.json", "detail": "PreCompact"}),
    ];
    write(&target, DECLARATION, CENTRAL);
    assert_refused(&tree, &target, &expected);
    write(
        &target,
        DECLARATION,
        r#"{"jobs":"all","except":[],"delivery":"plugin","schema_version":4}"#,
    );
    assert_refused(&tree, &target, &expected);
}

#[test]
fn stock_with_central_declaration_keeps_the_remaining_operations() {
    let (tree, target) = stock();
    let expected = operations(&target);
    write(&target, DECLARATION, CENTRAL);
    let (plan, _) = inspect(&tree, &target);
    assert_eq!(plan["conversion"]["state"], "convertible");
    let remaining: Vec<_> = expected
        .into_iter()
        .filter(|operation| operation["path"] != DECLARATION)
        .collect();
    assert_eq!(plan["conversion"]["operations"], json!(remaining));
}

const COMPACT: [&str; 3] = ["pre-compact", "post-compact", "compact-resume"];
const LOCAL_DEFINITION: &str = "harness/local-hooks.json";
const PARTIAL: &[u8] = include_bytes!("fixtures/kit-record/partial.json");
const STOCK_WRAPPER: &str = include_str!("../../../templates/common-harness/scripts/mir.sh");
const COMPACT_DECLARATION: &[u8] = b"{\"schema_version\": 4, \"delivery\": \"plugin\", \"jobs\": \"all\", \"except\": [\"pre-compact\", \"post-compact\", \"compact-resume\"]}\n";

// A Kit copy whose compact scripts are project variants and whose wrapper is rendered
// from the record's revision. Returns the legacy definition bytes.
fn partial() -> (TempDir, PathBuf, Vec<u8>) {
    let (tree, target) = stock();
    let record: Value = serde_json::from_slice(FORM3).unwrap();
    let revision = record["provider"]["revision"].as_str().unwrap();
    write(
        &target,
        WRAPPER,
        STOCK_WRAPPER.replace("{{MIR_YOKE_REVISION}}", revision),
    );
    changed(&target, COPIES[3]);
    changed(&target, COPIES[5]);
    let legacy = fs::read(target.join(DECLARATION)).unwrap();
    (tree, target, legacy)
}

// Compares the plan of the program with the library, with a disposable home and recording
// provider stand-ins that must stay unused.
fn assert_program_plans(tree: &TempDir, target: &Path, options: PlanOptions) {
    let before = snapshot(tree.path());
    let scratch = tempfile::tempdir().unwrap();
    let home = supply::plain(scratch.path().canonicalize().unwrap());
    let marker = home.join("provider-ran");
    if options.console_available {
        add_console(&home);
    }
    let script = format!("#!/bin/sh\ntouch '{}'\nexit 97\n", marker.display());
    for name in ["bin/codex", "bin/claude"] {
        write(&home, name, &script);
        executable(&home.join(name));
    }
    let path = std::env::join_paths(std::iter::once(home.join("bin")).chain(
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()),
    ))
    .unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_mir-init"));
    command
        .env("MIR_CAPABILITY_HOME", &home)
        .env("HOME", &home)
        .env("PATH", path)
        .arg("plan")
        .arg(target)
        .arg("--json");
    if options.keep_wrapper {
        command.arg("--keep-wrapper");
    }
    for job in options.except {
        command.args(["--except", job]);
    }
    let output = command.output().unwrap();
    assert_eq!(
        snapshot(tree.path()),
        before,
        "binary plan changed the tree"
    );
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let binary: Value = serde_json::from_slice(&output.stdout).unwrap();
    let mut expected = plan_of_program(target, options);
    expected.enrich_knowledge(target);
    assert_eq!(binary, serde_json::to_value(expected).unwrap());
    assert!(!marker.exists(), "a provider stand-in ran");
}

// Plans through the library and through the program.
fn plan_except(tree: &TempDir, target: &Path, except: &[&str]) -> Value {
    let before = snapshot(tree.path());
    let library = serde_json::to_value(plan_for_host(target, None, except, true)).unwrap();
    assert_eq!(
        snapshot(tree.path()),
        before,
        "library plan changed the tree"
    );
    let options = PlanOptions {
        except,
        console_available: true,
        ..PlanOptions::default()
    };
    assert_program_plans(tree, target, options);
    library
}

fn partial_plan(target: &Path, except: &[&str]) -> InitPlan {
    plan_for_host(target, None, except, true)
}

#[test]
fn kit_partial_plan_writes_local_definition_record_and_declaration_in_order() {
    let (tree, target, legacy) = partial();
    let plan = plan_except(
        &tree,
        &target,
        &["compact-resume", "pre-compact", "post-compact"],
    );
    let hashed =
        |path, bytes: &[u8]| json!({"op": "write", "path": path, "sha256": digest::sha256(bytes)});
    assert_eq!(plan["conversion"]["refusals"], json!([]));
    assert_eq!(plan["conversion"]["state"], "convertible");
    assert_eq!(
        plan["conversion"]["operations"],
        json!([
            hashed(LOCAL_DEFINITION, &legacy),
            hashed(WRAPPER, ACCOUNT_WRAPPER),
            hashed(KIT, PARTIAL),
            hashed(DECLARATION, COMPACT_DECLARATION),
        ])
    );
    let planned = partial_plan(&target, &COMPACT);
    let conversion = planned.conversion().unwrap();
    let bytes: Vec<_> = conversion
        .operations
        .iter()
        .map(|operation| operation.bytes.as_deref().unwrap())
        .collect();
    assert_eq!(
        bytes,
        [&legacy[..], ACCOUNT_WRAPPER, PARTIAL, COMPACT_DECLARATION]
    );

    // An earlier run already moved the definition: equal bytes need no write, others refuse.
    write(&target, LOCAL_DEFINITION, &legacy);
    let plan = plan_except(&tree, &target, &COMPACT);
    assert_eq!(
        plan["conversion"]["operations"]
            .as_array()
            .unwrap()
            .iter()
            .map(|operation| operation["path"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [WRAPPER, KIT, DECLARATION]
    );
    write(&target, LOCAL_DEFINITION, "{}\n");
    let plan = plan_except(&tree, &target, &COMPACT);
    assert_eq!(
        plan["conversion"]["refusals"],
        json!([{"code": "copy-changed", "path": LOCAL_DEFINITION}])
    );
}

#[test]
fn kit_partial_plan_requires_exactly_the_compact_exceptions() {
    let jobs_refusal = json!({"code": "declaration-jobs", "path": DECLARATION});
    let other_sets: [&[&str]; 4] = [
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
        // From the command line, with the legacy definition still in place.
        let (tree, target, legacy) = partial();
        let plan = plan_except(&tree, &target, except);
        assert_eq!(plan["conversion"]["state"], "refused", "{except:?}");
        assert_eq!(plan["conversion"]["operations"], json!([]));
        assert!(
            plan["conversion"]["refusals"]
                .as_array()
                .unwrap()
                .contains(&jobs_refusal),
            "{except:?}: {}",
            plan["conversion"]["refusals"]
        );
        // From a declaration already in place.
        write(&target, LOCAL_DEFINITION, &legacy);
        write(&target, DECLARATION, render(except));
        let plan = plan_except(&tree, &target, &[]);
        assert_eq!(plan["conversion"]["state"], "refused", "{except:?}");
        assert!(
            plan["conversion"]["refusals"]
                .as_array()
                .unwrap()
                .contains(&jobs_refusal),
            "{except:?}: {}",
            plan["conversion"]["refusals"]
        );
    }
    // Positive control: the exact set from the declaration leaves the record and wrapper.
    let (tree, target, legacy) = partial();
    write(&target, LOCAL_DEFINITION, &legacy);
    write(&target, DECLARATION, COMPACT_DECLARATION);
    let plan = plan_except(&tree, &target, &[]);
    assert_eq!(plan["conversion"]["refusals"], json!([]));
    assert_eq!(
        plan["conversion"]["operations"]
            .as_array()
            .unwrap()
            .iter()
            .map(|operation| operation["path"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [WRAPPER, KIT]
    );
    // Once the declaration is written, the moved definition must stay.
    fs::remove_file(target.join(LOCAL_DEFINITION)).unwrap();
    let plan = plan_except(&tree, &target, &[]);
    assert_eq!(
        plan["conversion"]["refusals"],
        json!([{"code": "copy-changed", "path": LOCAL_DEFINITION}])
    );
}

fn render(except: &[&str]) -> String {
    let names: Vec<_> = [
        "pre-compact",
        "post-compact",
        "compact-resume",
        "stop-audit",
        "stop-failure-audit",
        "prompt-submit",
        "session-end",
        "post-edit-check",
        "post-edit-memory-sync",
    ]
    .into_iter()
    .filter(|job| except.contains(job))
    .map(|job| format!("\"{job}\""))
    .collect();
    format!(
        "{{\"schema_version\": 4, \"delivery\": \"plugin\", \"jobs\": \"all\", \"except\": [{}]}}\n",
        names.join(", ")
    )
}

#[test]
fn kit_partial_plan_refuses_changed_renderer_by_name() {
    let (tree, target, _) = partial();
    let marker = tree.path().join("generator-ran");
    let renderer = COPIES[0];
    write(
        &target,
        renderer,
        format!("#!/bin/sh\ntouch '{}'\n", marker.display()),
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(target.join(renderer), fs::Permissions::from_mode(0o755)).unwrap();
    }
    let plan = plan_except(&tree, &target, &COMPACT);
    assert_eq!(plan["conversion"]["state"], "refused");
    assert_eq!(
        plan["conversion"]["refusals"],
        json!([{"code": "renderer-changed", "path": renderer}])
    );
    assert_eq!(plan["conversion"]["operations"], json!([]));
    assert!(!marker.exists(), "the plan ran the project's generator");
}

#[test]
fn kit_partial_plan_reads_converted_after_operations() {
    let (tree, target, legacy) = partial();
    let planned = partial_plan(&target, &COMPACT);
    let conversion = planned.conversion().unwrap();
    assert_eq!(conversion.state, "convertible");
    execute(&target, conversion, conversion.operations.len());
    for (path, bytes) in [
        (LOCAL_DEFINITION, &legacy[..]),
        (KIT, PARTIAL),
        (WRAPPER, ACCOUNT_WRAPPER),
        (DECLARATION, COMPACT_DECLARATION),
    ] {
        assert_eq!(fs::read(target.join(path)).unwrap(), bytes, "{path}");
    }
    for except in [&[][..], &COMPACT] {
        let plan = plan_except(&tree, &target, except);
        assert_eq!(plan["conversion"]["state"], "converted", "{except:?}");
        assert_eq!(plan["conversion"]["operations"], json!([]));
        assert_eq!(plan["conversion"]["refusals"], json!([]));
        assert_eq!(plan["attention"], json!([]));
    }
    // The end replan of apply runs with no exceptions and no console.
    assert_eq!(plan_conversion(&target).unwrap().state, "converted");
}

#[test]
fn kit_partial_plan_allows_reference_to_retained_renderer() {
    let (tree, target, legacy) = partial();
    let callers = [
        (
            ".githooks/pre-commit",
            "#!/bin/sh\npython3 scripts/render-hook-configs.py --definition harness/local-hooks.json --check\n",
        ),
        (
            "scripts/verify.sh",
            "#!/bin/sh\nrun hook_render\nrun hook_parity\nsh .claude/hooks/_lib/run-python.sh\nsh .claude/hooks/pre-compact.sh\njq . .claude/settings.json .codex/hooks.json\n",
        ),
    ];
    for (path, text) in callers {
        write(&target, path, text);
    }
    let plan = plan_except(&tree, &target, &COMPACT);
    assert_eq!(plan["conversion"]["refusals"], json!([]));
    assert_eq!(plan["conversion"]["state"], "convertible");
    let hashed =
        |path, bytes: &[u8]| json!({"op": "write", "path": path, "sha256": digest::sha256(bytes)});
    assert_eq!(
        plan["conversion"]["operations"],
        json!([
            hashed(LOCAL_DEFINITION, &legacy),
            hashed(WRAPPER, ACCOUNT_WRAPPER),
            hashed(KIT, PARTIAL),
            hashed(DECLARATION, COMPACT_DECLARATION),
        ])
    );
}

#[test]
fn kit_partial_plan_refuses_reference_to_legacy_definition_path() {
    let (tree, target, _) = partial();
    write(
        &target,
        ".githooks/pre-commit",
        "#!/bin/sh\njq -e .hooks harness/project-hooks.json\n",
    );
    write(
        &target,
        "scripts/check-hooks.sh",
        "#!/bin/sh\nset -eu\ncat harness/project-hooks.json\n",
    );
    let expected = json!([
        {"code": "reference", "path": ".githooks/pre-commit", "detail": "2"},
        {"code": "reference", "path": "scripts/check-hooks.sh", "detail": "3"},
    ]);
    let plan = plan_except(&tree, &target, &COMPACT);
    assert_eq!(plan["conversion"]["state"], "refused");
    assert_eq!(plan["conversion"]["refusals"], expected);
    assert_eq!(plan["conversion"]["operations"], json!([]));
    let text = partial_plan(&target, &COMPACT).render_text();
    assert!(text.contains("refusal: reference .githooks/pre-commit:2\n"));

    // Every prefix before the declaration write still holds the legacy definition there;
    // once the declaration is written, the path names the declaration.
    for done in 0..=4 {
        let (prefix_tree, prefix, _) = partial();
        let planned = partial_plan(&prefix, &COMPACT);
        let conversion = planned.conversion().unwrap();
        assert_eq!(conversion.operations.len(), 4);
        execute(&prefix, conversion, done);
        write(
            &prefix,
            "scripts/check-hooks.sh",
            "#!/bin/sh\nset -eu\ncat harness/project-hooks.json\n",
        );
        let plan = plan_except(&prefix_tree, &prefix, &COMPACT);
        let referenced = plan["conversion"]["refusals"].as_array().unwrap().contains(
            &json!({"code": "reference", "path": "scripts/check-hooks.sh", "detail": "3"}),
        );
        assert_eq!(referenced, done < 4, "prefix {done}");
        if done == 4 {
            assert_eq!(plan["conversion"]["state"], "converted");
        }
    }
}

// A Claude and a Codex registration of the stop-audit job, as a renderer would write them.
fn add_stop_registration(target: &Path, path: &str) {
    let mut document: Value =
        serde_json::from_slice(&fs::read(target.join(path)).unwrap()).unwrap();
    document["hooks"]["Stop"] = json!([{"hooks": [{
        "type": "command",
        "command": "bash \"${CLAUDE_PROJECT_DIR}/.claude/hooks/mir-stop.sh\""
    }]}]);
    write(target, path, serde_json::to_vec_pretty(&document).unwrap());
}

#[test]
fn kit_partial_plan_refuses_generated_registration_of_served_job() {
    for paths in [&GENERATED[..1], &GENERATED[1..], GENERATED] {
        let (tree, target, _) = partial();
        for path in paths {
            add_stop_registration(&target, path);
        }
        let plan = plan_except(&tree, &target, &COMPACT);
        assert_eq!(plan["conversion"]["state"], "refused", "{paths:?}");
        assert_eq!(plan["conversion"]["operations"], json!([]));
        assert_eq!(
            plan["conversion"]["refusals"],
            json!(
                paths
                    .iter()
                    .map(
                        |path| json!({"code": "duplicate-delivery", "path": path, "detail": "Stop"})
                    )
                    .collect::<Vec<_>>()
            ),
            "{paths:?}"
        );
    }
}

#[test]
fn kit_partial_plan_keeps_generated_compact_registrations() {
    let (tree, target, legacy) = partial();
    // The stock renderings register all three compact jobs in both documents.
    for path in GENERATED {
        let document: Value =
            serde_json::from_slice(&fs::read(target.join(path)).unwrap()).unwrap();
        for event in ["PreCompact", "PostCompact", "SessionStart"] {
            assert!(document["hooks"].get(event).is_some(), "{path} {event}");
        }
    }
    write(
        &target,
        ".claude/settings.local.json",
        r#"{"hooks":{"PreCompact":[],"PostCompact":[]}}"#,
    );
    let plan = plan_except(&tree, &target, &COMPACT);
    assert_eq!(plan["conversion"]["refusals"], json!([]));
    assert_eq!(plan["conversion"]["state"], "convertible");
    let planned = partial_plan(&target, &COMPACT);
    let conversion = planned.conversion().unwrap();
    assert!(
        conversion
            .operations
            .iter()
            .all(|operation| !GENERATED.contains(&operation.path))
    );
    execute(&target, conversion, conversion.operations.len());
    assert_eq!(fs::read(target.join(LOCAL_DEFINITION)).unwrap(), legacy);
    let plan = plan_except(&tree, &target, &[]);
    assert_eq!(plan["conversion"]["state"], "converted");
    assert_eq!(plan["attention"], json!([]));
}

#[test]
fn kit_stock_plan_reference_scan_unchanged() {
    let needles = ["render-hook-configs", "hook_render", "hook_parity"]
        .into_iter()
        .chain(COPIES[1..].iter().copied())
        .chain(GENERATED.iter().copied());
    for needle in needles {
        let (tree, target) = stock();
        write(
            &target,
            "scripts/verify.sh",
            format!("#!/bin/sh\nrun {needle}\n"),
        );
        assert_refused(
            &tree,
            &target,
            &[json!({"code": "reference", "path": "scripts/verify.sh", "detail": "2"})],
        );
    }
    // The stock route deletes no definition path, so naming it is not a reference.
    let (tree, target) = stock();
    write(
        &target,
        "scripts/verify.sh",
        "#!/bin/sh\ncat harness/project-hooks.json\n",
    );
    let (plan, _) = inspect(&tree, &target);
    assert_eq!(plan["conversion"]["state"], "convertible");
    assert_eq!(plan["conversion"]["refusals"], json!([]));
    assert_eq!(plan["conversion"]["operations"], json!(operations(&target)));
}

// A renderer parity check that names no definition reads the default definition path.
const UNDEFINED_CHECK: &str = "run(\"scripts/render-hook-configs.py\", \"--check\")\n";

#[test]
fn kit_partial_plan_refuses_renderer_check_without_definition() {
    let (tree, target, _) = partial();
    write(&target, "scripts/check.py", UNDEFINED_CHECK);
    write(&target, "tests/test_hooks.py", UNDEFINED_CHECK);
    write(
        &target,
        ".githooks/pre-commit",
        "#!/bin/sh\npython3 scripts/render-hook-configs.py --check --definition harness/local-hooks.json\n",
    );
    write(
        &target,
        "scripts/list.py",
        "paths = [\"scripts/render-hook-configs.py\"]\n",
    );
    let plan = plan_except(&tree, &target, &COMPACT);
    assert_eq!(plan["conversion"]["state"], "refused");
    assert_eq!(
        plan["conversion"]["refusals"],
        json!([
            {"code": "reference", "path": "scripts/check.py", "detail": "1"},
            {"code": "reference", "path": "tests/test_hooks.py", "detail": "1"},
        ])
    );
    assert_eq!(plan["conversion"]["operations"], json!([]));
    let text = partial_plan(&target, &COMPACT).render_text();
    assert!(
        text.contains("refusal: reference tests/test_hooks.py:1\n"),
        "{text}"
    );
}

#[test]
fn kit_partial_plan_skips_renderer_check_after_declaration() {
    let (tree, target, _) = partial();
    let planned = partial_plan(&target, &COMPACT);
    let conversion = planned.conversion().unwrap();
    assert_eq!(conversion.state, "convertible");
    execute(&target, conversion, conversion.operations.len());
    write(&target, "scripts/check.py", UNDEFINED_CHECK);
    write(&target, "tests/test_hooks.py", UNDEFINED_CHECK);
    for except in [&[][..], &COMPACT] {
        let plan = plan_except(&tree, &target, except);
        assert_eq!(plan["conversion"]["state"], "converted", "{except:?}");
        assert_eq!(plan["conversion"]["refusals"], json!([]));
    }
    assert_eq!(plan_conversion(&target).unwrap().state, "converted");
}

#[test]
fn kit_stock_plan_does_not_scan_tests() {
    let (tree, target) = stock();
    write(&target, "tests/test_hooks.py", UNDEFINED_CHECK);
    let (plan, _) = inspect(&tree, &target);
    assert_eq!(plan["conversion"]["state"], "convertible");
    assert_eq!(plan["conversion"]["refusals"], json!([]));
    assert_eq!(plan["conversion"]["operations"], json!(operations(&target)));
}

const PARTIAL_PROJECT: &[u8] = include_bytes!("fixtures/kit-record/partial-project.json");
const OWN_WRAPPER: &str = "#!/bin/sh\nexec python3 -B scripts/own_console.py \"$@\"\n";

fn wrapper_kept(plan: &Value) -> bool {
    plan["conversion"]["notes"]
        .as_array()
        .unwrap()
        .contains(&json!({"kind": "wrapper-kept", "path": WRAPPER}))
}

// A partial Kit copy whose console wrapper is the project's own.
fn own_wrapper() -> (TempDir, PathBuf, Vec<u8>) {
    let (tree, target, legacy) = partial();
    write(&target, WRAPPER, OWN_WRAPPER);
    (tree, target, legacy)
}

fn keep_plan(target: &Path, except: &[&str]) -> InitPlan {
    plan_with(target, None, except, None, false, b"", true)
}

// Plans through the library and through the program, in a home that holds no console.
fn plan_keep(tree: &TempDir, target: &Path, except: &[&str]) -> Value {
    let before = snapshot(tree.path());
    let library = serde_json::to_value(keep_plan(target, except)).unwrap();
    assert_eq!(
        snapshot(tree.path()),
        before,
        "library plan changed the tree"
    );
    let options = PlanOptions {
        except,
        keep_wrapper: true,
        ..PlanOptions::default()
    };
    assert_program_plans(tree, target, options);
    library
}

#[test]
fn kit_partial_plan_keeps_project_wrapper_when_confirmed() {
    let (tree, target, legacy) = own_wrapper();
    let plan = plan_keep(&tree, &target, &COMPACT);
    let hashed =
        |path, bytes: &[u8]| json!({"op": "write", "path": path, "sha256": digest::sha256(bytes)});
    assert_eq!(plan["conversion"]["refusals"], json!([]));
    assert_eq!(plan["conversion"]["state"], "convertible");
    assert_eq!(
        plan["conversion"]["operations"],
        json!([
            hashed(LOCAL_DEFINITION, &legacy),
            hashed(KIT, PARTIAL_PROJECT),
            hashed(DECLARATION, COMPACT_DECLARATION),
        ])
    );
    assert!(wrapper_kept(&plan), "{}", plan["conversion"]["notes"]);
    let planned = keep_plan(&target, &COMPACT);
    let conversion = planned.conversion().unwrap();
    let bytes: Vec<_> = conversion
        .operations
        .iter()
        .map(|operation| operation.bytes.as_deref().unwrap())
        .collect();
    assert_eq!(bytes, [&legacy[..], PARTIAL_PROJECT, COMPACT_DECLARATION]);
    let text = planned.render_text();
    assert!(
        text.contains("note: wrapper-kept scripts/mir.sh\n"),
        "{text}"
    );
    assert!(!text.contains("operation: write scripts/mir.sh"), "{text}");
    // A console on the host changes nothing for a kept wrapper.
    let with_console = plan_with(&target, None, &COMPACT, None, true, b"", true);
    assert_eq!(serde_json::to_value(with_console).unwrap(), plan);
}

#[test]
fn kit_partial_plan_refuses_project_wrapper_without_option() {
    let (tree, target, _) = own_wrapper();
    let plan = plan_except(&tree, &target, &COMPACT);
    assert_eq!(plan["conversion"]["state"], "refused");
    assert_eq!(
        plan["conversion"]["refusals"],
        json!([{"code": "copy-changed", "path": WRAPPER}])
    );
    assert!(!wrapper_kept(&plan));
}

#[test]
fn kit_project_wrapper_reads_converted_after_operations() {
    let (tree, target, legacy) = own_wrapper();
    let planned = keep_plan(&target, &COMPACT);
    let conversion = planned.conversion().unwrap();
    assert_eq!(conversion.state, "convertible");
    execute(&target, conversion, conversion.operations.len());
    for (path, bytes) in [
        (LOCAL_DEFINITION, &legacy[..]),
        (KIT, PARTIAL_PROJECT),
        (WRAPPER, OWN_WRAPPER.as_bytes()),
        (DECLARATION, COMPACT_DECLARATION),
    ] {
        assert_eq!(fs::read(target.join(path)).unwrap(), bytes, "{path}");
    }
    // The record alone carries the choice: with or without the option or the exceptions.
    for except in [&[][..], &COMPACT] {
        for plan in [
            plan_except(&tree, &target, except),
            plan_keep(&tree, &target, except),
        ] {
            assert_eq!(plan["conversion"]["state"], "converted", "{except:?}");
            assert_eq!(plan["conversion"]["operations"], json!([]));
            assert_eq!(plan["conversion"]["refusals"], json!([]));
            assert!(wrapper_kept(&plan), "{}", plan["conversion"]["notes"]);
        }
    }
    // The end replan of apply runs with no options and no console.
    assert_eq!(plan_conversion(&target).unwrap().state, "converted");
    assert_eq!(
        fs::read(target.join(WRAPPER)).unwrap(),
        OWN_WRAPPER.as_bytes()
    );
    // The record's commands call the wrapper, so it must stay.
    fs::remove_file(target.join(WRAPPER)).unwrap();
    let conversion = plan_conversion(&target).unwrap();
    assert_eq!(conversion.state, "refused");
    assert_eq!(
        serde_json::to_value(&conversion.refusals).unwrap(),
        json!([{"code": "copy-changed", "path": WRAPPER}])
    );
}

#[test]
fn kit_keep_wrapper_refused_outside_partial_route() {
    let differs = json!({"code": "console-differs", "path": WRAPPER});
    let refused = |plan: &Value| {
        assert_eq!(plan["conversion"]["state"], "refused");
        assert!(
            plan["conversion"]["refusals"]
                .as_array()
                .unwrap()
                .contains(&differs),
            "{}",
            plan["conversion"]["refusals"]
        );
    };
    // The stock Kit route.
    let (tree, target) = stock();
    refused(&plan_keep(&tree, &target, &[]));
    // Opt-in.
    let tree = tempfile::tempdir().unwrap();
    let target = tree.path().join("target");
    write(&target, "README.md", "project-owned text\n");
    let plan = plan_keep(&tree, &target, &[]);
    assert_eq!(plan["case"], "existing");
    refused(&plan);
    // A partial record that already names the account console.
    let (tree, target, _) = partial();
    write(&target, KIT, PARTIAL);
    write(&target, WRAPPER, ACCOUNT_WRAPPER);
    refused(&plan_keep(&tree, &target, &COMPACT));
    let text = keep_plan(&target, &COMPACT).render_text();
    assert!(
        text.contains("refusal: console-differs scripts/mir.sh\n"),
        "{text}"
    );
}
