use handoff_packet::init_plan::{Conversion, apply_conversion, plan_for_host};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use tempfile::TempDir;

const DECLARATION: &str = "harness/project-hooks.json";
const KIT: &str = "harness/project-agent-kit.json";
const WRAPPER: &str = "scripts/mir.sh";
const LOCAL_DEFINITION: &str = "harness/local-hooks.json";
const CENTRAL: &[u8] =
    include_bytes!("../../../recipes/project-agent-kit/central/harness/project-hooks.json");
const ACCOUNT_WRAPPER: &[u8] =
    include_bytes!("../../../recipes/project-agent-kit/central/scripts/mir.sh");
const STOCK_WRAPPER: &str = include_str!("../../../templates/common-harness/scripts/mir.sh");
const FORM3: &[u8] = include_bytes!("fixtures/kit-record/form3.json");
const FORM5: &[u8] = include_bytes!("fixtures/kit-record/form5.json");
const PARTIAL: &[u8] = include_bytes!("fixtures/kit-record/partial.json");
const GUARD: &str = ".claude/hooks/pre-tool-use.sh";
const GUARD_BYTES: &[u8] = include_bytes!("../../../.claude/hooks/pre-tool-use.sh");
const CLAUDE: &str = ".claude/settings.json";
const STOP: &str = ".claude/hooks/mir-stop.sh";
const STOP_BYTES: &[u8] =
    include_bytes!("../../../docs/_archive/before-mir-central/.claude/hooks/mir-stop.sh");
const COMPACT: [&str; 3] = ["pre-compact", "post-compact", "compact-resume"];
const SIDE: [&str; 4] = [
    "pre-tool-use",
    "session-start",
    "pre-merge-gate",
    "closing-check",
];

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

// The declaration bytes the tool writes for these exceptions, given in their written order.
fn written(except: &[&str]) -> String {
    let names: Vec<_> = except.iter().map(|job| format!("\"{job}\"")).collect();
    format!(
        "{{\"schema_version\": 4, \"delivery\": \"plugin\", \"jobs\": \"all\", \"except\": [{}]}}\n",
        names.join(", ")
    )
}

fn unadopted() -> (TempDir, PathBuf) {
    let tree = tempfile::tempdir().unwrap();
    let target = tree.path().join("target");
    fs::create_dir_all(target.join(".git")).unwrap();
    (tree, target)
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

fn changed(root: &Path, path: &str) {
    let mut bytes = fs::read(root.join(path)).unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    write(root, path, bytes);
}

// A Kit copy whose compact scripts are project variants and whose wrapper is rendered from
// the record's revision: the partial route.
fn partial() -> (TempDir, PathBuf) {
    let (tree, target) = stock();
    let record: Value = serde_json::from_slice(FORM3).unwrap();
    let revision = record["provider"]["revision"].as_str().unwrap();
    write(
        &target,
        WRAPPER,
        STOCK_WRAPPER.replace("{{MIR_YOKE_REVISION}}", revision),
    );
    changed(&target, ".claude/hooks/pre-compact.sh");
    changed(&target, ".claude/hooks/compact-resume.sh");
    (tree, target)
}

// File bytes by path relative to the scratch root; directories map to None.
fn snapshot(root: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
    fn collect(root: &Path, path: &Path, entries: &mut BTreeMap<PathBuf, Option<Vec<u8>>>) {
        let bytes = if path.is_dir() {
            for entry in path.read_dir().unwrap() {
                collect(root, &entry.unwrap().path(), entries);
            }
            None
        } else {
            Some(fs::read(path).unwrap())
        };
        entries.insert(path.strip_prefix(root).unwrap().to_owned(), bytes);
    }
    let mut entries = BTreeMap::new();
    collect(root, root, &mut entries);
    entries
}

fn paths(conversion: &Conversion) -> Vec<(&str, &str)> {
    conversion
        .operations
        .iter()
        .map(|operation| (operation.op, operation.path))
        .collect()
}

fn declaration_write(conversion: &Conversion) -> Option<&[u8]> {
    conversion
        .operations
        .iter()
        .find(|operation| operation.path == DECLARATION)
        .and_then(|operation| operation.bytes.as_deref())
}

fn refusals(conversion: &Conversion) -> Vec<(&str, Option<&str>)> {
    conversion
        .refusals
        .iter()
        .map(|refusal| (refusal.code, refusal.path.as_deref()))
        .collect()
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

// Runs mir-init with a disposable home and recording provider stand-ins first on PATH that
// must stay unused.
fn run(tree: &TempDir, args: &[&str]) -> Output {
    let scratch = tempfile::tempdir().unwrap();
    let home = scratch.path().canonicalize().unwrap();
    let marker = home.join("provider-ran");
    let script = format!("#!/bin/sh\ntouch '{}'\nexit 97\n", marker.display());
    for name in ["bin/codex", "bin/claude"] {
        write(&home, name, &script);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(home.join(name), fs::Permissions::from_mode(0o755)).unwrap();
        }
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

fn with_except(verb: &'static str, except: &[&'static str]) -> Vec<&'static str> {
    let mut args = vec![verb, "target"];
    for job in except {
        args.extend(["--except", job]);
    }
    args
}

#[test]
fn cli_accepts_side_job_exceptions() {
    for job in SIDE {
        let (tree, target) = unadopted();
        let output = run(&tree, &with_except("plan", &[job]));
        assert_eq!(output.status.code(), Some(0), "{job}: {output:?}");
        assert!(output.stderr.is_empty(), "{job}: {output:?}");
        let text = String::from_utf8(output.stdout).unwrap();
        assert!(
            text.contains("operation: write harness/project-hooks.json\n"),
            "{job}: {text}"
        );
        let output = run(&tree, &with_except("apply", &[job]));
        assert_eq!(output.status.code(), Some(0), "{job}: {output:?}");
        assert!(output.stderr.is_empty(), "{job}: {output:?}");
        assert_eq!(
            fs::read_to_string(target.join(DECLARATION)).unwrap(),
            written(&[job])
        );
    }
    // Names are still checked: a near miss and a repeated side job are usage errors.
    let (tree, target) = unadopted();
    for (except, reason) in [
        (&["pre-tool-us"][..], "unknown job 'pre-tool-us'"),
        (
            &["session-start", "session-start"][..],
            "repeated job 'session-start'",
        ),
    ] {
        for verb in ["plan", "apply"] {
            let output = run(&tree, &with_except(verb, except));
            assert_eq!(output.status.code(), Some(2), "{output:?}");
            assert!(output.stdout.is_empty(), "{output:?}");
            let stderr = String::from_utf8(output.stderr).unwrap();
            assert!(stderr.contains(reason), "{stderr}");
        }
    }
    assert!(!target.join("harness").exists());
}

#[test]
fn opt_in_writes_side_exceptions_and_replans_converted() {
    let (tree, target) = unadopted();
    let except = [
        "pre-merge-gate",
        "post-compact",
        "pre-tool-use",
        "session-start",
    ];
    let output = run(&tree, &with_except("apply", &except));
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    assert_eq!(
        fs::read_to_string(target.join(DECLARATION)).unwrap(),
        written(&[
            "post-compact",
            "pre-tool-use",
            "session-start",
            "pre-merge-gate"
        ])
    );
    assert_eq!(
        fs::read_to_string(target.join(".gitignore")).unwrap(),
        ".mir/\n"
    );
    // The end replan of apply runs without exceptions; the same list also finds nothing to do.
    for except in [&[][..], &except[..], &["post-compact"][..]] {
        assert_converted(&target, except);
    }
    let before = snapshot(tree.path());
    let output = run(&tree, &with_except("apply", &except));
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(
        output.stdout,
        b"conversion: converted\nreceipt: not issued (guard-excepted)\n"
    );
    assert_eq!(snapshot(tree.path()), before);
}

const EXCEPT_PRE_SESSION: &str = "{\"schema_version\":4,\"delivery\":\"plugin\",\"jobs\":\"all\",\"except\":[\"pre-compact\",\"session-start\"]}\n";

fn declared(bytes: &str) -> (TempDir, PathBuf) {
    let (tree, target) = unadopted();
    write(&target, DECLARATION, bytes);
    write(&target, ".gitignore", ".mir/\n");
    (tree, target)
}

#[test]
fn except_differs_flags_side_job_still_served() {
    let (tree, target) = declared(EXCEPT_PRE_SESSION);
    // Control: the same plugin set without a served side job matches.
    assert_converted(&target, &["pre-compact"]);
    let differs = [("except-differs", Some(DECLARATION))];
    for except in [
        &["pre-compact", "pre-merge-gate"][..],
        &["pre-compact", "session-start", "pre-tool-use"][..],
    ] {
        let planned = plan_for_host(&target, None, except, false);
        let conversion = planned.conversion().unwrap();
        assert_eq!(conversion.state, "refused", "{except:?}");
        assert_eq!(refusals(conversion), differs, "{except:?}");
        let before = snapshot(tree.path());
        let output = run(&tree, &with_except("apply", except));
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            "conversion: refused\nrefusal: except-differs harness/project-hooks.json\n"
        );
        assert_eq!(snapshot(tree.path()), before);
    }
    // A parsed declaration that serves every plugin and side job differs only through the side job.
    let (_tree, target) =
        declared(r#"{"schema_version":4,"delivery":"plugin","jobs":"all","except":[]}"#);
    assert_converted(&target, &[]);
    let planned = plan_for_host(&target, None, &["session-start"], false);
    assert_eq!(refusals(planned.conversion().unwrap()), differs);
}

#[test]
fn except_differs_ignores_side_job_already_excepted() {
    let (_tree, target) = declared(
        "{\"schema_version\":4,\"delivery\":\"plugin\",\"jobs\":\"all\",\"except\":[\"pre-compact\",\"session-start\",\"pre-tool-use\"]}\n",
    );
    for except in [
        &[][..],
        &["pre-compact"][..],
        &["pre-compact", "session-start"][..],
        &["pre-tool-use", "pre-compact", "session-start"][..],
    ] {
        assert_converted(&target, except);
    }
}

#[test]
fn stock_kit_accepts_side_only_exceptions() {
    let (tree, target) = stock();
    let plain = plan_for_host(&target, None, &[], true);
    let plain = plain.conversion().unwrap();
    assert_eq!(plain.state, "convertible");
    // An empty list still writes the fixed central bytes.
    assert_eq!(declaration_write(plain), Some(CENTRAL));
    let except = ["session-start", "pre-tool-use"];
    let side = written(&["pre-tool-use", "session-start"]);
    let planned = plan_for_host(&target, None, &except, true);
    let conversion = planned.conversion().unwrap();
    assert_eq!(conversion.state, "convertible", "{}", planned.render_text());
    assert_eq!(refusals(conversion), []);
    assert_eq!(paths(conversion), paths(plain));
    assert_eq!(declaration_write(conversion), Some(side.as_bytes()));

    apply_conversion(&target, conversion).unwrap();
    for (path, bytes) in [
        (DECLARATION, side.as_bytes()),
        (KIT, FORM5),
        (WRAPPER, ACCOUNT_WRAPPER),
    ] {
        assert_eq!(fs::read(target.join(path)).unwrap(), bytes, "{path}");
    }
    assert!(!target.join(".claude").exists());
    for except in [&[][..], &except[..], &["pre-tool-use"][..]] {
        assert_converted(&target, except);
    }
    drop(tree);

    // A plugin job beside a side job still needs the partial route.
    let (_tree, target) = stock();
    let planned = plan_for_host(&target, None, &["pre-compact", "session-start"], true);
    let conversion = planned.conversion().unwrap();
    assert_eq!(conversion.state, "refused");
    assert!(
        refusals(conversion).contains(&("declaration-jobs", Some(DECLARATION))),
        "{}",
        planned.render_text()
    );
}

#[test]
fn partial_kit_writes_compact_and_side_exceptions() {
    const ORDER: [&str; 4] = [LOCAL_DEFINITION, WRAPPER, KIT, DECLARATION];
    let except = [
        "session-start",
        "compact-resume",
        "pre-merge-gate",
        "pre-compact",
        "post-compact",
    ];
    let side = written(&[
        "pre-compact",
        "post-compact",
        "compact-resume",
        "session-start",
        "pre-merge-gate",
    ]);
    let mut finals = Vec::new();
    for prefix in 0..=ORDER.len() {
        let (tree, target) = partial();
        let legacy = fs::read(target.join(DECLARATION)).unwrap();
        let planned = plan_for_host(&target, None, &except, true);
        let conversion = planned.conversion().unwrap();
        assert_eq!(refusals(conversion), [], "{}", planned.render_text());
        assert_eq!(
            conversion
                .operations
                .iter()
                .map(|operation| operation.path)
                .collect::<Vec<_>>(),
            ORDER
        );
        assert_eq!(declaration_write(conversion), Some(side.as_bytes()));
        for operation in &conversion.operations[..prefix] {
            write(&target, operation.path, operation.bytes.as_ref().unwrap());
        }
        let replanned = plan_for_host(&target, None, &except, true);
        let after = replanned.conversion().unwrap();
        assert_eq!(
            refusals(after),
            [],
            "prefix {prefix}: {}",
            replanned.render_text()
        );
        assert_eq!(
            after.operations,
            conversion.operations[prefix..],
            "prefix {prefix}"
        );
        if prefix < ORDER.len() {
            apply_conversion(&target, after).unwrap();
        } else {
            assert_eq!(after.state, "converted");
        }
        for (path, bytes) in [
            (LOCAL_DEFINITION, &legacy[..]),
            (WRAPPER, ACCOUNT_WRAPPER),
            (KIT, PARTIAL),
            (DECLARATION, side.as_bytes()),
        ] {
            assert_eq!(
                fs::read(target.join(path)).unwrap(),
                bytes,
                "prefix {prefix} {path}"
            );
        }
        for except in [&[][..], &except[..], &COMPACT[..]] {
            assert_converted(&target, except);
        }
        finals.push(snapshot(tree.path()));
    }
    assert!(finals.windows(2).all(|pair| pair[0] == pair[1]));
}

// The published guard group from the guard-plan fixture, with the published Stop group or none.
fn guard_registration(stop: bool) -> Vec<u8> {
    let entries: Value =
        serde_json::from_str(include_str!("fixtures/guard-plan/entries.json")).unwrap();
    let mut group = entries["group"].clone();
    group["hooks"][0]["command"] = entries["commands"]["claude"].clone();
    let mut document = json!({"hooks": {"PreToolUse": [group]}});
    if stop {
        document["hooks"]["Stop"] = entries["stop"].clone();
    }
    serde_json::to_vec_pretty(&document).unwrap()
}

// A shipped stop-audit copy beside the guard. An excepted guard keeps the hook tree and the
// settings document whole, so the Stop registration kept there would deliver stop-audit beside
// the new declaration: the plan refuses and nothing is written.
#[test]
fn cli_guard_exception_keeps_published_guard() {
    let (tree, target) = unadopted();
    write(&target, GUARD, GUARD_BYTES);
    write(&target, STOP, STOP_BYTES);
    write(&target, CLAUDE, guard_registration(true));
    // Control: the proposed declaration would serve a guard copy in no index a second time.
    let (_changed_tree, changed_target) = unadopted();
    write(&changed_target, GUARD, GUARD_BYTES);
    changed(&changed_target, GUARD);
    write(&changed_target, STOP, STOP_BYTES);
    write(&changed_target, CLAUDE, guard_registration(true));
    let planned = plan_for_host(&changed_target, None, &["session-start"], false);
    let conversion = planned.conversion().unwrap();
    assert_eq!(conversion.state, "refused");
    assert!(refusals(conversion).contains(&("double-pre-tool-guard", Some(CLAUDE))));
    // The published copy is planned for deletion with its registration instead.
    let planned = plan_for_host(&target, None, &["session-start"], false);
    let text = planned.render_text();
    let conversion = planned.conversion().unwrap();
    assert_eq!(conversion.state, "convertible", "{text}");
    assert_eq!(refusals(conversion), [], "{text}");
    for operation in [("delete", GUARD), ("delete", STOP), ("write", CLAUDE)] {
        assert!(
            paths(conversion).contains(&operation),
            "{operation:?}: {text}"
        );
    }

    let planned = plan_for_host(&target, None, &["pre-tool-use"], false);
    let text = planned.render_text();
    let conversion = planned.conversion().unwrap();
    assert_eq!(conversion.state, "refused", "{text}");
    assert!(conversion.operations.is_empty());
    assert_eq!(
        refusals(conversion),
        [("duplicate-delivery", Some(CLAUDE))],
        "{text}"
    );
    assert!(
        text.contains("refusal: duplicate-delivery .claude/settings.json Stop\n"),
        "{text}"
    );
    let before = snapshot(tree.path());
    let output = run(&tree, &with_except("apply", &["pre-tool-use"]));
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(snapshot(tree.path()), before);
}

// The same guard with no stop-audit registration: the shipped copy and the settings document
// stay whole and the plan converts.
#[test]
fn cli_guard_exception_without_served_registration_converts() {
    let (_tree, target) = unadopted();
    write(&target, GUARD, GUARD_BYTES);
    write(&target, STOP, STOP_BYTES);
    let settings = guard_registration(false);
    write(&target, CLAUDE, &settings);
    let planned = plan_for_host(&target, None, &["pre-tool-use"], false);
    let conversion = planned.conversion().unwrap();
    assert_eq!(conversion.state, "convertible", "{}", planned.render_text());
    assert_eq!(refusals(conversion), []);
    apply_conversion(&target, conversion).unwrap();
    assert_eq!(fs::read(target.join(CLAUDE)).unwrap(), settings);
    assert_eq!(fs::read(target.join(GUARD)).unwrap(), GUARD_BYTES);
    assert_eq!(fs::read(target.join(STOP)).unwrap(), STOP_BYTES);
    assert_eq!(
        fs::read_to_string(target.join(DECLARATION)).unwrap(),
        written(&["pre-tool-use"])
    );
    for except in [&[][..], &["pre-tool-use"][..]] {
        assert_converted(&target, except);
    }
}

const LOCAL_SETTINGS: &str = ".claude/settings.local.json";
const HELPERS: [&str; 2] = [
    ".claude/hooks/_lib/invocation_log.sh",
    ".claude/hooks/_lib/run-python.sh",
];

// A stock Kit copy whose legacy definition is no declaration, beside a guard in no index that
// sources a shipped helper: excepting the guard keeps it, its registration and the hook tree.
#[test]
fn stock_route_cli_guard_exception_keeps_guard_and_helpers() {
    // A kept helper keeps in turn the helper it names: the logger names the launcher.
    let (_tree, target) = stock();
    write(
        &target,
        GUARD,
        "#!/bin/sh\n. \"$(dirname \"$0\")/_lib/invocation_log.sh\"\nexit 0\n",
    );
    let planned = plan_for_host(&target, None, &["session-start"], true);
    let text = planned.render_text();
    let control = planned.conversion().unwrap();
    assert_eq!(control.state, "convertible", "{text}");
    for helper in HELPERS {
        assert!(
            !paths(control).contains(&("delete", helper)),
            "{helper}: {text}"
        );
    }
    assert!(
        text.contains(concat!(
            "note: guard-helper-kept .claude/hooks/_lib/invocation_log.sh .claude/hooks/pre-tool-use.sh\n",
            "note: guard-helper-kept .claude/hooks/_lib/run-python.sh .claude/hooks/_lib/invocation_log.sh\n",
        )),
        "{text}"
    );

    let (_tree, target) = stock();
    let guard = "#!/bin/sh\n. \"$(dirname \"$0\")/_lib/run-python.sh\"\nexit 0\n";
    write(&target, GUARD, guard);
    let helpers: Vec<_> = HELPERS
        .iter()
        .map(|path| fs::read(target.join(path)).unwrap())
        .collect();

    // Control: the declaration written serves the guard, so the guard that stays keeps the
    // helper it sources and its folder; the other shipped helper goes.
    let planned = plan_for_host(&target, None, &["session-start"], true);
    let text = planned.render_text();
    let control = planned.conversion().unwrap();
    assert_eq!(control.state, "convertible", "{text}");
    assert!(paths(control).contains(&("delete", HELPERS[0])), "{text}");
    for (op, path) in [
        ("delete", HELPERS[1]),
        ("delete", GUARD),
        ("prune", ".claude/hooks/_lib"),
        ("prune", ".claude/hooks"),
    ] {
        assert!(!paths(control).contains(&(op, path)), "{op} {path}: {text}");
    }
    assert!(
        text.contains(
            "note: guard-helper-kept .claude/hooks/_lib/run-python.sh .claude/hooks/pre-tool-use.sh\n"
        ),
        "{text}"
    );
    // The local settings file, because the generated documents are shipped renderings. Once it
    // registers that guard, the served guard would run twice.
    let local = guard_registration(false);
    write(&target, LOCAL_SETTINGS, &local);
    let planned = plan_for_host(&target, None, &["session-start"], true);
    let control = planned.conversion().unwrap();
    assert_eq!(control.state, "refused", "{}", planned.render_text());
    assert!(control.operations.is_empty());
    assert_eq!(
        refusals(control),
        [
            ("double-pre-tool-guard", Some(LOCAL_SETTINGS)),
            ("double-pre-tool-guard", Some(DECLARATION)),
        ]
    );

    let declaration = written(&["pre-tool-use"]);
    let planned = plan_for_host(&target, None, &["pre-tool-use"], true);
    let conversion = planned.conversion().unwrap();
    assert_eq!(conversion.state, "convertible", "{}", planned.render_text());
    assert_eq!(refusals(conversion), []);
    assert_eq!(
        paths(conversion),
        [
            ("write", WRAPPER),
            ("write", KIT),
            ("write", DECLARATION),
            ("delete", "scripts/render-hook-configs.py"),
            ("delete", CLAUDE),
            ("delete", ".codex/hooks.json"),
            ("prune", ".codex"),
        ]
    );
    assert_eq!(declaration_write(conversion), Some(declaration.as_bytes()));
    apply_conversion(&target, conversion).unwrap();
    assert_eq!(fs::read_to_string(target.join(GUARD)).unwrap(), guard);
    assert_eq!(fs::read(target.join(LOCAL_SETTINGS)).unwrap(), local);
    for (path, bytes) in HELPERS.iter().zip(&helpers) {
        assert_eq!(&fs::read(target.join(path)).unwrap(), bytes, "{path}");
    }
    assert_eq!(
        fs::read_to_string(target.join(DECLARATION)).unwrap(),
        declaration
    );
    for except in [&[][..], &["pre-tool-use"][..]] {
        assert_converted(&target, except);
    }
}

// A stock Kit with the project's own guard registered in the local settings file, which the
// route never edits: the declaration the route writes serves the guard, so the plan refuses
// before anything is written instead of failing after the writes.
#[test]
fn stock_route_with_own_registered_guard_refuses_before_writing() {
    let (tree, target) = stock();
    write(&target, WRAPPER, ACCOUNT_WRAPPER);
    write(&target, GUARD, GUARD_BYTES);
    changed(&target, GUARD);
    write(&target, LOCAL_SETTINGS, guard_registration(false));
    let before = snapshot(tree.path());
    let output = run(&tree, &["apply", "target"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        concat!(
            "conversion: refused\n",
            "refusal: double-pre-tool-guard .claude/settings.local.json\n",
            "refusal: double-pre-tool-guard harness/project-hooks.json\n",
        )
    );
    assert_eq!(
        String::from_utf8(output.stderr).unwrap(),
        "mir-init: apply: conversion refused\n"
    );
    assert_eq!(snapshot(tree.path()), before);

    // A published copy goes with the route, but nothing edits the local settings file, so its
    // registration is a reference to a deleted script.
    write(&target, GUARD, GUARD_BYTES);
    let planned = plan_for_host(&target, None, &[], true);
    let conversion = planned.conversion().unwrap();
    assert_eq!(conversion.state, "refused", "{}", planned.render_text());
    assert!(
        refusals(conversion).contains(&("reference", Some(LOCAL_SETTINGS))),
        "{}",
        planned.render_text()
    );

    // Unregistered, the published copy goes after the declaration write, with its folders.
    fs::remove_file(target.join(LOCAL_SETTINGS)).unwrap();
    let planned = plan_for_host(&target, None, &[], true);
    let text = planned.render_text();
    let conversion = planned.conversion().unwrap();
    assert_eq!(conversion.state, "convertible", "{text}");
    let operations = paths(conversion);
    let at = |operation| operations.iter().position(|entry| *entry == operation);
    let declared = at(("write", DECLARATION)).unwrap();
    assert!(at(("delete", GUARD)).unwrap() > declared, "{text}");
    for prune in [".claude/hooks", ".claude"] {
        assert!(at(("prune", prune)).is_some(), "{prune}: {text}");
    }
    apply_conversion(&target, conversion).unwrap();
    assert!(!target.join(".claude").exists());
    assert_converted(&target, &[]);
}

// The compact-keeping Kit route serves the guard too: a published copy goes after the
// declaration write, and the project's own copy registered in the local settings file refuses.
#[test]
fn partial_route_guard_served_by_the_written_declaration() {
    let (_tree, target) = partial();
    write(&target, GUARD, GUARD_BYTES);
    let planned = plan_for_host(&target, None, &COMPACT, true);
    let text = planned.render_text();
    let conversion = planned.conversion().unwrap();
    assert_eq!(refusals(conversion), [], "{text}");
    assert_eq!(
        paths(conversion),
        [
            ("write", LOCAL_DEFINITION),
            ("write", WRAPPER),
            ("write", KIT),
            ("write", DECLARATION),
            ("delete", GUARD),
        ],
        "{text}"
    );
    apply_conversion(&target, conversion).unwrap();
    assert!(!target.join(GUARD).exists());
    assert_converted(&target, &COMPACT);

    let (tree, target) = partial();
    write(&target, GUARD, GUARD_BYTES);
    changed(&target, GUARD);
    write(&target, LOCAL_SETTINGS, guard_registration(false));
    let before = snapshot(tree.path());
    let planned = plan_for_host(&target, None, &COMPACT, true);
    let conversion = planned.conversion().unwrap();
    assert_eq!(conversion.state, "refused", "{}", planned.render_text());
    assert!(conversion.operations.is_empty());
    assert_eq!(
        refusals(conversion),
        [
            ("double-pre-tool-guard", Some(LOCAL_SETTINGS)),
            ("double-pre-tool-guard", Some(DECLARATION)),
        ]
    );
    assert_eq!(snapshot(tree.path()), before);
}

// A guard excepted by the declaration already in place keeps its settings document whole, so
// a Stop registration kept there would deliver the served stop-audit job a second time.
#[test]
fn declared_guard_exception_refuses_kept_duplicates() {
    let (tree, target) = unadopted();
    write(&target, GUARD, GUARD_BYTES);
    write(&target, STOP, STOP_BYTES);
    write(&target, CLAUDE, guard_registration(true));
    write(&target, DECLARATION, written(&["pre-tool-use"]));
    let planned = plan_for_host(&target, None, &[], false);
    let text = planned.render_text();
    let conversion = planned.conversion().unwrap();
    assert_eq!(conversion.state, "refused", "{text}");
    assert!(conversion.operations.is_empty());
    assert_eq!(
        refusals(conversion),
        [("duplicate-delivery", Some(CLAUDE))],
        "{text}"
    );
    assert!(
        text.contains("refusal: duplicate-delivery .claude/settings.json Stop\n"),
        "{text}"
    );
    let before = snapshot(tree.path());
    let output = run(&tree, &["apply", "target"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(snapshot(tree.path()), before);
}

fn note(job: &str) -> Value {
    json!({"kind": "side-job-local", "path": DECLARATION, "detail": job})
}

fn notes(target: &Path, except: &[&str]) -> Value {
    serde_json::to_value(plan_for_host(target, None, except, false)).unwrap()["conversion"]["notes"]
        .clone()
}

#[test]
fn side_job_label_only_when_named() {
    // No declaration yet: the command line names the side jobs, labelled in their fixed order.
    let (tree, target) = unadopted();
    let except = ["pre-merge-gate", "pre-compact", "pre-tool-use"];
    assert_eq!(
        notes(&target, &except),
        json!([note("pre-tool-use"), note("pre-merge-gate")])
    );
    let text = plan_for_host(&target, None, &except, false).render_text();
    assert!(
        text.ends_with(concat!(
            "note: side-job-local harness/project-hooks.json pre-tool-use\n",
            "note: side-job-local harness/project-hooks.json pre-merge-gate\n",
        )),
        "{text}"
    );
    let output = run(&tree, &with_except("plan", &["session-start"]));
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(
        text.ends_with("note: side-job-local harness/project-hooks.json session-start\n"),
        "{text}"
    );
    let mut args = with_except("plan", &["session-start"]);
    args.push("--json");
    let output = run(&tree, &args);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(
        text.contains(
            r#""notes":[{"kind":"side-job-local","path":"harness/project-hooks.json","detail":"session-start"}]"#
        ),
        "{text}"
    );
    // A plan that names no side job has no label.
    for except in [&[][..], &["pre-compact"][..]] {
        assert_eq!(notes(&target, except), json!([]), "{except:?}");
    }

    // With a declaration, only a side job it excepts is labelled, whatever the command line says.
    for (bytes, expected) in [
        (
            r#"{"schema_version":4,"delivery":"plugin","jobs":"all","except":[]}"#,
            json!([]),
        ),
        (
            r#"{"schema_version":4,"delivery":"plugin","jobs":["session-start","pre-merge-gate","pre-tool-use"],"except":[]}"#,
            json!([]),
        ),
        (
            r#"{"schema_version":4,"delivery":"plugin","jobs":"all","except":["pre-merge-gate","session-start"]}"#,
            json!([note("session-start"), note("pre-merge-gate")]),
        ),
        (
            r#"{"schema_version":4,"delivery":"plugin","jobs":["session-start"],"except":["session-start"]}"#,
            json!([note("session-start")]),
        ),
    ] {
        let (_tree, target) = declared(bytes);
        for except in [&[][..], &["pre-tool-use"][..]] {
            assert_eq!(notes(&target, except), expected, "{bytes} {except:?}");
        }
    }
}
