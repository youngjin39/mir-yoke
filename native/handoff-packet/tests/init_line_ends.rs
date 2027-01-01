//! A Kit project on Windows. Its own Python writes the generated files with CR LF there, and Git gives
//! a clone every text with CR LF. Neither is a change of a person. Elsewhere it is one.

use handoff_packet::init_plan::{Conversion, apply_conversion, plan_conversion_for_host};
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

const FORM3: &str = include_str!("fixtures/kit-record/form3.json");
const GENERATED: [&str; 2] = [".claude/settings.json", ".codex/hooks.json"];
const SHIPPED: [&str; 7] = [
    "harness/project-hooks.json",
    "scripts/render-hook-configs.py",
    ".claude/hooks/_lib/invocation_log.sh",
    ".claude/hooks/_lib/run-python.sh",
    ".claude/hooks/pre-compact.sh",
    ".claude/hooks/post-compact.sh",
    ".claude/hooks/compact-resume.sh",
];

fn copy(source: &Path, target: &Path) {
    fs::create_dir_all(target).unwrap();
    for entry in source.read_dir().unwrap() {
        let entry = entry.unwrap();
        let path = target.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy(&entry.path(), &path);
        } else {
            fs::copy(entry.path(), path).unwrap();
        }
    }
}

fn kit() -> (TempDir, PathBuf) {
    let tree = tempfile::tempdir().unwrap();
    let target = tree.path().canonicalize().unwrap().join("target");
    let own = Path::new(env!("CARGO_MANIFEST_DIR"));
    copy(&own.join("../../templates/common-harness"), &target);
    copy(&own.join("tests/fixtures/kit-stock"), &target);
    fs::create_dir(target.join(".git")).unwrap();
    fs::write(target.join("harness/project-agent-kit.json"), FORM3).unwrap();
    (tree, target)
}

fn with_cr_lf(target: &Path, path: &str) {
    let path = target.join(path);
    let text = fs::read_to_string(&path).unwrap();
    assert!(!text.contains('\r'));
    fs::write(path, text.replace('\n', "\r\n")).unwrap();
}

fn as_a_clone(target: &Path) {
    for path in GENERATED.iter().chain(&SHIPPED) {
        with_cr_lf(target, path);
    }
    with_cr_lf(target, "harness/project-agent-kit.json");
    with_cr_lf(target, "scripts/mir.sh");
}

fn planned(target: &Path) -> Conversion {
    plan_conversion_for_host(target, true).unwrap()
}

fn steps(conversion: &Conversion) -> Vec<(&'static str, &'static str)> {
    (conversion.operations.iter())
        .map(|step| (step.op, step.path))
        .collect()
}

#[test]
fn line_ends_of_windows_are_no_change_there() {
    let (_tree, target) = kit();
    let usual = steps(&planned(&target));
    let generated: fn(&Path) = |target| GENERATED.iter().for_each(|path| with_cr_lf(target, path));
    for prepare in [generated, as_a_clone] {
        let (_tree, target) = kit();
        prepare(&target);
        let conversion = planned(&target);
        if !cfg!(windows) {
            assert_eq!(conversion.state, "refused");
            continue;
        }
        assert_eq!(conversion.state, "convertible", "{:?}", conversion.refusals);
        assert_eq!(steps(&conversion), usual);
        apply_conversion(&target, &conversion).unwrap();
        assert_eq!(planned(&target).state, "converted");
    }
}

#[test]
fn what_a_person_changed_is_still_refused() {
    for path in GENERATED.iter().chain(&SHIPPED) {
        for prepare in [as_a_clone, (|_| {}) as fn(&Path)] {
            let (_tree, target) = kit();
            prepare(&target);
            let file = target.join(path);
            let text = fs::read_to_string(&file).unwrap();
            fs::write(&file, text.replacen("t", "T", 1)).unwrap();
            assert_ne!(fs::read_to_string(&file).unwrap(), text, "{path}");
            let conversion = planned(&target);
            assert_eq!(conversion.state, "refused", "{path}");
            let wanted = if *path == SHIPPED[0] {
                ("declaration-changed", None)
            } else if GENERATED.contains(path) {
                ("generated-changed", Some(*path))
            } else {
                ("copy-changed", Some(*path))
            };
            let found: Vec<_> = (conversion.refusals.iter())
                .map(|refusal| (refusal.code, refusal.path.as_deref()))
                .collect();
            assert!(found.contains(&wanted), "{path}: {found:?}");
            if cfg!(windows) {
                assert_eq!(found.len(), 1, "{path}: {found:?}");
            }
        }
    }
}
