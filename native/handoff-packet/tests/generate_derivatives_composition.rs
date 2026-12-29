#![cfg(unix)]
mod nested_and_config {
    use super::*;
    const HEADER: &str = "# GENERATED FILE: edit scripts/generate_codex_derivatives.sh or .mcp.json and rerun the generator\n\n";
    const ROOT_KEYS: &str = "approval_policy  = \"never\" # frozen\nweb_search = \"cached\"\n";
    const FEATURES: &str =
        "[features]\nhooks = true\nshell_snapshot = true\nmulti_agent = true # frozen\n\n";
    const PLUGINS: &str =
        "[plugins.\"z@mir-yoke\"]\nenabled = true\n\n[plugins.\"a@mir-yoke\"]\nenabled = false\n\n";
    const MCP: &str = "[mcp_servers.\"second\"]\ncommand = \"two\"\nargs = [\"b\"]\n\n[mcp_servers.\"first\"]\ncommand = \"one\"\nargs = []\n";
    fn setup(member: &str, mode: Option<&str>) -> tempfile::TempDir {
        let root = fixture();
        let mut v = record();
        v["derivatives"]["preserve"] = json!([]);
        if let Some(mode) = mode {
            v["derivatives"][member] = json!(mode);
        }
        save(root.path(), v);
        root
    }
    fn nested_case(mode: Option<&str>, expected: &[&str]) {
        let root = setup("nested", mode);
        for dir in ["scripts", "src/deep", "starter", "docs", ".x", "Zed"] {
            put(
                root.path(),
                &format!("{dir}/CLAUDE.md"),
                "---\nname: guide\n---\nRead CLAUDE.md.\n",
            );
        }
        fs::create_dir_all(root.path().join("not-file/CLAUDE.md")).unwrap();
        fs::create_dir(root.path().join("linked-file")).unwrap();
        std::os::unix::fs::symlink(
            "../docs/CLAUDE.md",
            root.path().join("linked-file/CLAUDE.md"),
        )
        .unwrap();
        std::os::unix::fs::symlink("docs", root.path().join("linked-dir")).unwrap();
        put(root.path(), "CLAUDE.md", "# Root CLAUDE.md\n");
        let mut guides = expected.iter().map(|dir| {
            let source = format!("{dir}/CLAUDE.md");
            let header = if *dir == "starter" && mode != Some("immediate-modules") {
                "<!-- Mir Yoke publication derivative. After adoption, this repository owns this file and HARNESS.md remains canonical. -->".to_owned()
            } else {
                format!("<!-- GENERATED FILE: edit {source} and rerun scripts/generate_codex_derivatives.sh -->")
            };
            let filename = if mode == Some("immediate-modules") { "CLAUDE.md" } else { "AGENTS.md" };
            (PathBuf::from(format!("{dir}/AGENTS.md")), format!("{header}\n\nRead {filename}.\n").into_bytes())
        }).collect::<BTreeMap<_, _>>();
        let out = scratch();
        ok(run(
            root.path(),
            &["--output-root", out.path().to_str().unwrap()],
        ));
        guides.insert("AGENTS.md".into(), b"<!-- GENERATED FILE: edit CLAUDE.md and rerun scripts/generate_codex_derivatives.sh -->\n\n# Root CLAUDE.md\n".to_vec());
        let actual = tree(out.path())
            .into_iter()
            .filter(|(p, _)| p.file_name().is_some_and(|n| n == "AGENTS.md"))
            .map(|(p, (bytes, _))| (p, bytes))
            .collect::<BTreeMap<_, _>>();
        assert_eq!(actual, guides);
        let manifest: Value =
            serde_json::from_str(&read(out.path(), ".codex-sync/manifest.json")).unwrap();
        let nested = manifest["mappings"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["notes"] == "Path-scoped Codex instructions")
            .cloned()
            .collect::<Vec<_>>();
        assert_eq!(nested, expected.iter().map(|dir| json!({"source":format!("{dir}/CLAUDE.md"),"targets":[format!("{dir}/AGENTS.md")],"change_scope":"content","sync_policy":"regenerate","owner":"project-maintainer","notes":"Path-scoped Codex instructions"})).collect::<Vec<_>>());
        ok(run(root.path(), &[]));
        for (path, bytes) in &guides {
            assert_eq!(fs::read(root.path().join(path)).unwrap(), *bytes);
        }
        ok(run(root.path(), &["--check"]));
        let changed = expected
            .first()
            .map_or("AGENTS.md".to_owned(), |dir| format!("{dir}/AGENTS.md"));
        let old = read(root.path(), &changed);
        put(root.path(), &changed, &old.replacen('G', "g", 1));
        let before = tree(root.path());
        assert!(!run(root.path(), &["--check"]).status.success());
        assert_eq!(tree(root.path()), before);
    }
    #[test]
    fn nested_none() {
        nested_case(Some("none"), &[]);
    }
    #[test]
    fn nested_project_recursive() {
        nested_case(Some("project-recursive"), &["scripts", "src/deep"]);
    }
    #[test]
    fn nested_immediate_modules() {
        nested_case(
            Some("immediate-modules"),
            &["Zed", "docs", "scripts", "starter"],
        );
    }
    #[test]
    fn nested_absent() {
        nested_case(None, &["scripts", "src/deep", "starter"]);
    }

    fn config_case(mode: Option<&str>) {
        for mcp in [false, true] {
            for plugins in [false, true] {
                let root = setup("config", mode);
                if !plugins {
                    put(root.path(), ".claude/settings.json", "{}");
                }
                if mcp {
                    put(
                        root.path(),
                        ".mcp.json",
                        r#"{"mcpServers":{"second":{"command":"two","args":["b"]},"first":{"command":"one"}}}"#,
                    );
                }
                let mut expected = format!("{HEADER}{ROOT_KEYS}");
                if mode.is_some() {
                    expected.push_str("project_doc_fallback_filenames = [\"AGENTS.md\"]\n");
                }
                expected.push_str(if mode == Some("compact-restricted") {
                    "project_doc_max_bytes = 8192\n\n"
                } else {
                    "project_doc_max_bytes = 32768\n\n"
                });
                if mode == Some("native-agents") {
                    expected.push_str("[agents]\nenabled = true\n\n");
                }
                expected.push_str(FEATURES);
                if mode == Some("compact-restricted") {
                    expected.push_str("[apps._default]\nenabled = false\n\n[plugins.\"github@openai-curated\"]\nenabled = false\n\n");
                }
                if mode.is_some() {
                    if plugins {
                        expected.push_str(PLUGINS);
                    }
                    if mcp {
                        expected.push_str(MCP);
                    }
                } else {
                    if mcp {
                        expected.push('\n');
                        expected.push_str(MCP);
                    }
                    if plugins {
                        if !expected.ends_with("\n\n") {
                            expected.push('\n');
                        }
                        expected.push_str(PLUGINS);
                    }
                }
                let expected = format!("{}\n", expected.trim_end_matches('\n'));
                let out = scratch();
                ok(run(
                    root.path(),
                    &["--output-root", out.path().to_str().unwrap()],
                ));
                assert_eq!(
                    read(out.path(), ".codex/config.toml"),
                    expected,
                    "{mode:?}, mcp={mcp}, plugins={plugins}"
                );
                ok(run(root.path(), &[]));
                assert_eq!(read(root.path(), ".codex/config.toml"), expected);
                ok(run(root.path(), &["--check"]));
                put(
                    root.path(),
                    ".codex/config.toml",
                    &expected.replace("web_search = \"cached\"", "web_search = \"disabled\""),
                );
                let before = tree(root.path());
                assert!(!run(root.path(), &["--check"]).status.success());
                assert_eq!(tree(root.path()), before);
                put(
                    root.path(),
                    ".codex/config.toml",
                    &expected.replace("# frozen", "# changed"),
                );
                refusal_message(root.path(), "permissions digest mismatch");
            }
        }
    }
    #[test]
    fn config_native_agents() {
        config_case(Some("native-agents"));
    }
    #[test]
    fn config_agents_fallback() {
        config_case(Some("agents-fallback"));
    }
    #[test]
    fn config_compact_restricted() {
        config_case(Some("compact-restricted"));
    }
    #[test]
    fn config_absent() {
        config_case(None);
    }
}
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};
#[path = "../src/digest.rs"]
mod digest;
fn scratch() -> tempfile::TempDir {
    tempfile::tempdir_in(fs::canonicalize(std::env::temp_dir()).unwrap()).unwrap()
}
const FIX: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/derivatives-composition"
);
fn put(root: &Path, path: &str, text: &str) {
    let target = root.join(path);
    fs::create_dir_all(target.parent().unwrap()).unwrap();
    fs::write(target, text).unwrap();
}
fn read(root: &Path, path: &str) -> String {
    fs::read_to_string(root.join(path)).unwrap()
}
fn record() -> Value {
    serde_json::from_str(&read(Path::new(FIX), "record.json")).unwrap()
}
fn save(root: &Path, mut value: Value) {
    value.as_object_mut().unwrap().remove("digest");
    value["digest"] = json!(digest::sha256(
        serde_json::to_string(&value).unwrap().as_bytes()
    ));
    put(root, "config/mir-derivatives.json", &value.to_string());
}
fn fixture() -> tempfile::TempDir {
    let root = scratch();
    for (target, source) in [
        ("CLAUDE.md", "CLAUDE.md"),
        (".claude/agents/role.md", "role.md"),
        (".claude/settings.json", "settings.json"),
        (".codex/config.toml", "preimage.toml"),
        ("config/mir-derivatives.json", "record.json"),
    ] {
        put(
            root.path(),
            target,
            &fs::read_to_string(Path::new(FIX).join(source)).unwrap(),
        );
    }
    put(
        root.path(),
        ".mir/repo-profile.toml",
        "[repo]\nslug = \"synthetic\"\n",
    );
    put(
        root.path(),
        ".claude/settings.local.json",
        "{\"enabledPlugins\":{\"local@mir-yoke\":true}}",
    );
    put(
        root.path(),
        ".claude/hooks/lib/generated.txt",
        "generated\n",
    );
    root
}
fn run(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_mir"))
        .arg("generate-derivatives")
        .arg("--project-root")
        .arg(root)
        .arg("--composition")
        .args(args)
        .output()
        .unwrap()
}
fn ok(output: Output) {
    assert!(output.status.success(), "{output:?}");
}
fn tree(root: &Path) -> BTreeMap<PathBuf, (Vec<u8>, u64)> {
    let mut result = BTreeMap::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(path) = pending.pop() {
        let info = fs::symlink_metadata(&path).unwrap();
        let bytes = if info.is_symlink() {
            fs::read_link(&path)
                .unwrap()
                .as_os_str()
                .as_encoded_bytes()
                .to_vec()
        } else if info.is_dir() {
            pending.extend(fs::read_dir(&path).unwrap().map(|x| x.unwrap().path()));
            vec![]
        } else {
            fs::read(&path).unwrap()
        };
        result.insert(
            path.strip_prefix(root).unwrap().into(),
            (
                bytes,
                info.modified()
                    .unwrap()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos() as u64,
            ),
        );
    }
    result
}
fn refuse(root: &Path) {
    let before = tree(root);
    for args in [vec![], vec!["--check"]] {
        let output = run(root, &args);
        assert!(!output.status.success(), "{output:?}");
        assert!(
            !String::from_utf8_lossy(&output.stderr).contains("usage:"),
            "{output:?}"
        );
        assert_eq!(tree(root), before);
    }
    let out = scratch();
    let output = run(
        root,
        &["--output-root", out.path().join("output").to_str().unwrap()],
    );
    assert!(!output.status.success());
    assert!(!out.path().join("output").exists());
    assert_eq!(tree(root), before);
}
#[test]
fn canonical_digest_vector() {
    let mut value = record();
    let expected = value.as_object_mut().unwrap().remove("digest").unwrap();
    assert_eq!(
        expected,
        "e7447c196f149c790a53c5df1dc00bf5740cb5e36df34e38527a464731ad51e6"
    );
    assert_eq!(digest::sha256(value.to_string().as_bytes()), expected);
    let root = fixture();
    ok(run(root.path(), &[]));
}
#[test]
fn switches_frozen_bytes_and_full_body() {
    let root = fixture();
    let renderer = "templates/common-harness/scripts/render-hook-configs.py";
    put(
        root.path(),
        renderer,
        &read(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."),
            renderer,
        ),
    );
    put(
        root.path(),
        "config/project-hooks.json",
        r#"{"schema_version":2,"events":{"PostCompact":[{"runtimes":["claude","codex"],"hooks":[{"native":{"executable":".mir/bin/project-hooks","args":["post-compact"]},"timeout":5,"statusMessage":"Synthetic hook"}]}]}}"#,
    );
    let out = scratch();
    ok(run(
        root.path(),
        &[
            "--output-root",
            out.path().join("output").to_str().unwrap(),
            "--platform",
            "windows",
            "--shell",
            "pwsh",
        ],
    ));
    let config = read(out.path(), "output/.codex/config.toml");
    assert!(config.contains("\n\napproval_policy  = \"never\" # frozen\nweb_search"));
    assert!(config.contains("shell_snapshot = true\nmulti_agent = true # frozen\n\n"));
    assert!(config.contains("[plugins.\"z@mir-yoke\"]\nenabled = true\n"));
    assert!(config.contains("[plugins.\"a@mir-yoke\"]\nenabled = false\n"));
    assert!(config.find("z@mir-yoke").unwrap() < config.find("a@mir-yoke").unwrap());
    for skipped in ["local@", "bad@", "skip@", "sandbox_mode"] {
        assert!(!config.contains(skipped));
    }
    let role = read(out.path(), "output/.codex/agents/main-orchestrator.toml");
    assert!(role.contains("## Synthetic Custom Section\nRetain this entire section."));
    // Full-body text keeps double quotes raw and escapes backslashes for TOML.
    assert!(role.contains("Say \"hi\" and keep C:\\\\path."));
    let parsed: toml::Value = toml::from_str(&role).unwrap();
    assert!(
        parsed["developer_instructions"]
            .as_str()
            .unwrap()
            .contains("Say \"hi\" and keep C:\\path.")
    );
    // Plugin tables are separated by exactly one blank line.
    assert!(!config.contains("\n\n\n"));
    assert!(role.contains("sandbox_mode = \"read-only\""));
    toml::from_str::<toml::Value>(&config).unwrap();
    let manifest = read(out.path(), "output/.codex-sync/manifest.json");
    assert!(!manifest.contains(".codex/hooks.json"));
    assert!(manifest.contains(".claude/settings.json"));
    assert!(!out.path().join("output/.codex/hooks.json").exists());
}
#[test]
fn full_body_preserves_repository_extension_and_read_only_sandbox() {
    let root = fixture();
    let central = "# Role\n\n## Startup Protocol\nCentral read-only instructions.\n";
    let extension = r#"<!-- mir:role-extension:begin role=main-orchestrator -->
## Repository-specific requirements

These requirements apply within the shared role's authority.
They cannot grant permissions or replace shared safety rules.
Keep synthetic \paths, "quoted values", and triple quotes: """.

<!-- mir:role-extension:end role=main-orchestrator -->
"#;
    let body = format!("{central}\n{extension}");
    put(
        root.path(),
        ".claude/agents/role.md",
        &format!(
            "---\nname: main-orchestrator\ndescription: Synthetic composed role\ndisallowedTools: Write, Edit\n---\n{body}"
        ),
    );
    ok(run(root.path(), &[]));
    let rendered = read(root.path(), ".codex/agents/main-orchestrator.toml");
    let parsed: toml::Value = toml::from_str(&rendered).unwrap();
    let instructions = parsed["developer_instructions"].as_str().unwrap();
    assert!(instructions.ends_with(&body));
    for part in [central, extension, "## Repository-specific requirements"] {
        assert_eq!(instructions.matches(part).count(), 1);
    }
    assert_eq!(parsed["sandbox_mode"].as_str(), Some("read-only"));
    assert_eq!(rendered.matches("sandbox_mode =").count(), 1);
    let before = tree(root.path());
    ok(run(root.path(), &[]));
    assert_eq!(tree(root.path()), before);
    ok(run(root.path(), &["--check"]));

    let mut value = record();
    value["derivatives"]["agents"]["instructions"] = json!("sections");
    save(root.path(), value);
    refusal_message(
        root.path(),
        "extension-requires-full-body: main-orchestrator",
    );
}
#[test]
fn sections_and_read_only_rule() {
    let root = fixture();
    let mut value = record();
    value["derivatives"]["agents"]["instructions"] = json!("sections");
    save(root.path(), value);
    ok(run(root.path(), &[]));
    let role = read(root.path(), ".codex/agents/main-orchestrator.toml");
    assert!(role.contains("Selected section."));
    assert!(!role.contains("Synthetic Custom Section"));
    assert!(role.contains("sandbox_mode = \"read-only\""));
    let source = read(root.path(), ".claude/agents/role.md").replace("Write, Edit", "Write");
    put(root.path(), ".claude/agents/role.md", &source);
    ok(run(root.path(), &[]));
    assert!(!read(root.path(), ".codex/agents/main-orchestrator.toml").contains("sandbox_mode"));
}
#[test]
fn preserve_and_check() {
    let root = fixture();
    for path in [
        ".codex/README.md",
        ".codex/hooks.json",
        ".codex/hooks/lib/authored.txt",
    ] {
        put(root.path(), path, "authored\n");
    }
    let before = tree(root.path());
    ok(run(root.path(), &[]));
    for path in [
        ".codex/README.md",
        ".codex/hooks.json",
        ".codex/hooks/lib",
        ".codex/hooks/lib/authored.txt",
    ] {
        assert_eq!(tree(root.path())[Path::new(path)], before[Path::new(path)]);
    }
    let manifest = read(root.path(), ".codex-sync/manifest.json");
    for path in [".codex/README.md", ".codex/hooks.json", ".codex/hooks/lib"] {
        assert!(!manifest.contains(path));
    }
    put(root.path(), ".codex/README.md", "changed authored\n");
    ok(run(root.path(), &["--check"]));
    let mut generated = fs::read(root.path().join("AGENTS.md")).unwrap();
    generated[0] ^= 1;
    fs::write(root.path().join("AGENTS.md"), generated).unwrap();
    assert_eq!(run(root.path(), &["--check"]).status.code(), Some(1));
    let out = scratch();
    ok(run(
        root.path(),
        &["--output-root", out.path().join("output").to_str().unwrap()],
    ));
    for path in [".codex/README.md", ".codex/hooks.json", ".codex/hooks/lib"] {
        assert!(!out.path().join("output").join(path).exists());
    }
}
#[test]
fn invalid_records_refuse_atomically() {
    let cases: Vec<(String, Value)> =
        serde_json::from_str(&read(Path::new(FIX), "refusals.json")).unwrap();
    for (pointer, bad) in cases {
        let root = fixture();
        let mut v = record();
        let (parent, key) = pointer.rsplit_once('/').unwrap();
        v.pointer_mut(parent)
            .unwrap()
            .as_object_mut()
            .unwrap()
            .insert(key.into(), bad);
        save(root.path(), v);
        refuse(root.path());
    }
    for text in [
        read(Path::new(FIX), "record.json").replacen(
            "\"schema\":",
            "\"schema\":\"mir.derivatives@1\",\"schema\":",
            1,
        ),
        record().to_string().replace("full-body", "sections"),
        record()
            .to_string()
            .replace("\"mode\":", "\"mode\":\"frozen\",\"mode\":"),
    ] {
        let root = fixture();
        put(root.path(), "config/mir-derivatives.json", &text);
        refuse(root.path());
    }
}
#[test]
fn frozen_failures_refuse_atomically() {
    for replacement in [
        Some("approval_policy = \"never\"\n[features]\nmulti_agent = true # frozen\n"),
        Some("approval_policy  = \"never\" # frozen\n"),
        None,
        Some("approval_policy = \"\"\"\nnever\n\"\"\"\n[features]\nmulti_agent = true\n"),
        Some(
            "approval_policy = \"never\"\napproval_policy = \"never\"\n[features]\nmulti_agent = true\n",
        ),
    ] {
        let root = fixture();
        match replacement {
            Some(text) => put(root.path(), ".codex/config.toml", text),
            None => fs::remove_file(root.path().join(".codex/config.toml")).unwrap(),
        };
        refuse(root.path());
    }
    let root = fixture();
    let mut v = record();
    v["derivatives"]["permissions"]["digest"] = json!("0".repeat(64));
    save(root.path(), v);
    refuse(root.path());
}
#[test]
fn bounded_utf8_regular_record_and_required_profile() {
    for case in ["missing-profile", "large", "utf8", "missing-record"] {
        let root = fixture();
        match case {
            "missing-profile" => {
                fs::remove_file(root.path().join(".mir/repo-profile.toml")).unwrap()
            }
            "large" => put(
                root.path(),
                "config/mir-derivatives.json",
                &" ".repeat(1024 * 1024 + 1),
            ),
            "utf8" => fs::write(root.path().join("config/mir-derivatives.json"), [255]).unwrap(),
            _ => fs::remove_file(root.path().join("config/mir-derivatives.json")).unwrap(),
        };
        refuse(root.path());
    }
    #[cfg(unix)]
    {
        let root = fixture();
        fs::remove_file(root.path().join("config/mir-derivatives.json")).unwrap();
        std::os::unix::fs::symlink(
            Path::new(FIX).join("record.json"),
            root.path().join("config/mir-derivatives.json"),
        )
        .unwrap();
        refuse(root.path());
    }
}
#[test]
fn partial_preserve_skips_library_reads_and_owned_tree_replacement() {
    let root = fixture();
    let mut v = record();
    v["derivatives"]["preserve"] = json!([
        ".codex/hooks/lib/generated.txt",
        ".codex/agents/main-orchestrator.toml",
        ".agents/skills"
    ]);
    save(root.path(), v);
    for path in [
        ".codex/hooks/lib/generated.txt",
        ".codex/agents/main-orchestrator.toml",
        ".agents/skills/authored/SKILL.md",
    ] {
        put(root.path(), path, "authored\n");
    }
    put(root.path(), ".codex/hooks/lib/stale.txt", "obsolete\n");
    put(root.path(), ".codex/agents/stale.toml", "obsolete\n");
    put(root.path(), ".claude/hooks/lib/fresh.txt", "fresh\n");
    let before = tree(root.path());
    ok(run(root.path(), &[]));
    for path in [
        ".codex/hooks/lib/generated.txt",
        ".codex/agents/main-orchestrator.toml",
        ".agents/skills/authored/SKILL.md",
    ] {
        assert_eq!(tree(root.path())[Path::new(path)], before[Path::new(path)]);
    }
    assert!(!root.path().join(".codex/hooks/lib/stale.txt").exists());
    // Q3: "separate tracked cleanup grants plus the old mapping; every legacy,
    // edited or unproved orphan is kept and named."
    assert_eq!(read(root.path(), ".codex/agents/stale.toml"), "obsolete\n");
    assert_eq!(read(root.path(), ".codex/hooks/lib/fresh.txt"), "fresh\n");
    ok(run(root.path(), &["--check"]));
}
#[test]
fn canonical_unicode_and_escaping() {
    let root = fixture();
    let mut v = record();
    v["repository"] = json!("synth\u{e9}tic");
    put(
        root.path(),
        ".mir/repo-profile.toml",
        "[repo]\nslug = \"synth\u{e9}tic\"\n",
    );
    put(
        root.path(),
        ".claude/settings.json",
        &json!({"enabledPlugins":{"quote\"\\\t\u{7f}\u{e9}@mir-yoke":true}}).to_string(),
    );
    save(root.path(), v);
    ok(run(root.path(), &[]));
    let config = read(root.path(), ".codex/config.toml");
    let parsed: toml::Value = toml::from_str(&config).unwrap();
    assert_eq!(
        parsed["plugins"]["quote\"\\\t\u{7f}\u{e9}@mir-yoke"]["enabled"].as_bool(),
        Some(true)
    );
}
#[test]
fn protected_generated_keys_and_full_body_toml_escaping() {
    let root = fixture();
    let mut v = record();
    let lines =
        "web_search = \"disabled\" # frozen\ncommand = \"authored\"\nhooks = false # frozen\n";
    put(
        root.path(),
        ".codex/config.toml",
        "web_search = \"disabled\" # frozen\ncommand = \"authored\"\n[features]\nhooks = false # frozen\n",
    );
    v["derivatives"]["permissions"]["keys"] = json!(["web_search", "command", "features.hooks"]);
    v["derivatives"]["permissions"]["digest"] = json!(digest::sha256(lines.as_bytes()));
    save(root.path(), v);
    put(
        root.path(),
        ".mcp.json",
        r#"{"mcpServers":{"synthetic":{"command":"example","args":[]}}}"#,
    );
    let source = read(root.path(), ".claude/agents/role.md")
        + "\nPath: C:\\synthetic\\new and \"\"\"quotes\"\"\".\n";
    put(root.path(), ".claude/agents/role.md", &source);
    ok(run(root.path(), &[]));
    let config: toml::Value = toml::from_str(&read(root.path(), ".codex/config.toml")).unwrap();
    assert_eq!(config["web_search"].as_str(), Some("disabled"));
    assert_eq!(config["features"]["hooks"].as_bool(), Some(false));
    assert_eq!(
        config["mcp_servers"]["synthetic"]["command"].as_str(),
        Some("example")
    );
    let role: toml::Value =
        toml::from_str(&read(root.path(), ".codex/agents/main-orchestrator.toml")).unwrap();
    assert!(
        role["developer_instructions"]
            .as_str()
            .unwrap()
            .contains("Path: C:\\synthetic\\new and \"\"\"quotes\"\"\".")
    );
}

fn settings_hooks() -> tempfile::TempDir {
    let root = fixture();
    let mut v = record();
    v["derivatives"]["hooks"] = json!("codex-from-settings");
    v["derivatives"]["preserve"] = json!([".codex/README.md", ".codex/hooks/lib"]);
    save(root.path(), v);
    put(
        root.path(),
        ".claude/settings.json",
        &read(Path::new(FIX), "hooks-settings.json"),
    );
    put(root.path(), ".claude/settings.local.json", "not JSON");
    root
}
const HOOKS_EXPECTED: &str = r#"{
  "hooks": {
    "SessionStart": [
      {
        "matcher": "startup",
        "hooks": [
          {
            "type": "command",
            "command": "cd \"$(git rev-parse --show-toplevel)\" && CLAUDE_PROJECT_DIR=\"$PWD\" .claude/hooks/start \u00e9 \ud83d\ude80"
          },
          {
            "command": "echo outside",
            "type": "command"
          },
          {
            "type": "prompt",
            "prompt": "synthetic",
            "extra": [
              true,
              null,
              {},
              []
            ]
          }
        ]
      }
    ],
    "SessionEnd": [
      {
        "hooks": [
          {
            "timeout": 3,
            "type": "command",
            "command": "cd \"$(git rev-parse --show-toplevel)\" && CLAUDE_PROJECT_DIR=\"$PWD\" .claude/hooks/end"
          },
          {
            "type": "prompt",
            "prompt": "end",
            "timeout": 3
          }
        ]
      }
    ]
  }
}
"#;
#[test]
fn hooks_literal_output_manifest_and_check() {
    let root = settings_hooks();
    let out = scratch();
    ok(run(
        root.path(),
        &["--output-root", out.path().join("output").to_str().unwrap()],
    ));
    assert_eq!(read(out.path(), "output/.codex/hooks.json"), HOOKS_EXPECTED);
    let manifest: Value =
        serde_json::from_str(&read(out.path(), "output/.codex-sync/manifest.json")).unwrap();
    let mappings = manifest["mappings"].as_array().unwrap();
    assert_eq!(mappings[0]["source"], "CLAUDE.md");
    assert_eq!(
        mappings[1],
        json!({"source":".claude/settings.json","targets":[".codex/hooks.json"],"change_scope":"content","sync_policy":"regenerate","owner":"project-maintainer","notes":"Root-resolved shared hooks with Codex event limits"})
    );
    ok(run(root.path(), &[]));
    assert_eq!(read(root.path(), ".codex/hooks.json"), HOOKS_EXPECTED);
    ok(run(root.path(), &["--check"]));
    let mut bytes = fs::read(root.path().join(".codex/hooks.json")).unwrap();
    bytes[0] ^= 1;
    fs::write(root.path().join(".codex/hooks.json"), bytes).unwrap();
    let drift = tree(root.path());
    assert_eq!(run(root.path(), &["--check"]).status.code(), Some(1));
    assert_eq!(tree(root.path()), drift);
}
#[test]
fn hooks_empty_and_absent() {
    for text in [r#"{"hooks":{}}"#, "{}"] {
        let root = settings_hooks();
        put(root.path(), ".claude/settings.json", text);
        ok(run(root.path(), &[]));
        assert_eq!(
            read(root.path(), ".codex/hooks.json"),
            "{\n  \"hooks\": {}\n}\n"
        );
    }
}
/// A project that takes every job from the account plugin says so with an empty list of events.
#[test]
fn a_definition_without_events_registers_no_hook() {
    let repository = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let root = project_hook_fixture();
    let mut v = record();
    v["derivatives"]["preserve"] = json!([]);
    save(root.path(), v);
    put(
        root.path(),
        "config/project-hooks.json",
        r#"{"schema_version":1,"events":{}}"#,
    );
    let out = scratch();
    ok(run(
        root.path(),
        &["--output-root", out.path().to_str().unwrap()],
    ));
    // The same holds for this repository: the plugin gives the start text, a second one would repeat it.
    let own: Value =
        serde_json::from_str(&read(&repository, "harness/project-hooks.json")).unwrap();
    assert_eq!((&own["jobs"], &own["except"]), (&json!("all"), &json!([])));
    for registrations in [".claude/settings.json", ".codex/hooks.json"] {
        let empty = "{\n  \"hooks\": {}\n}\n";
        assert_eq!(read(out.path(), registrations), empty);
        let own: Value = serde_json::from_str(&read(&repository, registrations)).unwrap();
        assert_eq!(own["hooks"], json!({}), "{registrations}");
    }
}
#[test]
fn hooks_settings_override_central_registrations() {
    let root = settings_hooks();
    let renderer = "templates/common-harness/scripts/render-hook-configs.py";
    put(
        root.path(),
        renderer,
        &read(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."),
            renderer,
        ),
    );
    put(
        root.path(),
        "config/project-hooks.json",
        r#"{"schema_version":2,"events":{"PostCompact":[{"runtimes":["claude","codex"],"hooks":[{"native":{"executable":".mir/bin/project-hooks","args":["post-compact"]},"timeout":5,"statusMessage":"Synthetic hook"}]}]}}"#,
    );
    let out = scratch();
    ok(run(
        root.path(),
        &["--output-root", out.path().join("output").to_str().unwrap()],
    ));
    assert_eq!(read(out.path(), "output/.codex/hooks.json"), HOOKS_EXPECTED);
    let manifest: Value =
        serde_json::from_str(&read(out.path(), "output/.codex-sync/manifest.json")).unwrap();
    let central = manifest["mappings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["source"] == "config/project-hooks.json")
        .unwrap();
    assert_eq!(central["targets"], json!([".claude/settings.json"]));
}
#[test]
fn hooks_python_execution_parity() {
    let root = settings_hooks();
    let text = read(Path::new(FIX), "hooks-settings.json")
        .replace("\\u00e9", "\u{e9}")
        .replace("\\ud83d\\ude80", "\u{1f680}");
    put(root.path(), ".claude/settings.json", &text);
    let python = Command::new("python3")
        .args([
            "-I",
            "-c",
            r#"
import json
from pathlib import Path
hooks = json.loads(Path(".claude/settings.json").read_text()).get("hooks", {})
hooks.pop("StopFailure", None)
for event, groups in hooks.items():
    for group in groups:
        for hook in group["hooks"]:
            command = hook.get("command", "")
            if hook.get("type") == "command" and command.startswith(".claude/hooks/"):
                hook["command"] = ('cd "$(git rev-parse --show-toplevel)" && '
                                   'CLAUDE_PROJECT_DIR="$PWD" ' + command)
            if event == "SessionEnd":
                hook["timeout"] = 3
Path("expected.json").write_text(json.dumps({"hooks": hooks}, indent=2) + "\n")
"#,
        ])
        .current_dir(root.path())
        .output()
        .unwrap();
    ok(python);
    ok(run(root.path(), &[]));
    assert_eq!(
        read(root.path(), ".codex/hooks.json"),
        read(root.path(), "expected.json")
    );
}
/// A session can stand in any folder of a project, and a path can hold a space.
#[cfg(unix)]
#[test]
fn a_generated_hook_command_starts_from_a_subfolder_of_a_path_with_a_space() {
    use std::os::unix::fs::PermissionsExt;
    let settings = json!({ "hooks": { "SessionStart": [{ "hooks": [
        { "type": "command", "command": ".claude/hooks/start.sh", "timeout": 5 },
    ] }] } });
    let mut forms = std::collections::BTreeSet::new();
    for mode in [
        "codex-from-settings",
        "five-event-project",
        "supported-root-path",
        "shared-events-root-exec",
    ] {
        let source = fixture();
        let mut v = record();
        v["derivatives"]["hooks"] = json!(mode);
        v["derivatives"]["preserve"] = json!([]);
        save(source.path(), v);
        put(
            source.path(),
            ".claude/settings.json",
            &settings.to_string(),
        );
        ok(run(source.path(), &[]));
        let hooks: Value = serde_json::from_str(&read(source.path(), ".codex/hooks.json")).unwrap();
        let command = &hooks["hooks"]["SessionStart"][0]["hooks"][0]["command"];
        let command = command.as_str().unwrap();
        forms.insert(command.to_owned());

        let folder = scratch();
        let project = folder.path().join("a project \u{e9}");
        put(
            &project,
            ".claude/hooks/start.sh",
            "#!/bin/sh\nprintf '%s|' \"$0\" \"${CLAUDE_PROJECT_DIR:-}\"\ncat\n",
        );
        let script = project.join(".claude/hooks/start.sh");
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        fs::create_dir_all(project.join("sub folder/deep")).unwrap();
        let git = ["-c", "init.templateDir=", "init", "-q"];
        let git = Command::new("git").args(git).current_dir(&project).output();
        ok(git.unwrap());
        for place in ["", "sub folder/deep"] {
            let output = Command::new("/bin/sh")
                .args(["-c", command])
                .current_dir(project.join(place))
                .env_remove("CLAUDE_PROJECT_DIR")
                .output()
                .unwrap();
            let text = String::from_utf8(output.stdout).unwrap();
            let words: Vec<&str> = text.split('|').collect();
            assert!(output.status.success(), "{mode} {place}: {command}");
            assert!(
                words[0].ends_with(".claude/hooks/start.sh"),
                "{mode}: {text}"
            );
            // This form hands the project over by the folder of the session alone.
            if mode != "supported-root-path" {
                assert_eq!(Path::new(words[1]), project, "{mode} {place}");
            }
        }
    }
    assert_eq!(forms.len(), 4, "{forms:?}");
}
#[test]
fn hooks_record_refusals() {
    for bad in [
        json!("other"),
        json!("Absent"),
        json!(true),
        json!(null),
        json!([]),
        json!({}),
        json!({"codex-from-settings": null}),
        json!(3),
    ] {
        let root = settings_hooks();
        ok(run(root.path(), &[]));
        let mut v: Value =
            serde_json::from_str(&read(root.path(), "config/mir-derivatives.json")).unwrap();
        v["derivatives"]["hooks"] = bad;
        save(root.path(), v);
        refuse(root.path());
    }
    for preserved in [".codex/hooks.json", ".codex"] {
        let root = settings_hooks();
        ok(run(root.path(), &[]));
        let mut v: Value =
            serde_json::from_str(&read(root.path(), "config/mir-derivatives.json")).unwrap();
        v["derivatives"]["preserve"] = json!([preserved]);
        save(root.path(), v);
        refuse(root.path());
    }
    let root = settings_hooks();
    ok(run(root.path(), &[]));
    let mut v: Value =
        serde_json::from_str(&read(root.path(), "config/mir-derivatives.json")).unwrap();
    v["derivatives"].as_object_mut().unwrap().remove("hooks");
    put(root.path(), "config/mir-derivatives.json", &v.to_string());
    refuse(root.path());
}
#[test]
fn hooks_shape_and_float_refusals() {
    for text in [
        r#"{"hooks":null}"#,
        r#"{"hooks":[]}"#,
        r#"{"hooks":{"Start":{}}}"#,
        r#"{"hooks":{"Start":[[]]}}"#,
        r#"{"hooks":{"Start":[{}]}}"#,
        r#"{"hooks":{"Start":[{"hooks":{}}]}}"#,
        r#"{"hooks":{"Start":[{"hooks":[3]}]}}"#,
        r#"{"hooks":{"Start":[{"hooks":[{"extra":1.0}]}]}}"#,
        r#"{"hooks":{"Start":[{"hooks":[{"extra":1e3}]}]}}"#,
    ] {
        let root = settings_hooks();
        ok(run(root.path(), &[]));
        put(root.path(), ".claude/settings.json", text);
        refuse(root.path());
    }
}
#[test]
fn hooks_settings_bounded_utf8_no_symlinks() {
    for case in ["large", "utf8", "missing", "symlink"] {
        let root = settings_hooks();
        ok(run(root.path(), &[]));
        let path = root.path().join(".claude/settings.json");
        match case {
            "large" => fs::write(path, " ".repeat(1024 * 1024 + 1)).unwrap(),
            "utf8" => fs::write(path, [255]).unwrap(),
            "missing" => fs::remove_file(path).unwrap(),
            _ => {
                #[cfg(unix)]
                {
                    fs::remove_file(&path).unwrap();
                    std::os::unix::fs::symlink(Path::new(FIX).join("hooks-settings.json"), path)
                        .unwrap();
                }
            }
        }
        refuse(root.path());
    }
}

const REVIEWER_VECTOR: &str = "{\"derivatives\":{\"only\":\"reviewer\"},\"digest\":\"829c949a9622047595577929ffdc0a8d8909721fb7913268dfc0aab060a7387f\",\"renderer_contract\":1,\"repository\":\"demo\",\"schema\":\"mir.derivatives@1\"}\n";
const SHELL_VECTOR: &str = "{\"derivatives\":{\"agents\":{\"instructions\":\"full-body\"},\"config\":\"native-agents\",\"hooks\":\"shared-events\",\"identity\":\"family-if-profile-absent\",\"nested\":\"none\",\"permissions\":{\"digest\":\"8ccef35ef19dd19d35e6addb431aa47207b0cc3e97870cc162184280ea39c1c7\",\"keys\":[\"approval_policy\",\"features.multi_agent\"],\"mode\":\"frozen\"},\"preserve\":[],\"skills\":{\"delivery\":\"file-copy\",\"profiles\":\"both\",\"sources\":[\".claude/skills/demo/SKILL.md\"]}},\"digest\":\"7607b91e0e63dff03285350907ac17d385b0ec10bbf6551e981108fc125f67ee\",\"renderer_contract\":1,\"repository\":\"demo\",\"schema\":\"mir.derivatives@1\"}\n";
fn refusal_message(root: &Path, expected: &str) {
    refuse(root);
    let output = run(root, &[]);
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.ends_with(&format!("{expected}\n")),
        "expected {expected:?}: {stderr}"
    );
}
#[test]
fn published_vectors_and_digest_precedence() {
    for (vector, members) in [(REVIEWER_VECTOR, "reviewer"), (SHELL_VECTOR, "")] {
        let root = fixture();
        put(
            root.path(),
            ".mir/repo-profile.toml",
            "[repo]\nslug = \"demo\"\n",
        );
        put(
            root.path(),
            ".codex/config.toml",
            "approval_policy = \"never\" # keep\r\nother = 42\n[features]\n  multi_agent = true\n",
        );
        put(root.path(), "config/mir-derivatives.json", vector);
        if members == "reviewer" {
            reviewer_sources(root.path(), false);
            ok(run(root.path(), &[]));
            ok(run(root.path(), &["--check"]));
        } else {
            put(
                root.path(),
                ".claude/skills/demo/SKILL.md",
                "# Synthetic skill\n",
            );
            ok(run(root.path(), &[]));
            ok(run(root.path(), &["--check"]));
        }
        put(
            root.path(),
            "config/mir-derivatives.json",
            &vector.replacen("demo", "dEmo", 1),
        );
        refusal_message(root.path(), "record digest mismatch");
    }
}
fn skills() -> Value {
    json!({"delivery":"file-link","profiles":"both","sources":[".claude/skills/demo/SKILL.md"]})
}
#[test]
fn closed_member_values_render() {
    let mut cases = Vec::new();
    for value in ["none", "project-recursive", "immediate-modules"] {
        cases.push(("nested", json!(value)));
    }
    for value in ["native-agents", "agents-fallback", "compact-restricted"] {
        cases.push(("config", json!(value)));
    }
    for (member, value) in cases {
        let root = fixture();
        let mut v = record();
        v["derivatives"][member] = value;
        v["derivatives"]["preserve"] = json!([]);
        save(root.path(), v);
        ok(run(root.path(), &[]));
    }
    for value in ["reviewer", "reviewer-and-entrypoint"] {
        let root = fixture();
        let mut v = record();
        v["derivatives"] = json!({"only": value});
        v["repository"] = json!("demo");
        put(
            root.path(),
            ".mir/repo-profile.toml",
            "[repo]\nslug = \"demo\"\n",
        );
        save(root.path(), v);
        reviewer_sources(root.path(), value == "reviewer-and-entrypoint");
        ok(run(root.path(), &[]));
        ok(run(root.path(), &["--check"]));
    }
}
fn reviewer_sources(root: &Path, entry: bool) {
    let (s, a) = (
        ".claude/skills/demo-code-review/SKILL.md",
        ".claude/agents/demo-code-reviewer.md",
    );
    let (so, ao) = (
        ".agents/skills/demo-code-review/SKILL.md",
        ".codex/agents/demo-code-reviewer.toml",
    );
    let (mut canonical, mut generated) = (vec![s, a], vec![so, ao]);
    if entry {
        canonical.insert(0, "CLAUDE.md");
        generated.insert(0, "AGENTS.md");
    }
    put(root,"harness/project-agent-kit.json", &json!({"schema_version":5,"project_slug":"demo","generation":{"canonical":canonical,"generated":generated}}).to_string());
    put(
        root,
        s,
        "---\nname: demo-code-review\ndescription: Synthetic skill\n---\nReview evidence.\n",
    );
    put(
        root,
        a,
        "---\nname: demo-code-reviewer\ndescription: Synthetic reviewer\ntools: Read, Glob, Grep\ndisallowedTools: Write, Edit\n---\nReview evidence.\n",
    );
}
#[test]
fn new_member_shapes_are_closed() {
    let mut cases = Vec::new();
    for member in ["hooks", "nested", "config", "identity", "only", "skills"] {
        for bad in [
            json!("wrong"),
            json!(true),
            json!(null),
            json!([]),
            json!({}),
        ] {
            cases.push((member, bad));
        }
    }
    for (key, bad) in [
        ("delivery", json!({"file-link":null})),
        ("profiles", json!({"both":null})),
        ("delivery", json!("wrong")),
        ("profiles", json!("wrong")),
        ("extra", json!(true)),
        ("sources", json!([])),
        ("sources", json!("wrong")),
    ] {
        let mut value = skills();
        value[key] = bad;
        cases.push(("skills", value));
    }
    for (member, value) in [
        ("hooks", "shared-events"),
        ("hooks", "shared-events-root-exec"),
        ("nested", "none"),
        ("config", "native-agents"),
        ("identity", "family-if-profile-absent"),
    ] {
        cases.push((member, json!({value:null})));
    }
    let mut missing = skills();
    missing.as_object_mut().unwrap().remove("sources");
    cases.push(("skills", missing));
    for sources in [
        vec![".claude/skills/z/SKILL.md", ".claude/skills/a/SKILL.md"],
        vec![".claude/skills/a/SKILL.md", ".claude/skills/a/SKILL.md"],
        vec![".claude/skills//SKILL.md"],
        vec![".claude/skills/./SKILL.md"],
        vec![".claude/skills/../SKILL.md"],
        vec![".claude/skills/a/b/SKILL.md"],
        vec![".claude/skills/a\\b/SKILL.md"],
        vec![".claude/skills/a\0b/SKILL.md"],
        vec!["other/a/SKILL.md"],
        vec![".claude/skills/a/OTHER.md"],
    ] {
        let mut value = skills();
        value["sources"] = json!(sources);
        cases.push(("skills", value));
    }
    for (member, value) in cases {
        let root = fixture();
        let mut v = record();
        v["derivatives"][member] = value;
        save(root.path(), v);
        refuse(root.path());
        assert!(
            !String::from_utf8_lossy(&run(root.path(), &[]).stderr)
                .contains("member not supported")
        );
    }
}
#[test]
fn hooks_preservation_conflict_for_every_mode() {
    for mode in [
        "codex-from-settings",
        "five-event-project",
        "supported-root-path",
        "shared-events",
        "shared-events-root-exec",
    ] {
        for path in [".codex/hooks.json", ".codex"] {
            let root = fixture();
            let mut v = record();
            v["derivatives"]["hooks"] = json!(mode);
            v["derivatives"]["preserve"] = json!([path]);
            save(root.path(), v);
            refusal_message(root.path(), "hooks cannot also be preserved");
        }
    }
}
#[test]
fn identity_profile_and_family_render_the_same_bytes() {
    let root = fixture();
    let out = scratch();
    let baseline = out.path().join("baseline");
    ok(run(
        root.path(),
        &["--output-root", baseline.to_str().unwrap()],
    ));
    let mut v = record();
    v["derivatives"]["identity"] = json!("family-if-profile-absent");
    save(root.path(), v.clone());
    // A matching Profile does not consult malformed fallback evidence.
    put(root.path(), ".mir/harness-config.json", "{");
    let matching = out.path().join("matching");
    ok(run(
        root.path(),
        &["--output-root", matching.to_str().unwrap()],
    ));
    assert_eq!(tree_bytes(&baseline), tree_bytes(&matching));
    fs::remove_file(root.path().join(".mir/repo-profile.toml")).unwrap();
    put(
        root.path(),
        ".mir/harness-config.json",
        r#"{"family_slug":"synthetic","other":true}"#,
    );
    let family = out.path().join("family");
    ok(run(
        root.path(),
        &["--output-root", family.to_str().unwrap()],
    ));
    assert_eq!(tree_bytes(&baseline), tree_bytes(&family));
    ok(run(root.path(), &[]));
    ok(run(root.path(), &["--check"]));
    assert!(!root.path().join(".mir/repo-profile.toml").exists());
    v["derivatives"].as_object_mut().unwrap().remove("identity");
    save(root.path(), v);
    refuse(root.path());
}
fn tree_bytes(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    tree(root)
        .into_iter()
        .map(|(p, (bytes, _))| (p, bytes))
        .collect()
}
#[test]
fn identity_existing_profile_never_falls_back() {
    for case in ["mismatch", "malformed", "symlink", "directory"] {
        let root = fixture();
        let mut v = record();
        v["derivatives"]["identity"] = json!("family-if-profile-absent");
        save(root.path(), v);
        put(
            root.path(),
            ".mir/harness-config.json",
            r#"{"family_slug":"synthetic"}"#,
        );
        let profile = root.path().join(".mir/repo-profile.toml");
        match case {
            "mismatch" => fs::write(profile, "[repo]\nslug = \"other\"\n").unwrap(),
            "malformed" => fs::write(profile, "[").unwrap(),
            "directory" => {
                fs::remove_file(&profile).unwrap();
                fs::create_dir(profile).unwrap();
            }
            _ => {
                #[cfg(unix)]
                {
                    fs::remove_file(&profile).unwrap();
                    put(
                        root.path(),
                        ".mir/profile-evidence.toml",
                        "[repo]\nslug = \"synthetic\"\n",
                    );
                    std::os::unix::fs::symlink("profile-evidence.toml", profile).unwrap();
                }
            }
        }
        refuse(root.path());
    }
}
#[test]
fn identity_family_evidence_is_bounded_regular_utf8_json() {
    for case in [
        "missing",
        "symlink",
        "malformed",
        "nonobject",
        "nonstring",
        "mismatch",
        "directory",
        "large",
        "utf8",
        "missing-key",
    ] {
        let root = fixture();
        let mut v = record();
        v["derivatives"]["identity"] = json!("family-if-profile-absent");
        save(root.path(), v);
        fs::remove_file(root.path().join(".mir/repo-profile.toml")).unwrap();
        let path = root.path().join(".mir/harness-config.json");
        match case {
            "missing" => (),
            "symlink" => {
                #[cfg(unix)]
                {
                    put(
                        root.path(),
                        ".mir/family-evidence.json",
                        r#"{"family_slug":"synthetic"}"#,
                    );
                    std::os::unix::fs::symlink("family-evidence.json", path).unwrap();
                }
            }
            "directory" => fs::create_dir(path).unwrap(),
            "large" => fs::write(path, " ".repeat(1024 * 1024 + 1)).unwrap(),
            "utf8" => fs::write(path, [255]).unwrap(),
            _ => fs::write(
                path,
                match case {
                    "malformed" => "{",
                    "nonobject" => "[]",
                    "nonstring" => r#"{"family_slug":1}"#,
                    "mismatch" => r#"{"family_slug":"other"}"#,
                    _ => "{}",
                },
            )
            .unwrap(),
        }
        refuse(root.path());
    }
}
#[test]
fn duplicate_new_fields_and_mixed_forms_are_refused() {
    for (member, value) in [
        ("identity", json!("family-if-profile-absent")),
        ("nested", json!("none")),
        ("only", json!("reviewer")),
        ("skills", skills()),
    ] {
        let root = fixture();
        let mut v = record();
        v["derivatives"][member] = value.clone();
        save(root.path(), v);
        let text = read(root.path(), "config/mir-derivatives.json");
        let needle = format!("\"{member}\":{value}");
        put(
            root.path(),
            "config/mir-derivatives.json",
            &text.replace(&needle, &format!("{needle},{needle}")),
        );
        refuse(root.path());
    }
    let root = fixture();
    let mut v = record();
    v["derivatives"] = json!({"only":"reviewer", "agents":{"instructions":"full-body"}});
    save(root.path(), v);
    refuse(root.path());
}

mod skill_cases {
    use super::*;
    #[cfg(unix)]
    #[test]
    fn staged_links_prune_and_manifest_source_order() {
        for shape in ["file-link", "directory-link", "directory-link-staged"] {
            let root = fixture(shape, "both");
            let mut v = record();
            v["derivatives"]["skills"] = json!({"delivery":shape,"profiles":"both","sources":[".claude/skills/demo/SKILL.md", ".claude/skills/z/SKILL.md"]});
            save(root.path(), v);
            put(root.path(), ".claude/skills/z/SKILL.md", "second\n");
            let stale = root.path().join(".codex-sync/staging/.agents/skills/old");
            fs::create_dir_all(stale.parent().unwrap()).unwrap();
            std::os::unix::fs::symlink("../../../../.claude/skills/old", &stale).unwrap();
            ok(run(root.path(), &[]));
            assert!(fs::symlink_metadata(stale).is_err());
            let manifest: Value =
                serde_json::from_str(&read(root.path(), ".codex-sync/manifest.json")).unwrap();
            assert_eq!(
                manifest["mappings"][2]["source"],
                if shape == "file-link" {
                    ".claude/skills/demo/SKILL.md"
                } else {
                    ".claude/skills/demo"
                }
            );
            assert_eq!(
                manifest["mappings"][3]["source"],
                if shape == "file-link" {
                    ".claude/skills/z/SKILL.md"
                } else {
                    ".claude/skills/z"
                }
            );
            ok(run(root.path(), &["--check"]));
        }
    }
    const SHAPES: [&str; 4] = [
        "file-link",
        "directory-link",
        "directory-link-staged",
        "file-copy",
    ];
    fn fixture(shape: &str, profiles: &str) -> tempfile::TempDir {
        let root = super::fixture();
        let mut v = record();
        v["derivatives"]["skills"] = json!({"delivery":shape,"profiles":profiles,"sources":[".claude/skills/demo/SKILL.md"]});
        save(root.path(), v);
        put(
            root.path(),
            ".claude/skills/demo/SKILL.md",
            "Exact bytes.\r\n",
        );
        root
    }
    fn member(shape: &str) -> &'static str {
        if shape.starts_with("directory-") {
            ".agents/skills/demo"
        } else {
            ".agents/skills/demo/SKILL.md"
        }
    }
    #[test]
    fn shapes_manifest_output_in_place_and_drift() {
        for shape in SHAPES {
            let root = fixture(shape, "both");
            let out = scratch();
            let output = out.path().join("output");
            ok(run(
                root.path(),
                &["--output-root", output.to_str().unwrap()],
            ));
            let expected = match shape {
                "file-link" => {
                    json!({"source":".claude/skills/demo/SKILL.md","targets":[".agents/skills/demo/SKILL.md"],"change_scope":"content","sync_policy":"symlink","owner":"project-maintainer","notes":"Project skill file link"})
                }
                "directory-link" => {
                    json!({"source":".claude/skills/demo","targets":[".agents/skills/demo"],"change_scope":"content","sync_policy":"symlink","owner":"project-maintainer","notes":"Project skill directory link"})
                }
                "directory-link-staged" => {
                    json!({"source":".claude/skills/demo","targets":[".agents/skills/demo",".codex-sync/staging/.agents/skills/demo"],"change_scope":"content","sync_policy":"symlink","owner":"project-maintainer","notes":"Project skill directory links with staging"})
                }
                _ => {
                    json!({"source":".claude/skills/demo/SKILL.md","targets":[".agents/skills/demo/SKILL.md"],"change_scope":"content","sync_policy":"regenerate","owner":"project-maintainer","notes":"Project skill file copy"})
                }
            };
            let manifest: Value =
                serde_json::from_str(&read(&output, ".codex-sync/manifest.json")).unwrap();
            assert_eq!(manifest["mappings"][2], expected);
            assert!(
                !manifest["notes"]
                    .as_str()
                    .unwrap()
                    .contains("no repo-local")
            );
            for target in [&output, root.path()] {
                if target == root.path() {
                    ok(run(root.path(), &[]));
                }
                let info = fs::symlink_metadata(target.join(member(shape))).unwrap();
                if shape == "file-copy" {
                    assert!(info.is_file() && !info.is_symlink());
                    assert_eq!(
                        fs::read(target.join(member(shape))).unwrap(),
                        b"Exact bytes.\r\n"
                    );
                } else {
                    #[cfg(unix)]
                    {
                        assert!(info.is_symlink());
                        assert_eq!(
                            fs::read_link(target.join(member(shape))).unwrap(),
                            Path::new(if shape == "file-link" {
                                "../../../.claude/skills/demo/SKILL.md"
                            } else {
                                "../../.claude/skills/demo"
                            })
                        );
                    }
                }
                let staged = target.join(".codex-sync/staging/.agents/skills/demo");
                if shape == "directory-link-staged" {
                    #[cfg(unix)]
                    assert_eq!(
                        fs::read_link(staged).unwrap(),
                        Path::new("../../../../.claude/skills/demo")
                    );
                } else {
                    assert!(fs::symlink_metadata(staged).is_err());
                }
            }
            ok(run(root.path(), &["--check"]));
            let before = tree(root.path());
            ok(run(root.path(), &[]));
            assert_eq!(tree(root.path()), before);
            let path = root.path().join(member(shape));
            fs::remove_file(&path).unwrap();
            assert_eq!(run(root.path(), &["--check"]).status.code(), Some(1));
            ok(run(root.path(), &[]));
            if shape == "file-copy" {
                fs::write(&path, b"changed").unwrap();
            } else {
                #[cfg(unix)]
                {
                    fs::remove_file(&path).unwrap();
                    std::os::unix::fs::symlink("foreign", &path).unwrap();
                }
            }
            assert!(!run(root.path(), &["--check"]).status.success());
            ok(run(root.path(), &[]));
            fs::rename(&path, path.with_file_name("stale")).unwrap();
            assert!(!run(root.path(), &["--check"]).status.success());
        }
    }
    #[test]
    fn profiles_and_defaults() {
        for profiles in ["both", "full-only"] {
            for option in [None, Some("core"), Some("full")] {
                let root = fixture("file-copy", profiles);
                let args = option.map_or(vec![], |p| vec!["--skill-profile", p]);
                ok(run(root.path(), &args));
                let selected = profiles == "both" || option != Some("core");
                assert_eq!(root.path().join(member("file-copy")).exists(), selected);
                ok(run(root.path(), &[args.as_slice(), &["--check"]].concat()));
                let manifest: Value =
                    serde_json::from_str(&read(root.path(), ".codex-sync/manifest.json")).unwrap();
                assert_eq!(
                    manifest["mappings"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|m| m["source"] == ".claude/skills/demo/SKILL.md"),
                    selected
                );
            }
        }
    }
    #[test]
    fn option_refusals_precede_rendering() {
        let root = fixture("file-copy", "both");
        ok(run(root.path(), &[]));
        for args in [
            vec!["--skill-profile", "other"],
            vec!["--skill-profile", "core", "--skill-profile", "full"],
            vec!["--skill-profile"],
        ] {
            let before = tree(root.path());
            assert_eq!(run(root.path(), &args).status.code(), Some(2));
            assert_eq!(tree(root.path()), before);
        }
        let before = tree(root.path());
        let output = Command::new(env!("CARGO_BIN_EXE_mir"))
            .args([
                "generate-derivatives",
                "--project-root",
                root.path().to_str().unwrap(),
                "--skill-profile",
                "core",
            ])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert_eq!(tree(root.path()), before);
    }
    #[test]
    fn stale_owned_members_are_pruned() {
        for shape in SHAPES {
            let root = fixture(shape, "full-only");
            ok(run(root.path(), &[]));
            let path = root.path().join(member(shape));
            let old = root.path().join(".agents/skills/old");
            fs::rename(
                if shape.starts_with("directory-") {
                    path.as_path()
                } else {
                    path.parent().unwrap()
                },
                &old,
            )
            .unwrap();
            if shape != "file-copy" {
                #[cfg(unix)]
                {
                    let old = if shape == "file-link" {
                        old.join("SKILL.md")
                    } else {
                        old
                    };
                    fs::remove_file(&old).unwrap();
                    std::os::unix::fs::symlink(
                        if shape == "file-link" {
                            "../../../.claude/skills/old/SKILL.md"
                        } else {
                            "../../.claude/skills/old"
                        },
                        old,
                    )
                    .unwrap();
                }
            }
            assert_eq!(run(root.path(), &["--check"]).status.code(), Some(1));
            ok(run(root.path(), &[]));
            assert!(fs::symlink_metadata(root.path().join(".agents/skills/old")).is_err());
            ok(run(root.path(), &["--skill-profile", "core"]));
            assert!(!root.path().join(".agents/skills").exists());
            assert!(
                !root
                    .path()
                    .join(".codex-sync/staging/.agents/skills")
                    .exists()
            );
        }
    }
    #[test]
    fn foreign_entries_refuse_without_writes() {
        for shape in SHAPES {
            for case in ["file", "link", "extra-child", "other-shape", "staging"] {
                let root = fixture(shape, "both");
                ok(run(root.path(), &[]));
                match case {
                    "file" => put(root.path(), ".agents/skills/aaa", "foreign"),
                    "extra-child" => put(root.path(), ".agents/skills/aaa/extra", "foreign"),
                    "other-shape" if shape.starts_with("directory-") => {
                        put(root.path(), ".agents/skills/aaa/SKILL.md", "foreign")
                    }
                    _ => {
                        #[cfg(unix)]
                        {
                            let path = if case == "staging" {
                                ".codex-sync/staging/.agents/skills/aaa"
                            } else {
                                ".agents/skills/aaa"
                            };
                            fs::create_dir_all(root.path().join(path).parent().unwrap()).unwrap();
                            std::os::unix::fs::symlink(
                                if case == "other-shape" {
                                    "../../.claude/skills/aaa"
                                } else {
                                    "foreign"
                                },
                                root.path().join(path),
                            )
                            .unwrap();
                        }
                    }
                }
                let before = tree(root.path());
                for args in [vec![], vec!["--check"]] {
                    let result = run(root.path(), &args);
                    assert!(!result.status.success(), "{shape} {case}");
                    assert!(
                        String::from_utf8_lossy(&result.stderr).contains("/aaa"),
                        "{result:?}"
                    );
                    assert_eq!(tree(root.path()), before);
                }
            }
        }
    }
    #[test]
    fn sources_must_be_bounded_regular_utf8() {
        for shape in SHAPES {
            for case in ["missing", "file-link", "directory-link", "utf8", "large"] {
                let root = fixture(shape, "both");
                ok(run(root.path(), &[]));
                let path = root.path().join(".claude/skills/demo/SKILL.md");
                match case {
                    "missing" => fs::remove_file(path).unwrap(),
                    "utf8" => fs::write(path, [255]).unwrap(),
                    "large" => fs::write(path, vec![b'a'; 1024 * 1024 + 1]).unwrap(),
                    _ => {
                        #[cfg(unix)]
                        {
                            fs::remove_file(&path).unwrap();
                            let link = if case == "file-link" {
                                path
                            } else {
                                fs::remove_dir(path.parent().unwrap()).unwrap();
                                path.parent().unwrap().to_path_buf()
                            };
                            std::os::unix::fs::symlink("missing", link).unwrap();
                        }
                    }
                }
                refuse(root.path());
            }
        }
    }
    #[test]
    fn composition_omits_empty_hook_directory() {
        let root = super::fixture();
        let out = scratch();
        ok(run(
            root.path(),
            &["--output-root", out.path().join("output").to_str().unwrap()],
        ));
        assert!(!out.path().join("output/.codex/hooks").exists());
        put(root.path(), ".codex/hooks/lib/authored", "preserved\n");
        ok(run(root.path(), &[]));
        assert_eq!(
            read(root.path(), ".codex/hooks/lib/authored"),
            "preserved\n"
        );
        let mut v = record();
        v["derivatives"]["preserve"] = json!([]);
        save(root.path(), v);
        let next = out.path().join("with-library");
        ok(run(root.path(), &["--output-root", next.to_str().unwrap()]));
        assert_eq!(read(&next, ".codex/hooks/lib/generated.txt"), "generated\n");
    }
}

mod additional_hooks {
    use super::*;
    const PYTHON: &str = r#"import json, re, sys
from pathlib import Path
mode = sys.argv[1]
hooks = json.loads(Path('.claude/settings.json').read_text(encoding='utf-8')).get('hooks') or {}
if mode == 'five-event-project':
    hooks = {k: hooks[k] for k in ['PreToolUse','PostToolUse','PermissionRequest','SessionStart','PreCompact'] if hooks.get(k) is not None}
    for event, groups in hooks.items():
        for group in groups:
            for handler in group['hooks']:
                c = handler['command']
                runtime = 'MIR_RUNTIME=codex ' if event == 'SessionStart' and group.get('matcher') in (None,'') and c == '.claude/hooks/session-start.sh' else ''
                handler['command'] = 'project_root="$(git rev-parse --show-toplevel)" && CLAUDE_PROJECT_DIR="$project_root" MIR_PROJECT_DIR="$project_root" ' + runtime + '"$project_root/' + c + '"'
    doc = {'description':'GENERATED FILE: edit .claude/settings.json and rerun scripts/generate_codex_derivatives.sh','hooks':hooks}
elif mode == 'supported-root-path':
    hooks = {k:v for k,v in hooks.items() if k in ['PreToolUse','PermissionRequest','PostToolUse','PreCompact','PostCompact','SessionStart','SubagentStart','SubagentStop','UserPromptSubmit','Stop']}
    for groups in hooks.values():
        for group in groups:
            for handler in group.setdefault('hooks', []):
                c = handler.get('command')
                match = re.fullmatch(r'(\.claude/hooks/[^\s]+)(.*)', c) if isinstance(c,str) else None
                if match:
                    handler['command'] = '"$(git rev-parse --show-toplevel)/' + match[1] + '"' + match[2]
    doc = {'hooks':hooks}
elif mode == 'shared-events-root-exec':
    settings = json.loads(Path('.claude/settings.json').read_text(encoding='utf-8'))
    hooks = settings.get('hooks')
    if not isinstance(hooks, dict):
        raise SystemExit("ERROR: settings has no hooks object")
    def rooted_command(command):
        if not re.fullmatch(r"(?:\.claude|scripts)/[A-Za-z0-9._/-]+", command):
            return command
        return (
            "bash -c 'repo_root=\"$(git rev-parse --show-toplevel)\" "
            "&& export CLAUDE_PROJECT_DIR=\"$repo_root\" "
            f"&& exec \"$repo_root/{command}\"'"
        )
    generated = {}
    for event, groups in hooks.items():
        if event == "StopFailure":
            continue
        if not isinstance(groups, list):
            raise SystemExit("ERROR: invalid hook groups")
        normalized_groups = []
        for group in groups:
            if not isinstance(group, dict):
                raise SystemExit("ERROR: invalid hook group")
            normalized = dict(group)
            handlers = normalized.get("hooks")
            if not isinstance(handlers, list):
                raise SystemExit("ERROR: invalid hook handlers")
            normalized_handlers = []
            for handler in handlers:
                if not isinstance(handler, dict):
                    raise SystemExit("ERROR: invalid hook handler")
                normalized_handler = dict(handler)
                command = normalized_handler.get("command")
                if isinstance(command, str):
                    normalized_handler["command"] = rooted_command(command)
                normalized_handlers.append(normalized_handler)
            normalized["hooks"] = normalized_handlers
            normalized_groups.append(normalized)
        generated[event] = normalized_groups
    doc = {'description':'GENERATED FILE: edit .claude/settings.json and rerun scripts/generate_codex_derivatives.sh','hooks':generated}
else:
    hooks.pop('StopFailure', None)
    doc = {'hooks':hooks}
sys.stdout.buffer.write((json.dumps(doc,ensure_ascii=False,indent=2)+'\n').encode('utf-8'))
"#;
    const SOURCE_0: &str = "{\"hooks\":{\"StopFailure\":[{\"hooks\":[{\"command\":\"ignored\"}]}],\"PostCompact\":[{\"hooks\":[{\"command\":\".claude/hooks/post --tail\"}]}],\"SessionStart\":[{\"hooks\":[{\"command\":\".claude/hooks/session-start.sh\",\"extra\":\"\u{e9}\u{1f680}\"}],\"extra\":true},{\"matcher\":null,\"hooks\":[{\"command\":\".claude/hooks/session-start.sh\"}]},{\"matcher\":\"\",\"hooks\":[{\"command\":\".claude/hooks/session-start.sh\"}]},{\"matcher\":\"x\",\"hooks\":[{\"command\":\".claude/hooks/session-start.sh\"}]},{\"hooks\":[{\"command\":\".claude/hooks/other\"}]}],\"PreCompact\":[],\"PreToolUse\":[{\"matcher\":\"Bash\",\"hooks\":[{\"type\":\"command\",\"command\":\".claude/hooks/tool\\t--arg\",\"timeout\":8},{\"command\":\"echo outside\"},{\"command\":\".claude/hooks/session-start.sh\"}],\"extra\":17}],\"PermissionRequest\":[],\"PostToolUse\":[],\"SubagentStart\":[],\"SubagentStop\":[],\"UserPromptSubmit\":[],\"Stop\":[],\"Unknown\":[{\"hooks\":[{\"command\":\"unknown\"}]}],\"SessionEnd\":[{\"hooks\":[{\"command\":\".claude/hooks/end\",\"timeout\":29}]}]}}";
    const EXPECTED_0: &str = concat!(
        r#"{
  "description": "GENERATED FILE: edit .claude/settings.json and rerun scripts/generate_codex_derivatives.sh",
  "hooks": {
    "PreToolUse": [
      {
        "matcher": "Bash",
        "hooks": [
          {
            "type": "command",
            "command": "project_root=\"$(git rev-parse --show-toplevel)\" && CLAUDE_PROJECT_DIR=\"$project_root\" MIR_PROJECT_DIR=\"$project_root\" \"$project_root/.claude/hooks/tool\t--arg\"",
            "timeout": 8
          },
          {
            "command": "project_root=\"$(git rev-parse --show-toplevel)\" && CLAUDE_PROJECT_DIR=\"$project_root\" MIR_PROJECT_DIR=\"$project_root\" \"$project_root/echo outside\""
          },
          {
            "command": "project_root=\"$(git rev-parse --show-toplevel)\" && CLAUDE_PROJECT_DIR=\"$project_root\" MIR_PROJECT_DIR=\"$project_root\" \"$project_root/.claude/hooks/session-start.sh\""
          }
        ],
        "extra": 17
      }
    ],
    "PostToolUse": [],
    "PermissionRequest": [],
    "SessionStart": [
      {
        "hooks": [
          {
            "command": "project_root=\"$(git rev-parse --show-toplevel)\" && CLAUDE_PROJECT_DIR=\"$project_root\" MIR_PROJECT_DIR=\"$project_root\" MIR_RUNTIME=codex \"$project_root/.claude/hooks/session-start.sh\"",
            "extra": ""#,
        "\u{e9}",
        "\u{1f680}",
        r#""
          }
        ],
        "extra": true
      },
      {
        "matcher": null,
        "hooks": [
          {
            "command": "project_root=\"$(git rev-parse --show-toplevel)\" && CLAUDE_PROJECT_DIR=\"$project_root\" MIR_PROJECT_DIR=\"$project_root\" MIR_RUNTIME=codex \"$project_root/.claude/hooks/session-start.sh\""
          }
        ]
      },
      {
        "matcher": "",
        "hooks": [
          {
            "command": "project_root=\"$(git rev-parse --show-toplevel)\" && CLAUDE_PROJECT_DIR=\"$project_root\" MIR_PROJECT_DIR=\"$project_root\" MIR_RUNTIME=codex \"$project_root/.claude/hooks/session-start.sh\""
          }
        ]
      },
      {
        "matcher": "x",
        "hooks": [
          {
            "command": "project_root=\"$(git rev-parse --show-toplevel)\" && CLAUDE_PROJECT_DIR=\"$project_root\" MIR_PROJECT_DIR=\"$project_root\" \"$project_root/.claude/hooks/session-start.sh\""
          }
        ]
      },
      {
        "hooks": [
          {
            "command": "project_root=\"$(git rev-parse --show-toplevel)\" && CLAUDE_PROJECT_DIR=\"$project_root\" MIR_PROJECT_DIR=\"$project_root\" \"$project_root/.claude/hooks/other\""
          }
        ]
      }
    ],
    "PreCompact": []
  }
}
"#
    );
    const SOURCE_1: &str = "{\"hooks\":{\"StopFailure\":[{\"hooks\":[{\"command\":\"ignored\"}]}],\"PostCompact\":[{\"hooks\":[{\"command\":\".claude/hooks/post --tail\"}]}],\"SessionStart\":[{\"hooks\":[{\"command\":\".claude/hooks/session-start.sh\",\"extra\":\"\u{e9}\u{1f680}\"}],\"extra\":true},{\"matcher\":null,\"hooks\":[{\"command\":\".claude/hooks/session-start.sh\"}]},{\"matcher\":\"\",\"hooks\":[{\"command\":\".claude/hooks/session-start.sh\"}]},{\"matcher\":\"x\",\"hooks\":[{\"command\":\".claude/hooks/session-start.sh\"}]},{\"hooks\":[{\"command\":\".claude/hooks/other\"}]}],\"PreCompact\":[],\"PreToolUse\":[{\"matcher\":\"Bash\",\"hooks\":[{\"type\":\"command\",\"command\":\".claude/hooks/tool\\t--arg\",\"timeout\":8},{\"command\":\"echo outside\"},{\"command\":\".claude/hooks/x\\nno\"},{\"command\":\".claude/hooks/x\u{85}tail\"},{\"command\":\".claude/hooks/x\\u001ctail\"},{\"command\":7},{\"type\":\"prompt\"},{\"command\":\".claude/hooks/\"},{\"command\":\".claude/hooks/session-start.sh\"}],\"extra\":17}],\"PermissionRequest\":[],\"PostToolUse\":[],\"SubagentStart\":[],\"SubagentStop\":[],\"UserPromptSubmit\":[],\"Stop\":[{\"extra\":false}],\"Unknown\":[{\"hooks\":[{\"command\":\"unknown\"}]}],\"SessionEnd\":[{\"hooks\":[{\"command\":\".claude/hooks/end\",\"timeout\":29}]}]}}";
    const EXPECTED_1: &str = concat!(
        r#"{
  "hooks": {
    "PostCompact": [
      {
        "hooks": [
          {
            "command": "\"$(git rev-parse --show-toplevel)/.claude/hooks/post\" --tail"
          }
        ]
      }
    ],
    "SessionStart": [
      {
        "hooks": [
          {
            "command": "\"$(git rev-parse --show-toplevel)/.claude/hooks/session-start.sh\"",
            "extra": ""#,
        "\u{e9}",
        "\u{1f680}",
        r#""
          }
        ],
        "extra": true
      },
      {
        "matcher": null,
        "hooks": [
          {
            "command": "\"$(git rev-parse --show-toplevel)/.claude/hooks/session-start.sh\""
          }
        ]
      },
      {
        "matcher": "",
        "hooks": [
          {
            "command": "\"$(git rev-parse --show-toplevel)/.claude/hooks/session-start.sh\""
          }
        ]
      },
      {
        "matcher": "x",
        "hooks": [
          {
            "command": "\"$(git rev-parse --show-toplevel)/.claude/hooks/session-start.sh\""
          }
        ]
      },
      {
        "hooks": [
          {
            "command": "\"$(git rev-parse --show-toplevel)/.claude/hooks/other\""
          }
        ]
      }
    ],
    "PreCompact": [],
    "PreToolUse": [
      {
        "matcher": "Bash",
        "hooks": [
          {
            "type": "command",
            "command": "\"$(git rev-parse --show-toplevel)/.claude/hooks/tool\"\t--arg",
            "timeout": 8
          },
          {
            "command": "echo outside"
          },
          {
            "command": ".claude/hooks/x\nno"
          },
          {
            "command": "\"$(git rev-parse --show-toplevel)/.claude/hooks/x\""#,
        "\u{85}",
        r#"tail"
          },
          {
            "command": "\"$(git rev-parse --show-toplevel)/.claude/hooks/x\"\u001ctail"
          },
          {
            "command": 7
          },
          {
            "type": "prompt"
          },
          {
            "command": ".claude/hooks/"
          },
          {
            "command": "\"$(git rev-parse --show-toplevel)/.claude/hooks/session-start.sh\""
          }
        ],
        "extra": 17
      }
    ],
    "PermissionRequest": [],
    "PostToolUse": [],
    "SubagentStart": [],
    "SubagentStop": [],
    "UserPromptSubmit": [],
    "Stop": [
      {
        "extra": false,
        "hooks": []
      }
    ]
  }
}
"#
    );
    const SOURCE_2: &str = "{\"hooks\":{\"StopFailure\":[{\"hooks\":[{\"command\":\"ignored\"}]}],\"PostCompact\":[{\"hooks\":[{\"command\":\".claude/hooks/post --tail\"}]}],\"SessionStart\":[{\"hooks\":[{\"command\":\".claude/hooks/session-start.sh\",\"extra\":\"\u{e9}\u{1f680}\"}],\"extra\":true},{\"matcher\":null,\"hooks\":[{\"command\":\".claude/hooks/session-start.sh\"}]},{\"matcher\":\"\",\"hooks\":[{\"command\":\".claude/hooks/session-start.sh\"}]},{\"matcher\":\"x\",\"hooks\":[{\"command\":\".claude/hooks/session-start.sh\"}]},{\"hooks\":[{\"command\":\".claude/hooks/other\"}]}],\"PreCompact\":null,\"PreToolUse\":[{\"matcher\":\"Bash\",\"hooks\":[{\"type\":\"command\",\"command\":\".claude/hooks/tool\\t--arg\",\"timeout\":8},{\"command\":\"echo outside\"},{\"command\":\".claude/hooks/session-start.sh\"}],\"extra\":17}],\"PermissionRequest\":[],\"PostToolUse\":[],\"SubagentStart\":[],\"SubagentStop\":[],\"UserPromptSubmit\":[],\"Stop\":[],\"Unknown\":{\"extra\":null,\"hooks\":\"unchanged\"},\"SessionEnd\":[{\"hooks\":[{\"command\":\".claude/hooks/end\",\"timeout\":29}]}]}}";
    const EXPECTED_2: &str = concat!(
        r#"{
  "hooks": {
    "PostCompact": [
      {
        "hooks": [
          {
            "command": ".claude/hooks/post --tail"
          }
        ]
      }
    ],
    "SessionStart": [
      {
        "hooks": [
          {
            "command": ".claude/hooks/session-start.sh",
            "extra": ""#,
        "\u{e9}",
        "\u{1f680}",
        r#""
          }
        ],
        "extra": true
      },
      {
        "matcher": null,
        "hooks": [
          {
            "command": ".claude/hooks/session-start.sh"
          }
        ]
      },
      {
        "matcher": "",
        "hooks": [
          {
            "command": ".claude/hooks/session-start.sh"
          }
        ]
      },
      {
        "matcher": "x",
        "hooks": [
          {
            "command": ".claude/hooks/session-start.sh"
          }
        ]
      },
      {
        "hooks": [
          {
            "command": ".claude/hooks/other"
          }
        ]
      }
    ],
    "PreCompact": null,
    "PreToolUse": [
      {
        "matcher": "Bash",
        "hooks": [
          {
            "type": "command",
            "command": ".claude/hooks/tool\t--arg",
            "timeout": 8
          },
          {
            "command": "echo outside"
          },
          {
            "command": ".claude/hooks/session-start.sh"
          }
        ],
        "extra": 17
      }
    ],
    "PermissionRequest": [],
    "PostToolUse": [],
    "SubagentStart": [],
    "SubagentStop": [],
    "UserPromptSubmit": [],
    "Stop": [],
    "Unknown": {
      "extra": null,
      "hooks": "unchanged"
    },
    "SessionEnd": [
      {
        "hooks": [
          {
            "command": ".claude/hooks/end",
            "timeout": 29
          }
        ]
      }
    ]
  }
}
"#
    );
    const SOURCE_3: &str = r#"{"hooks":{"StopFailure":false,"Unknown":[{"extra":17,"matcher":"Bash","hooks":[{"type":"command","command":"scripts/build.sh","statusMessage":"Café 🚀"},{"command":".claude/hooks/check.sh"},{"command":".claude/other.sh"},{"command":"scripts/run.sh --arg"},{"command":"scripts/a+b.sh"},{"command":"scripts/"},{"type":"prompt"},{"command":7},{"command":"./scripts/run.sh"},{"command":".claudex/run.sh"},{"command":"scripts/é.sh"},{"command":"scripts/run.sh\n"},{"command":null},{"command":"scripts/A0_-.nested/path.sh"}]}],"Empty":[],"SessionStart":[{"hooks":[{"command":".claude/hooks/session-start.sh"}]}],"SessionEnd":[{"hooks":[{"command":"scripts/end.sh","timeout":29}]}]}}"#;
    const EXPECTED_3: &str = r#"{
  "description": "GENERATED FILE: edit .claude/settings.json and rerun scripts/generate_codex_derivatives.sh",
  "hooks": {
    "Unknown": [
      {
        "extra": 17,
        "matcher": "Bash",
        "hooks": [
          {
            "type": "command",
            "command": "bash -c 'repo_root=\"$(git rev-parse --show-toplevel)\" && export CLAUDE_PROJECT_DIR=\"$repo_root\" && exec \"$repo_root/scripts/build.sh\"'",
            "statusMessage": "Café 🚀"
          },
          {
            "command": "bash -c 'repo_root=\"$(git rev-parse --show-toplevel)\" && export CLAUDE_PROJECT_DIR=\"$repo_root\" && exec \"$repo_root/.claude/hooks/check.sh\"'"
          },
          {
            "command": "bash -c 'repo_root=\"$(git rev-parse --show-toplevel)\" && export CLAUDE_PROJECT_DIR=\"$repo_root\" && exec \"$repo_root/.claude/other.sh\"'"
          },
          {
            "command": "scripts/run.sh --arg"
          },
          {
            "command": "scripts/a+b.sh"
          },
          {
            "command": "scripts/"
          },
          {
            "type": "prompt"
          },
          {
            "command": 7
          },
          {
            "command": "./scripts/run.sh"
          },
          {
            "command": ".claudex/run.sh"
          },
          {
            "command": "scripts/é.sh"
          },
          {
            "command": "scripts/run.sh\n"
          },
          {
            "command": null
          },
          {
            "command": "bash -c 'repo_root=\"$(git rev-parse --show-toplevel)\" && export CLAUDE_PROJECT_DIR=\"$repo_root\" && exec \"$repo_root/scripts/A0_-.nested/path.sh\"'"
          }
        ]
      }
    ],
    "Empty": [],
    "SessionStart": [
      {
        "hooks": [
          {
            "command": "bash -c 'repo_root=\"$(git rev-parse --show-toplevel)\" && export CLAUDE_PROJECT_DIR=\"$repo_root\" && exec \"$repo_root/.claude/hooks/session-start.sh\"'"
          }
        ]
      }
    ],
    "SessionEnd": [
      {
        "hooks": [
          {
            "command": "bash -c 'repo_root=\"$(git rev-parse --show-toplevel)\" && export CLAUDE_PROJECT_DIR=\"$repo_root\" && exec \"$repo_root/scripts/end.sh\"'",
            "timeout": 29
          }
        ]
      }
    ]
  }
}
"#;
    fn setup(mode: &str) -> tempfile::TempDir {
        let root = settings_hooks();
        let mut v = record();
        v["derivatives"]["hooks"] = json!(mode);
        v["derivatives"]["preserve"] = json!([]);
        save(root.path(), v);
        put(
            root.path(),
            ".claude/settings.local.json",
            "invalid ignored settings",
        );
        root
    }
    fn literal_case(mode: &str, source: &str, expected: &str, notes: &str) {
        let root = setup(mode);
        put(root.path(), ".claude/settings.json", source);
        let renderer = "templates/common-harness/scripts/render-hook-configs.py";
        put(
            root.path(),
            renderer,
            &read(
                &Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."),
                renderer,
            ),
        );
        put(
            root.path(),
            "config/project-hooks.json",
            r#"{"schema_version":2,"events":{"PostCompact":[{"runtimes":["claude","codex"],"hooks":[{"native":{"executable":".mir/bin/project-hooks","args":["post-compact"]},"timeout":5,"statusMessage":"Synthetic hook"}]}]}}"#,
        );
        let out = scratch();
        ok(run(
            root.path(),
            &["--output-root", out.path().join("output").to_str().unwrap()],
        ));
        assert_eq!(read(out.path(), "output/.codex/hooks.json"), expected);
        let manifest: Value =
            serde_json::from_str(&read(out.path(), "output/.codex-sync/manifest.json")).unwrap();
        assert_eq!(manifest["mappings"][0]["source"], "CLAUDE.md");
        assert_eq!(
            manifest["mappings"][1],
            json!({"source":".claude/settings.json","targets":[".codex/hooks.json"],"change_scope":"content","sync_policy":"regenerate","owner":"project-maintainer","notes":notes})
        );
        let central = manifest["mappings"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["source"] == "config/project-hooks.json")
            .unwrap();
        assert_eq!(central["targets"], json!([".claude/settings.json"]));
        fs::remove_file(root.path().join("config/project-hooks.json")).unwrap();
        ok(run(root.path(), &[]));
        assert_eq!(read(root.path(), ".codex/hooks.json"), expected);
        ok(run(root.path(), &["--check"]));
        put(
            root.path(),
            ".codex/hooks.json",
            &expected.replacen('{', "[", 1),
        );
        let before = tree(root.path());
        assert!(!run(root.path(), &["--check"]).status.success());
        assert_eq!(tree(root.path()), before);
    }
    fn python_case(mode: &str, source: &str) {
        let root = setup(mode);
        put(root.path(), ".claude/settings.json", source);
        ok(run(root.path(), &[]));
        let python = Command::new("python3")
            .args(["-I", "-c", PYTHON, mode])
            .current_dir(root.path())
            .output()
            .unwrap();
        assert!(python.status.success(), "{python:?}");
        assert_eq!(
            fs::read(root.path().join(".codex/hooks.json")).unwrap(),
            python.stdout
        );
    }
    #[test]
    fn five_event_project_literal() {
        literal_case(
            "five-event-project",
            SOURCE_0,
            EXPECTED_0,
            "Project hooks for five Codex events",
        );
    }
    #[test]
    fn five_event_project_python() {
        python_case("five-event-project", SOURCE_0);
    }
    #[test]
    fn supported_root_path_literal() {
        literal_case(
            "supported-root-path",
            SOURCE_1,
            EXPECTED_1,
            "Root-resolved project hooks for supported Codex events",
        );
    }
    #[test]
    fn supported_root_path_python() {
        python_case("supported-root-path", SOURCE_1);
    }
    #[test]
    fn shared_events_literal() {
        literal_case(
            "shared-events",
            SOURCE_2,
            EXPECTED_2,
            "Shared project hooks without StopFailure",
        );
    }
    #[test]
    fn shared_events_python() {
        python_case("shared-events", SOURCE_2);
    }
    #[test]
    fn shared_events_root_exec_literal() {
        literal_case(
            "shared-events-root-exec",
            SOURCE_3,
            EXPECTED_3,
            "Shared project hooks run from the repository root without StopFailure",
        );
    }
    #[test]
    fn shared_events_root_exec_python() {
        python_case("shared-events-root-exec", SOURCE_3);
    }
    #[test]
    fn a_hook_may_name_its_script_from_the_project_folder() {
        for (mode, tail) in [
            ("supported-root-path", ".claude/hooks/end.sh --tail"),
            ("shared-events-root-exec", "scripts/end.sh"),
        ] {
            let [plain, quoted, bare] = ["", "\"$CLAUDE_PROJECT_DIR\"/", "$CLAUDE_PROJECT_DIR/"]
                .map(|prefix| {
                    let root = setup(mode);
                    let hooks = json!({"PreToolUse":[{"hooks":[{"type":"command",
                        "command":format!("{prefix}{tail}")}]}]});
                    let settings = json!({"hooks":hooks}).to_string();
                    put(root.path(), ".claude/settings.json", &settings);
                    let out = scratch();
                    let to = out.path().join("output");
                    ok(run(root.path(), &["--output-root", to.to_str().unwrap()]));
                    read(out.path(), "output/.codex/hooks.json")
                });
            assert!(plain.contains("git rev-parse --show-toplevel"), "{plain}");
            assert_eq!([&quoted, &bare], [&plain, &plain]);
        }
    }
    #[test]
    fn shared_events_root_exec_refusals_and_empty_hooks() {
        let mode = "shared-events-root-exec";
        let root = setup(mode);
        fs::remove_file(root.path().join(".claude/settings.json")).unwrap();
        refuse(root.path());
        for (source, message) in [
            ("{}", "hooks must be an object"),
            (r#"{"hooks":null}"#, "hooks must be an object"),
            ("[]", "settings must be an object"),
            (r#"{"hooks":[]}"#, "hooks must be an object"),
            (r#"{"hooks":{"Unknown":null}}"#, "event must be an array"),
            (r#"{"hooks":{"Unknown":{}}}"#, "event must be an array"),
            (r#"{"hooks":{"Unknown":[7]}}"#, "group must be an object"),
            (
                r#"{"hooks":{"Unknown":[{}]}}"#,
                "group hooks must be an array",
            ),
            (
                r#"{"hooks":{"Unknown":[{"hooks":null}]}}"#,
                "group hooks must be an array",
            ),
            (
                r#"{"hooks":{"Unknown":[{"hooks":{}}]}}"#,
                "group hooks must be an array",
            ),
            (
                r#"{"hooks":{"Unknown":[{"hooks":[7]}]}}"#,
                "hook must be an object",
            ),
            (
                r#"{"hooks":{},"extra":1.5}"#,
                "non-integer numbers are unsupported",
            ),
            (
                r#"{"hooks":{"StopFailure":1.0}}"#,
                "non-integer numbers are unsupported",
            ),
        ] {
            let root = setup(mode);
            put(root.path(), ".claude/settings.json", source);
            refusal_message(root.path(), message);
        }
        let root = setup(mode);
        put(root.path(), ".claude/settings.json", r#"{"hooks":{}}"#);
        ok(run(root.path(), &[]));
        assert_eq!(
            read(root.path(), ".codex/hooks.json"),
            "{\n  \"description\": \"GENERATED FILE: edit .claude/settings.json and rerun scripts/generate_codex_derivatives.sh\",\n  \"hooks\": {}\n}\n"
        );
    }
    #[test]
    fn empty_documents() {
        for mode in ["five-event-project", "supported-root-path", "shared-events"] {
            let mut sources = vec![
                None,
                Some("{}"),
                Some(r#"{"hooks":null}"#),
                Some(r#"{"hooks":{}}"#),
            ];
            if mode == "five-event-project" {
                sources.push(Some(r#"{"hooks":{"PreCompact":null}}"#));
            }
            for source in sources {
                let root = setup(mode);
                if let Some(source) = source {
                    put(root.path(), ".claude/settings.json", source);
                } else {
                    fs::remove_file(root.path().join(".claude/settings.json")).unwrap();
                }
                ok(run(root.path(), &[]));
                let expected = if mode == "five-event-project" {
                    "{\n  \"description\": \"GENERATED FILE: edit .claude/settings.json and rerun scripts/generate_codex_derivatives.sh\",\n  \"hooks\": {}\n}\n"
                } else {
                    "{\n  \"hooks\": {}\n}\n"
                };
                assert_eq!(read(root.path(), ".codex/hooks.json"), expected);
            }
        }
    }
    #[test]
    fn shape_number_and_input_refusals() {
        for mode in ["five-event-project", "supported-root-path", "shared-events"] {
            let mut cases = vec![
                "[]",
                r#"{"hooks":[]}"#,
                r#"{"hooks":1}"#,
                r#"{"hooks":{"unknown":1.0}}"#,
                r#"{"extra":1e3}"#,
            ];
            if mode != "shared-events" {
                cases.extend([
                    r#"{"hooks":{"PreToolUse":{}}}"#,
                    r#"{"hooks":{"PreToolUse":[3]}}"#,
                    r#"{"hooks":{"PreToolUse":[{"hooks":null}]}}"#,
                    r#"{"hooks":{"PreToolUse":[{"hooks":[3]}]}}"#,
                ]);
            }
            if mode == "five-event-project" {
                cases.extend([
                    r#"{"hooks":{"PreToolUse":[{}]}}"#,
                    r#"{"hooks":{"PreToolUse":[{"hooks":[{}]}]}}"#,
                    r#"{"hooks":{"PreToolUse":[{"hooks":[{"command":3}]}]}}"#,
                ]);
            } else if mode == "supported-root-path" {
                cases.push(r#"{"hooks":{"PreToolUse":null}}"#);
            }
            for text in cases {
                let root = setup(mode);
                put(root.path(), ".claude/settings.json", text);
                refusal_message(
                    root.path(),
                    if text.contains("1.0") || text.contains("1e3") {
                        "non-integer numbers are unsupported"
                    } else if text == "[]" {
                        "settings must be an object"
                    } else if text == r#"{"hooks":[]}"# || text == r#"{"hooks":1}"# {
                        "hooks must be an object"
                    } else if text.contains("PreToolUse\":{}") || text.contains("PreToolUse\":null")
                    {
                        "event must be an array"
                    } else if text.contains("PreToolUse\":[3]") {
                        "group must be an object"
                    } else if text.contains("hooks\":[3]") {
                        "hook must be an object"
                    } else if text.contains("command") || text.contains("hooks\":[{}]") {
                        "hook command must be a string"
                    } else {
                        "group hooks must be an array"
                    },
                );
            }
            for case in ["utf8", "large", "link", "directory-link"] {
                let root = setup(mode);
                let path = root.path().join(".claude/settings.json");
                match case {
                    "utf8" => fs::write(path, [255]).unwrap(),
                    "large" => fs::write(path, vec![b'x'; 1024 * 1024 + 1]).unwrap(),
                    "link" => {
                        fs::remove_file(&path).unwrap();
                        std::os::unix::fs::symlink("settings.local.json", path).unwrap();
                    }
                    _ => {
                        fs::remove_dir_all(path.parent().unwrap()).unwrap();
                        std::os::unix::fs::symlink("missing", path.parent().unwrap()).unwrap();
                    }
                }
                refuse(root.path());
            }
        }
    }
}

mod tracked_and_staged {
    use super::*;
    use std::os::unix::fs::symlink;

    fn git(root: &Path, args: &[&str]) {
        ok(Command::new("git")
            .arg("-C")
            .arg(root)
            .args(args)
            .output()
            .unwrap());
    }
    fn setup(nested: bool) -> tempfile::TempDir {
        let root = fixture();
        let mut v = record();
        if nested {
            v["derivatives"]["nested"] = json!("tracked-recursive");
        } else {
            v["derivatives"]["skills"] = json!({"delivery":"file-link-staged","profiles":"both","sources":[".claude/skills/demo/SKILL.md"]});
            put(
                root.path(),
                ".claude/skills/demo/SKILL.md",
                "Synthetic skill.\n",
            );
        }
        save(root.path(), v);
        root
    }
    fn refusal_contains(root: &Path, expected: &str) {
        refuse(root);
        let output = run(root, &[]);
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(stderr.contains(expected), "{stderr}");
        assert!(!stderr.contains("unknown variant"), "{stderr}");
    }
    fn init(root: &Path) {
        git(root, &["init", "-q"]);
        // A configured executable must never be invoked while listing the index.
        git(root, &["config", "core.fsmonitor", "touch fsmonitor-ran"]);
    }
    #[test]
    fn harness_tracked_staged_vector() {
        const VECTOR: &str = concat!(
            r#"{"derivatives":{"agents":{"instructions":"full-body"},"config":"native-agents","hooks":"shared-events","identity":"family-if-profile-absent","nested":"tracked-recursive","permissions":{"digest":"8ccef35ef19dd19d35e6addb431aa47207b0cc3e97870cc162184280ea39c1c7","keys":["approval_policy","features.multi_agent"],"mode":"frozen"},"preserve":[],"skills":{"delivery":"file-link-staged","profiles":"both","sources":[".claude/skills/demo/SKILL.md"]}},"digest":"21cfd30ade32e949553aa1ac25e5fed3c6da596151db32149caf1563e9106025","renderer_contract":1,"repository":"demo","schema":"mir.derivatives@1"}"#,
            "\n"
        );
        let mut v: Value = serde_json::from_str(VECTOR).unwrap();
        let digest = v.as_object_mut().unwrap().remove("digest").unwrap();
        assert_eq!(
            digest,
            "21cfd30ade32e949553aa1ac25e5fed3c6da596151db32149caf1563e9106025"
        );
        assert_eq!(super::digest::sha256(v.to_string().as_bytes()), digest);
        v["digest"] = digest;
        assert_eq!(format!("{v}\n"), VECTOR);
        let root = fixture();
        init(root.path());
        put(
            root.path(),
            ".mir/repo-profile.toml",
            "[repo]\nslug = \"demo\"\n",
        );
        put(
            root.path(),
            ".codex/config.toml",
            "approval_policy = \"never\" # keep\r\nother = 42\n[features]\n  multi_agent = true\n",
        );
        put(
            root.path(),
            ".claude/skills/demo/SKILL.md",
            "Synthetic skill.\n",
        );
        put(root.path(), "config/mir-derivatives.json", VECTOR);
        ok(run(root.path(), &[]));
        ok(run(root.path(), &["--check"]));
    }
    #[test]
    fn tracked_recursive_bytes_mappings_and_check() {
        let root = setup(true);
        init(root.path());
        for dir in [
            "z",
            "alpha/two/three",
            ".hidden",
            "visible/.hidden",
            "deleted",
            "untracked",
            "ignored",
        ] {
            put(
                root.path(),
                &format!("{dir}/CLAUDE.md"),
                "---\nname: synthetic\n---\nRead CLAUDE.md.\n",
            );
        }
        put(root.path(), ".gitignore", "ignored/\n");
        git(
            root.path(),
            &[
                "-c",
                "core.fsmonitor=false",
                "add",
                "CLAUDE.md",
                "z",
                "alpha",
                ".hidden",
                "visible",
                "deleted",
            ],
        );
        fs::remove_file(root.path().join("deleted/CLAUDE.md")).unwrap();
        let out = scratch();
        ok(run(
            root.path(),
            &["--output-root", out.path().to_str().unwrap()],
        ));
        let expected = BTreeMap::from([
            (PathBuf::from("AGENTS.md"), format!("<!-- GENERATED FILE: edit CLAUDE.md and rerun scripts/generate_codex_derivatives.sh -->\n\n{}", read(root.path(), "CLAUDE.md")).into_bytes()),
            (PathBuf::from("alpha/two/three/AGENTS.md"), b"<!-- GENERATED FILE: edit alpha/two/three/CLAUDE.md and rerun scripts/generate_codex_derivatives.sh -->\n\nRead AGENTS.md.\n".to_vec()),
            (PathBuf::from("z/AGENTS.md"), b"<!-- GENERATED FILE: edit z/CLAUDE.md and rerun scripts/generate_codex_derivatives.sh -->\n\nRead AGENTS.md.\n".to_vec()),
        ]);
        let guides = |root: &Path| {
            tree(root)
                .into_iter()
                .filter(|(p, _)| p.file_name().is_some_and(|n| n == "AGENTS.md"))
                .map(|(p, (bytes, _))| (p, bytes))
                .collect::<BTreeMap<_, _>>()
        };
        assert_eq!(guides(out.path()), expected);
        let manifest: Value =
            serde_json::from_str(&read(out.path(), ".codex-sync/manifest.json")).unwrap();
        let mappings: Vec<_> = manifest["mappings"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["notes"] == "Path-scoped Codex instructions")
            .cloned()
            .collect();
        assert_eq!(
            mappings,
            ["alpha/two/three", "z"].map(|dir| json!({
                "source":format!("{dir}/CLAUDE.md"),"targets":[format!("{dir}/AGENTS.md")],
                "change_scope":"content","sync_policy":"regenerate","owner":"project-maintainer",
                "notes":"Path-scoped Codex instructions"
            }))
        );
        ok(run(root.path(), &[]));
        assert_eq!(guides(root.path()), expected);
        ok(run(root.path(), &["--check"]));
        put(root.path(), "z/AGENTS.md", "Changed byte.\n");
        let before = tree(root.path());
        assert_eq!(run(root.path(), &["--check"]).status.code(), Some(1));
        assert_eq!(tree(root.path()), before);
        assert!(!root.path().join("fsmonitor-ran").exists());
    }
    #[test]
    fn tracked_recursive_refuses_non_git_and_failed_git() {
        let root = setup(true);
        refusal_contains(root.path(), "git");
        init(root.path());
        put(root.path(), ".git/index", "broken index");
        refusal_contains(root.path(), "git");
    }
    #[test]
    fn tracked_recursive_refuses_bare_git() {
        let root = setup(true);
        init(root.path());
        git(root.path(), &["config", "core.bare", "true"]);
        refusal_contains(root.path(), "git");
    }
    #[test]
    fn tracked_recursive_paths_are_relative_to_a_subdirectory_project() {
        let root = setup(true);
        let outer = scratch();
        let project = outer.path().join("proj");
        fs::rename(root.path(), &project).unwrap();
        git(outer.path(), &["init", "-q"]);
        put(&project, "scope/CLAUDE.md", "Synthetic.\n");
        git(
            outer.path(),
            &["-c", "core.fsmonitor=false", "add", "proj/scope/CLAUDE.md"],
        );
        ok(run(&project, &[]));
        assert!(project.join("scope/AGENTS.md").is_file());
    }
    #[test]
    fn tracked_recursive_refuses_linked_or_nonregular_sources() {
        for case in ["file-link", "directory-link", "directory"] {
            let root = setup(true);
            init(root.path());
            put(root.path(), "scope/CLAUDE.md", "Synthetic.\n");
            git(root.path(), &["-c", "core.fsmonitor=false", "add", "scope"]);
            fs::remove_file(root.path().join("scope/CLAUDE.md")).unwrap();
            match case {
                "file-link" => {
                    symlink("../CLAUDE.md", root.path().join("scope/CLAUDE.md")).unwrap()
                }
                "directory-link" => {
                    fs::remove_dir(root.path().join("scope")).unwrap();
                    put(root.path(), "other/CLAUDE.md", "Synthetic.\n");
                    symlink("other", root.path().join("scope")).unwrap();
                }
                _ => fs::create_dir(root.path().join("scope/CLAUDE.md")).unwrap(),
            }
            refusal_contains(root.path(), "scope");
        }
    }
    const LIVE: &str = ".agents/skills/demo/SKILL.md";
    const STAGED: &str = ".codex-sync/staging/.agents/skills/demo/SKILL.md";
    fn links(root: &Path) {
        assert_eq!(
            fs::read_link(root.join(LIVE)).unwrap(),
            Path::new("../../../.claude/skills/demo/SKILL.md")
        );
        assert_eq!(
            fs::read_link(root.join(STAGED)).unwrap(),
            Path::new("../../../../../.claude/skills/demo/SKILL.md")
        );
    }
    #[test]
    fn file_link_staged_bytes_manifest_repeat_and_check() {
        let root = setup(false);
        let out = scratch();
        ok(run(
            root.path(),
            &["--output-root", out.path().to_str().unwrap()],
        ));
        links(out.path());
        let manifest: Value =
            serde_json::from_str(&read(out.path(), ".codex-sync/manifest.json")).unwrap();
        assert!(manifest["mappings"].as_array().unwrap().contains(&json!({
            "source":".claude/skills/demo/SKILL.md","targets":[LIVE, STAGED],
            "change_scope":"content","sync_policy":"symlink","owner":"project-maintainer",
            "notes":"Project skill file links with staging"
        })));
        ok(run(root.path(), &[]));
        links(root.path());
        let before = tree(root.path());
        ok(run(root.path(), &[]));
        assert_eq!(tree(root.path()), before);
        ok(run(root.path(), &["--check"]));
        fs::remove_file(root.path().join(STAGED)).unwrap();
        symlink("wrong", root.path().join(STAGED)).unwrap();
        let before = tree(root.path());
        for args in [vec![], vec!["--check"]] {
            assert!(!run(root.path(), &args).status.success());
            assert_eq!(tree(root.path()), before);
        }
    }
    #[test]
    fn file_link_staged_foreign_entries_refused_before_writes() {
        for base in [".agents/skills", ".codex-sync/staging/.agents/skills"] {
            for name in ["foreign/SKILL.md", "demo/foreign", "demo/SKILL.md"] {
                let root = setup(false);
                let out = scratch();
                ok(run(
                    root.path(),
                    &["--output-root", out.path().to_str().unwrap()],
                ));
                put(root.path(), &format!("{base}/{name}"), "Foreign.\n");
                let before = tree(root.path());
                for args in [vec![], vec!["--check"]] {
                    assert!(!run(root.path(), &args).status.success());
                    assert_eq!(tree(root.path()), before);
                }
            }
        }
    }
    #[test]
    fn file_link_staged_switch_and_prune_owned_members() {
        let root = setup(false);
        for shape in ["file-link", "file-link-staged", "file-link"] {
            let mut v: Value =
                serde_json::from_str(&read(root.path(), "config/mir-derivatives.json")).unwrap();
            v["derivatives"]["skills"]["delivery"] = json!(shape);
            save(root.path(), v);
            ok(run(root.path(), &[]));
            ok(run(root.path(), &["--check"]));
            assert_eq!(
                fs::symlink_metadata(root.path().join(STAGED)).is_ok(),
                shape == "file-link-staged"
            );
        }
        let mut v: Value =
            serde_json::from_str(&read(root.path(), "config/mir-derivatives.json")).unwrap();
        v["derivatives"]["skills"]["delivery"] = json!("file-link-staged");
        save(root.path(), v.clone());
        ok(run(root.path(), &[]));
        v["derivatives"]["skills"]["sources"] = json!([".claude/skills/other/SKILL.md"]);
        put(root.path(), ".claude/skills/other/SKILL.md", "Other.\n");
        save(root.path(), v);
        ok(run(root.path(), &[]));
        for path in [LIVE, STAGED] {
            assert!(fs::symlink_metadata(root.path().join(path)).is_err());
        }
        ok(run(root.path(), &["--check"]));
    }
}

fn project_hook_fixture() -> tempfile::TempDir {
    let root = fixture();
    let renderer = "templates/common-harness/scripts/render-hook-configs.py";
    put(
        root.path(),
        renderer,
        &read(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."),
            renderer,
        ),
    );
    put(
        root.path(),
        "config/project-hooks.json",
        r#"{"schema_version":2,"events":{"PostCompact":[{"runtimes":["claude","codex"],"hooks":[{"native":{"executable":".mir/bin/project-hooks","args":["post-compact"]},"timeout":5,"statusMessage":"Synthetic hook"}]}]}}"#,
    );
    fs::remove_file(root.path().join(".claude/settings.json")).unwrap();
    root
}
#[test]
fn composition_project_hooks_round_trip() {
    let root = project_hook_fixture();
    let out = scratch();
    ok(run(
        root.path(),
        &["--output-root", out.path().to_str().unwrap()],
    ));
    put(
        root.path(),
        ".claude/settings.json",
        &read(out.path(), ".claude/settings.json"),
    );
    ok(run(root.path(), &[]));
    let before = tree(root.path());
    ok(run(root.path(), &[]));
    assert_eq!(tree(root.path()), before);
    ok(run(root.path(), &["--check"]));
    let definition =
        read(root.path(), "config/project-hooks.json").replace("Synthetic hook", "Updated hook");
    put(root.path(), "config/project-hooks.json", &definition);
    let before = tree(root.path());
    assert_eq!(run(root.path(), &["--check"]).status.code(), Some(1));
    assert_eq!(tree(root.path()), before);
    ok(run(root.path(), &[]));
    assert!(read(root.path(), ".claude/settings.json").contains("Updated hook"));
    ok(run(root.path(), &["--check"]));
}
#[test]
fn composition_projects_mcp_server_cwd() {
    let root = fixture();
    let cwd = r#"C:\synthetic folder/é/"quoted""#;
    put(
        root.path(),
        ".mcp.json",
        &json!({"mcpServers":{"demo":{"command":"demo","cwd":cwd}}}).to_string(),
    );
    ok(run(root.path(), &[]));
    let config: toml::Value = toml::from_str(&read(root.path(), ".codex/config.toml")).unwrap();
    assert_eq!(config["mcp_servers"]["demo"]["cwd"].as_str(), Some(cwd));
    ok(run(root.path(), &["--check"]));
}
#[test]
fn composition_without_agents_creates_no_agents_folder() {
    let root = fixture();
    fs::remove_dir_all(root.path().join(".claude/agents")).unwrap();
    let out = scratch();
    ok(run(
        root.path(),
        &["--output-root", out.path().to_str().unwrap()],
    ));
    assert!(!out.path().join(".codex/agents").exists());
    ok(run(root.path(), &[]));
    assert!(!root.path().join(".codex/agents").exists());
    fs::create_dir(root.path().join(".codex/agents")).unwrap();
    ok(run(root.path(), &[]));
    ok(run(root.path(), &["--check"]));
    assert!(root.path().join(".codex/agents").is_dir());
}

#[test]
fn composition_project_hooks_first_generation_and_refusals() {
    let root = project_hook_fixture();
    ok(run(root.path(), &[]));
    ok(run(root.path(), &["--check"]));
    let generated = read(root.path(), ".claude/settings.json");
    for settings in [
        r#"{"permissions":{}}"#,
        r#"{"hooks":{},"enabledPlugins":{"demo@mir-yoke":true}}"#,
        r#"{"hooks":[]}"#,
        r#"{"hooks":{"Stop":[{"hooks":[{"type":"prompt","prompt":"Synthetic"}]}]}}"#,
        "{",
    ] {
        let root = project_hook_fixture();
        put(root.path(), ".claude/settings.json", settings);
        let before = tree(root.path());
        for args in [vec![], vec!["--check"]] {
            assert!(!run(root.path(), &args).status.success());
            assert_eq!(tree(root.path()), before);
        }
    }
    for case in [
        "file-link",
        "directory-link",
        "hard-link",
        "cross-path",
        "unknown-renderer",
        "large",
        "utf8",
    ] {
        let root = project_hook_fixture();
        put(root.path(), ".claude/settings.json", &generated);
        let path = root.path().join(".claude/settings.json");
        match case {
            "file-link" => {
                fs::rename(&path, root.path().join("saved.json")).unwrap();
                std::os::unix::fs::symlink("../saved.json", &path).unwrap();
            }
            "directory-link" => {
                fs::rename(root.path().join(".claude"), root.path().join("saved")).unwrap();
                std::os::unix::fs::symlink("saved", root.path().join(".claude")).unwrap();
            }
            "hard-link" => fs::hard_link(&path, root.path().join("saved.json")).unwrap(),
            "cross-path" => {
                fs::remove_file(root.path().join("CLAUDE.md")).unwrap();
                fs::hard_link(&path, root.path().join("CLAUDE.md")).unwrap();
            }
            "unknown-renderer" => put(
                root.path(),
                "templates/common-harness/scripts/render-hook-configs.py",
                "# Synthetic unrecognized renderer",
            ),
            "large" => fs::write(&path, vec![b'x'; 1024 * 1024 + 1]).unwrap(),
            _ => fs::write(&path, [255]).unwrap(),
        }
        let before = tree(root.path());
        for args in [vec![], vec!["--check"]] {
            let output = run(root.path(), &args);
            assert!(!output.status.success(), "{case}");
            if case == "unknown-renderer" {
                assert!(
                    String::from_utf8_lossy(&output.stderr)
                        .contains("unrecognized project hook renderer")
                );
            }
            assert_eq!(tree(root.path()), before, "{case}");
        }
    }
}
#[test]
fn composition_mcp_cwd_refusals_and_legacy_ignores_cwd() {
    for cwd in [
        json!(null),
        json!(false),
        json!(1),
        json!([]),
        json!({}),
        json!("line\nbreak"),
        json!("tab\tpath"),
        json!("delete\u{7f}"),
    ] {
        let root = fixture();
        put(
            root.path(),
            ".mcp.json",
            &json!({"mcpServers":{"demo":{"command":"demo","cwd":cwd}}}).to_string(),
        );
        let before = tree(root.path());
        for args in [vec![], vec!["--check"]] {
            let output = run(root.path(), &args);
            assert_eq!(output.status.code(), Some(1));
            assert!(
                String::from_utf8_lossy(&output.stderr)
                    .contains("invalid server cwd: expected a string without control characters")
            );
            assert_eq!(tree(root.path()), before);
        }
        let out = scratch();
        ok(Command::new(env!("CARGO_BIN_EXE_mir"))
            .args(["generate-derivatives", "--project-root"])
            .arg(root.path())
            .arg("--output-root")
            .arg(out.path())
            .output()
            .unwrap());
        assert!(!read(out.path(), ".codex/config.toml").contains("cwd ="));
    }
}
#[test]
fn composition_no_agents_preserves_foreign_folder_contents() {
    let root = fixture();
    fs::remove_dir_all(root.path().join(".claude/agents")).unwrap();
    put(
        root.path(),
        ".codex/agents/authored.txt",
        "Synthetic authored file.\n",
    );
    ok(run(root.path(), &[]));
    ok(run(root.path(), &["--check"]));
    assert_eq!(
        read(root.path(), ".codex/agents/authored.txt"),
        "Synthetic authored file.\n"
    );
}

fn extended_record(root: &Path, edit: impl FnOnce(&mut Value)) {
    let mut value = record();
    edit(&mut value["derivatives"]);
    save(root, value);
}
fn routed_fixture() -> tempfile::TempDir {
    let root = fixture();
    put(
        root.path(),
        "config/policy.json",
        r#"{"mainRoute":"main-orchestrator","roles":["main-orchestrator","helper"]}"#,
    );
    put(
        root.path(),
        "config/routes.json",
        r#"{"schema":"mir-model-routing-lock/v1","routes":{"main-orchestrator":{"tier":"central","model":"sample-main","effort":"high"},"helper":{"tier":"unit","model":"sample-helper","effort":"medium"}}}"#,
    );
    let role = read(root.path(), ".claude/agents/role.md").replace(
        "name: main-orchestrator",
        "name: main-orchestrator\nroute_key: main-orchestrator",
    );
    put(root.path(), ".claude/agents/role.md", &role);
    put(
        root.path(),
        ".claude/agents/helper.md",
        "---\nname: helper\nroute_key: helper\ndescription: Synthetic helper\n---\nHelp.\n",
    );
    extended_record(
        root.path(),
        |d| d["routing"] = json!({"policy":"config/policy.json","lock":"config/routes.json","role_field":"route_key","compatibility":"config/runtime.json"}),
    );
    root
}
#[test]
fn composition_agent_instruction_prefix_replaces_fixed_introduction() {
    let root = fixture();
    let prefix = "Shared é contract.\r\nKeep C:\\sample and \"\"\" plus '\\'.\r\n";
    put(root.path(), "config/prefix.md", prefix);
    extended_record(root.path(), |d| {
        d["agents"]["instruction_prefix"] = json!("config/prefix.md")
    });
    ok(run(root.path(), &[]));
    let text: toml::Value =
        toml::from_str(&read(root.path(), ".codex/agents/main-orchestrator.toml")).unwrap();
    let instructions = text["developer_instructions"].as_str().unwrap();
    assert!(instructions.starts_with(&format!(
        "{}\n\nDo not use",
        prefix.replace("\r\n", "\n").trim()
    )));
    assert!(!instructions.contains("Apply only the agent-specific"));
    assert!(instructions.ends_with('\n') && !instructions.ends_with("\n\n"));
}
#[test]
fn composition_routing_projects_main_route_and_compatibility_view() {
    let root = routed_fixture();
    ok(run(root.path(), &[]));
    let config: toml::Value = toml::from_str(&read(root.path(), ".codex/config.toml")).unwrap();
    assert_eq!(config["model"].as_str(), Some("sample-main"));
    assert_eq!(config["model_reasoning_effort"].as_str(), Some("high"));
    assert_eq!(
        read(root.path(), "config/runtime.json"),
        "{\n  \"_generated\": \"GENERATED FILE: regenerate from config/policy.json + config/routes.json\",\n  \"model\": \"sample-main\",\n  \"model_reasoning_effort\": \"high\"\n}\n"
    );
    let manifest: Value =
        serde_json::from_str(&read(root.path(), ".codex-sync/manifest.json")).unwrap();
    assert!(
        manifest["mappings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["source"] == "config/policy.json + config/routes.json"
                && m["targets"] == json!(["config/runtime.json"]))
    );
    for role in ["main-orchestrator", "helper"] {
        let agent: toml::Value =
            toml::from_str(&read(root.path(), &format!(".codex/agents/{role}.toml"))).unwrap();
        for key in ["model", "model_reasoning_effort", "route_key"] {
            assert!(agent.get(key).is_none());
        }
    }
    ok(run(root.path(), &["--check"]));
}
#[test]
fn composition_routing_refuses_missing_main_route() {
    let root = routed_fixture();
    let mut lock: Value = serde_json::from_str(&read(root.path(), "config/routes.json")).unwrap();
    lock["routes"]
        .as_object_mut()
        .unwrap()
        .remove("main-orchestrator");
    put(root.path(), "config/routes.json", &lock.to_string());
    refusal_message(root.path(), "missing routing lock route");
}
#[test]
fn composition_personality_omit_is_accepted_noop() {
    let root = fixture();
    let out = scratch();
    ok(run(
        root.path(),
        &["--output-root", out.path().to_str().unwrap()],
    ));
    let original = read(out.path(), ".codex/config.toml");
    extended_record(root.path(), |d| d["personality"] = json!("omit"));
    ok(run(root.path(), &[]));
    assert_eq!(read(root.path(), ".codex/config.toml"), original);
}
#[test]
fn composition_root_approval_hooks_mirror_pre_tool_use() {
    let root = fixture();
    let source = r#"{"enabledPlugins":{},"hooks":{"PreToolUse":[{"matcher":"Edit|Write","hooks":[{"type":"command","command":".claude/hooks/check.sh","timeout":17,"statusMessage":"Sample"}]}],"Stop":[]}}"#;
    put(root.path(), ".claude/settings.json", source);
    extended_record(root.path(), |d| {
        d["hooks"] = json!("shared-events-root-approval");
        d["preserve"] = json!([]);
    });
    ok(run(root.path(), &[]));
    let hooks: Value = serde_json::from_str(&read(root.path(), ".codex/hooks.json")).unwrap();
    assert_eq!(hooks.as_object().unwrap().len(), 1);
    assert_eq!(
        hooks["hooks"]["PreToolUse"],
        hooks["hooks"]["PermissionRequest"]
    );
    assert_eq!(
        hooks["hooks"]["PreToolUse"][0]["hooks"][0]["command"],
        r#"project_root="$(git rev-parse --show-toplevel)" && CLAUDE_PROJECT_DIR="$project_root" "$project_root/.claude/hooks/check.sh""#
    );
    assert_eq!(hooks["hooks"]["PreToolUse"][0]["hooks"][0]["timeout"], 17);
    assert_eq!(read(root.path(), ".claude/settings.json"), source);
}

#[test]
fn composition_prefix_refuses_unsafe_inputs_before_publication() {
    for case in [
        "missing", "empty", "utf8", "control", "symlink", "hardlink", "parent", "absolute", "alias",
    ] {
        let root = fixture();
        put(root.path(), "config/prefix.md", "Shared contract.\n");
        let mut path = "config/prefix.md";
        match case {
            "missing" => fs::remove_file(root.path().join(path)).unwrap(),
            "empty" => put(root.path(), path, " \r\n\t"),
            "utf8" => fs::write(root.path().join(path), [255]).unwrap(),
            "control" => put(root.path(), path, "Invalid \u{1} text."),
            "symlink" => {
                fs::remove_file(root.path().join(path)).unwrap();
                std::os::unix::fs::symlink("../CLAUDE.md", root.path().join(path)).unwrap();
            }
            "hardlink" | "alias" => {
                fs::remove_file(root.path().join(path)).unwrap();
                fs::hard_link(root.path().join("CLAUDE.md"), root.path().join(path)).unwrap();
            }
            "parent" => path = "../prefix.md",
            "absolute" => path = "/prefix.md",
            _ => unreachable!(),
        }
        extended_record(root.path(), |d| {
            d["agents"]["instruction_prefix"] = json!(path)
        });
        refuse(root.path());
    }
    let root = fixture();
    put(root.path(), "config/prefix.md", "Shared contract.\n");
    let raw = read(root.path(), ".claude/agents/role.md")
        .replace("Synthetic role", "Invalid \"description\"");
    put(root.path(), ".claude/agents/role.md", &raw);
    extended_record(root.path(), |d| {
        d["agents"]["instruction_prefix"] = json!("config/prefix.md")
    });
    let output = run(root.path(), &[]);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let agent: toml::Value =
        toml::from_str(&read(root.path(), ".codex/agents/main-orchestrator.toml")).unwrap();
    assert_eq!(
        agent["description"].as_str(),
        Some("Invalid \"description\"")
    );
}

#[test]
fn composition_prefix_sections_and_notice_are_separated() {
    for instructions in ["sections", "full-body"] {
        for deny in [true, false] {
            let root = fixture();
            put(
                root.path(),
                "config/prefix.md",
                "\r\n Shared contract.\r\n\r\n",
            );
            if !deny {
                let raw = read(root.path(), ".claude/agents/role.md")
                    .replace("disallowedTools: Write, Edit\n", "");
                put(root.path(), ".claude/agents/role.md", &raw);
            }
            extended_record(root.path(), |d| {
                d["agents"]["instruction_prefix"] = json!("config/prefix.md");
                d["agents"]["instructions"] = json!(instructions);
            });
            ok(run(root.path(), &[]));
            let agent: toml::Value =
                toml::from_str(&read(root.path(), ".codex/agents/main-orchestrator.toml")).unwrap();
            let text = agent["developer_instructions"].as_str().unwrap();
            assert!(text.starts_with("Shared contract.\n\n"));
            assert_eq!(text.contains("Do not use these tools"), deny);
            assert_eq!(
                text.contains("Synthetic Custom Section"),
                instructions == "full-body"
            );
            assert!(!text.contains('\r'));
            ok(run(root.path(), &["--check"]));
        }
    }
}

#[test]
fn composition_routing_policy_lock_and_role_refusals() {
    for case in [
        "schema",
        "roles-empty",
        "roles-duplicate",
        "roles-invalid",
        "main",
        "missing-helper",
        "extra-role",
        "mismatch",
        "missing-field",
        "duplicate-field",
        "effort",
        "rank",
        "model",
        "tier",
        "unknown-route-field",
        "missing-policy",
        "bad-lock",
        "null-route",
        "preserve",
    ] {
        let root = routed_fixture();
        let mut policy: Value =
            serde_json::from_str(&read(root.path(), "config/policy.json")).unwrap();
        let mut lock: Value =
            serde_json::from_str(&read(root.path(), "config/routes.json")).unwrap();
        let raw = read(root.path(), ".claude/agents/role.md");
        match case {
            "schema" => lock["schema"] = json!("wrong"),
            "roles-empty" => policy["roles"] = json!([]),
            "roles-duplicate" => {
                policy["roles"] = json!(["main-orchestrator", "main-orchestrator"])
            }
            "roles-invalid" => policy["roles"] = json!(["main-orchestrator", "../helper"]),
            "main" => policy["mainRoute"] = json!("absent"),
            "missing-helper" => {
                lock["routes"].as_object_mut().unwrap().remove("helper");
            }
            "extra-role" => put(
                root.path(),
                ".claude/agents/extra.md",
                "---\nname: extra\nroute_key: extra\n---\nExtra.\n",
            ),
            "mismatch" => put(
                root.path(),
                ".claude/agents/role.md",
                &raw.replace("route_key: main-orchestrator", "route_key: helper"),
            ),
            "missing-field" => put(
                root.path(),
                ".claude/agents/role.md",
                &raw.replace("route_key: main-orchestrator\n", ""),
            ),
            "duplicate-field" => put(
                root.path(),
                ".claude/agents/role.md",
                &raw.replace(
                    "route_key: main-orchestrator",
                    "route_key: main-orchestrator\nroute_key: main-orchestrator",
                ),
            ),
            "effort" => lock["routes"]["helper"]["effort"] = json!("unsupported"),
            "rank" => lock["effort_rank"] = json!(["low"]),
            "model" => lock["routes"]["helper"]["model"] = json!(" "),
            "tier" => lock["routes"]["helper"]["tier"] = json!(""),
            "unknown-route-field" => lock["routes"]["helper"]["other"] = json!("bad"),
            "null-route" => lock["routes"]["helper"] = json!(null),
            "preserve" => extended_record(root.path(), |d| {
                d["routing"] = json!({"policy":"config/policy.json","lock":"config/routes.json","role_field":"route_key"});
                d["preserve"] = json!([".codex/config.toml"]);
            }),
            "missing-policy" | "bad-lock" => {}
            _ => unreachable!(),
        }
        put(root.path(), "config/policy.json", &policy.to_string());
        put(root.path(), "config/routes.json", &lock.to_string());
        if case == "missing-policy" {
            fs::remove_file(root.path().join("config/policy.json")).unwrap();
        }
        if case == "bad-lock" {
            put(root.path(), "config/routes.json", "{");
        }
        refuse(root.path());
    }
}

#[test]
fn composition_routing_changes_follow_lock_and_compatibility_is_optional() {
    let root = routed_fixture();
    ok(run(root.path(), &[]));
    let before = tree(root.path());
    let mut lock: Value = serde_json::from_str(&read(root.path(), "config/routes.json")).unwrap();
    lock["routes"]["helper"]["model"] = json!("worker-new");
    put(root.path(), "config/routes.json", &lock.to_string());
    ok(run(root.path(), &[]));
    for path in [
        ".codex/config.toml",
        "config/runtime.json",
        ".codex/agents/helper.toml",
    ] {
        assert_eq!(tree(root.path())[Path::new(path)], before[Path::new(path)]);
    }
    lock["routes"]["main-orchestrator"]["model"] = json!("main-é-\"quoted\"\\path");
    lock["routes"]["main-orchestrator"]["effort"] = json!("max");
    put(root.path(), "config/routes.json", &lock.to_string());
    ok(run(root.path(), &[]));
    let config: toml::Value = toml::from_str(&read(root.path(), ".codex/config.toml")).unwrap();
    let compatibility: Value =
        serde_json::from_str(&read(root.path(), "config/runtime.json")).unwrap();
    assert_eq!(config["model"].as_str(), compatibility["model"].as_str());
    assert_eq!(config["model_reasoning_effort"].as_str(), Some("max"));
    assert!(read(root.path(), "config/runtime.json").contains('é'));
    let mut value: Value =
        serde_json::from_str(&read(root.path(), "config/mir-derivatives.json")).unwrap();
    value["derivatives"]["routing"]
        .as_object_mut()
        .unwrap()
        .remove("compatibility");
    save(root.path(), value);
    let out = scratch();
    ok(run(
        root.path(),
        &["--output-root", out.path().to_str().unwrap()],
    ));
    assert!(!out.path().join("config/runtime.json").exists());
}

#[test]
fn composition_routing_destinations_and_frozen_conflicts() {
    for path in [
        "../runtime.json",
        "/config/runtime.json",
        "config/../runtime.json",
        "other/runtime.json",
        "config/runtime.toml",
        "config/mir-derivatives.json",
        "config/policy.json",
        "config/routes.json",
    ] {
        let root = routed_fixture();
        let mut v: Value =
            serde_json::from_str(&read(root.path(), "config/mir-derivatives.json")).unwrap();
        v["derivatives"]["routing"]["compatibility"] = json!(path);
        save(root.path(), v);
        refusal_message(root.path(), "invalid routing compatibility destination");
    }
    for key in [
        "model",
        "model_reasoning_effort",
        "personality",
        "features.personality",
    ] {
        let root = routed_fixture();
        let mut v: Value =
            serde_json::from_str(&read(root.path(), "config/mir-derivatives.json")).unwrap();
        if key.contains("personality") {
            v["derivatives"]["personality"] = json!("omit");
        }
        v["derivatives"]["permissions"]["keys"] = json!([key]);
        save(root.path(), v);
        refusal_message(
            root.path(),
            if key.contains("personality") {
                "personality omission conflicts with frozen personality keys"
            } else {
                "routing conflicts with frozen model keys"
            },
        );
    }
}

#[test]
fn composition_approval_hooks_refuse_unsafe_commands_and_shapes() {
    for command in [
        json!(null),
        json!(false),
        json!(3),
        json!("/guard.sh"),
        json!("../guard.sh"),
        json!("scripts/../guard.sh"),
        json!("scripts//guard.sh"),
        json!("scripts/guard.sh arg"),
        json!("scripts/guard.sh;true"),
        json!("$(guard)"),
        json!("C:/guard.sh"),
        json!("scripts\\guard.sh"),
        json!("scripts/guard.sh\n"),
    ] {
        let root = fixture();
        put(
            root.path(),
            ".claude/settings.json",
            &json!({"hooks":{"PreToolUse":[{"hooks":[{"type":"command","command":command}]}]}})
                .to_string(),
        );
        extended_record(root.path(), |d| {
            d["hooks"] = json!("shared-events-root-approval");
            d["preserve"] = json!([]);
        });
        refuse(root.path());
    }
    for hooks in [
        json!({}),
        json!({"PreToolUse":[]}),
        json!({"PreToolUse":null}),
        json!({"PreToolUse":[{}]}),
        json!({"PreToolUse":[{"hooks":[]}]}),
        json!({"PreToolUse":[{"hooks":[{"type":"prompt","command":"scripts/guard.sh"}]}]}),
        json!({"PreToolUse":[{"hooks":[3]}]}),
        json!({"PreToolUse":[{"matcher":false,"hooks":[{"type":"command","command":"scripts/guard.sh"}]}]}),
        json!({"PreToolUse":[null]}),
        json!({"PreToolUse":[{"hooks":[{"type":"command","command":"scripts/guard.sh"}]}],"PermissionRequest":null}),
    ] {
        let root = fixture();
        put(
            root.path(),
            ".claude/settings.json",
            &json!({"hooks":hooks}).to_string(),
        );
        extended_record(root.path(), |d| {
            d["hooks"] = json!("shared-events-root-approval");
            d["preserve"] = json!([]);
        });
        refuse(root.path());
    }
}

#[test]
fn composition_approval_preserves_order_properties_and_legacy_paths() {
    for prefix in ["", "\"$CLAUDE_PROJECT_DIR\"/", "$CLAUDE_PROJECT_DIR/"] {
        let root = project_hook_fixture();
        let source = format!(
            r#"{{"hooks":{{"StopFailure":[],"PreToolUse":[{{"matcher":"Edit","hooks":[{{"type":"command","command":{},"timeout":7,"statusMessage":"é"}}]}},{{"hooks":[{{"type":"command","command":"scripts/second.sh","async":true}}]}}],"SessionEnd":[]}}}}"#,
            json!(format!("{prefix}scripts/guard.sh"))
        );
        put(root.path(), ".claude/settings.json", &source);
        extended_record(root.path(), |d| {
            d["hooks"] = json!("shared-events-root-approval");
            d["preserve"] = json!([]);
        });
        ok(run(root.path(), &[]));
        let text = read(root.path(), ".codex/hooks.json");
        let parsed: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            parsed["hooks"]["PreToolUse"],
            parsed["hooks"]["PermissionRequest"]
        );
        assert!(text.find("StopFailure").unwrap() < text.find("PreToolUse").unwrap());
        assert!(text.find("SessionEnd").unwrap() < text.find("PermissionRequest").unwrap());
        assert!(text.contains('é'));
        assert_eq!(parsed["hooks"]["PreToolUse"][1]["hooks"][0]["async"], true);
        assert_eq!(read(root.path(), ".claude/settings.json"), source);
        ok(run(root.path(), &["--check"]));
    }
}

#[test]
fn composition_extensions_stay_closed_and_documented() {
    let docs = read(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."),
        "docs/operations/mir-init.md",
    );
    for word in [
        "instruction_prefix",
        "role_field",
        "compatibility",
        "personality: \"omit\"",
        "shared-events-root-approval",
        "retain renderer contract 1",
    ] {
        assert!(docs.contains(word), "missing documentation: {word}");
    }
    for field in ["routing", "personality"] {
        let root = fixture();
        extended_record(root.path(), |d| d[field] = json!(null));
        refuse(root.path());
    }
    for member in ["unknown", "instruction_prefix"] {
        let root = fixture();
        extended_record(root.path(), |d| d["agents"][member] = json!(null));
        refuse(root.path());
    }
    for case in [
        "prefix",
        "routing",
        "routing-member",
        "personality",
        "reviewer",
    ] {
        let root = routed_fixture();
        put(root.path(), "config/prefix.md", "Shared contract.\n");
        let mut value: Value =
            serde_json::from_str(&read(root.path(), "config/mir-derivatives.json")).unwrap();
        value["derivatives"]["agents"]["instruction_prefix"] = json!("config/prefix.md");
        value["derivatives"]["personality"] = json!("omit");
        if case == "reviewer" {
            value["derivatives"]["only"] = json!("reviewer");
        }
        save(root.path(), value);
        let raw = read(root.path(), "config/mir-derivatives.json");
        let raw = match case {
            "prefix" => raw.replacen(
                "\"instruction_prefix\":",
                "\"instruction_prefix\":\"config/prefix.md\",\"instruction_prefix\":",
                1,
            ),
            "routing" => raw.replacen("\"routing\":", "\"routing\":{},\"routing\":", 1),
            "routing-member" => raw.replacen(
                "\"role_field\":",
                "\"role_field\":\"route_key\",\"role_field\":",
                1,
            ),
            "personality" => raw.replacen(
                "\"personality\":",
                "\"personality\":\"omit\",\"personality\":",
                1,
            ),
            _ => raw,
        };
        put(root.path(), "config/mir-derivatives.json", &raw);
        refuse(root.path());
    }
    for text in [
        r#"{"mainRoute":"main-orchestrator","roles":["main-orchestrator","helper"],"roles":[]}"#,
        r#"{"schema":"mir-model-routing-lock/v1","routes":{"helper":{"tier":"unit","model":"sample","effort":"low","effort":"high"}}}"#,
    ] {
        let root = routed_fixture();
        put(
            root.path(),
            if text.contains("mainRoute") {
                "config/policy.json"
            } else {
                "config/routes.json"
            },
            text,
        );
        refusal_message(root.path(), "duplicate routing input field");
    }
}

#[test]
fn composition_skill_directory_links_cover_every_listed_source() {
    let root = fixture();
    let names: Vec<_> = (1..=8).map(|n| format!("skill-{n}")).collect();
    let sources: Vec<_> = names
        .iter()
        .map(|name| format!(".claude/skills/{name}/SKILL.md"))
        .collect();
    for source in &sources {
        put(root.path(), source, "Synthetic skill.\n");
    }
    let mut value = record();
    value["derivatives"]["skills"] = json!({
        "delivery": "directory-link-staged", "profiles": "both", "sources": sources
    });
    save(root.path(), value);
    for profile in ["full", "core"] {
        let output = scratch();
        ok(run(
            root.path(),
            &[
                "--output-root",
                output.path().to_str().unwrap(),
                "--skill-profile",
                profile,
            ],
        ));
        let manifest: Value =
            serde_json::from_str(&read(output.path(), ".codex-sync/manifest.json")).unwrap();
        let mut count = 0;
        for name in &names {
            let live = format!(".agents/skills/{name}");
            let staged = format!(".codex-sync/staging/.agents/skills/{name}");
            for (path, target) in [
                (&live, format!("../../.claude/skills/{name}")),
                (&staged, format!("../../../../.claude/skills/{name}")),
            ] {
                let path = output.path().join(path);
                assert!(fs::symlink_metadata(&path).unwrap().is_symlink());
                assert_eq!(fs::read_link(path).unwrap(), PathBuf::from(target));
                count += 1;
            }
            let source = format!(".claude/skills/{name}");
            let mapping: Vec<_> = manifest["mappings"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|m| m["source"] == source)
                .collect();
            assert_eq!(mapping.len(), 1);
            assert_eq!(mapping[0]["targets"], json!([live, staged]));
        }
        assert_eq!(count, 16);
        for parent in [".agents/skills", ".codex-sync/staging/.agents/skills"] {
            assert_eq!(fs::read_dir(output.path().join(parent)).unwrap().count(), 8);
        }
    }
}

#[test]
fn renderer_config_single_final_lf() {
    let root = fixture();
    ok(run(root.path(), &[]));
    let config = read(root.path(), ".codex/config.toml");
    assert!(config.ends_with('\n'));
    assert!(!config.ends_with("\n\n"), "extra trailing blank line");
}
#[test]
fn renderer_default_has_no_personality() {
    let root = fixture();
    ok(run(root.path(), &[]));
    let config = read(root.path(), ".codex/config.toml");
    assert!(
        !config.contains("personality ="),
        "unexpected personality default"
    );
    assert!(config.contains("multi_agent = true # frozen"));
}
#[test]
fn renderer_readme_tracks_record() {
    for mode in ["preserved", "settings", "none"] {
        let root = fixture();
        extended_record(root.path(), |d| {
            d["preserve"] = if mode == "preserved" {
                json!([".codex/hooks.json"])
            } else {
                json!([])
            };
            if mode == "settings" {
                d["hooks"] = json!("codex-from-settings");
            }
        });
        ok(run(root.path(), &[]));
        let readme = read(root.path(), ".codex/README.md");
        let expected = match mode {
            "preserved" => "repository-owned",
            "settings" => "generated from `.claude/settings.json`",
            _ => "No `.codex/hooks.json` is generated",
        };
        assert!(readme.contains(expected), "{mode}: {readme}");
        assert!(
            readme
                .lines()
                .next()
                .unwrap()
                .contains("config/mir-derivatives.json")
        );
        assert!(readme.contains("`approval_policy`, `features.multi_agent`"));
        assert!(!readme.contains("does not select `approval_policy`"));
    }
}

#[test]
fn renderer_readme_frozen_sandbox_and_preserved_config() {
    for preserved in [false, true] {
        let root = fixture();
        extended_record(root.path(), |d| {
            d["preserve"] = if preserved {
                json!([".codex/config.toml"])
            } else {
                json!([])
            };
            d["permissions"]["keys"] =
                json!(["approval_policy", "sandbox_mode", "features.multi_agent"]);
            d["permissions"]["digest"] = json!(digest::sha256(
                b"approval_policy  = \"never\" # frozen\nsandbox_mode = \"workspace-write\"\nmulti_agent = true # frozen\n"
            ));
        });
        ok(run(root.path(), &[]));
        let readme = read(root.path(), ".codex/README.md");
        assert!(!readme.contains("does not select"));
        if preserved {
            assert!(readme.contains("root configuration is repository-owned"));
        } else {
            assert!(readme.contains("`approval_policy`, `sandbox_mode`, `features.multi_agent`"));
        }
    }
}
