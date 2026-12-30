#[path = "../src/digest.rs"]
mod digest;
#[path = "support/entries.rs"]
mod entries;
use handoff_packet::project_path::canonical;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    path::Path,
    process::{Command, Output},
};
fn scratch() -> tempfile::TempDir {
    tempfile::tempdir_in(canonical(&std::env::temp_dir()).unwrap()).unwrap()
}
const S: &str = ".claude/skills/demo-code-review/SKILL.md";
const A: &str = ".claude/agents/demo-code-reviewer.md";
const SO: &str = ".agents/skills/demo-code-review/SKILL.md";
const AO: &str = ".codex/agents/demo-code-reviewer.toml";
const SKILL: &str =
    "---\nname: demo-code-review\ndescription: Review evidence\n---\n\nSynthetic skill.\n";
const AGENT: &str = "---\nname: demo-code-reviewer\ndescription: Review evidence\ntools: Read, Glob, Grep\ndisallowedTools: Write, Edit\n---\n\nSynthetic reviewer.\n";
fn put(root: &Path, path: &str, text: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}
fn read(root: &Path, path: &str) -> String {
    fs::read_to_string(root.join(path)).unwrap()
}
fn save(root: &Path, mut v: Value) {
    v.as_object_mut().unwrap().remove("digest");
    v.sort_all_objects();
    v["digest"] = json!(sha(serde_json::to_string(&v).unwrap().as_bytes()));
    put(root, "config/mir-derivatives.json", &v.to_string());
}
fn sha(bytes: &[u8]) -> String {
    digest::sha256(bytes)
}
fn fixture(root_entry: bool) -> tempfile::TempDir {
    let root = scratch();
    put(root.path(), S, SKILL);
    put(root.path(), A, AGENT);
    let (mut canonical, mut generated) = (vec![S, A], vec![SO, AO]);
    if root_entry {
        put(root.path(), "CLAUDE.md", "# Synthetic CLAUDE.md\n");
        canonical.insert(0, "CLAUDE.md");
        generated.insert(0, "AGENTS.md");
    }
    put(root.path(), "harness/project-agent-kit.json", &json!({"schema_version":5,"project_slug":"demo","generation":{"canonical":canonical,"generated":generated}}).to_string());
    save(
        root.path(),
        json!({"schema":"mir.derivatives@1","repository":"demo","renderer_contract":1,"derivatives":{"only":if root_entry {"reviewer-and-entrypoint"} else {"reviewer"}}}),
    );
    root
}
fn run(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_mir"))
        .args([
            "generate-derivatives",
            "--project-root",
            root.to_str().unwrap(),
            "--composition",
        ])
        .args(args)
        .output()
        .unwrap()
}
fn ok(out: Output) {
    assert!(out.status.success(), "{out:?}");
}
fn snapshot(root: &Path) -> BTreeMap<String, Vec<u8>> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        for e in fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                walk(root, &p, out);
            } else if !p.is_symlink() {
                out.insert(
                    p.strip_prefix(root)
                        .unwrap()
                        .to_str()
                        .unwrap()
                        .replace('\\', "/"),
                    fs::read(p).unwrap(),
                );
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}
fn refused(root: &Path, code: i32, needle: &str) {
    let before = snapshot(root);
    let out = run(root, &[]);
    assert_eq!(out.status.code(), Some(code), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains(needle),
        "{out:?}"
    );
    assert_eq!(snapshot(root), before);
}
#[test]
fn inventories_and_literal_bytes() {
    for entry in [false, true] {
        for metadata in [
            "",
            "model: central\neffort: high\n",
            "effort: high\n",
            "model: central\n",
        ] {
            let root = fixture(entry);
            let source = AGENT.replacen("---\n\n", &format!("{metadata}---\n\n"), 1);
            put(root.path(), A, &source);
            let out = scratch();
            ok(run(
                root.path(),
                &["--output-root", out.path().to_str().unwrap()],
            ));
            assert_eq!(snapshot(out.path()).len(), if entry { 3 } else { 2 });
            assert_eq!(
                read(out.path(), SO),
                format!("{SKILL}\n<!-- GENERATED from {S}; do not edit. -->\n")
            );
            assert_eq!(
                read(out.path(), AO),
                format!(
                    "# Generated from {A}\n# Source SHA-256: {}\nname = \"demo-code-reviewer\"\ndescription = \"Review evidence\"\nsandbox_mode = \"read-only\"\ndeveloper_instructions = \"Synthetic reviewer.\"\n",
                    sha(source.as_bytes())
                )
            );
            if entry {
                assert_eq!(
                    read(out.path(), "AGENTS.md"),
                    "<!-- GENERATED from CLAUDE.md; do not edit. -->\n# Synthetic CLAUDE.md\n"
                );
            }
        }
    }
}
#[test]
fn identity_and_inventory_refusals() {
    for case in 0..10 {
        let root = fixture(false);
        let path = "harness/project-agent-kit.json";
        let mut v: Value = serde_json::from_str(&read(root.path(), path)).unwrap();
        match case {
            0 => {
                fs::remove_file(root.path().join(path)).unwrap();
            }
            1 => v["schema_version"] = json!(4),
            2 => v["project_slug"] = json!("other"),
            3 => v["generation"]["canonical"] = json!([A, S]),
            4 => v["generation"]["generated"] = json!([AO, SO]),
            5 => v["generation"]["canonical"] = json!([S]),
            6 => v["generation"]["generated"] = json!([SO, AO, "extra"]),
            7 => put(
                root.path(),
                ".mir/repo-profile.toml",
                "[repo]\nslug = \"other\"\n",
            ),
            8 => put(root.path(), ".mir/repo-profile.toml", "malformed ["),
            _ => {
                save(
                    root.path(),
                    json!({"schema":"mir.derivatives@1","repository":"../demo","renderer_contract":1,"derivatives":{"only":"reviewer"}}),
                );
            }
        }
        if case != 0 {
            put(root.path(), path, &v.to_string());
        }
        refused(root.path(), 1, "");
    }
    let root = fixture(false);
    put(
        root.path(),
        ".mir/repo-profile.toml",
        "[repo]\nslug = \"demo\"\n",
    );
    ok(run(root.path(), &[]));
}
#[test]
fn strict_sources() {
    for (path, source) in [(S, SKILL), (A, AGENT)] {
        let mut cases = vec![
            source.replace("name: demo", "name: other"),
            source.replace("description: Review evidence\n", ""),
            source.replace("description: Review evidence", "description:"),
            source.replace("description: Review evidence", "description: [bad]"),
            source.replace(
                "description: Review evidence",
                "description: Review evidence\ndescription: duplicate",
            ),
            source.replace(
                "description: Review evidence",
                "description: Review evidence\nunknown: value",
            ),
            source.replace('\n', "\r\n"),
            source.replacen("---\n", "", 1),
            source
                .split("---\n")
                .take(2)
                .collect::<Vec<_>>()
                .join("---\n"),
            source
                .replace("Synthetic skill.", "")
                .replace("Synthetic reviewer.", ""),
        ];
        if path == S {
            cases.push(source.replace("description:", "model: central\ndescription:"));
        } else {
            cases.push(source.replace("description:", "model: \ndescription:"));
            cases.push(source.replace("description:", "effort: high\neffort: low\ndescription:"));
        }
        for bad in cases {
            let root = fixture(false);
            put(root.path(), path, &bad);
            refused(root.path(), 1, path);
        }
    }
    for (old, new) in [
        ("Read, Glob, Grep", "Read, Bash"),
        ("Write, Edit", "Write"),
        ("Read, Glob, Grep", "Read,Glob,Grep"),
    ] {
        let root = fixture(false);
        put(root.path(), A, &AGENT.replace(old, new));
        refused(root.path(), 1, "read-only");
    }
}
#[test]
fn toml_round_trip() {
    let root = fixture(false);
    let body = "quotes \"\"\" and ''' and \\path\nline ends \\\n\u{e9}\u{1f680}\n  interior  \n";
    put(
        root.path(),
        A,
        &AGENT
            .replace("Review evidence", "'Quoted \"description\" \\path'")
            .replace("Synthetic reviewer.\n", body),
    );
    ok(run(root.path(), &[]));
    let table: BTreeMap<String, String> = toml::from_str(&read(root.path(), AO)).unwrap();
    assert_eq!(
        table,
        BTreeMap::from([
            ("name".into(), "demo-code-reviewer".into()),
            ("description".into(), "Quoted \"description\" \\path".into()),
            ("sandbox_mode".into(), "read-only".into()),
            (
                "developer_instructions".into(),
                body.trim_end_matches('\n').into()
            )
        ])
    );
}
#[test]
fn checks_all_sources_and_outputs() {
    for entry in [false, true] {
        let paths = if entry {
            vec![S, A, "CLAUDE.md", SO, AO, "AGENTS.md"]
        } else {
            vec![S, A, SO, AO]
        };
        for path in paths {
            let root = fixture(entry);
            ok(run(root.path(), &[]));
            put(
                root.path(),
                path,
                &format!("{}\nDrift\n", read(root.path(), path)),
            );
            let before = snapshot(root.path());
            let out = run(root.path(), &["--check"]);
            assert_eq!(out.status.code(), Some(1), "{out:?}");
            assert_eq!(snapshot(root.path()), before);
        }
    }
    let root = fixture(true);
    ok(run(root.path(), &[]));
    for path in [SO, AO, "AGENTS.md"] {
        fs::remove_file(root.path().join(path)).unwrap();
    }
    let out = run(root.path(), &["--check"]);
    for path in [SO, AO, "AGENTS.md"] {
        assert!(
            String::from_utf8_lossy(&out.stdout).contains(path),
            "{out:?}"
        );
    }
}
#[test]
fn staged_check_and_invocations() {
    let root = fixture(true);
    let out = scratch();
    let args = ["--output-root", out.path().to_str().unwrap()];
    let before = snapshot(root.path());
    ok(run(root.path(), &args));
    assert_eq!(snapshot(root.path()), before);
    ok(run(root.path(), &[args[0], args[1], "--check"]));
    for missing in [false, true] {
        if missing {
            fs::remove_file(out.path().join(SO)).unwrap();
        } else {
            put(out.path(), SO, "drift");
        }
        let before = snapshot(out.path());
        let result = run(root.path(), &[args[0], args[1], "--check"]);
        assert_eq!(result.status.code(), Some(1), "{result:?}");
        assert_eq!(snapshot(out.path()), before);
    }
    assert_eq!(
        run(root.path(), &["--skill-profile", "full"]).status.code(),
        Some(2)
    );
}
#[test]
fn preserves_authored_siblings_and_mtimes() {
    let root = fixture(false);
    for path in [
        ".agents/skills/demo-code-review/notes.txt",
        ".agents/skills/other/SKILL.md",
        ".codex/agents/other.toml",
        ".codex/hooks/x",
        ".codex-sync/manifest.json",
        ".codex/config.toml",
        "src/AGENTS.md",
        "AGENTS.md",
    ] {
        put(root.path(), path, "Authored\n");
    }
    let before = snapshot(root.path());
    ok(run(root.path(), &[]));
    for (p, b) in before {
        assert_eq!(fs::read(root.path().join(p)).unwrap(), b);
    }
    let times: Vec<_> = [SO, AO]
        .map(|p| {
            fs::metadata(root.path().join(p))
                .unwrap()
                .modified()
                .unwrap()
        })
        .into();
    ok(run(root.path(), &[]));
    ok(run(root.path(), &["--check"]));
    assert_eq!(
        times,
        [SO, AO].map(|p| fs::metadata(root.path().join(p))
            .unwrap()
            .modified()
            .unwrap())
    );
}
#[test]
fn unsafe_inputs_and_destinations_write_nothing() {
    for path in [
        S,
        A,
        "harness/project-agent-kit.json",
        SO,
        AO,
        ".agents/skills",
    ] {
        let root = fixture(false);
        let target = root.path().join(path);
        if target.exists() {
            fs::remove_file(&target).unwrap();
        }
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        entries::symlink("missing", target).unwrap();
        refused(root.path(), 3, "");
    }
    let root = fixture(true);
    fs::hard_link(root.path().join(A), root.path().join("AGENTS.md")).unwrap();
    refused(root.path(), 3, "aliases");
    let root = fixture(false);
    put(root.path(), AO, "authored");
    fs::hard_link(root.path().join(AO), root.path().join("alias")).unwrap();
    refused(root.path(), 3, "hard link");
}

#[test]
fn bounded_regular_utf8_sources() {
    for path in [
        S,
        A,
        "harness/project-agent-kit.json",
        ".mir/repo-profile.toml",
    ] {
        for case in ["utf8", "large", "directory", "link"] {
            let root = fixture(false);
            put(root.path(), path, "placeholder");
            let p = root.path().join(path);
            let code = match case {
                "utf8" => {
                    fs::write(p, [255]).unwrap();
                    1
                }
                "large" => {
                    fs::write(p, vec![b'x'; 1024 * 1024 + 1]).unwrap();
                    3
                }
                "directory" => {
                    fs::remove_file(&p).unwrap();
                    fs::create_dir(p).unwrap();
                    1
                }
                _ => {
                    fs::remove_file(&p).unwrap();
                    entries::symlink("missing", p).unwrap();
                    3
                }
            };
            refused(root.path(), code, "");
        }
    }
}
