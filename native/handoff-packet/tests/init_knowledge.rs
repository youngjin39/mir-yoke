use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::process::Command;

const CLAUDE: &str = ".claude/settings.json";
const CODEX: &str = ".codex/config.toml";
const MAP: &str = ".mir/ontology-map.json";
const ON: &str = r#"{"enabledPlugins":{"mir-core@mir-yoke":true}}"#;
const OFF: &str = "[plugins.\"mir-core@mir-yoke\"]\nenabled = false";

fn write(root: &Path, path: &str, text: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn plan(root: &Path, code: i32) -> Value {
    let out = Command::new(env!("CARGO_BIN_EXE_mir-init"))
        .arg("plan")
        .arg(root)
        .arg("--json")
        .env("MIR_CAPABILITY_HOME", root.join("capabilities"))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(code), "{out:?}");
    let value: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(value["schema"], "mir.init-plan@1");
    value
}

fn mapping(supply: Value) -> String {
    json!({
        "schema":"mir-semantic-mapping/v1",
        "contract":{"id":"mir.common-semantics","version":"1.1.0"},
        "knowledge_supply": supply
    })
    .to_string()
}

#[test]
fn plan_projects_switches_without_writing() {
    let tree = tempfile::tempdir().unwrap();
    let root = tree.path();
    let map = mapping(json!({"memory_keeper":"connected","binding":"on_demand_stdio"}));
    let files = [(CLAUDE, ON), (CODEX, OFF), (MAP, map.as_str())];
    for (path, text) in files {
        write(root, path, text);
    }
    assert_eq!(
        plan(root, 0)["knowledge"],
        json!({"claude":"on","codex":"off","binding":"on_demand_stdio"})
    );
    assert_eq!(fs::read_dir(root).unwrap().count(), 3);
    for (path, text) in files {
        assert_eq!(fs::read(root.join(path)).unwrap(), text.as_bytes());
        assert_eq!(
            fs::read_dir(root.join(path).parent().unwrap())
                .unwrap()
                .count(),
            1
        );
    }
}

#[test]
fn switches_are_independent() {
    let tree = tempfile::tempdir().unwrap();
    let root = tree.path();
    assert_eq!(
        plan(root, 0)["knowledge"],
        json!({"claude":"unset","codex":"unset","binding":"absent"})
    );
    for (claude, codex, a, b) in [
        (
            r#"{"enabledPlugins":{"mir-core@mir-yoke":false}}"#,
            r#"plugins = {"mir-core@mir-yoke" = {enabled=true}}"#,
            "off",
            "on",
        ),
        (ON, "[plugins", "on", "unknown"),
        ("{}", "[plugins]", "unset", "unset"),
        (
            r#"{"enabledPlugins":{"mir-core@mir-yoke":true,"mir-core@mir-yoke":false}}"#,
            OFF,
            "unknown",
            "off",
        ),
        (
            r#"{"enabledPlugins":null}"#,
            "plugins = 1",
            "unknown",
            "unknown",
        ),
        (
            ON,
            "[plugins.'mir-core@mir-yoke']\nenabled=true\nenabled=false",
            "on",
            "unknown",
        ),
    ] {
        write(root, CLAUDE, claude);
        write(root, CODEX, codex);
        assert_eq!(
            plan(root, 0)["knowledge"],
            json!({"claude":a,"codex":b,"binding":"absent"})
        );
    }
}

#[test]
fn binding_selection() {
    let tree = tempfile::tempdir().unwrap();
    let root = tree.path();
    let connected = mapping(json!({"memory_keeper":"connected"}));
    for (map, expected) in [
        (connected.clone(), "unspecified"),
        (connected.replace("1.1.0", "1.0.0"), "unknown"),
        (connected.replace("v1", "v2"), "unknown"),
        (
            connected.replace("mir.common-semantics", "other"),
            "unknown",
        ),
        (
            mapping(json!({"memory_keeper":"parent_supplied"})),
            "parent_supplied",
        ),
        (
            mapping(json!({"memory_keeper":"not_connected"})),
            "not_connected",
        ),
        (
            mapping(json!({"memory_keeper":"connected","binding":"resident_stdio"})),
            "resident_stdio",
        ),
        (
            mapping(json!({"memory_keeper":"connected","binding":null})),
            "unknown",
        ),
        (mapping(json!({"memory_keeper":"other"})), "unknown"),
        (
            connected.replace(
                "\"connected\"",
                r#""connected","memory_keeper":"not_connected""#,
            ),
            "unknown",
        ),
        ("{".into(), "unknown"),
    ] {
        write(root, MAP, &map);
        assert_eq!(plan(root, 0)["knowledge"]["binding"], expected, "{map}");
    }
}

#[cfg(unix)]
#[test]
fn linked_settings_and_oversized_config() {
    let tree = tempfile::tempdir().unwrap();
    let root = tree.path();
    write(root, ".claude/other", ON);
    std::os::unix::fs::symlink("other", root.join(CLAUDE)).unwrap();
    write(root, CODEX, &format!("{OFF}\n#{}", "x".repeat(1_048_576)));
    assert_eq!(
        plan(root, 0)["knowledge"],
        json!({"claude":"unknown","codex":"unknown","binding":"absent"})
    );
}

#[test]
fn blocked_plan_omits_knowledge() {
    let tree = tempfile::tempdir().unwrap();
    assert!(
        plan(&tree.path().join("missing"), 3)
            .get("knowledge")
            .is_none()
    );
}
