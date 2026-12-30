#[path = "support/line_ends.rs"]
mod line_ends;
use handoff_packet::mir_core::memory::{external_store::*, store};
use serde_json::Value;
use std::{fs, process::Command};

#[test]
fn crlf_pull_console_matches_the_text_of_python() {
    let fixture: Value = serde_json::from_str(include_str!("fixtures/y-e8-crlf.json")).unwrap();
    let pull = &fixture["pull"];
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    fs::create_dir(root.join("notes")).unwrap();
    // Preserve the CRLF bytes even on macOS; text-mode writes hide this regression.
    fs::write(root.join("notes/0.md"), pull["body"].as_str().unwrap()).unwrap();
    fs::write(
        root.join("harness_a.toml"),
        pull["config"].as_str().unwrap(),
    )
    .unwrap();
    let c = store::connect(
        &root.join("memory.db"),
        store::ConnectOptions {
            timeout: None,
            vec_loading: store::VecLoading::Bundled,
        },
    )
    .unwrap();
    store::apply_migrations(&c.conn).unwrap();
    let clock = || "2026-11-15T00:00:00Z".into();
    let es = ExternalStore::new(&c, &clock).unwrap();
    let aid = es
        .register(&Registration {
            slug: "notes".into(),
            root_path: root.join("notes").to_str().unwrap().into(),
            mode: "indexed".into(),
            owner: "synthetic".into(),
            glob_include: vec![],
            glob_exclude: vec![],
            historical_glob: vec![],
            chunk_size: 800,
            chunk_overlap: 100,
        })
        .unwrap();
    es.scan(aid, None).unwrap();
    drop(c);
    let out = Command::new(env!("CARGO_BIN_EXE_mir"))
        .args(["context", "pull", "apple", "--db", "memory.db", "--k", "1"])
        .current_dir(&root)
        .env_clear()
        .env("TMPDIR", &root)
        .envs(
            ["SystemRoot", "WINDIR", "HOME", "MIR_HUB_DB_PATH"]
                .into_iter()
                .filter_map(|key| std::env::var_os(key).map(|value| (key, value))),
        )
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let key = if cfg!(windows) {
        "stdout_windows"
    } else {
        "stdout"
    };
    let expected = line_ends::lf(pull[key].as_str().unwrap());
    assert_eq!(String::from_utf8_lossy(&out.stdout), expected);
    assert!(out.stderr.is_empty(), "{out:?}");
}

/// The limit of an answer counts the indentation of each line, so a passage of many short lines can
/// be over it and still have fewer bytes than are left.
#[test]
fn many_short_lines_at_the_limit_of_an_answer_end_no_pull() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    fs::create_dir(root.join("notes")).unwrap();
    for note in 0..8 {
        let lines = (0..99).map(|line| format!("{note}-{line:02}xy\n"));
        let text = format!("apple\n{}", lines.collect::<String>());
        fs::write(root.join(format!("notes/{note}.md")), text).unwrap();
    }
    let config = "[[memory.external_archives]]\nslug = \"notes\"\nroot = \"notes\"\n";
    fs::write(root.join("harness_a.toml"), config).unwrap();
    let c = store::connect(&root.join("memory.db"), None).unwrap();
    store::apply_migrations(&c.conn).unwrap();
    drop(c);
    let mir = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_mir"))
            .args(args)
            .args(["--db", "memory.db"])
            .current_dir(&root)
            .env("TMPDIR", &root)
            .env("HOME", &root)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(0), "{args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    mir(&["context", "sync"]);
    let answer = mir(&["context", "pull", "apple"]);
    // Six passages fit, and the seventh is the last one.
    assert_eq!(answer.matches("[chunk] ").count(), 7, "{answer}");
    let end = answer.trim_end();
    assert!(end.ends_with("\u{2026}[truncated]"), "{answer}");
}
