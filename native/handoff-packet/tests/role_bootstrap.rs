#![forbid(unsafe_code)]
use handoff_packet::mir_cli::bootstrap::{
    Host, compile_adopter_agent_catalog, reset_provider_contract_state,
};
use serde_json::{Value, json};
use std::{fs, path::Path};
#[path = "../src/digest.rs"]
mod digest;

fn put(root: &Path, name: &str, body: &[u8]) {
    let path = root.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, body).unwrap();
}

struct Local;
impl Host for Local {
    fn env(&mut self, _: &str) -> Option<String> {
        None
    }
    fn resolve(
        &mut self,
        path: &Path,
    ) -> Result<std::path::PathBuf, handoff_packet::mir_cli::bootstrap::Error> {
        Ok(path.to_owned())
    }
    fn expanduser(
        &mut self,
        path: &Path,
    ) -> Result<std::path::PathBuf, handoff_packet::mir_cli::bootstrap::Error> {
        Ok(path.to_owned())
    }
    fn is_dir(&mut self, path: &Path) -> bool {
        path.is_dir()
    }
    fn writable(&mut self, _: &Path) -> bool {
        true
    }
    fn device(&mut self, _: &Path) -> Result<u64, handoff_packet::mir_cli::bootstrap::Error> {
        Ok(0)
    }
}
fn snapshot(root: &Path) -> Vec<(String, Vec<u8>, u32)> {
    fn mode(path: &Path) -> u32 {
        let permissions = fs::metadata(path).unwrap().permissions();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            permissions.mode()
        }
        #[cfg(not(unix))]
        {
            u32::from(permissions.readonly())
        }
    }
    fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, Vec<u8>, u32)>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                out.push((
                    path.strip_prefix(root)
                        .unwrap()
                        .to_str()
                        .unwrap()
                        .to_owned(),
                    vec![],
                    mode(&path),
                ));
                walk(root, &path, out);
            } else {
                out.push((
                    path.strip_prefix(root)
                        .unwrap()
                        .to_str()
                        .unwrap()
                        .to_owned(),
                    fs::read(&path).unwrap(),
                    mode(&path),
                ));
            }
        }
    }
    let mut out = vec![];
    walk(root, root, &mut out);
    out.sort();
    out
}
fn invoke(root: &Path, route: &str, reset: bool) -> Result<(), String> {
    if route == "native" {
        if reset {
            reset_provider_contract_state(root, "sample", "code_app", "Sample product", &mut Local)
                .map_err(|e| e.to_string())
        } else {
            compile_adopter_agent_catalog(root, "code_app")
                .map(|_| ())
                .map_err(|e| e.to_string())
        }
    } else {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let code = if reset {
            "import sys; from pathlib import Path; from mir.cli.bootstrap import _reset_provider_contract_state; _reset_provider_contract_state(Path(sys.argv[1]), 'sample', 'code_app', 'Sample product')"
        } else {
            "import sys; from pathlib import Path; from mir.cli.bootstrap import _compile_adopter_agent_catalog; _compile_adopter_agent_catalog(Path(sys.argv[1]), 'code_app')"
        };
        let output = std::process::Command::new(repo.join(".venv/bin/python"))
            .env("PYTHONPATH", repo.join("src"))
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .args(["-c", code])
            .arg(root)
            .output()
            .unwrap();
        if output.status.success() {
            Ok(())
        } else {
            Err(String::from_utf8(output.stderr).unwrap())
        }
    }
}
fn invoke_authored(root: &Path, route: &str) -> String {
    if route == "native" {
        handoff_packet::mir_cli::bootstrap::ensure_authored_files(
            root,
            "sample",
            "code_app",
            "Sample product",
            &["Rust".into()],
            None,
            None,
            true,
            &mut Local,
        )
        .unwrap_err()
        .to_string()
    } else {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let output = std::process::Command::new(repo.join(".venv/bin/python"))
            .env("PYTHONPATH", repo.join("src"))
            .args(["-c", "import sys; from pathlib import Path; from mir.cli.bootstrap import _ensure_authored_files; _ensure_authored_files(Path(sys.argv[1]), 'sample', 'code_app', 'Sample product', ['Rust'], None, None, replace_provider_profile=True)"])
            .arg(root).output().unwrap();
        assert!(!output.status.success());
        String::from_utf8(output.stderr).unwrap()
    }
}

fn surface_errors(root: &Path, route: &str) -> Vec<String> {
    if route == "native" {
        handoff_packet::mir_cli::bootstrap::validate_surfaces_for_profile(root, "alias", &mut Local)
            .unwrap()
            .0
    } else {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let output = std::process::Command::new(repo.join(".venv/bin/python"))
            .env("PYTHONPATH", repo.join("src"))
            .args(["-c", "import sys,json; from pathlib import Path; from unittest.mock import patch; from mir.cli.bootstrap import _validate_surfaces; patcher=patch('shutil.which',return_value=None); patcher.start(); print(json.dumps(_validate_surfaces(Path(sys.argv[1]), 'alias')[0]))"])
            .arg(root).output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).unwrap()
    }
}

fn check_surface(case: &Value, root: &Path, route: &str) {
    let missing = case["missing"].as_str();
    let pack = if missing.is_some() {
        json!({"agents":[".claude/agents/main-orchestrator.md"]})
    } else {
        case["pack"].clone()
    };
    put(
        root,
        "config/capability-sources.json",
        &serde_json::to_vec(&json!({
            "profiles":{"aliases":{"alias":"selected"},"packs":{
                "selected":pack,"unselected":{"agents":null}
            }}
        }))
        .unwrap(),
    );
    if case["unreadable"] == true {
        put(root, "config/capability-sources.json", b"{");
    }
    if let Some(missing) = missing {
        for name in [
            ".claude/agents/main-orchestrator.md",
            ".codex/agents/main-orchestrator.toml",
        ] {
            if !name.ends_with(missing) {
                put(root, name, b"selected role");
            }
        }
        put(
            root,
            "config/repo-agent-management.json",
            b"authored catalog",
        );
    }
    let before = snapshot(root);
    let errors = surface_errors(root, route);
    assert_eq!(snapshot(root), before);
    // The historic list pack keeps the error order of the earlier readers.
    if let Some(expected) = case["expected_prefix"].as_array() {
        let expected: Vec<&str> = expected.iter().filter_map(Value::as_str).collect();
        assert_eq!(
            &errors[..expected.len().min(errors.len())],
            expected.as_slice()
        );
    }
    if let Some(missing) = missing {
        let expected = if missing == "md" {
            ".claude/agents/main-orchestrator.md"
        } else {
            ".codex/agents/main-orchestrator.toml"
        };
        assert!(errors.iter().any(|e| e.contains(expected)), "{errors:?}");
    } else if case["unreadable"] == true {
        assert!(errors.iter().any(|e| e.contains("main-orchestrator.md")));
        assert!(errors.iter().any(|e| e.contains("main-orchestrator.toml")));
        assert!(
            !errors
                .iter()
                .any(|e| e.contains("invalid selected agent surfaces"))
        );
    } else {
        assert_eq!(
            errors
                .iter()
                .any(|e| e.contains("registry is empty") && e.contains("sub-agent")),
            case["requires_roles"].as_bool().unwrap()
        );
        assert_eq!(
            errors
                .iter()
                .any(|e| e.contains("invalid selected agent surfaces")),
            case["invalid"].as_bool().unwrap(),
            "{errors:?}"
        );
    }
}

fn check_case(name: &str) {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/role-bootstrap");
    {
        let case: Value =
            serde_json::from_slice(&fs::read(fixtures.join(format!("{name}.json"))).unwrap())
                .unwrap();
        let action = case["action"].as_str().unwrap();
        for route in ["native", "python"] {
            let temp = tempfile::tempdir().unwrap();
            let root = &temp.path().canonicalize().unwrap();
            if action == "surface" {
                check_surface(&case, root, route);
                continue;
            }
            let original = serde_json::to_vec(&json!({
                "catalog":{"agents":{"main":{"role":"control_plane","source_path":".claude/agents/main.md"}},"skills":{}},
                "templates":{"code_app":{}}})).unwrap();
            put(root, "config/repo-agent-management.json", &original);
            put(root, "config/adopter-payload.json", serde_json::to_string(&json!({
                "files":[{"path":"config/repo-agent-management.json","sha256":digest::sha256(&original)}]
            })).unwrap().as_bytes());
            let mut pack = json!({"plugins":[]});
            if let Some(paths) = case.get("selected_agents") {
                pack["agents"] = paths.clone();
            }
            let mut catalog: Value = serde_json::from_slice(&original).unwrap();
            if action == "nonempty-no-orchestrator" {
                catalog["catalog"]["agents"]["main"]["role"] = json!("review");
            }
            if action == "source-alias" {
                catalog["catalog"]["agents"]["main"]["source_path"] =
                    json!(".claude/agents/other.md");
            }
            if action == "historic-minimal" || action == "mixed-format" || action == "no-source" {
                catalog["catalog"]["agents"]["main"]
                    .as_object_mut()
                    .unwrap()
                    .remove("source_path");
            }
            if action == "authored-refusal" {
                catalog["catalog"]["agents"] = json!({});
            }
            if action == "null-catalog" {
                catalog = Value::Null;
            }
            if action == "null-inventory" {
                catalog["catalog"] = Value::Null;
            }
            if action == "shared-source" {
                catalog["catalog"]["agents"]["other"] =
                    json!({"source_path":".claude/agents/main.md"});
            }
            let original = serde_json::to_vec(&catalog).unwrap();
            put(root, "config/repo-agent-management.json", &original);
            put(root, "config/adopter-payload.json", serde_json::to_string(&json!({
                "files":[{"path":"config/repo-agent-management.json","sha256":digest::sha256(&original)}]
            })).unwrap().as_bytes());
            put(
                root,
                "config/capability-sources.json",
                serde_json::to_string(&json!({
                    "source":{"url":"https://example.invalid/provider","ref":"v1"},
                    "plugins":{}, "profiles":{"packs":{"code_app":pack}}
                }))
                .unwrap()
                .as_bytes(),
            );
            if action == "null-agent-inventory" {
                let path = root.join("config/capability-sources.json");
                let mut caps: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
                caps["agents"] = Value::Null;
                fs::write(path, serde_json::to_vec(&caps).unwrap()).unwrap();
            }
            if action != "missing-md" {
                put(
                    root,
                    ".claude/agents/main.md",
                    b"# Local role
",
                );
            }
            if action != "missing-toml" {
                put(
                    root,
                    ".codex/agents/main.toml",
                    b"name = 'main'
",
                );
            }
            put(root, "CLAUDE.md", b"provider contract");
            let mut payload: Value = serde_json::from_slice(
                &fs::read(root.join("config/adopter-payload.json")).unwrap(),
            )
            .unwrap();
            payload["files"]
                .as_array_mut()
                .unwrap()
                .push(json!({"path":"CLAUDE.md","sha256":digest::sha256(b"provider contract")}));
            put(
                root,
                "config/adopter-payload.json",
                serde_json::to_vec(&payload).unwrap().as_slice(),
            );
            if action == "blocked-retry" || action == "blocked-selected-retry" {
                let caps_path = root.join("config/capability-sources.json");
                let valid = fs::read(&caps_path).unwrap();
                let mut invalid: Value = serde_json::from_slice(&valid).unwrap();
                invalid["profiles"]["packs"]["code_app"]["agents"] =
                    json!([".claude/agents/main.md"]);
                fs::write(&caps_path, serde_json::to_vec(&invalid).unwrap()).unwrap();
                let mirror = root.join(".codex/agents/main.toml");
                fs::remove_file(&mirror).unwrap();
                let before = snapshot(root);
                let error = invoke(root, route, true).unwrap_err();
                assert!(error.contains("main.toml"), "{error}");
                assert_eq!(snapshot(root), before);
                fs::write(mirror, b"name = 'main'\n").unwrap();
                fs::write(caps_path, valid).unwrap();
            }
            if action == "historic-minimal" {
                fs::remove_file(root.join(".claude/agents/main.md")).unwrap();
                fs::remove_file(root.join(".codex/agents/main.toml")).unwrap();
            }
            if action == "historic-minimal" || action == "mixed-format" {
                let caps_path = root.join("config/capability-sources.json");
                let mut caps: Value =
                    serde_json::from_slice(&fs::read(&caps_path).unwrap()).unwrap();
                caps["profiles"]["aliases"] = json!({"alias":"code_app"});
                fs::write(caps_path, serde_json::to_vec(&caps).unwrap()).unwrap();
                let before = snapshot(root);
                let errors = surface_errors(root, route);
                assert_eq!(snapshot(root), before);
                assert_eq!(
                    errors
                        .iter()
                        .any(|e| e.contains("invalid selected agent surfaces")),
                    action == "mixed-format"
                );
            }
            let before = snapshot(root);
            if action == "authored-refusal" {
                assert!(invoke_authored(root, route).contains("explicit array"));
                assert_eq!(snapshot(root), before, "authored refusal {route}");
                continue;
            }
            let result = invoke(root, route, true);
            if action == "missing-md" {
                assert!(result.as_ref().unwrap_err().contains("main.md"));
            }
            if action == "missing-toml" {
                assert!(result.as_ref().unwrap_err().contains("main.toml"));
            }
            if action == "no-source" || action == "source-alias" || action == "shared-source" {
                assert!(
                    result
                        .as_ref()
                        .unwrap_err()
                        .contains("source does not match inventory")
                );
            }
            let success = result.is_ok();
            if !success {
                assert_eq!(snapshot(root), before, "{action} {route}: {result:?}");
                invoke_authored(root, route);
                assert_eq!(snapshot(root), before, "authored refusal {action} {route}");
            }
            assert_eq!(
                success,
                case["expected_success"].as_bool().unwrap(),
                "{action} {route}"
            );
            if !success {
                assert_eq!(
                    fs::read(root.join("config/repo-agent-management.json")).unwrap(),
                    original
                );
            } else {
                if action == "historic-minimal" {
                    eprintln!(
                        "historic catalog {route}: {}",
                        digest::sha256(
                            &fs::read(root.join("config/repo-agent-management.json")).unwrap()
                        )
                    );
                }
                let result: Value = serde_json::from_slice(
                    &fs::read(root.join("config/repo-agent-management.json")).unwrap(),
                )
                .unwrap();
                if action == "nonempty-custom"
                    || action == "blocked-selected-retry"
                    || action == "historic-minimal"
                {
                    assert_eq!(
                        result["templates"]["code_app"]["default_agent_pack"]["orchestrator"],
                        "main"
                    );
                } else {
                    assert!(
                        result["templates"]["code_app"]["default_agent_pack"]
                            .get("orchestrator")
                            .is_none()
                    );
                }
            }
        }
    }
}

macro_rules! cases {
    ($($name:ident => $file:literal),* $(,)?) => {$(
        #[test]
        fn $name() { check_case($file); }
    )*};
}
cases! {
    explicit_empty => "explicit-empty",
    missing_array => "missing-array",
    null_array => "null-array",
    invalid_path => "invalid-path",
    nonempty_no_orchestrator => "nonempty-no-orchestrator",
    missing_md => "missing-md",
    missing_toml => "missing-toml",
    source_alias => "source-alias",
    no_source => "no-source",
    blocked_retry => "blocked-retry",
    blocked_selected_retry => "blocked-selected-retry",
    nonempty_custom => "nonempty-custom",
    duplicate => "duplicate",
    malformed_array => "malformed-array",
    null_inventory => "null-inventory",
    null_catalog => "null-catalog",
    null_agent_inventory => "null-agent-inventory",
    shared_source => "shared-source",
    historic_minimal => "historic-minimal",
    mixed_format => "mixed-format",
    surface_list => "surface-list",
    surface_missing => "surface-missing",
    surface_empty => "surface-empty",
    surface_null => "surface-null",
    surface_malformed => "surface-malformed",
    surface_selected => "surface-selected",
    surface_missing_md => "surface-missing-md",
    surface_missing_toml => "surface-missing-toml",
    surface_unreadable => "surface-unreadable",
    surface_order => "surface-order",
    authored_refusal => "authored-refusal",
}

// Compare full diagnostics and preserve complete snapshots on admission refusals.
fn check_admission_case(name: &str) {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/role-bootstrap");
    let case: Value =
        serde_json::from_slice(&fs::read(fixtures.join(format!("{name}.json"))).unwrap()).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let root = &temp.path().canonicalize().unwrap();
    if let Some(aliases) = case.get("aliases") {
        put(
            root,
            "config/capability-sources.json",
            &serde_json::to_vec(&json!({
                "profiles":{"aliases":aliases,"packs":{"alias":{"agents":[]}}}
            }))
            .unwrap(),
        );
        let before = snapshot(root);
        let native = surface_errors(root, "native");
        let python = surface_errors(root, "python");
        assert_eq!(snapshot(root), before);
        assert_eq!(native, python);
        for required in [
            "required harness surface is missing: .claude/agents/main-orchestrator.md",
            "required harness surface is missing: .codex/agents/main-orchestrator.toml",
            "Claude sub-agent registry is empty",
            "Codex sub-agent registry is empty",
        ] {
            assert!(native.iter().any(|error| error == required), "{native:?}");
        }
        return;
    }
    let mut agents =
        json!({"main":{"role":"control_plane","source_path":".claude/agents/main.md"}});
    let mut plugins = json!({});
    let mut selected_plugins = json!([]);
    if case["action"] == "combined-errors" {
        agents["main"]["source_path"] = json!(".claude/agents/other.md");
        plugins = json!({"tools":{"skills":["missing"]}});
        selected_plugins = json!(["tools"]);
    } else {
        agents["bad"] = Value::Null;
    }
    let catalog = serde_json::to_vec(&json!({
        "catalog":{"agents":agents,"skills":{}},"templates":{"code_app":{}}
    }))
    .unwrap();
    put(root, "config/repo-agent-management.json", &catalog);
    put(root, "CLAUDE.md", b"provider contract");
    put(
        root,
        "config/adopter-payload.json",
        &serde_json::to_vec(&json!({
            "files":[
                {"path":"config/repo-agent-management.json","sha256":digest::sha256(&catalog)},
                {"path":"CLAUDE.md","sha256":digest::sha256(b"provider contract")}
            ]
        }))
        .unwrap(),
    );
    put(root, "config/capability-sources.json", &serde_json::to_vec(&json!({
        "source":{"url":"https://example.invalid/provider","ref":"v1"},
        "plugins":plugins,
        "profiles":{"packs":{"code_app":{"agents":[".claude/agents/main.md"],"plugins":selected_plugins}}}
    })).unwrap());
    put(root, ".claude/agents/main.md", b"# Local role\n");
    put(root, ".codex/agents/main.toml", b"name = 'main'\n");
    let before = snapshot(root);
    let expected = case["expected_error"].as_str().unwrap();
    for action in ["compile", "reset", "authored"] {
        let mut errors = vec![];
        for route in ["native", "python"] {
            let error = if action == "authored" {
                invoke_authored(root, route)
            } else {
                invoke(root, route, action == "reset").unwrap_err()
            };
            assert_eq!(snapshot(root), before, "{name} {action} {route}");
            let message = if route == "python" {
                error
                    .trim()
                    .lines()
                    .last()
                    .unwrap()
                    .strip_prefix("ValueError: ")
                    .unwrap()
                    .to_owned()
            } else {
                error
            };
            assert_eq!(message, expected, "{name} {action} {route}");
            errors.push(message);
        }
        assert_eq!(errors[0], errors[1]);
    }
}

macro_rules! admission_cases {
    ($($name:ident => $file:literal),* $(,)?) => {$(
        #[test]
        fn $name() { check_admission_case($file); }
    )*};
}
admission_cases! {
    admission_combined_errors => "combined-errors",
    admission_unused_null => "unused-null",
    admission_alias_null => "alias-null",
    admission_alias_array => "alias-array",
    admission_alias_string => "alias-string",
    admission_alias_value_null => "alias-value-null",
}
