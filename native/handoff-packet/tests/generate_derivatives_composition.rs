use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};
#[path = "../src/digest.rs"]
mod digest;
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
    let root = tempfile::tempdir().unwrap();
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
    let out = tempfile::tempdir().unwrap();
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
    let out = tempfile::tempdir().unwrap();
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
    assert!(config.contains("personality = true\nmulti_agent = true # frozen\n\n"));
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
    let out = tempfile::tempdir().unwrap();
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
    assert!(!root.path().join(".codex/agents/stale.toml").exists());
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
