//! What `mir init` does with `scripts/mir.sh` on Windows. The step is an option of the plan, so every
//! system can check it; the program itself takes it on Windows only.

#[path = "../src/digest.rs"]
mod digest;

use handoff_packet::init_plan::{InitPlan, PlanOptions, apply_conversion, plan, plan_with_options};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

const PRESENT: &str = include_str!("../../../recipes/project-agent-kit/central/scripts/mir.sh");
const EARLIER: &str = include_str!("fixtures/kit-record/account-wrapper-1.sh");
const CENTRAL: &str =
    include_str!("../../../recipes/project-agent-kit/central/harness/project-hooks.json");
const FORM5: &str = include_str!("fixtures/kit-record/form5.json");
const WRAPPER: &str = "scripts/mir.sh";
const ATTRIBUTES: &str = ".gitattributes";
const RULE: &str = "scripts/mir.sh text eol=lf\n";

fn write(root: &Path, path: &str, text: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

/// A project that has its declaration, and with `kit` also the record of the Kit.
fn project(kit: bool, wrapper: Option<&str>) -> (TempDir, PathBuf) {
    let tree = tempfile::tempdir().unwrap();
    let target = tree.path().canonicalize().unwrap().join("target");
    write(&target, ".git/keep", "");
    write(&target, ".gitignore", ".mir/\n");
    write(&target, "harness/project-hooks.json", CENTRAL);
    if kit {
        write(&target, "harness/project-agent-kit.json", FORM5);
    }
    if let Some(wrapper) = wrapper {
        write(&target, WRAPPER, wrapper);
    }
    (tree, target)
}

fn on_windows(target: &Path) -> InitPlan {
    let options = PlanOptions {
        wrapper_for_windows: true,
        ..PlanOptions::default()
    };
    plan_with_options(target, None, &options)
}

fn found(plan: &InitPlan) -> (Value, Vec<String>) {
    let conversion = serde_json::to_value(plan.conversion().unwrap()).unwrap();
    let operations = conversion["operations"].as_array().unwrap().iter();
    let lines = operations
        .map(|operation| format!("{} {}", operation["op"], operation["path"]).replace('"', ""))
        .collect();
    (conversion, lines)
}

fn check(target: &Path, wanted: &[&str]) {
    // Without the step no plan sees a difference, so the project keeps its jobs and its receipt.
    let (usual, _) = found(&plan(target, None));
    assert_eq!(usual["state"], "converted", "{usual}");
    let (_, lines) = found(&on_windows(target));
    assert_eq!(lines, wanted);
}

#[test]
fn a_wrapper_of_the_account_is_renewed_with_its_line_ends() {
    let crlf = PRESENT.replace('\n', "\r\n");
    let earlier_crlf = EARLIER.replace('\n', "\r\n");
    let clones = [EARLIER, &earlier_crlf, &crlf];
    for (kit, wrapper) in [false, true]
        .into_iter()
        .flat_map(|kit| clones.map(|wrapper| (kit, wrapper)))
    {
        let (_tree, target) = project(kit, Some(wrapper));
        if wrapper.contains('\r') && kit && !cfg!(windows) {
            // Elsewhere nothing but a change of the project puts CR LF there.
            let (usual, _) = found(&plan(&target, None));
            assert_eq!(usual["refusals"][0]["code"], "copy-changed");
            continue;
        }
        check(&target, &["write scripts/mir.sh", "write .gitattributes"]);
        let plan = on_windows(&target);
        assert_eq!(
            apply_conversion(&target, plan.conversion().unwrap()).unwrap(),
            2
        );
        assert_eq!(fs::read_to_string(target.join(WRAPPER)).unwrap(), PRESENT);
        assert_eq!(fs::read_to_string(target.join(ATTRIBUTES)).unwrap(), RULE);
        check(&target, &[]);
    }
}

#[test]
fn another_script_and_a_project_without_one_are_left_alone() {
    for wrapper in [None, Some("#!/bin/sh\necho own\n")] {
        let (_tree, target) = project(false, wrapper);
        check(&target, &[]);
    }
}

#[test]
fn the_rule_is_added_behind_what_the_project_has() {
    for (before, after) in [
        ("*.png binary\n", format!("*.png binary\n{RULE}")),
        ("* text=auto", format!("* text=auto\n{RULE}")),
        ("*.cmd eol=crlf\r\n", format!("*.cmd eol=crlf\r\n{RULE}")),
    ] {
        let (_tree, target) = project(false, Some(PRESENT));
        write(&target, ATTRIBUTES, before);
        check(&target, &["write .gitattributes"]);
        let plan = on_windows(&target);
        apply_conversion(&target, plan.conversion().unwrap()).unwrap();
        assert_eq!(fs::read_to_string(target.join(ATTRIBUTES)).unwrap(), after);
        check(&target, &[]);
    }
}

#[test]
fn a_rule_of_the_project_for_the_wrapper_stays() {
    let note = json!([{"kind": "wrapper-line-ends", "path": ATTRIBUTES}]);
    for (file, rule, notes) in [
        (ATTRIBUTES, "* text=auto eol=lf\n", json!([])),
        (ATTRIBUTES, "* -text\n", json!([])),
        ("scripts/.gitattributes", "*.sh eol=lf\n", json!([])),
        (ATTRIBUTES, "*.sh text eol=crlf\n", note.clone()),
        ("scripts/.gitattributes", "mir.sh eol=crlf\n", note),
    ] {
        let (_tree, target) = project(false, Some(PRESENT));
        write(&target, file, rule);
        check(&target, &[]);
        assert_eq!(found(&on_windows(&target)).0["notes"], notes, "{rule}");
        assert_eq!(fs::read_to_string(target.join(file)).unwrap(), rule);
    }
}

#[test]
fn the_release_says_which_texts_are_present() {
    let copies: Value = serde_json::from_str(include_str!("../data/present-copies.json")).unwrap();
    assert_eq!(copies["schema"], "mir.present-copies@1");
    let files = copies["files"].as_object().unwrap();
    assert_eq!(files.keys().collect::<Vec<_>>(), [WRAPPER]);
    let listed = files[WRAPPER].as_array().unwrap();
    // The first text is the one that this release writes, and it runs everywhere.
    assert_eq!(listed[0]["sha256"], digest::sha256(PRESENT.as_bytes()));
    assert_eq!(listed[0]["systems"], json!(["linux", "macos", "windows"]));
    assert_eq!(listed[1]["sha256"], digest::sha256(EARLIER.as_bytes()));
    assert_eq!(listed[1]["systems"], json!(["linux", "macos"]));
    for copy in listed {
        assert!(copy["reason"].as_str().unwrap().ends_with('.'));
        let row = format!("{WRAPPER}\t{}\n", copy["sha256"].as_str().unwrap());
        assert!(include_str!("../data/kit-digests.tsv").contains(&row));
    }
}
