//! Yoke's texts leave the use of sub-agents to the Main: no Profile list or rule staffs a task.
#![forbid(unsafe_code)]
use std::{
    fs,
    path::{Path, PathBuf},
};

/// The words that staffed tasks before.
const STAFFING: [&str; 6] = [
    "delegation_required_tasks",
    "delegation_recommended_tasks",
    "main_direct_tasks",
    "sub-agents own",
    "Route by repository type",
    "Codex executes",
];

fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}
fn files(path: PathBuf, found: &mut Vec<PathBuf>) {
    if path.is_dir() {
        for entry in fs::read_dir(path).unwrap() {
            files(entry.unwrap().path(), found);
        }
    } else {
        found.push(path);
    }
}

#[test]
fn no_delivered_text_staffs_a_task() {
    let mut texts = vec![];
    for name in [
        ".claude/agents",
        ".claude/commands",
        ".mir/repo-profile.toml",
        "docs/operations",
        "docs/patterns",
        "docs/templates",
        "examples",
        "global-rules",
        "plugins",
        "recipes",
        "reference-templates",
        "starter",
        "templates",
    ] {
        files(repository().join(name), &mut texts);
    }
    let staffing: Vec<_> = texts
        .iter()
        .filter(|path| {
            let text = String::from_utf8_lossy(&fs::read(path).unwrap()).into_owned();
            STAFFING.iter().any(|words| text.contains(words))
        })
        .collect();
    assert!(staffing.is_empty(), "{staffing:#?}");
}

#[test]
fn the_shipped_profiles_name_a_backend_and_no_tasks() {
    for name in [
        "docs/templates/repo-profile.template.toml",
        ".mir/repo-profile.toml",
    ] {
        let text = fs::read_to_string(repository().join(name)).unwrap();
        let profile: toml::Value = toml::from_str(&text).unwrap();
        let fields: Vec<_> = profile["execution"].as_table().unwrap().keys().collect();
        assert_eq!(
            fields,
            [
                "delegated_execution_contract",
                "codex_allowed_modes",
                "codex_blocked_modes",
                "review_scope",
                "tdd_scope",
                "non_code_profile",
            ],
            "{name}"
        );
    }
}

#[test]
fn both_global_rule_files_let_the_main_choose() {
    let rules = |name: &str| {
        let text = fs::read_to_string(repository().join("global-rules").join(name)).unwrap();
        text[text.find("## Think Before Coding").unwrap()..].to_owned()
    };
    let (claude, codex) = (rules("CLAUDE.global.md"), rules("AGENTS.global.md"));
    assert!(claude.contains("It works directly, or delegates when"));
    // The files mirror each other; only the Codex copy names its native tool.
    let native = " A Codex Main uses native `spawn_agent`.";
    assert_eq!(codex.matches(native).count(), 1);
    assert_eq!(codex.replace(native, ""), claude);
}
