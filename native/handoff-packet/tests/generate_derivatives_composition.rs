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
    let out = tempfile::tempdir().unwrap();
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
    let out = tempfile::tempdir().unwrap();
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
                #[cfg(not(unix))]
                {
                    continue;
                }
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
    for (vector, members) in [
        (REVIEWER_VECTOR, "reviewer"),
        (SHELL_VECTOR, "config, hooks, nested, skills"),
    ] {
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
        refusal_message(
            root.path(),
            &format!("derivatives member not supported by this renderer: {members}"),
        );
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
fn closed_member_values_are_parsed_before_refusal() {
    let mut cases = Vec::new();
    for value in ["five-event-project", "supported-root-path", "shared-events"] {
        cases.push(("hooks", json!(value)));
    }
    for value in ["none", "project-recursive", "immediate-modules"] {
        cases.push(("nested", json!(value)));
    }
    for value in ["native-agents", "agents-fallback", "compact-restricted"] {
        cases.push(("config", json!(value)));
    }
    for delivery in [
        "file-link",
        "directory-link",
        "directory-link-staged",
        "file-copy",
    ] {
        for profiles in ["both", "full-only"] {
            let mut value = skills();
            value["delivery"] = json!(delivery);
            value["profiles"] = json!(profiles);
            cases.push(("skills", value));
        }
    }
    for (member, value) in cases {
        let root = fixture();
        let mut v = record();
        v["derivatives"][member] = value;
        v["derivatives"]["preserve"] = json!([]);
        save(root.path(), v);
        refusal_message(
            root.path(),
            &format!("derivatives member not supported by this renderer: {member}"),
        );
    }
    for value in ["reviewer", "reviewer-and-entrypoint"] {
        let root = fixture();
        let mut v = record();
        v["derivatives"] = json!({"only": value});
        save(root.path(), v);
        refusal_message(
            root.path(),
            &format!("derivatives member not supported by this renderer: {value}"),
        );
    }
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
    let out = tempfile::tempdir().unwrap();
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
                #[cfg(not(unix))]
                {
                    continue;
                }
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
                #[cfg(not(unix))]
                {
                    continue;
                }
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
