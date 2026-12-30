#[path = "../src/digest.rs"]
mod digest;

use handoff_packet::project_path::canonical;
use serde_json::json;
use std::{collections::BTreeMap, fs, path::Path, process::Command};

fn put(root: &Path, path: &str, text: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn record(root: &Path, skills: bool) {
    let mut value = json!({
        "schema":"mir.derivatives@1", "repository":"demo", "renderer_contract":1,
        "derivatives":{"agents":{"instructions":"full-body"}, "preserve":[],
            "permissions":{"mode":"frozen","keys":[],"digest":digest::sha256(b"")}}
    });
    if skills {
        value["derivatives"]["skills"] = json!({"delivery":"file-copy","profiles":"both",
            "sources":[".claude/skills/sample/SKILL.md"]});
    }
    value["digest"] = json!(digest::sha256(value.to_string().as_bytes()));
    put(root, "config/mir-derivatives.json", &value.to_string());
}

fn project(composition: bool) -> tempfile::TempDir {
    let root = tempfile::tempdir_in(canonical(&std::env::temp_dir()).unwrap()).unwrap();
    put(root.path(), "CLAUDE.md", "# Contract\nKeep scope.\n");
    put(
        root.path(),
        ".mir/repo-profile.toml",
        "[repo]\nslug = \"demo\"\n",
    );
    if composition {
        put(root.path(), ".codex/config.toml", "");
        record(root.path(), false);
    }
    root
}

fn run(root: &Path, composition: bool, args: &[&str]) -> std::process::Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_mir"));
    cmd.args(["generate-derivatives", "--project-root"])
        .arg(root);
    if composition {
        cmd.arg("--composition");
    }
    cmd.args(args).output().unwrap()
}

fn ok(root: &Path, composition: bool) {
    let result = run(root, composition, &[]);
    assert!(result.status.success(), "{result:?}");
}

fn role(root: &Path, name: &str, metadata: &str, body: &str) {
    put(
        root,
        &format!(".claude/agents/{name}.md"),
        &format!("---\nname: {name}\ndescription: Sample role\n{metadata}---\n{body}"),
    );
}

fn mirror(root: &Path, name: &str) -> toml::Value {
    toml::from_str(&fs::read_to_string(root.join(format!(".codex/agents/{name}.toml"))).unwrap())
        .unwrap()
}

fn tree(root: &Path) -> BTreeMap<std::path::PathBuf, Vec<u8>> {
    fn walk(root: &Path, dir: &Path, result: &mut BTreeMap<std::path::PathBuf, Vec<u8>>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(root, &path, result);
            } else {
                result.insert(
                    path.strip_prefix(root).unwrap().to_owned(),
                    fs::read(path).unwrap(),
                );
            }
        }
    }
    let mut result = BTreeMap::new();
    walk(root, root, &mut result);
    result
}

fn unsupported_frontmatter_is_dropped(c: bool) {
    let root = project(c);
    role(
        root.path(),
        "sample",
        "unknown: hidden\nx-private: hidden\ncodex_model: bad\\q\n",
        "Body.\n",
    );
    ok(root.path(), c);
    let value = mirror(root.path(), "sample");
    let keys = value.as_table().unwrap();
    assert_eq!(keys.len(), 3);
    assert!(
        keys.contains_key("name")
            && keys.contains_key("description")
            && keys.contains_key("developer_instructions")
    );
}

fn non_role_markdown_has_no_mirror_or_manifest_entry(c: bool) {
    let root = project(c);
    put(root.path(), ".claude/agents/README.md", "# Role sources\n");
    ok(root.path(), c);
    assert!(!root.path().join(".codex/agents/readme.toml").exists());
    let manifest: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(root.path().join(".codex-sync/manifest.json")).unwrap(),
    )
    .unwrap();
    assert!(
        manifest["mappings"]
            .as_array()
            .unwrap()
            .iter()
            .all(|m| !m["source"].as_str().unwrap().contains("README.md"))
    );
}

fn read_only_sandbox_uses_exact_denied_tools(c: bool) {
    let root = project(c);
    for (name, tools) in [
        ("unusual", "Edit, Bash, Write"),
        ("reviewer", ""),
        ("similar", "Writer, NotebookEdit"),
    ] {
        role(
            root.path(),
            name,
            &format!("disallowedTools: {tools}\n"),
            "Body.\n",
        );
    }
    ok(root.path(), c);
    assert_eq!(
        mirror(root.path(), "unusual")["sandbox_mode"].as_str(),
        Some("read-only")
    );
    for name in ["reviewer", "similar"] {
        assert!(mirror(root.path(), name).get("sandbox_mode").is_none());
    }
}

fn backend_metadata_corpus_remains_valid_toml(c: bool) {
    let root = project(c);
    for (i, field) in [
        "backend",
        "model",
        "effort",
        "model_reasoning_effort",
        "claude_model",
        "codex_model",
        "codex_model_reasoning_effort",
    ]
    .iter()
    .enumerate()
    {
        role(
            root.path(),
            &format!("sample-{i}"),
            &format!("{field}: bad\\q\n"),
            "Body.\n",
        );
    }
    ok(root.path(), c);
    for i in 0..7 {
        assert_eq!(
            mirror(root.path(), &format!("sample-{i}"))["name"].as_str(),
            Some(format!("sample-{i}").as_str())
        );
    }
}

#[test]
fn full_body_keeps_every_role_section() {
    let root = project(true);
    let body = "Intro.\n\n## First\nOne.\n\n## Second\nTwo.\n\n## Third\nThree.\n";
    role(root.path(), "main-orchestrator", "", body);
    ok(root.path(), true);
    assert!(
        mirror(root.path(), "main-orchestrator")["developer_instructions"]
            .as_str()
            .unwrap()
            .contains(body)
    );
}

fn check_with_output_root_is_usage_refusal(c: bool) {
    let root = project(c);
    let output = tempfile::tempdir_in(canonical(&std::env::temp_dir()).unwrap()).unwrap();
    let before = tree(root.path());
    let result = run(
        root.path(),
        c,
        &["--check", "--output-root", output.path().to_str().unwrap()],
    );
    assert_eq!(result.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&result.stderr).contains("usage:"));
    assert_eq!(tree(root.path()), before);
    assert!(tree(output.path()).is_empty());
}

fn sources_without_memory_map_do_not_emit_manual_read(c: bool) {
    let root = project(c);
    role(root.path(), "sample", "", "Keep scope.\n");
    assert!(
        tree(root.path())
            .values()
            .all(|b| !String::from_utf8_lossy(b).contains("memory"))
    );
    ok(root.path(), c);
    for (path, bytes) in tree(root.path()) {
        if path == Path::new("AGENTS.md")
            || path.starts_with(".codex")
            || path.starts_with(".codex-sync")
        {
            let text = String::from_utf8_lossy(&bytes).to_lowercase();
            for name in ["memory-map", "memory_map", "memory map"] {
                assert!(!text.contains(name));
            }
        }
    }
}

#[test]
fn deselected_skill_is_pruned_and_missing_selected_source_refuses() {
    let root = project(true);
    put(
        root.path(),
        ".claude/skills/sample/SKILL.md",
        "# Sample\nKeep scope.\n",
    );
    record(root.path(), true);
    ok(root.path(), true);
    assert!(root.path().join(".agents/skills/sample/SKILL.md").exists());
    fs::create_dir_all(root.path().join(".claude/skills/_archive/sample")).unwrap();
    fs::rename(
        root.path().join(".claude/skills/sample/SKILL.md"),
        root.path().join(".claude/skills/_archive/sample/SKILL.md"),
    )
    .unwrap();
    let before = tree(root.path());
    assert!(!run(root.path(), true, &[]).status.success());
    assert_eq!(tree(root.path()), before);
    record(root.path(), false);
    ok(root.path(), true);
    assert!(!root.path().join(".agents/skills/sample/SKILL.md").exists());
}

mod native {
    #[test]
    fn unsupported_frontmatter_is_dropped() {
        super::unsupported_frontmatter_is_dropped(false);
    }
    #[test]
    fn non_role_markdown_has_no_mirror_or_manifest_entry() {
        super::non_role_markdown_has_no_mirror_or_manifest_entry(false);
    }
    #[test]
    fn read_only_sandbox_uses_exact_denied_tools() {
        super::read_only_sandbox_uses_exact_denied_tools(false);
    }
    #[test]
    fn backend_metadata_corpus_remains_valid_toml() {
        super::backend_metadata_corpus_remains_valid_toml(false);
    }
    #[test]
    fn check_with_output_root_is_usage_refusal() {
        super::check_with_output_root_is_usage_refusal(false);
    }
    #[test]
    fn sources_without_memory_map_do_not_emit_manual_read() {
        super::sources_without_memory_map_do_not_emit_manual_read(false);
    }
}

mod composition {
    #[test]
    fn unsupported_frontmatter_is_dropped() {
        super::unsupported_frontmatter_is_dropped(true);
    }
    #[test]
    fn non_role_markdown_has_no_mirror_or_manifest_entry() {
        super::non_role_markdown_has_no_mirror_or_manifest_entry(true);
    }
    #[test]
    fn read_only_sandbox_uses_exact_denied_tools() {
        super::read_only_sandbox_uses_exact_denied_tools(true);
    }
    #[test]
    fn backend_metadata_corpus_remains_valid_toml() {
        super::backend_metadata_corpus_remains_valid_toml(true);
    }
    #[test]
    fn check_with_output_root_is_usage_refusal() {
        super::check_with_output_root_is_usage_refusal(true);
    }
    #[test]
    fn sources_without_memory_map_do_not_emit_manual_read() {
        super::sources_without_memory_map_do_not_emit_manual_read(true);
    }
}
mod role_scalars {
    use super::*;
    fn round_trip(c: bool, scalar: &str, expected: &str) {
        let root = project(c);
        put(
            root.path(),
            ".claude/agents/sample.md",
            &format!("---\nname: sample\ndescription: {scalar}\n---\nBody.\n"),
        );
        ok(root.path(), c);
        let value = mirror(root.path(), "sample");
        assert_eq!(value["name"].as_str(), Some("sample"));
        assert_eq!(value["description"].as_str(), Some(expected));
    }
    fn refuses(c: bool, scalar: &str) {
        let root = project(c);
        role(root.path(), "sample", "", "Body.\n");
        ok(root.path(), c);
        put(
            root.path(),
            ".claude/agents/sample.md",
            &format!("---\nname: sample\ndescription: {scalar}\n---\nBody.\n"),
        );
        let before = tree(root.path());
        let result = run(root.path(), c, &[]);
        assert_eq!(result.status.code(), Some(2));
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(
            stderr.contains("sample.md") && stderr.contains("description"),
            "{stderr}"
        );
        assert_eq!(tree(root.path()), before);
    }
    #[test]
    fn rework_native_000() {
        round_trip(false, "alpha", "alpha");
    } // plain-0
    #[test]
    fn rework_native_001() {
        round_trip(false, "café 😀", "café 😀");
    } // plain-1
    #[test]
    fn rework_native_002() {
        round_trip(false, "a # b", "a");
    } // plain-2
    #[test]
    fn rework_native_003() {
        refuses(false, "a\u{9}b");
    } // plain-3
    #[test]
    fn rework_native_004() {
        round_trip(false, "alpha\u{a}  beta", "alpha beta");
    } // plain-4
    #[test]
    fn rework_native_005() {
        round_trip(false, "alpha\u{a}\u{a}  beta", "alpha\u{a}beta");
    } // plain-5
    #[test]
    fn rework_native_006() {
        refuses(false, "\u{a}  alpha");
    } // plain-6
    #[test]
    fn rework_native_007() {
        round_trip(false, "alpha\u{a}", "alpha");
    } // plain-7
    #[test]
    fn rework_native_008() {
        round_trip(false, "alpha\u{a}   \u{a}  beta", "alpha\u{a}beta");
    } // plain-8
    #[test]
    fn rework_native_009() {
        round_trip(false, "alpha  ", "alpha");
    } // plain-9
    #[test]
    fn rework_native_010() {
        round_trip(false, "alpha\u{a}    deeper\u{a}  end", "alpha deeper end");
    } // plain-10
    #[test]
    fn rework_native_011() {
        round_trip(false, "alpha\u{a}\u{a}", "alpha");
    } // plain-11
    #[test]
    fn rework_native_012() {
        round_trip(false, "'alpha'", "alpha");
    } // single-0
    #[test]
    fn rework_native_013() {
        round_trip(false, "'café 😀'", "café 😀");
    } // single-1
    #[test]
    fn rework_native_014() {
        round_trip(false, "'a # b'", "a # b");
    } // single-2
    #[test]
    fn rework_native_015() {
        round_trip(false, "'a\u{9}b'", "a\u{9}b");
    } // single-3
    #[test]
    fn rework_native_016() {
        round_trip(false, "'alpha\u{a}  beta'", "alpha beta");
    } // single-4
    #[test]
    fn rework_native_017() {
        round_trip(false, "'alpha\u{a}\u{a}  beta'", "alpha\u{a}beta");
    } // single-5
    #[test]
    fn rework_native_018() {
        round_trip(false, "'\u{a}  alpha'", " alpha");
    } // single-6
    #[test]
    fn rework_native_019() {
        round_trip(false, "'alpha\u{a}'", "alpha ");
    } // single-7
    #[test]
    fn rework_native_020() {
        round_trip(false, "'alpha\u{a}   \u{a}  beta'", "alpha\u{a}beta");
    } // single-8
    #[test]
    fn rework_native_021() {
        round_trip(false, "'alpha  '", "alpha  ");
    } // single-9
    #[test]
    fn rework_native_022() {
        round_trip(
            false,
            "'alpha\u{a}    deeper\u{a}  end'",
            "alpha deeper end",
        );
    } // single-10
    #[test]
    fn rework_native_023() {
        round_trip(false, "'alpha\u{a}\u{a}'", "alpha\u{a}");
    } // single-11
    #[test]
    fn rework_native_024() {
        round_trip(false, "\"alpha\"", "alpha");
    } // double-0
    #[test]
    fn rework_native_025() {
        round_trip(false, "\"café 😀\"", "café 😀");
    } // double-1
    #[test]
    fn rework_native_026() {
        round_trip(false, "\"a # b\"", "a # b");
    } // double-2
    #[test]
    fn rework_native_027() {
        round_trip(false, "\"a\u{9}b\"", "a\u{9}b");
    } // double-3
    #[test]
    fn rework_native_028() {
        round_trip(false, "\"alpha\u{a}  beta\"", "alpha beta");
    } // double-4
    #[test]
    fn rework_native_029() {
        round_trip(false, "\"alpha\u{a}\u{a}  beta\"", "alpha\u{a}beta");
    } // double-5
    #[test]
    fn rework_native_030() {
        round_trip(false, "\"\u{a}  alpha\"", " alpha");
    } // double-6
    #[test]
    fn rework_native_031() {
        round_trip(false, "\"alpha\u{a}\"", "alpha ");
    } // double-7
    #[test]
    fn rework_native_032() {
        round_trip(false, "\"alpha\u{a}   \u{a}  beta\"", "alpha\u{a}beta");
    } // double-8
    #[test]
    fn rework_native_033() {
        round_trip(false, "\"alpha  \"", "alpha  ");
    } // double-9
    #[test]
    fn rework_native_034() {
        round_trip(
            false,
            "\"alpha\u{a}    deeper\u{a}  end\"",
            "alpha deeper end",
        );
    } // double-10
    #[test]
    fn rework_native_035() {
        round_trip(false, "\"alpha\u{a}\u{a}\"", "alpha\u{a}");
    } // double-11
    #[test]
    fn rework_native_036() {
        round_trip(false, ">\u{a}  alpha", "alpha\u{a}");
    } // fold-0
    #[test]
    fn rework_native_037() {
        round_trip(false, ">\u{a}  café 😀", "café 😀\u{a}");
    } // fold-1
    #[test]
    fn rework_native_038() {
        round_trip(false, ">\u{a}  a # b", "a # b\u{a}");
    } // fold-2
    #[test]
    fn rework_native_039() {
        round_trip(false, ">\u{a}  a\u{9}b", "a\u{9}b\u{a}");
    } // fold-3
    #[test]
    fn rework_native_040() {
        round_trip(false, ">\u{a}  alpha\u{a}  beta", "alpha beta\u{a}");
    } // fold-4
    #[test]
    fn rework_native_041() {
        round_trip(
            false,
            ">\u{a}  alpha\u{a}\u{a}  beta",
            "alpha\u{a}beta\u{a}",
        );
    } // fold-5
    #[test]
    fn rework_native_042() {
        refuses(false, ">\u{a}  \u{a}  alpha");
    } // fold-6
    #[test]
    fn rework_native_043() {
        round_trip(false, ">\u{a}  alpha\u{a}", "alpha\u{a}");
    } // fold-7
    #[test]
    fn rework_native_044() {
        refuses(false, ">\u{a}  alpha\u{a}   \u{a}  beta");
    } // fold-8
    #[test]
    fn rework_native_045() {
        refuses(false, ">\u{a}  alpha  ");
    } // fold-9
    #[test]
    fn rework_native_046() {
        refuses(false, ">\u{a}  alpha\u{a}    deeper\u{a}  end");
    } // fold-10
    #[test]
    fn rework_native_047() {
        round_trip(false, ">\u{a}  alpha\u{a}\u{a}", "alpha\u{a}");
    } // fold-11
    #[test]
    fn rework_native_048() {
        round_trip(false, ">-\u{a}  alpha", "alpha");
    } // fold--0
    #[test]
    fn rework_native_049() {
        round_trip(false, ">-\u{a}  café 😀", "café 😀");
    } // fold--1
    #[test]
    fn rework_native_050() {
        round_trip(false, ">-\u{a}  a # b", "a # b");
    } // fold--2
    #[test]
    fn rework_native_051() {
        round_trip(false, ">-\u{a}  a\u{9}b", "a\u{9}b");
    } // fold--3
    #[test]
    fn rework_native_052() {
        round_trip(false, ">-\u{a}  alpha\u{a}  beta", "alpha beta");
    } // fold--4
    #[test]
    fn rework_native_053() {
        round_trip(false, ">-\u{a}  alpha\u{a}\u{a}  beta", "alpha\u{a}beta");
    } // fold--5
    #[test]
    fn rework_native_054() {
        refuses(false, ">-\u{a}  \u{a}  alpha");
    } // fold--6
    #[test]
    fn rework_native_055() {
        round_trip(false, ">-\u{a}  alpha\u{a}", "alpha");
    } // fold--7
    #[test]
    fn rework_native_056() {
        refuses(false, ">-\u{a}  alpha\u{a}   \u{a}  beta");
    } // fold--8
    #[test]
    fn rework_native_057() {
        refuses(false, ">-\u{a}  alpha  ");
    } // fold--9
    #[test]
    fn rework_native_058() {
        refuses(false, ">-\u{a}  alpha\u{a}    deeper\u{a}  end");
    } // fold--10
    #[test]
    fn rework_native_059() {
        round_trip(false, ">-\u{a}  alpha\u{a}\u{a}", "alpha");
    } // fold--11
    #[test]
    fn rework_native_060() {
        round_trip(false, "|\u{a}  alpha", "alpha\u{a}");
    } // literal-0
    #[test]
    fn rework_native_061() {
        round_trip(false, "|\u{a}  café 😀", "café 😀\u{a}");
    } // literal-1
    #[test]
    fn rework_native_062() {
        round_trip(false, "|\u{a}  a # b", "a # b\u{a}");
    } // literal-2
    #[test]
    fn rework_native_063() {
        round_trip(false, "|\u{a}  a\u{9}b", "a\u{9}b\u{a}");
    } // literal-3
    #[test]
    fn rework_native_064() {
        round_trip(false, "|\u{a}  alpha\u{a}  beta", "alpha\u{a}beta\u{a}");
    } // literal-4
    #[test]
    fn rework_native_065() {
        round_trip(
            false,
            "|\u{a}  alpha\u{a}\u{a}  beta",
            "alpha\u{a}\u{a}beta\u{a}",
        );
    } // literal-5
    #[test]
    fn rework_native_066() {
        round_trip(false, "|\u{a}  \u{a}  alpha", "\u{a}alpha\u{a}");
    } // literal-6
    #[test]
    fn rework_native_067() {
        round_trip(false, "|\u{a}  alpha\u{a}", "alpha\u{a}");
    } // literal-7
    #[test]
    fn rework_native_068() {
        round_trip(
            false,
            "|\u{a}  alpha\u{a}   \u{a}  beta",
            "alpha\u{a} \u{a}beta\u{a}",
        );
    } // literal-8
    #[test]
    fn rework_native_069() {
        round_trip(false, "|\u{a}  alpha  ", "alpha  \u{a}");
    } // literal-9
    #[test]
    fn rework_native_070() {
        round_trip(
            false,
            "|\u{a}  alpha\u{a}    deeper\u{a}  end",
            "alpha\u{a}  deeper\u{a}end\u{a}",
        );
    } // literal-10
    #[test]
    fn rework_native_071() {
        round_trip(false, "|\u{a}  alpha\u{a}\u{a}", "alpha\u{a}");
    } // literal-11
    #[test]
    fn rework_native_072() {
        round_trip(false, "|-\u{a}  alpha", "alpha");
    } // literal--0
    #[test]
    fn rework_native_073() {
        round_trip(false, "|-\u{a}  café 😀", "café 😀");
    } // literal--1
    #[test]
    fn rework_native_074() {
        round_trip(false, "|-\u{a}  a # b", "a # b");
    } // literal--2
    #[test]
    fn rework_native_075() {
        round_trip(false, "|-\u{a}  a\u{9}b", "a\u{9}b");
    } // literal--3
    #[test]
    fn rework_native_076() {
        round_trip(false, "|-\u{a}  alpha\u{a}  beta", "alpha\u{a}beta");
    } // literal--4
    #[test]
    fn rework_native_077() {
        round_trip(
            false,
            "|-\u{a}  alpha\u{a}\u{a}  beta",
            "alpha\u{a}\u{a}beta",
        );
    } // literal--5
    #[test]
    fn rework_native_078() {
        round_trip(false, "|-\u{a}  \u{a}  alpha", "\u{a}alpha");
    } // literal--6
    #[test]
    fn rework_native_079() {
        round_trip(false, "|-\u{a}  alpha\u{a}", "alpha");
    } // literal--7
    #[test]
    fn rework_native_080() {
        round_trip(
            false,
            "|-\u{a}  alpha\u{a}   \u{a}  beta",
            "alpha\u{a} \u{a}beta",
        );
    } // literal--8
    #[test]
    fn rework_native_081() {
        round_trip(false, "|-\u{a}  alpha  ", "alpha  ");
    } // literal--9
    #[test]
    fn rework_native_082() {
        round_trip(
            false,
            "|-\u{a}  alpha\u{a}    deeper\u{a}  end",
            "alpha\u{a}  deeper\u{a}end",
        );
    } // literal--10
    #[test]
    fn rework_native_083() {
        round_trip(false, "|-\u{a}  alpha\u{a}\u{a}", "alpha");
    } // literal--11
    #[test]
    fn rework_native_084() {
        round_trip(
            false,
            "\"a\\nb\\tc\\\"d\\\\e\\/f\"",
            "a\u{a}b\u{9}c\"d\\e/f",
        );
    } // escaped
    #[test]
    fn rework_native_085() {
        round_trip(false, "\"a\\\u{a}  b\"", "ab");
    } // escaped-end
    #[test]
    fn rework_native_086() {
        round_trip(false, ">\u{a}  alpha\u{a}  beta", "alpha beta\u{a}");
    } // crlf
    #[test]
    fn rework_native_087() {
        round_trip(false, "\"hello\"", "hello");
    } // followed-key
    #[test]
    fn rework_native_088() {
        refuses(false, "alpha: beta");
    } // plain-colon
    #[test]
    fn rework_native_089() {
        refuses(false, "\"alpha\" # comment");
    } // quote-comment
    #[test]
    fn rework_native_090() {
        refuses(false, "> # comment\u{a}  alpha");
    } // block-comment
    #[test]
    fn rework_native_091() {
        round_trip(false, "alpha\u{a}   beta ", "alpha  beta ");
    } // plain-nbsp
    #[test]
    fn rework_native_092() {
        refuses(false, "alpha\u{a}  \u{1c}beta\u{1c}");
    } // plain-fs
    #[test]
    fn rework_native_093() {
        round_trip(
            false,
            "|-\u{a}  alpha\u{a}    \u{a}  beta",
            "alpha\u{a}  \u{a}beta",
        );
    } // literal-spaces
    #[test]
    fn rework_native_094() {
        refuses(false, "\"a\\\u{a}\u{a}  b\"");
    } // escaped-blank
    #[test]
    fn rework_native_095() {
        refuses(false, ">\u{a}  a\u{a}# comment\u{a}  b");
    } // columnzero-comment
    #[test]
    fn rework_native_096() {
        refuses(false, "\u{a}  value");
    } // leading-key
    #[test]
    fn rework_native_097() {
        round_trip(false, "|\u{a}\u{a}", "");
    } // empty-literal
    #[test]
    fn rework_native_098() {
        refuses(false, "\u{a}  \"a\\nb\"");
    } // next-double
    #[test]
    fn rework_native_099() {
        refuses(false, "\u{a}  'a''b'");
    } // next-single
    #[test]
    fn rework_native_100() {
        refuses(false, "\u{a}  >\u{a}    a\u{a}    b");
    } // next-fold
    #[test]
    fn rework_native_101() {
        refuses(false, "\u{a}  &anchor text");
    } // next-anchor
    #[test]
    fn rework_native_102() {
        refuses(false, "\u{a}  !!str text");
    } // next-tag
    #[test]
    fn rework_native_103() {
        refuses(false, "\u{a}  *anchor");
    } // next-alias
    #[test]
    fn rework_native_104() {
        refuses(false, "\u{a}  [a, b]");
    } // next-flow
    #[test]
    fn rework_native_105() {
        refuses(false, "\u{a}  {a: b}");
    } // next-map
    #[test]
    fn rework_native_106() {
        refuses(false, "\"a\u{0}b\"");
    } // own-0-control-0
    #[test]
    fn rework_native_107() {
        refuses(false, "\"a\u{1}b\"");
    } // own-1-control-1
    #[test]
    fn rework_native_108() {
        refuses(false, "\"a\u{8}b\"");
    } // own-2-control-2
    #[test]
    fn rework_native_109() {
        refuses(false, "\"a\u{b}b\"");
    } // own-3-control-3
    #[test]
    fn rework_native_110() {
        refuses(false, "\"a\u{c}b\"");
    } // own-4-control-4
    #[test]
    fn rework_native_111() {
        refuses(false, "\"a\u{1c}b\"");
    } // own-5-control-5
    #[test]
    fn rework_native_112() {
        refuses(false, "\"a\u{1f}b\"");
    } // own-6-control-6
    #[test]
    fn rework_native_113() {
        refuses(false, "\"a\u{7f}b\"");
    } // own-7-control-7
    #[test]
    fn rework_native_114() {
        refuses(false, "\"ab\"");
    } // own-8-control-8
    #[test]
    fn rework_native_115() {
        refuses(false, "\"ab\"");
    } // own-9-control-9
    #[test]
    fn rework_native_116() {
        refuses(false, "\"a﻿b\"");
    } // own-10-control-10
    #[test]
    fn rework_native_117() {
        refuses(false, "\"a￾b\"");
    } // own-11-control-11
    #[test]
    fn rework_native_118() {
        refuses(false, "\"a￿b\"");
    } // own-12-control-12
    #[test]
    fn rework_native_119() {
        refuses(false, "\u{a}  plain");
    } // own-13-next
    #[test]
    fn rework_native_120() {
        refuses(false, "\u{a}  |\u{a}    a");
    } // own-14-next
    #[test]
    fn rework_native_121() {
        refuses(false, "\u{a}  >-\u{a}    a");
    } // own-15-next
    #[test]
    fn rework_native_122() {
        refuses(false, "\u{a}  # comment");
    } // own-16-next
    #[test]
    fn rework_native_123() {
        refuses(false, "\u{a}\u{a}  \"a\"");
    } // own-17-next
    #[test]
    fn rework_native_124() {
        refuses(false, "\u{a}  !tag a");
    } // own-18-next
    #[test]
    fn rework_native_125() {
        refuses(false, ">\u{a}\u{a}  a");
    } // own-19-fold
    #[test]
    fn rework_native_126() {
        refuses(false, ">-\u{a}  a\u{a}    b");
    } // own-20-fold
    #[test]
    fn rework_native_127() {
        refuses(false, ">\u{a}  a  ");
    } // own-21-fold
    #[test]
    fn rework_native_128() {
        refuses(false, ">\u{a}  a\u{a}    \u{a}  b");
    } // own-22-fold
    #[test]
    fn rework_native_129() {
        round_trip(false, ">-\u{a}   a ", " a ");
    } // own-23-fold
    #[test]
    fn rework_native_130() {
        round_trip(false, "a # comment", "a");
    } // own-24-edge
    #[test]
    fn rework_native_131() {
        refuses(false, "a\u{9}# comment");
    } // own-25-edge
    #[test]
    fn rework_native_132() {
        round_trip(false, "a#b", "a#b");
    } // own-26-edge
    #[test]
    fn rework_native_133() {
        refuses(false, "a: b");
    } // own-27-edge
    #[test]
    fn rework_native_134() {
        refuses(false, "a:");
    } // own-28-edge
    #[test]
    fn rework_native_135() {
        refuses(false, "a\u{a}  b: c");
    } // own-29-edge
    #[test]
    fn rework_native_136() {
        refuses(false, "a # c\u{a}  b");
    } // own-30-edge
    #[test]
    fn rework_native_137() {
        round_trip(false, "\"# a\"", "# a");
    } // own-31-edge
    #[test]
    fn rework_native_138() {
        round_trip(false, "'a # b'", "a # b");
    } // own-32-edge
    #[test]
    fn rework_native_139() {
        round_trip(false, "a\u{a}   b ", "a  b ");
    } // own-33-edge
    #[test]
    fn rework_native_140() {
        round_trip(false, "|-\u{a}  a\u{a}    \u{a}  b", "a\u{a}  \u{a}b");
    } // own-34-edge
    #[test]
    fn rework_native_141() {
        round_trip(false, "|-\u{a}\u{a}  a", "\u{a}a");
    } // own-35-edge
    #[test]
    fn rework_native_142() {
        refuses(false, "\"a\\\u{a}\u{a}\u{a}  b\"");
    } // own-36-edge
    #[test]
    fn rework_native_143() {
        round_trip(false, "\"a\\\u{a}  b\"", "ab");
    } // own-37-edge
    #[test]
    fn rework_native_144() {
        round_trip(false, "\"a\u{a}   b \"", "a  b ");
    } // own-38-edge
    #[test]
    fn rework_composition_000() {
        round_trip(true, "alpha", "alpha");
    } // plain-0
    #[test]
    fn rework_composition_001() {
        round_trip(true, "café 😀", "café 😀");
    } // plain-1
    #[test]
    fn rework_composition_002() {
        round_trip(true, "a # b", "a");
    } // plain-2
    #[test]
    fn rework_composition_003() {
        refuses(true, "a\u{9}b");
    } // plain-3
    #[test]
    fn rework_composition_004() {
        round_trip(true, "alpha\u{a}  beta", "alpha beta");
    } // plain-4
    #[test]
    fn rework_composition_005() {
        round_trip(true, "alpha\u{a}\u{a}  beta", "alpha\u{a}beta");
    } // plain-5
    #[test]
    fn rework_composition_006() {
        refuses(true, "\u{a}  alpha");
    } // plain-6
    #[test]
    fn rework_composition_007() {
        round_trip(true, "alpha\u{a}", "alpha");
    } // plain-7
    #[test]
    fn rework_composition_008() {
        round_trip(true, "alpha\u{a}   \u{a}  beta", "alpha\u{a}beta");
    } // plain-8
    #[test]
    fn rework_composition_009() {
        round_trip(true, "alpha  ", "alpha");
    } // plain-9
    #[test]
    fn rework_composition_010() {
        round_trip(true, "alpha\u{a}    deeper\u{a}  end", "alpha deeper end");
    } // plain-10
    #[test]
    fn rework_composition_011() {
        round_trip(true, "alpha\u{a}\u{a}", "alpha");
    } // plain-11
    #[test]
    fn rework_composition_012() {
        round_trip(true, "'alpha'", "alpha");
    } // single-0
    #[test]
    fn rework_composition_013() {
        round_trip(true, "'café 😀'", "café 😀");
    } // single-1
    #[test]
    fn rework_composition_014() {
        round_trip(true, "'a # b'", "a # b");
    } // single-2
    #[test]
    fn rework_composition_015() {
        round_trip(true, "'a\u{9}b'", "a\u{9}b");
    } // single-3
    #[test]
    fn rework_composition_016() {
        round_trip(true, "'alpha\u{a}  beta'", "alpha beta");
    } // single-4
    #[test]
    fn rework_composition_017() {
        round_trip(true, "'alpha\u{a}\u{a}  beta'", "alpha\u{a}beta");
    } // single-5
    #[test]
    fn rework_composition_018() {
        round_trip(true, "'\u{a}  alpha'", " alpha");
    } // single-6
    #[test]
    fn rework_composition_019() {
        round_trip(true, "'alpha\u{a}'", "alpha ");
    } // single-7
    #[test]
    fn rework_composition_020() {
        round_trip(true, "'alpha\u{a}   \u{a}  beta'", "alpha\u{a}beta");
    } // single-8
    #[test]
    fn rework_composition_021() {
        round_trip(true, "'alpha  '", "alpha  ");
    } // single-9
    #[test]
    fn rework_composition_022() {
        round_trip(true, "'alpha\u{a}    deeper\u{a}  end'", "alpha deeper end");
    } // single-10
    #[test]
    fn rework_composition_023() {
        round_trip(true, "'alpha\u{a}\u{a}'", "alpha\u{a}");
    } // single-11
    #[test]
    fn rework_composition_024() {
        round_trip(true, "\"alpha\"", "alpha");
    } // double-0
    #[test]
    fn rework_composition_025() {
        round_trip(true, "\"café 😀\"", "café 😀");
    } // double-1
    #[test]
    fn rework_composition_026() {
        round_trip(true, "\"a # b\"", "a # b");
    } // double-2
    #[test]
    fn rework_composition_027() {
        round_trip(true, "\"a\u{9}b\"", "a\u{9}b");
    } // double-3
    #[test]
    fn rework_composition_028() {
        round_trip(true, "\"alpha\u{a}  beta\"", "alpha beta");
    } // double-4
    #[test]
    fn rework_composition_029() {
        round_trip(true, "\"alpha\u{a}\u{a}  beta\"", "alpha\u{a}beta");
    } // double-5
    #[test]
    fn rework_composition_030() {
        round_trip(true, "\"\u{a}  alpha\"", " alpha");
    } // double-6
    #[test]
    fn rework_composition_031() {
        round_trip(true, "\"alpha\u{a}\"", "alpha ");
    } // double-7
    #[test]
    fn rework_composition_032() {
        round_trip(true, "\"alpha\u{a}   \u{a}  beta\"", "alpha\u{a}beta");
    } // double-8
    #[test]
    fn rework_composition_033() {
        round_trip(true, "\"alpha  \"", "alpha  ");
    } // double-9
    #[test]
    fn rework_composition_034() {
        round_trip(
            true,
            "\"alpha\u{a}    deeper\u{a}  end\"",
            "alpha deeper end",
        );
    } // double-10
    #[test]
    fn rework_composition_035() {
        round_trip(true, "\"alpha\u{a}\u{a}\"", "alpha\u{a}");
    } // double-11
    #[test]
    fn rework_composition_036() {
        round_trip(true, ">\u{a}  alpha", "alpha\u{a}");
    } // fold-0
    #[test]
    fn rework_composition_037() {
        round_trip(true, ">\u{a}  café 😀", "café 😀\u{a}");
    } // fold-1
    #[test]
    fn rework_composition_038() {
        round_trip(true, ">\u{a}  a # b", "a # b\u{a}");
    } // fold-2
    #[test]
    fn rework_composition_039() {
        round_trip(true, ">\u{a}  a\u{9}b", "a\u{9}b\u{a}");
    } // fold-3
    #[test]
    fn rework_composition_040() {
        round_trip(true, ">\u{a}  alpha\u{a}  beta", "alpha beta\u{a}");
    } // fold-4
    #[test]
    fn rework_composition_041() {
        round_trip(true, ">\u{a}  alpha\u{a}\u{a}  beta", "alpha\u{a}beta\u{a}");
    } // fold-5
    #[test]
    fn rework_composition_042() {
        refuses(true, ">\u{a}  \u{a}  alpha");
    } // fold-6
    #[test]
    fn rework_composition_043() {
        round_trip(true, ">\u{a}  alpha\u{a}", "alpha\u{a}");
    } // fold-7
    #[test]
    fn rework_composition_044() {
        refuses(true, ">\u{a}  alpha\u{a}   \u{a}  beta");
    } // fold-8
    #[test]
    fn rework_composition_045() {
        refuses(true, ">\u{a}  alpha  ");
    } // fold-9
    #[test]
    fn rework_composition_046() {
        refuses(true, ">\u{a}  alpha\u{a}    deeper\u{a}  end");
    } // fold-10
    #[test]
    fn rework_composition_047() {
        round_trip(true, ">\u{a}  alpha\u{a}\u{a}", "alpha\u{a}");
    } // fold-11
    #[test]
    fn rework_composition_048() {
        round_trip(true, ">-\u{a}  alpha", "alpha");
    } // fold--0
    #[test]
    fn rework_composition_049() {
        round_trip(true, ">-\u{a}  café 😀", "café 😀");
    } // fold--1
    #[test]
    fn rework_composition_050() {
        round_trip(true, ">-\u{a}  a # b", "a # b");
    } // fold--2
    #[test]
    fn rework_composition_051() {
        round_trip(true, ">-\u{a}  a\u{9}b", "a\u{9}b");
    } // fold--3
    #[test]
    fn rework_composition_052() {
        round_trip(true, ">-\u{a}  alpha\u{a}  beta", "alpha beta");
    } // fold--4
    #[test]
    fn rework_composition_053() {
        round_trip(true, ">-\u{a}  alpha\u{a}\u{a}  beta", "alpha\u{a}beta");
    } // fold--5
    #[test]
    fn rework_composition_054() {
        refuses(true, ">-\u{a}  \u{a}  alpha");
    } // fold--6
    #[test]
    fn rework_composition_055() {
        round_trip(true, ">-\u{a}  alpha\u{a}", "alpha");
    } // fold--7
    #[test]
    fn rework_composition_056() {
        refuses(true, ">-\u{a}  alpha\u{a}   \u{a}  beta");
    } // fold--8
    #[test]
    fn rework_composition_057() {
        refuses(true, ">-\u{a}  alpha  ");
    } // fold--9
    #[test]
    fn rework_composition_058() {
        refuses(true, ">-\u{a}  alpha\u{a}    deeper\u{a}  end");
    } // fold--10
    #[test]
    fn rework_composition_059() {
        round_trip(true, ">-\u{a}  alpha\u{a}\u{a}", "alpha");
    } // fold--11
    #[test]
    fn rework_composition_060() {
        round_trip(true, "|\u{a}  alpha", "alpha\u{a}");
    } // literal-0
    #[test]
    fn rework_composition_061() {
        round_trip(true, "|\u{a}  café 😀", "café 😀\u{a}");
    } // literal-1
    #[test]
    fn rework_composition_062() {
        round_trip(true, "|\u{a}  a # b", "a # b\u{a}");
    } // literal-2
    #[test]
    fn rework_composition_063() {
        round_trip(true, "|\u{a}  a\u{9}b", "a\u{9}b\u{a}");
    } // literal-3
    #[test]
    fn rework_composition_064() {
        round_trip(true, "|\u{a}  alpha\u{a}  beta", "alpha\u{a}beta\u{a}");
    } // literal-4
    #[test]
    fn rework_composition_065() {
        round_trip(
            true,
            "|\u{a}  alpha\u{a}\u{a}  beta",
            "alpha\u{a}\u{a}beta\u{a}",
        );
    } // literal-5
    #[test]
    fn rework_composition_066() {
        round_trip(true, "|\u{a}  \u{a}  alpha", "\u{a}alpha\u{a}");
    } // literal-6
    #[test]
    fn rework_composition_067() {
        round_trip(true, "|\u{a}  alpha\u{a}", "alpha\u{a}");
    } // literal-7
    #[test]
    fn rework_composition_068() {
        round_trip(
            true,
            "|\u{a}  alpha\u{a}   \u{a}  beta",
            "alpha\u{a} \u{a}beta\u{a}",
        );
    } // literal-8
    #[test]
    fn rework_composition_069() {
        round_trip(true, "|\u{a}  alpha  ", "alpha  \u{a}");
    } // literal-9
    #[test]
    fn rework_composition_070() {
        round_trip(
            true,
            "|\u{a}  alpha\u{a}    deeper\u{a}  end",
            "alpha\u{a}  deeper\u{a}end\u{a}",
        );
    } // literal-10
    #[test]
    fn rework_composition_071() {
        round_trip(true, "|\u{a}  alpha\u{a}\u{a}", "alpha\u{a}");
    } // literal-11
    #[test]
    fn rework_composition_072() {
        round_trip(true, "|-\u{a}  alpha", "alpha");
    } // literal--0
    #[test]
    fn rework_composition_073() {
        round_trip(true, "|-\u{a}  café 😀", "café 😀");
    } // literal--1
    #[test]
    fn rework_composition_074() {
        round_trip(true, "|-\u{a}  a # b", "a # b");
    } // literal--2
    #[test]
    fn rework_composition_075() {
        round_trip(true, "|-\u{a}  a\u{9}b", "a\u{9}b");
    } // literal--3
    #[test]
    fn rework_composition_076() {
        round_trip(true, "|-\u{a}  alpha\u{a}  beta", "alpha\u{a}beta");
    } // literal--4
    #[test]
    fn rework_composition_077() {
        round_trip(
            true,
            "|-\u{a}  alpha\u{a}\u{a}  beta",
            "alpha\u{a}\u{a}beta",
        );
    } // literal--5
    #[test]
    fn rework_composition_078() {
        round_trip(true, "|-\u{a}  \u{a}  alpha", "\u{a}alpha");
    } // literal--6
    #[test]
    fn rework_composition_079() {
        round_trip(true, "|-\u{a}  alpha\u{a}", "alpha");
    } // literal--7
    #[test]
    fn rework_composition_080() {
        round_trip(
            true,
            "|-\u{a}  alpha\u{a}   \u{a}  beta",
            "alpha\u{a} \u{a}beta",
        );
    } // literal--8
    #[test]
    fn rework_composition_081() {
        round_trip(true, "|-\u{a}  alpha  ", "alpha  ");
    } // literal--9
    #[test]
    fn rework_composition_082() {
        round_trip(
            true,
            "|-\u{a}  alpha\u{a}    deeper\u{a}  end",
            "alpha\u{a}  deeper\u{a}end",
        );
    } // literal--10
    #[test]
    fn rework_composition_083() {
        round_trip(true, "|-\u{a}  alpha\u{a}\u{a}", "alpha");
    } // literal--11
    #[test]
    fn rework_composition_084() {
        round_trip(true, "\"a\\nb\\tc\\\"d\\\\e\\/f\"", "a\u{a}b\u{9}c\"d\\e/f");
    } // escaped
    #[test]
    fn rework_composition_085() {
        round_trip(true, "\"a\\\u{a}  b\"", "ab");
    } // escaped-end
    #[test]
    fn rework_composition_086() {
        round_trip(true, ">\u{a}  alpha\u{a}  beta", "alpha beta\u{a}");
    } // crlf
    #[test]
    fn rework_composition_087() {
        round_trip(true, "\"hello\"", "hello");
    } // followed-key
    #[test]
    fn rework_composition_088() {
        refuses(true, "alpha: beta");
    } // plain-colon
    #[test]
    fn rework_composition_089() {
        refuses(true, "\"alpha\" # comment");
    } // quote-comment
    #[test]
    fn rework_composition_090() {
        refuses(true, "> # comment\u{a}  alpha");
    } // block-comment
    #[test]
    fn rework_composition_091() {
        round_trip(true, "alpha\u{a}   beta ", "alpha  beta ");
    } // plain-nbsp
    #[test]
    fn rework_composition_092() {
        refuses(true, "alpha\u{a}  \u{1c}beta\u{1c}");
    } // plain-fs
    #[test]
    fn rework_composition_093() {
        round_trip(
            true,
            "|-\u{a}  alpha\u{a}    \u{a}  beta",
            "alpha\u{a}  \u{a}beta",
        );
    } // literal-spaces
    #[test]
    fn rework_composition_094() {
        refuses(true, "\"a\\\u{a}\u{a}  b\"");
    } // escaped-blank
    #[test]
    fn rework_composition_095() {
        refuses(true, ">\u{a}  a\u{a}# comment\u{a}  b");
    } // columnzero-comment
    #[test]
    fn rework_composition_096() {
        refuses(true, "\u{a}  value");
    } // leading-key
    #[test]
    fn rework_composition_097() {
        round_trip(true, "|\u{a}\u{a}", "");
    } // empty-literal
    #[test]
    fn rework_composition_098() {
        refuses(true, "\u{a}  \"a\\nb\"");
    } // next-double
    #[test]
    fn rework_composition_099() {
        refuses(true, "\u{a}  'a''b'");
    } // next-single
    #[test]
    fn rework_composition_100() {
        refuses(true, "\u{a}  >\u{a}    a\u{a}    b");
    } // next-fold
    #[test]
    fn rework_composition_101() {
        refuses(true, "\u{a}  &anchor text");
    } // next-anchor
    #[test]
    fn rework_composition_102() {
        refuses(true, "\u{a}  !!str text");
    } // next-tag
    #[test]
    fn rework_composition_103() {
        refuses(true, "\u{a}  *anchor");
    } // next-alias
    #[test]
    fn rework_composition_104() {
        refuses(true, "\u{a}  [a, b]");
    } // next-flow
    #[test]
    fn rework_composition_105() {
        refuses(true, "\u{a}  {a: b}");
    } // next-map
    #[test]
    fn rework_composition_106() {
        refuses(true, "\"a\u{0}b\"");
    } // own-0-control-0
    #[test]
    fn rework_composition_107() {
        refuses(true, "\"a\u{1}b\"");
    } // own-1-control-1
    #[test]
    fn rework_composition_108() {
        refuses(true, "\"a\u{8}b\"");
    } // own-2-control-2
    #[test]
    fn rework_composition_109() {
        refuses(true, "\"a\u{b}b\"");
    } // own-3-control-3
    #[test]
    fn rework_composition_110() {
        refuses(true, "\"a\u{c}b\"");
    } // own-4-control-4
    #[test]
    fn rework_composition_111() {
        refuses(true, "\"a\u{1c}b\"");
    } // own-5-control-5
    #[test]
    fn rework_composition_112() {
        refuses(true, "\"a\u{1f}b\"");
    } // own-6-control-6
    #[test]
    fn rework_composition_113() {
        refuses(true, "\"a\u{7f}b\"");
    } // own-7-control-7
    #[test]
    fn rework_composition_114() {
        refuses(true, "\"ab\"");
    } // own-8-control-8
    #[test]
    fn rework_composition_115() {
        refuses(true, "\"ab\"");
    } // own-9-control-9
    #[test]
    fn rework_composition_116() {
        refuses(true, "\"a﻿b\"");
    } // own-10-control-10
    #[test]
    fn rework_composition_117() {
        refuses(true, "\"a￾b\"");
    } // own-11-control-11
    #[test]
    fn rework_composition_118() {
        refuses(true, "\"a￿b\"");
    } // own-12-control-12
    #[test]
    fn rework_composition_119() {
        refuses(true, "\u{a}  plain");
    } // own-13-next
    #[test]
    fn rework_composition_120() {
        refuses(true, "\u{a}  |\u{a}    a");
    } // own-14-next
    #[test]
    fn rework_composition_121() {
        refuses(true, "\u{a}  >-\u{a}    a");
    } // own-15-next
    #[test]
    fn rework_composition_122() {
        refuses(true, "\u{a}  # comment");
    } // own-16-next
    #[test]
    fn rework_composition_123() {
        refuses(true, "\u{a}\u{a}  \"a\"");
    } // own-17-next
    #[test]
    fn rework_composition_124() {
        refuses(true, "\u{a}  !tag a");
    } // own-18-next
    #[test]
    fn rework_composition_125() {
        refuses(true, ">\u{a}\u{a}  a");
    } // own-19-fold
    #[test]
    fn rework_composition_126() {
        refuses(true, ">-\u{a}  a\u{a}    b");
    } // own-20-fold
    #[test]
    fn rework_composition_127() {
        refuses(true, ">\u{a}  a  ");
    } // own-21-fold
    #[test]
    fn rework_composition_128() {
        refuses(true, ">\u{a}  a\u{a}    \u{a}  b");
    } // own-22-fold
    #[test]
    fn rework_composition_129() {
        round_trip(true, ">-\u{a}   a ", " a ");
    } // own-23-fold
    #[test]
    fn rework_composition_130() {
        round_trip(true, "a # comment", "a");
    } // own-24-edge
    #[test]
    fn rework_composition_131() {
        refuses(true, "a\u{9}# comment");
    } // own-25-edge
    #[test]
    fn rework_composition_132() {
        round_trip(true, "a#b", "a#b");
    } // own-26-edge
    #[test]
    fn rework_composition_133() {
        refuses(true, "a: b");
    } // own-27-edge
    #[test]
    fn rework_composition_134() {
        refuses(true, "a:");
    } // own-28-edge
    #[test]
    fn rework_composition_135() {
        refuses(true, "a\u{a}  b: c");
    } // own-29-edge
    #[test]
    fn rework_composition_136() {
        refuses(true, "a # c\u{a}  b");
    } // own-30-edge
    #[test]
    fn rework_composition_137() {
        round_trip(true, "\"# a\"", "# a");
    } // own-31-edge
    #[test]
    fn rework_composition_138() {
        round_trip(true, "'a # b'", "a # b");
    } // own-32-edge
    #[test]
    fn rework_composition_139() {
        round_trip(true, "a\u{a}   b ", "a  b ");
    } // own-33-edge
    #[test]
    fn rework_composition_140() {
        round_trip(true, "|-\u{a}  a\u{a}    \u{a}  b", "a\u{a}  \u{a}b");
    } // own-34-edge
    #[test]
    fn rework_composition_141() {
        round_trip(true, "|-\u{a}\u{a}  a", "\u{a}a");
    } // own-35-edge
    #[test]
    fn rework_composition_142() {
        refuses(true, "\"a\\\u{a}\u{a}\u{a}  b\"");
    } // own-36-edge
    #[test]
    fn rework_composition_143() {
        round_trip(true, "\"a\\\u{a}  b\"", "ab");
    } // own-37-edge
    #[test]
    fn rework_composition_144() {
        round_trip(true, "\"a\u{a}   b \"", "a  b ");
    } // own-38-edge
    #[test]
    fn extra_native_000() {
        refuses(false, ">+\u{a}  x");
    } // review-refusal-0
    #[test]
    fn extra_native_001() {
        refuses(false, "|+\u{a}  x");
    } // review-refusal-1
    #[test]
    fn extra_native_002() {
        refuses(false, ">2\u{a}  x");
    } // review-refusal-2
    #[test]
    fn extra_native_003() {
        refuses(false, "|-2\u{a}  x");
    } // review-refusal-3
    #[test]
    fn extra_native_004() {
        refuses(false, ">\u{a}\u{9}x");
    } // review-refusal-4
    #[test]
    fn extra_native_005() {
        refuses(false, "text\u{a}\u{9}continued");
    } // review-refusal-5
    #[test]
    fn extra_native_006() {
        refuses(false, "\"unfinished");
    } // review-refusal-6
    #[test]
    fn extra_native_007() {
        refuses(false, "'unfinished");
    } // review-refusal-7
    #[test]
    fn extra_native_008() {
        refuses(false, "\"bad\\q\"");
    } // review-refusal-8
    #[test]
    fn extra_native_009() {
        refuses(false, "&a x");
    } // review-refusal-9
    #[test]
    fn extra_native_010() {
        refuses(false, "!tag x");
    } // review-refusal-10
    #[test]
    fn extra_native_011() {
        refuses(false, "*alias");
    } // review-refusal-11
    #[test]
    fn extra_native_012() {
        refuses(false, "[x]");
    } // review-refusal-12
    #[test]
    fn extra_native_013() {
        refuses(false, "{a: b}");
    } // review-refusal-13
    #[test]
    fn extra_native_014() {
        refuses(false, ">0\u{a}  x");
    } // review-refusal-14
    #[test]
    fn extra_native_015() {
        refuses(false, "|9-\u{a}  x");
    } // review-refusal-15
    #[test]
    fn extra_native_016() {
        refuses(false, ">++\u{a}  x");
    } // review-refusal-16
    #[test]
    fn extra_native_017() {
        refuses(false, "> -\u{a}  x");
    } // review-refusal-17
    #[test]
    fn extra_native_018() {
        refuses(false, "|--\u{a}  x");
    } // review-refusal-18
    #[test]
    fn extra_native_019() {
        refuses(false, "\"x\" tail");
    } // review-refusal-19
    #[test]
    fn extra_native_020() {
        refuses(false, "'x' tail");
    } // review-refusal-20
    #[test]
    fn extra_native_021() {
        refuses(false, "\"x\\u0041\"");
    } // review-refusal-21
    #[test]
    fn extra_native_022() {
        refuses(false, "\"x\\r\"");
    } // review-refusal-22
    #[test]
    fn extra_native_023() {
        refuses(false, "\"x\\x41\"");
    } // review-refusal-23
    #[test]
    fn extra_native_024() {
        refuses(false, "\"x\\\"");
    } // review-refusal-24
    #[test]
    fn extra_native_025() {
        refuses(false, "\u{9}text");
    } // review-refusal-25
    #[test]
    fn extra_native_026() {
        refuses(false, "\"a\u{a}\u{9}b\"");
    } // review-refusal-26
    #[test]
    fn extra_native_027() {
        refuses(false, "'a\u{a} \u{9}b'");
    } // review-refusal-27
    #[test]
    fn extra_native_028() {
        refuses(false, ">\u{a}   a\u{a}  b");
    } // review-refusal-28
    #[test]
    fn extra_native_029() {
        refuses(false, "# comment");
    } // extra-0
    #[test]
    fn extra_native_030() {
        refuses(false, "true");
    } // extra-1
    #[test]
    fn extra_native_031() {
        refuses(false, "false");
    } // extra-2
    #[test]
    fn extra_native_032() {
        refuses(false, "null");
    } // extra-3
    #[test]
    fn extra_native_033() {
        refuses(false, "123");
    } // extra-4
    #[test]
    fn extra_native_034() {
        refuses(false, "1.2");
    } // extra-5
    #[test]
    fn extra_native_035() {
        refuses(false, "- item");
    } // extra-6
    #[test]
    fn extra_native_036() {
        refuses(false, "? key");
    } // extra-7
    #[test]
    fn extra_native_037() {
        refuses(false, ": value");
    } // extra-8
    #[test]
    fn extra_native_038() {
        refuses(false, "|\u{a}   ");
    } // extra-9
    #[test]
    fn extra_native_039() {
        refuses(false, "|-\u{a}    \u{a}  a");
    } // extra-10
    #[test]
    fn extra_native_040() {
        refuses(false, "\"a\u{a}  ﻿b\"");
    } // extra-11
    #[test]
    fn extra_native_041() {
        refuses(false, "\"a\\\u{a}   \u{a}  b\"");
    } // extra-12
    #[test]
    fn extra_native_042() {
        refuses(false, ">-\u{a}  a\u{a}  b  ");
    } // extra-13
    #[test]
    fn extra_native_043() {
        round_trip(false, "", "");
    } // empty-key
    #[test]
    fn extra_native_044() {
        round_trip(false, "\u{a}", "");
    } // empty-key-blank
    #[test]
    fn extra_native_045() {
        round_trip(false, " alpha ", " alpha ");
    } // nbsp-first
    #[test]
    fn extra_native_046() {
        round_trip(false, "|-\u{a}  a  ", "a  ");
    } // literal-trailing
    #[test]
    fn extra_composition_000() {
        refuses(true, ">+\u{a}  x");
    } // review-refusal-0
    #[test]
    fn extra_composition_001() {
        refuses(true, "|+\u{a}  x");
    } // review-refusal-1
    #[test]
    fn extra_composition_002() {
        refuses(true, ">2\u{a}  x");
    } // review-refusal-2
    #[test]
    fn extra_composition_003() {
        refuses(true, "|-2\u{a}  x");
    } // review-refusal-3
    #[test]
    fn extra_composition_004() {
        refuses(true, ">\u{a}\u{9}x");
    } // review-refusal-4
    #[test]
    fn extra_composition_005() {
        refuses(true, "text\u{a}\u{9}continued");
    } // review-refusal-5
    #[test]
    fn extra_composition_006() {
        refuses(true, "\"unfinished");
    } // review-refusal-6
    #[test]
    fn extra_composition_007() {
        refuses(true, "'unfinished");
    } // review-refusal-7
    #[test]
    fn extra_composition_008() {
        refuses(true, "\"bad\\q\"");
    } // review-refusal-8
    #[test]
    fn extra_composition_009() {
        refuses(true, "&a x");
    } // review-refusal-9
    #[test]
    fn extra_composition_010() {
        refuses(true, "!tag x");
    } // review-refusal-10
    #[test]
    fn extra_composition_011() {
        refuses(true, "*alias");
    } // review-refusal-11
    #[test]
    fn extra_composition_012() {
        refuses(true, "[x]");
    } // review-refusal-12
    #[test]
    fn extra_composition_013() {
        refuses(true, "{a: b}");
    } // review-refusal-13
    #[test]
    fn extra_composition_014() {
        refuses(true, ">0\u{a}  x");
    } // review-refusal-14
    #[test]
    fn extra_composition_015() {
        refuses(true, "|9-\u{a}  x");
    } // review-refusal-15
    #[test]
    fn extra_composition_016() {
        refuses(true, ">++\u{a}  x");
    } // review-refusal-16
    #[test]
    fn extra_composition_017() {
        refuses(true, "> -\u{a}  x");
    } // review-refusal-17
    #[test]
    fn extra_composition_018() {
        refuses(true, "|--\u{a}  x");
    } // review-refusal-18
    #[test]
    fn extra_composition_019() {
        refuses(true, "\"x\" tail");
    } // review-refusal-19
    #[test]
    fn extra_composition_020() {
        refuses(true, "'x' tail");
    } // review-refusal-20
    #[test]
    fn extra_composition_021() {
        refuses(true, "\"x\\u0041\"");
    } // review-refusal-21
    #[test]
    fn extra_composition_022() {
        refuses(true, "\"x\\r\"");
    } // review-refusal-22
    #[test]
    fn extra_composition_023() {
        refuses(true, "\"x\\x41\"");
    } // review-refusal-23
    #[test]
    fn extra_composition_024() {
        refuses(true, "\"x\\\"");
    } // review-refusal-24
    #[test]
    fn extra_composition_025() {
        refuses(true, "\u{9}text");
    } // review-refusal-25
    #[test]
    fn extra_composition_026() {
        refuses(true, "\"a\u{a}\u{9}b\"");
    } // review-refusal-26
    #[test]
    fn extra_composition_027() {
        refuses(true, "'a\u{a} \u{9}b'");
    } // review-refusal-27
    #[test]
    fn extra_composition_028() {
        refuses(true, ">\u{a}   a\u{a}  b");
    } // review-refusal-28
    #[test]
    fn extra_composition_029() {
        refuses(true, "# comment");
    } // extra-0
    #[test]
    fn extra_composition_030() {
        refuses(true, "true");
    } // extra-1
    #[test]
    fn extra_composition_031() {
        refuses(true, "false");
    } // extra-2
    #[test]
    fn extra_composition_032() {
        refuses(true, "null");
    } // extra-3
    #[test]
    fn extra_composition_033() {
        refuses(true, "123");
    } // extra-4
    #[test]
    fn extra_composition_034() {
        refuses(true, "1.2");
    } // extra-5
    #[test]
    fn extra_composition_035() {
        refuses(true, "- item");
    } // extra-6
    #[test]
    fn extra_composition_036() {
        refuses(true, "? key");
    } // extra-7
    #[test]
    fn extra_composition_037() {
        refuses(true, ": value");
    } // extra-8
    #[test]
    fn extra_composition_038() {
        refuses(true, "|\u{a}   ");
    } // extra-9
    #[test]
    fn extra_composition_039() {
        refuses(true, "|-\u{a}    \u{a}  a");
    } // extra-10
    #[test]
    fn extra_composition_040() {
        refuses(true, "\"a\u{a}  ﻿b\"");
    } // extra-11
    #[test]
    fn extra_composition_041() {
        refuses(true, "\"a\\\u{a}   \u{a}  b\"");
    } // extra-12
    #[test]
    fn extra_composition_042() {
        refuses(true, ">-\u{a}  a\u{a}  b  ");
    } // extra-13
    #[test]
    fn extra_composition_043() {
        round_trip(true, "", "");
    } // empty-key
    #[test]
    fn extra_composition_044() {
        round_trip(true, "\u{a}", "");
    } // empty-key-blank
    #[test]
    fn extra_composition_045() {
        round_trip(true, " alpha ", " alpha ");
    } // nbsp-first
    #[test]
    fn extra_composition_046() {
        round_trip(true, "|-\u{a}  a  ", "a  ");
    } // literal-trailing
    #[test]
    fn raw_crlf_native() {
        round_trip(false, ">\r\n  alpha\r\n  beta", "alpha beta\n");
    }
    #[test]
    fn raw_crlf_composition() {
        round_trip(true, ">\r\n  alpha\r\n  beta", "alpha beta\n");
    }
    mod native {
        use super::*;
        #[test]
        fn supported_00() {
            round_trip(false, "Simple text", "Simple text");
        }
        #[test]
        fn supported_01() {
            round_trip(false, "\"One\n  two\"", "One two");
        }
        #[test]
        fn supported_02() {
            round_trip(false, "\"One\n\n  two\"", "One\ntwo");
        }
        #[test]
        fn supported_03() {
            round_trip(false, "'One\n  two''s'", "One two's");
        }
        #[test]
        fn supported_04() {
            round_trip(false, "One\n  two\n\n  three", "One two\nthree");
        }
        #[test]
        fn supported_05() {
            round_trip(false, ">\n  One\n  two\n\n  three\n", "One two\nthree\n");
        }
        #[test]
        fn supported_06() {
            round_trip(false, ">-\n  One\n  two\n", "One two");
        }
        #[test]
        fn supported_07() {
            round_trip(false, "|\n  One\n  two\n", "One\ntwo\n");
        }
        #[test]
        fn supported_08() {
            round_trip(false, "|-\n  One\n  two\n", "One\ntwo");
        }
        #[test]
        fn supported_09() {
            round_trip(false, "\"a\\nb\\tc\\\"d\\\\e\\/f\"", "a\nb\tc\"d\\e/f");
        }
        #[test]
        fn supported_10() {
            round_trip(false, "\"One\\\n  two\"", "Onetwo");
        }
        #[test]
        fn refused_00() {
            refuses(false, ">+\n  text");
        }
        #[test]
        fn refused_01() {
            refuses(false, "|+\n  text");
        }
        #[test]
        fn refused_02() {
            refuses(false, ">2\n  text");
        }
        #[test]
        fn refused_03() {
            refuses(false, "|-2\n  text");
        }
        #[test]
        fn refused_04() {
            refuses(false, ">\n\ttext");
        }
        #[test]
        fn refused_05() {
            refuses(false, "text\n\tcontinued");
        }
        #[test]
        fn refused_06() {
            refuses(false, "\"unfinished");
        }
        #[test]
        fn refused_07() {
            refuses(false, "'unfinished");
        }
        #[test]
        fn refused_08() {
            refuses(false, "\"bad\\q\"");
        }
        #[test]
        fn refused_09() {
            refuses(false, "&anchor text");
        }
        #[test]
        fn refused_10() {
            refuses(false, "!tag text");
        }
        #[test]
        fn refused_11() {
            refuses(false, "*alias");
        }
        #[test]
        fn refused_12() {
            refuses(false, "[text]");
        }
        #[test]
        fn refused_13() {
            refuses(false, "{a: b}");
        }
    }
    mod composition {
        use super::*;
        #[test]
        fn supported_00() {
            round_trip(true, "Simple text", "Simple text");
        }
        #[test]
        fn supported_01() {
            round_trip(true, "\"One\n  two\"", "One two");
        }
        #[test]
        fn supported_02() {
            round_trip(true, "\"One\n\n  two\"", "One\ntwo");
        }
        #[test]
        fn supported_03() {
            round_trip(true, "'One\n  two''s'", "One two's");
        }
        #[test]
        fn supported_04() {
            round_trip(true, "One\n  two\n\n  three", "One two\nthree");
        }
        #[test]
        fn supported_05() {
            round_trip(true, ">\n  One\n  two\n\n  three\n", "One two\nthree\n");
        }
        #[test]
        fn supported_06() {
            round_trip(true, ">-\n  One\n  two\n", "One two");
        }
        #[test]
        fn supported_07() {
            round_trip(true, "|\n  One\n  two\n", "One\ntwo\n");
        }
        #[test]
        fn supported_08() {
            round_trip(true, "|-\n  One\n  two\n", "One\ntwo");
        }
        #[test]
        fn supported_09() {
            round_trip(true, "\"a\\nb\\tc\\\"d\\\\e\\/f\"", "a\nb\tc\"d\\e/f");
        }
        #[test]
        fn supported_10() {
            round_trip(true, "\"One\\\n  two\"", "Onetwo");
        }
        #[test]
        fn refused_00() {
            refuses(true, ">+\n  text");
        }
        #[test]
        fn refused_01() {
            refuses(true, "|+\n  text");
        }
        #[test]
        fn refused_02() {
            refuses(true, ">2\n  text");
        }
        #[test]
        fn refused_03() {
            refuses(true, "|-2\n  text");
        }
        #[test]
        fn refused_04() {
            refuses(true, ">\n\ttext");
        }
        #[test]
        fn refused_05() {
            refuses(true, "text\n\tcontinued");
        }
        #[test]
        fn refused_06() {
            refuses(true, "\"unfinished");
        }
        #[test]
        fn refused_07() {
            refuses(true, "'unfinished");
        }
        #[test]
        fn refused_08() {
            refuses(true, "\"bad\\q\"");
        }
        #[test]
        fn refused_09() {
            refuses(true, "&anchor text");
        }
        #[test]
        fn refused_10() {
            refuses(true, "!tag text");
        }
        #[test]
        fn refused_11() {
            refuses(true, "*alias");
        }
        #[test]
        fn refused_12() {
            refuses(true, "[text]");
        }
        #[test]
        fn refused_13() {
            refuses(true, "{a: b}");
        }
    }
    mod g1b {
        use super::*;
        #[test]
        fn native_00() {
            refuses(false, "true");
        } // new-bool-true
        #[test]
        fn native_01() {
            refuses(false, "False");
        } // new-bool-false
        #[test]
        fn native_02() {
            refuses(false, "null");
        } // new-null
        #[test]
        fn native_03() {
            refuses(false, "~");
        } // new-null-tilde
        #[test]
        fn native_04() {
            refuses(false, "42");
        } // new-int
        #[test]
        fn native_05() {
            refuses(false, "-3");
        } // new-negative-int
        #[test]
        fn native_06() {
            refuses(false, "1.2");
        } // new-float-version
        #[test]
        fn native_07() {
            round_trip(false, "1.2.3", "1.2.3");
        } // new-semver
        #[test]
        fn native_08() {
            round_trip(
                false,
                "2 reviewers handle this task",
                "2 reviewers handle this task",
            );
        } // new-digit-sentence
        #[test]
        fn native_09() {
            round_trip(false, "0 failures are expected", "0 failures are expected");
        } // new-zero-sentence
        #[test]
        fn native_10() {
            round_trip(false, ".NET role reviewer", ".NET role reviewer");
        } // new-dotnet
        #[test]
        fn native_11() {
            round_trip(false, "-reviewer", "-reviewer");
        } // new-dash-word
        #[test]
        fn native_12() {
            round_trip(false, "+reviewer", "+reviewer");
        } // new-plus-word
        #[test]
        fn native_13() {
            round_trip(false, "?reviewer", "?reviewer");
        } // new-question-word
        #[test]
        fn native_14() {
            round_trip(false, ":reviewer", ":reviewer");
        } // new-colon-word
        #[test]
        fn native_15() {
            refuses(false, "yes");
        } // new-yes
        #[test]
        fn native_16() {
            refuses(false, "ON");
        } // new-on
        #[test]
        fn native_17() {
            round_trip(false, "yes please review", "yes please review");
        } // new-yes-sentence
        #[test]
        fn native_18() {
            round_trip(
                false,
                "https://example.test/docs",
                "https://example.test/docs",
            );
        } // new-url
        #[test]
        fn native_19() {
            round_trip(
                false,
                "http://localhost:3000/docs",
                "http://localhost:3000/docs",
            );
        } // new-url-port
        #[test]
        fn native_20() {
            round_trip(
                false,
                "https://example.test/docs#review",
                "https://example.test/docs#review",
            );
        } // new-url-fragment
        #[test]
        fn native_21() {
            refuses(false, "alpha\tbeta");
        } // new-plain-tab
        #[test]
        fn native_22() {
            refuses(false, "alphabeta");
        } // new-nel-plain
        #[test]
        fn native_23() {
            refuses(false, "alpha beta");
        } // new-ls-plain
        #[test]
        fn native_24() {
            refuses(false, "alpha beta");
        } // new-ps-plain
        #[test]
        fn native_25() {
            refuses(false, "alpha﻿beta");
        } // new-bom-plain
        #[test]
        fn native_26() {
            refuses(false, "\"alphabeta\"");
        } // new-nel-quoted
        #[test]
        fn native_27() {
            refuses(false, "\"alpha beta\"");
        } // new-ls-quoted
        #[test]
        fn native_28() {
            refuses(false, "\"alpha beta\"");
        } // new-ps-quoted
        #[test]
        fn native_29() {
            refuses(false, "\"alpha﻿beta\"");
        } // new-bom-quoted
        #[test]
        fn native_30() {
            refuses(false, "# comment");
        } // new-comment-only
        #[test]
        fn native_31() {
            refuses(false, "alpha # comment\n  beta");
        } // new-comment-continuation
        #[test]
        fn native_32() {
            round_trip(false, "alpha # See: docs", "alpha");
        } // new-comment-colon
        #[test]
        fn native_33() {
            round_trip(false, "alpha # Notes:", "alpha");
        } // new-comment-terminal-colon
        #[test]
        fn native_34() {
            round_trip(
                false,
                "Review the implementation\n  2 times",
                "Review the implementation 2 times",
            );
        } // new-continuation-digit
        #[test]
        fn native_35() {
            round_trip(false, "The answer is\n  yes", "The answer is yes");
        } // new-continuation-boolean
        #[test]
        fn native_36() {
            refuses(false, ">\n  alpha\n    beta");
        } // new-fold-indent
        #[test]
        fn native_37() {
            refuses(false, ">\n\n  alpha");
        } // new-fold-leading-empty
        #[test]
        fn native_38() {
            refuses(false, ">\n  alpha  ");
        } // new-fold-trailing-space
        #[test]
        fn native_39() {
            refuses(false, ">\n  alpha\n    \n  beta");
        } // new-fold-space-empty
        #[test]
        fn native_40() {
            round_trip(false, "", "");
        } // new-next-empty
        #[test]
        fn native_41() {
            refuses(false, "\n# comment\n  beta");
        } // new-next-comment
        #[test]
        fn native_42() {
            round_trip(false, "\"\"", "");
        } // new-empty-quoted
        #[test]
        fn native_43() {
            round_trip(false, "alpha\n   beta ", "alpha  beta ");
        } // new-unicode-nbsp
        #[test]
        fn native_44() {
            refuses(false, "alpha\t");
        } // trailing-tab
        #[test]
        fn native_45() {
            refuses(false, "alpha\t\n  beta");
        } // first-line-trailing-tab
        #[test]
        fn native_46() {
            refuses(false, "alpha\n  beta\t");
        } // continuation-trailing-tab
        #[test]
        fn native_47() {
            round_trip(false, "alpha #\tcomment", "alpha");
        } // comment-tab
        #[test]
        fn native_48() {
            round_trip(false, "true\n  role", "true role");
        } // continued-boolean
        #[test]
        fn composition_00() {
            refuses(true, "true");
        } // new-bool-true
        #[test]
        fn composition_01() {
            refuses(true, "False");
        } // new-bool-false
        #[test]
        fn composition_02() {
            refuses(true, "null");
        } // new-null
        #[test]
        fn composition_03() {
            refuses(true, "~");
        } // new-null-tilde
        #[test]
        fn composition_04() {
            refuses(true, "42");
        } // new-int
        #[test]
        fn composition_05() {
            refuses(true, "-3");
        } // new-negative-int
        #[test]
        fn composition_06() {
            refuses(true, "1.2");
        } // new-float-version
        #[test]
        fn composition_07() {
            round_trip(true, "1.2.3", "1.2.3");
        } // new-semver
        #[test]
        fn composition_08() {
            round_trip(
                true,
                "2 reviewers handle this task",
                "2 reviewers handle this task",
            );
        } // new-digit-sentence
        #[test]
        fn composition_09() {
            round_trip(true, "0 failures are expected", "0 failures are expected");
        } // new-zero-sentence
        #[test]
        fn composition_10() {
            round_trip(true, ".NET role reviewer", ".NET role reviewer");
        } // new-dotnet
        #[test]
        fn composition_11() {
            round_trip(true, "-reviewer", "-reviewer");
        } // new-dash-word
        #[test]
        fn composition_12() {
            round_trip(true, "+reviewer", "+reviewer");
        } // new-plus-word
        #[test]
        fn composition_13() {
            round_trip(true, "?reviewer", "?reviewer");
        } // new-question-word
        #[test]
        fn composition_14() {
            round_trip(true, ":reviewer", ":reviewer");
        } // new-colon-word
        #[test]
        fn composition_15() {
            refuses(true, "yes");
        } // new-yes
        #[test]
        fn composition_16() {
            refuses(true, "ON");
        } // new-on
        #[test]
        fn composition_17() {
            round_trip(true, "yes please review", "yes please review");
        } // new-yes-sentence
        #[test]
        fn composition_18() {
            round_trip(
                true,
                "https://example.test/docs",
                "https://example.test/docs",
            );
        } // new-url
        #[test]
        fn composition_19() {
            round_trip(
                true,
                "http://localhost:3000/docs",
                "http://localhost:3000/docs",
            );
        } // new-url-port
        #[test]
        fn composition_20() {
            round_trip(
                true,
                "https://example.test/docs#review",
                "https://example.test/docs#review",
            );
        } // new-url-fragment
        #[test]
        fn composition_21() {
            refuses(true, "alpha\tbeta");
        } // new-plain-tab
        #[test]
        fn composition_22() {
            refuses(true, "alphabeta");
        } // new-nel-plain
        #[test]
        fn composition_23() {
            refuses(true, "alpha beta");
        } // new-ls-plain
        #[test]
        fn composition_24() {
            refuses(true, "alpha beta");
        } // new-ps-plain
        #[test]
        fn composition_25() {
            refuses(true, "alpha﻿beta");
        } // new-bom-plain
        #[test]
        fn composition_26() {
            refuses(true, "\"alphabeta\"");
        } // new-nel-quoted
        #[test]
        fn composition_27() {
            refuses(true, "\"alpha beta\"");
        } // new-ls-quoted
        #[test]
        fn composition_28() {
            refuses(true, "\"alpha beta\"");
        } // new-ps-quoted
        #[test]
        fn composition_29() {
            refuses(true, "\"alpha﻿beta\"");
        } // new-bom-quoted
        #[test]
        fn composition_30() {
            refuses(true, "# comment");
        } // new-comment-only
        #[test]
        fn composition_31() {
            refuses(true, "alpha # comment\n  beta");
        } // new-comment-continuation
        #[test]
        fn composition_32() {
            round_trip(true, "alpha # See: docs", "alpha");
        } // new-comment-colon
        #[test]
        fn composition_33() {
            round_trip(true, "alpha # Notes:", "alpha");
        } // new-comment-terminal-colon
        #[test]
        fn composition_34() {
            round_trip(
                true,
                "Review the implementation\n  2 times",
                "Review the implementation 2 times",
            );
        } // new-continuation-digit
        #[test]
        fn composition_35() {
            round_trip(true, "The answer is\n  yes", "The answer is yes");
        } // new-continuation-boolean
        #[test]
        fn composition_36() {
            refuses(true, ">\n  alpha\n    beta");
        } // new-fold-indent
        #[test]
        fn composition_37() {
            refuses(true, ">\n\n  alpha");
        } // new-fold-leading-empty
        #[test]
        fn composition_38() {
            refuses(true, ">\n  alpha  ");
        } // new-fold-trailing-space
        #[test]
        fn composition_39() {
            refuses(true, ">\n  alpha\n    \n  beta");
        } // new-fold-space-empty
        #[test]
        fn composition_40() {
            round_trip(true, "", "");
        } // new-next-empty
        #[test]
        fn composition_41() {
            refuses(true, "\n# comment\n  beta");
        } // new-next-comment
        #[test]
        fn composition_42() {
            round_trip(true, "\"\"", "");
        } // new-empty-quoted
        #[test]
        fn composition_43() {
            round_trip(true, "alpha\n   beta ", "alpha  beta ");
        } // new-unicode-nbsp
        #[test]
        fn composition_44() {
            refuses(true, "alpha\t");
        } // trailing-tab
        #[test]
        fn composition_45() {
            refuses(true, "alpha\t\n  beta");
        } // first-line-trailing-tab
        #[test]
        fn composition_46() {
            refuses(true, "alpha\n  beta\t");
        } // continuation-trailing-tab
        #[test]
        fn composition_47() {
            round_trip(true, "alpha #\tcomment", "alpha");
        } // comment-tab
        #[test]
        fn composition_48() {
            round_trip(true, "true\n  role", "true role");
        } // continued-boolean
    }
}

mod mcp_strings {
    use super::*;

    fn round_trip(c: bool) {
        for args in [
            json!(["", "a\"b", "c\\d", "line\nend", "\u{7f}"]),
            json!({"a\"b": 1, "c\\d": 2}),
            json!("a\"\\"),
        ] {
            let root = project(c);
            let name = "server\"\\\n\u{7f}";
            put(
                root.path(),
                ".mcp.json",
                &json!({"mcpServers": {name: {"command": "cmd\"\\\n\u{7f}", "args": args}}})
                    .to_string(),
            );
            ok(root.path(), c);
            let text = fs::read_to_string(root.path().join(".codex/config.toml")).unwrap();
            let value: toml::Value = toml::from_str(&text).unwrap();
            let server = &value["mcp_servers"][name];
            assert_eq!(server["command"].as_str(), Some("cmd\"\\\n\u{7f}"));
            let expected: Vec<String> = match &args {
                serde_json::Value::Array(a) => {
                    a.iter().map(|v| v.as_str().unwrap().to_owned()).collect()
                }
                serde_json::Value::Object(a) => a.keys().cloned().collect(),
                serde_json::Value::String(a) => a.chars().map(|v| v.to_string()).collect(),
                _ => unreachable!(),
            };
            assert_eq!(
                server["args"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| v.as_str().unwrap().to_owned())
                    .collect::<Vec<_>>(),
                expected
            );
        }
    }
    #[test]
    fn native() {
        round_trip(false);
    }
    #[test]
    fn composition() {
        round_trip(true);
    }
    #[test]
    fn the_environment_is_written_as_it_stands() {
        for c in [false, true] {
            let root = project(c);
            let env = json!({
                "PLAIN": "one", "HOME": "${HOME}/.sample", "EMPTY": "",
                "a\"b\\": "quote \" slash \\ line\nend \u{7f} caf\u{e9}"
            });
            put(
                root.path(),
                ".mcp.json",
                &json!({"mcpServers": {
                    "first": {"command": "one", "env": env},
                    "second": {"command": "two", "env": {}},
                    "third": {"command": "three", "env": null}
                }})
                .to_string(),
            );
            ok(root.path(), c);
            let text = fs::read_to_string(root.path().join(".codex/config.toml")).unwrap();
            let value: toml::Value = toml::from_str(&text).unwrap();
            let servers = &value["mcp_servers"];
            let written: serde_json::Value = servers["first"]["env"].clone().try_into().unwrap();
            assert_eq!(written, env);
            for name in ["second", "third"] {
                assert!(servers[name].get("env").is_none(), "{name}");
            }
        }
    }
    #[test]
    fn an_environment_that_cannot_be_written_is_refused() {
        for c in [false, true] {
            for (env, expected) in [
                (r#""hidden""#, "server \"demo\": env must be an object"),
                (r#"["hidden"]"#, "server \"demo\": env must be an object"),
                (r#"false"#, "server \"demo\": env must be an object"),
                (
                    r#"{"K": 8421}"#,
                    "server \"demo\": env \"K\" must be a string",
                ),
                (
                    r#"{"K": null}"#,
                    "server \"demo\": env \"K\" must be a string",
                ),
                (
                    r#"{"K": ["hidden"]}"#,
                    "server \"demo\": env \"K\" must be a string",
                ),
                (
                    r#"{"K": "hidden\ud800"}"#,
                    "server \"demo\": env \"K\" must be valid Unicode",
                ),
                (
                    r#"{"K\ud800": "hidden"}"#,
                    "server \"demo\": an env name must be valid Unicode",
                ),
            ] {
                let root = project(c);
                put(
                    root.path(),
                    ".mcp.json",
                    &format!(
                        r#"{{"mcpServers": {{"demo": {{"command": "demo", "env": {env}}}}}}}"#
                    ),
                );
                let output = run(root.path(), c, &[]);
                let stderr = String::from_utf8_lossy(&output.stderr);
                assert_eq!(output.status.code(), Some(1), "{env}: {stderr}");
                assert!(stderr.contains(expected), "{env}: {stderr}");
                for value in ["hidden", "8421"] {
                    assert!(!stderr.contains(value), "{env}: {stderr}");
                }
                let config = fs::read_to_string(root.path().join(".codex/config.toml"));
                assert!(config.is_err() || config.is_ok_and(|text| text.is_empty()));
            }
        }
    }
    #[test]
    fn safe_values_keep_bytes() {
        for c in [false, true] {
            for value in [
                "",
                "plain",
                "with space",
                "alpha-beta_23",
                "caf\u{e9}",
                "\u{1f600}",
            ] {
                let root = project(c);
                put(
                    root.path(),
                    ".mcp.json",
                    &json!({"mcpServers": {value: {"command": value, "args": [value]}}})
                        .to_string(),
                );
                ok(root.path(), c);
                let text = fs::read_to_string(root.path().join(".codex/config.toml")).unwrap();
                assert!(text.contains(&format!(
                    "\n[mcp_servers.\"{value}\"]\ncommand = \"{value}\"\nargs = [\"{value}\"]\n"
                )));
            }
        }
    }
}

/// A role text reaches the mirror as it stands: a backslash is no escape and joins no lines.
#[test]
fn a_backslash_of_a_role_text_is_kept() {
    let body = "Keep C:\\new\\path and \\d+ and \\\\ and \"\"\".\nThis line ends in one \\\n  and goes on.\n";
    for form in ["plain", "sections", "full-body"] {
        let c = form != "plain";
        let root = project(c);
        if c {
            let path = root.path().join("config/mir-derivatives.json");
            let mut value: serde_json::Value =
                serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            value.as_object_mut().unwrap().remove("digest");
            value["derivatives"]["agents"]["instructions"] = json!(form);
            value["digest"] = json!(digest::sha256(value.to_string().as_bytes()));
            fs::write(&path, value.to_string()).unwrap();
        }
        role(root.path(), "sample", "", body);
        ok(root.path(), c);
        let value = mirror(root.path(), "sample");
        let text = value["developer_instructions"].as_str().unwrap();
        assert!(text.ends_with(&format!("\n\n{body}")), "{form}: {text}");
    }
}

fn frontmatter_sources() -> Vec<String> {
    let lf = "---\nname: sample\ndescription: Sample role\n---\nOne\nTwo\n";
    vec![
        lf.into(),
        lf.replace('\n', "\r\n"),
        lf.replacen('\n', "\r\n", 1),
        lf.replace("One\n", "One\r\n"),
        lf.replace("---\n", "--- \t\n"),
        lf.replace("---\n", "--- \t\r\n"),
        lf.replace("---\n", "---\r"),
    ]
}

fn frontmatter_body_is_removed(c: bool) {
    for source in frontmatter_sources() {
        let root = project(c);
        put(root.path(), ".claude/agents/sample.md", &source);
        put(root.path(), "CLAUDE.md", &source);
        put(root.path(), "src/CLAUDE.md", &source);
        ok(root.path(), c);
        let value = mirror(root.path(), "sample");
        assert_eq!(value["description"].as_str(), Some("Sample role"));
        assert_eq!(
            value["developer_instructions"].as_str(),
            Some(
                "Use `AGENTS.md` as the shared repository contract.\n\
             Apply only the agent-specific behavior below; do not restate the root contract.\n\nOne\nTwo\n"
            ),
            "source: {source:?}"
        );
        // Contracts retain raw body line endings on both routes.
        let body = if source.contains("One\r\n") {
            "One\r\nTwo\n"
        } else {
            "One\nTwo\n"
        };
        let body = if source.ends_with("Two\r\n") {
            "One\r\nTwo\r\n"
        } else {
            body
        };
        for path in ["AGENTS.md", "src/AGENTS.md"] {
            let output = fs::read_to_string(root.path().join(path)).unwrap();
            assert!(output.ends_with(body), "{path}: {output:?}");
            assert!(!output.contains("name: sample"), "{path}: {output:?}");
        }
    }
}

#[test]
fn native_frontmatter_body_boundaries() {
    frontmatter_body_is_removed(false);
}

#[test]
fn composition_frontmatter_body_boundaries() {
    frontmatter_body_is_removed(true);
}

#[test]
fn selected_sections_cannot_reenter_frontmatter() {
    let root = project(false);
    role(
        root.path(),
        "quality-agent",
        "## Protocol\nHeader secret.\n## Other\n",
        "Visible body.\n",
    );
    ok(root.path(), false);
    let value = mirror(root.path(), "quality-agent");
    let text = value["developer_instructions"].as_str().unwrap();
    assert!(text.contains("Visible body."));
    assert!(!text.contains("Header secret."));
}

#[test]
fn module_frontmatter_body_boundaries() {
    for source in frontmatter_sources() {
        let root = project(true);
        let path = root.path().join("config/mir-derivatives.json");
        let mut value: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        value.as_object_mut().unwrap().remove("digest");
        value["derivatives"]["nested"] = json!("immediate-modules");
        value["digest"] = json!(digest::sha256(value.to_string().as_bytes()));
        fs::write(path, value.to_string()).unwrap();
        put(root.path(), "src/CLAUDE.md", &source);
        ok(root.path(), true);
        let output = fs::read_to_string(root.path().join("src/AGENTS.md")).unwrap();
        assert!(!output.contains("name: sample"), "{output:?}");
        assert!(output.ends_with(&source[source.find("One").unwrap()..]));
    }
}

#[test]
fn unaccepted_frontmatter_and_body_blanks_keep_legacy_bytes() {
    for c in [false, true] {
        for (source, expected) in [
            ("---\nUnclosed\n", ""),
            ("---x\nText\n---\nBody\n", "---x\nText\n---\nBody\n"),
            ("---\nkey: value\n---x\nBody\n", ""),
            ("---\nkey: value\n---\n\n\nBody\n", "\n\nBody\n"),
            ("---\nkey: value\n---", ""),
        ] {
            let root = project(c);
            put(root.path(), "CLAUDE.md", source);
            ok(root.path(), c);
            assert_eq!(
                fs::read_to_string(root.path().join("AGENTS.md")).unwrap(),
                format!(
                    "<!-- GENERATED FILE: edit CLAUDE.md and rerun scripts/generate_codex_derivatives.sh -->\n\n{expected}"
                )
            );
        }
    }
}

#[test]
fn composition_crlf_keeps_baseline_bytes() {
    for prefix in [false, true] {
        let root = project(true);
        put(
            root.path(),
            ".claude/agents/sample.md",
            "---\r\nname: sample\r\ndescription: Sample role\r\n---\r\nOne\r\nTwo\r\n",
        );
        if prefix {
            put(root.path(), "config/prefix.md", "Prefix.\n");
            let path = root.path().join("config/mir-derivatives.json");
            let mut value: serde_json::Value =
                serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            value.as_object_mut().unwrap().remove("digest");
            value["derivatives"]["agents"]["instruction_prefix"] = json!("config/prefix.md");
            value["digest"] = json!(digest::sha256(value.to_string().as_bytes()));
            fs::write(path, value.to_string()).unwrap();
        }
        ok(root.path(), true);
        let header = "# GENERATED FILE: edit .claude/agents/sample.md and rerun scripts/generate_codex_derivatives.sh\nname = \"sample\"\ndescription = \"Sample role\"\n";
        let instructions = if prefix {
            "developer_instructions = \"Prefix.\\n\\nOne\\nTwo\\n\"\n"
        } else {
            "developer_instructions = \"\"\"\nUse `AGENTS.md` as the shared repository contract.\nApply only the agent-specific behavior below; do not restate the root contract.\n\nOne\nTwo\n\"\"\"\n"
        };
        assert_eq!(
            fs::read(root.path().join(".codex/agents/sample.toml")).unwrap(),
            format!("{header}{instructions}").as_bytes()
        );
    }
}

#[test]
fn check_cases_preserve_tree() {
    fn state(root: &Path) -> BTreeMap<std::path::PathBuf, (Vec<u8>, std::time::SystemTime)> {
        tree(root)
            .into_iter()
            .map(|(path, bytes)| {
                let modified = fs::metadata(root.join(&path)).unwrap().modified().unwrap();
                (path, (bytes, modified))
            })
            .collect()
    }
    for c in [false, true] {
        let root = project(c);
        ok(root.path(), c);
        for case in ["equal", "drift", "refused", "external"] {
            if case == "drift" {
                put(root.path(), "AGENTS.md", "drift\n");
            }
            if case == "refused" {
                role(root.path(), "sample", "description: [bad]\n", "Body\n");
            }
            let before = state(root.path());
            let result = if case == "external" {
                let out = root.path().parent().unwrap().join("external-check-output");
                run(
                    root.path(),
                    c,
                    &["--check", "--output-root", out.to_str().unwrap()],
                )
            } else {
                run(root.path(), c, &["--check"])
            };
            let expected = match case {
                "equal" => 0,
                "drift" => 1,
                "refused" => 2,
                _ => 2,
            };
            assert_eq!(result.status.code(), Some(expected), "{result:?}");
            assert_eq!(state(root.path()), before);
        }
    }
}
