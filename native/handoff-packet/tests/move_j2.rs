#![cfg(unix)]
#![forbid(unsafe_code)]
#[path = "support/console_captures.rs"]
mod console_captures;
#[path = "support/executable.rs"]
mod executable;
#[allow(dead_code)]
#[path = "support/external_replay.rs"]
mod external_replay;
#[path = "move_j2/package.rs"]
mod package;
#[path = "support/shared_program.rs"]
mod shared_program;

use package::*;
use std::{fs, os::unix::fs::symlink};

#[test]
fn wrapper_rejects_shadow_success() {
    let p = Package::new();
    let help = &p.a["cases"]["memory.--help"];
    let query = &p.a["cases"]["query.default"];
    p.setup(&p.home, &query["setup"]);
    let probe = || {
        let h = p.run(&p.home, help);
        let q = p.run(&p.home, query);
        let accepted = h == expected(help) && q == expected(query);
        (accepted, h, q)
    };
    p.stage();
    assert!(probe().0);
    fs::remove_file(&p.mir).unwrap();
    let stdout = help["stdout"].as_str().unwrap().replace('\'', "'\\''");
    let refusal = p.j2["shadow"][2].as_str().unwrap();
    let script = format!(
        "#!/bin/sh\nif [ \"$*\" = 'memory --help' ]; then printf '%s' '{stdout}'; exit 0; fi\nprintf '%s' '{refusal}' >&2\nexit 1\n"
    );
    executable::write(&p.mir, script).unwrap();
    mode(&p.mir, 0o755);
    let (accepted, h, q) = probe();
    assert_eq!(h, expected(help));
    assert_eq!(q, p.j2["shadow"]);
    assert!(!accepted, "help-only probe accepted shadow console: {q}");
}

#[test]
fn resolver_refusals_and_removed_cwd() {
    let p = Package::new();
    let query = &p.a["cases"]["query.default"];
    let refuse = || assert_eq!(p.run(&p.home, query), p.j2["refusal"]);
    refuse();
    symlink(&p.poison, &p.mir).unwrap();
    refuse();
    fs::remove_file(&p.mir).unwrap();
    fs::create_dir(&p.mir).unwrap();
    refuse();
    fs::remove_dir(&p.mir).unwrap();
    p.stage();
    mode(&p.mir, 0o644);
    refuse();
    mode(&p.mir, 0o755);
    // A regular executable behind a linked bin directory is also outside the contract.
    let bin = p.mir.parent().unwrap();
    let real = p.home.join("real-bin");
    fs::rename(bin, &real).unwrap();
    symlink(&real, bin).unwrap();
    refuse();
    fs::remove_file(bin).unwrap();
    fs::rename(real, bin).unwrap();

    let cwd = p.home.join("removed");
    fs::create_dir(&cwd).unwrap();
    let mut cmd = p.command(&cwd);
    fs::remove_dir(&cwd).unwrap();
    let err = cmd.args(["query", "apple"]).output().unwrap_err();
    assert_eq!(err.raw_os_error(), Some(libc::ENOENT));
}

#[test]
fn isolated_memory_matrix() {
    let p = Package::new();
    p.stage();
    assert_eq!(p.a["cases"].as_object().unwrap().len(), 121);
    for data in [&p.a, &p.j2] {
        for (name, case) in data["cases"].as_object().unwrap() {
            p.replay(name, case);
        }
    }
    p.verify();
}

#[test]
fn nested_default_ignores_ancestor() {
    let p = Package::new();
    p.stage();
    let cases = &p.a["cases"];
    let parent = p.home.join("parent");
    p.setup(&parent, &cases["query.marker"]["setup"]);
    fs::create_dir_all(parent.join("one/two/.mir")).unwrap();
    let before = inventory(&parent);
    p.replay("parent/one/two", &cases["query.no-default"]);
    assert!(before == inventory(&parent));
    let mut local = cases["query.default"].clone();
    local["setup"]["seed"] = false.into();
    local["stdout"] = cases["query.empty"]["stdout"].clone();
    p.replay("parent/one/two", &local);
    let mut after = inventory(&parent);
    assert!(
        after
            .remove(&parent.join("one/two/.mir/memory.db"))
            .is_some()
    );
    assert!(before == after);
}
