//! The invented project of `fixtures/ontology/console.json`, committed with a fixed name and time.
// Each integration test includes only the helpers it needs.
#![allow(dead_code)]
use serde_json::Value;
use std::{fs, path::Path, process::Command};

pub const CONTRACT: &str = "plugins/mir-core/skills/ontology/references/common-contract.json";

pub fn checkout() -> &'static Path {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
}

pub fn fixture() -> Value {
    serde_json::from_str(include_str!("../fixtures/ontology/console.json")).unwrap()
}

/// A program that finds nothing of this account: no home, no Git settings, no memory server.
pub fn program(name: &str, folder: &Path) -> Command {
    let mut command = Command::new(name);
    command
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env("HOME", folder)
        .env("MIR_KNOWLEDGE_SUPPLY_CONFIG", checkout().join("none.json"))
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .current_dir(folder);
    command
}

/// Writes the files; null removes one.
pub fn write(root: &Path, files: &Value) {
    for (name, text) in files.as_object().into_iter().flatten() {
        let at = root.join(name);
        match text.as_str() {
            Some(text) => {
                fs::create_dir_all(at.parent().unwrap()).unwrap();
                fs::write(at, text).unwrap();
            }
            None => fs::remove_file(at).unwrap(),
        }
    }
}

pub fn commit(root: &Path) {
    let who = ["AUTHOR", "COMMITTER"].map(|who| {
        [
            ("NAME", "k"),
            ("EMAIL", "k@example.com"),
            ("DATE", "2026-01-01T00:00:00Z"),
        ]
        .map(|(what, value)| (format!("GIT_{who}_{what}"), value))
    });
    for argv in [
        ["init", "-q", "-b", "main"].as_slice(),
        &["add", "-A"],
        &["commit", "-qm", "kettle"],
    ] {
        let mut git = program("git", root);
        // Else Git tidies up in the background after a commit, and a test sees its lock come and go.
        git.args(["-c", "maintenance.auto=false"]).args(argv);
        git.envs(who.concat());
        assert!(git.status().unwrap().success(), "{argv:?}");
    }
}

/// The invented project of the case file.
pub fn project() -> tempfile::TempDir {
    let folder = tempfile::tempdir().unwrap();
    write(folder.path(), &fixture()["files"]);
    commit(folder.path());
    folder
}
