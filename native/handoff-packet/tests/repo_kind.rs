use handoff_packet::plugin_declaration::PLUGIN_JOBS;
use handoff_packet::repo_kind::{self, MCP_TOOLS, RepoKind};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};

fn kinds_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/repo-kinds")
}

fn shipped_files() -> Vec<(String, Vec<u8>)> {
    let mut files: Vec<_> = fs::read_dir(kinds_dir())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "json")
        })
        .map(|path| {
            let stem = path.file_stem().unwrap().to_str().unwrap().to_owned();
            (stem, fs::read(&path).unwrap())
        })
        .collect();
    files.sort();
    files
}

fn base() -> Value {
    json!({
        "schema_version": 1,
        "id": "sample",
        "label": "Sample",
        "capability_profile": "code_app",
        "plugins": ["mir-core", "mir-lifecycle-hooks"],
        "mcp_tools_off": [],
        "except": [],
        "policy": {}
    })
}

fn with(member: &str, value: Value) -> Vec<u8> {
    let mut kind = base();
    kind[member] = value;
    serde_json::to_vec(&kind).unwrap()
}

fn refused(bytes: &[u8], reason: &str) {
    let error = repo_kind::validate("sample", bytes).unwrap_err();
    assert!(error.contains(reason), "{error:?} does not name {reason:?}");
}

#[test]
fn every_shipped_kind_validates() {
    let files = shipped_files();
    assert!(!files.is_empty());
    for (stem, bytes) in &files {
        let kind =
            repo_kind::validate(stem, bytes).unwrap_or_else(|error| panic!("{stem}: {error}"));
        assert_eq!(
            repo_kind::find(stem),
            Some(&kind),
            "{stem} is not embedded as shipped"
        );
        // Every shipped kind turns the MCP plugin on and switches none of its tools off.
        assert!(
            kind.plugins.iter().any(|plugin| plugin == "mir-mcp"),
            "{stem}"
        );
        assert!(kind.mcp_tools_off.is_empty(), "{stem}");
    }
    // The tool list must equal the names the shipped MCP plugin declares.
    let source = include_str!("../../../plugins/mir-mcp/mir_mcp.py");
    let declared: Vec<&str> = regex::Regex::new(r#"definition\(\s*"([a-z_]+)","#)
        .unwrap()
        .captures_iter(source)
        .map(|capture| capture.get(1).unwrap().as_str())
        .collect();
    assert_eq!(declared, MCP_TOOLS);
}

#[test]
fn shipped_kind_count_matches_directory() {
    let stems: Vec<String> = shipped_files().into_iter().map(|(stem, _)| stem).collect();
    let ids: Vec<&str> = repo_kind::all()
        .iter()
        .map(|kind| kind.id.as_str())
        .collect();
    assert_eq!(ids, stems);
}

#[test]
fn id_must_equal_stem() {
    let bytes = with("id", json!("sample"));
    assert!(repo_kind::validate("sample", &bytes).is_ok());
    let error = repo_kind::validate("other", &bytes).unwrap_err();
    assert!(error.contains("file stem"), "{error}");
    let too_long = "s".repeat(33);
    for bad in ["Sample", "s", "1sample", "sample_kind", too_long.as_str()] {
        let error = repo_kind::validate(bad, &with("id", json!(bad))).unwrap_err();
        assert!(error.contains("id must match"), "{bad}: {error}");
    }
    let longest = "s".repeat(32);
    assert!(repo_kind::validate(&longest, &with("id", json!(longest))).is_ok());
}

#[test]
fn unknown_member_refused() {
    refused(&with("extra", json!(1)), "unknown field");
    let mut missing = base();
    missing.as_object_mut().unwrap().remove("policy");
    refused(&serde_json::to_vec(&missing).unwrap(), "missing field");
    let positional = serde_json::to_vec(&base().as_object().unwrap().values().collect::<Vec<_>>());
    refused(&positional.unwrap(), "JSON object");
    // Closed values: the schema version and the capability profile.
    refused(&with("schema_version", json!(2)), "schema_version");
    refused(
        &with("capability_profile", json!("consultation")),
        "capability_profile",
    );
}

#[test]
fn unknown_plugin_refused() {
    refused(
        &with("plugins", json!(["mir-lifecycle-hooks", "mir-unknown"])),
        "shipped marketplace",
    );
    refused(
        &with("plugins", json!(["mir-lifecycle-hooks", "mir-core"])),
        "sorted",
    );
    refused(
        &with(
            "plugins",
            json!(["mir-core", "mir-core", "mir-lifecycle-hooks"]),
        ),
        "sorted",
    );
    refused(
        &with("mcp_tools_off", json!(["no_such_tool"])),
        "mcp_tools_off",
    );
    refused(
        &with("mcp_tools_off", json!([MCP_TOOLS[0], MCP_TOOLS[0]])),
        "mcp_tools_off",
    );
    assert!(repo_kind::validate("sample", &with("mcp_tools_off", json!([MCP_TOOLS[3]]))).is_ok());
}

#[test]
fn lifecycle_hooks_required() {
    refused(
        &with("plugins", json!(["mir-code", "mir-core"])),
        "mir-lifecycle-hooks",
    );
    refused(&with("plugins", json!([])), "mir-lifecycle-hooks");
}

#[test]
fn except_all_or_guard_refused() {
    refused(&with("except", json!(PLUGIN_JOBS)), "every job");
    refused(&with("except", json!(["pre-tool-use"])), "pre-tool-use");
    refused(&with("except", json!(["no-such-job"])), "plugin job names");
    refused(
        &with("except", json!(["stop-audit", "stop-audit"])),
        "plugin job names",
    );
    let all_but_one = &PLUGIN_JOBS[1..];
    let kind = repo_kind::validate("sample", &with("except", json!(all_but_one))).unwrap();
    assert_eq!(kind.except, all_but_one);
}

#[test]
fn policy_member_must_be_object() {
    refused(&with("policy", json!({"stop_audit": "off"})), "policy");
    refused(
        &with("policy", json!({"stop_audit": {}, "other": []})),
        "policy",
    );
    refused(&with("policy", json!([])), "invalid type");
    let bytes = with("policy", json!({"stop_audit": {"review": "off"}}));
    assert!(repo_kind::validate("sample", &bytes).is_ok());
}

#[test]
fn consultation_equals_documents_values() {
    let consultation = repo_kind::find("consultation").unwrap();
    let documents = repo_kind::find("documents").unwrap();
    assert_ne!(consultation.label, documents.label);
    let values = |kind: &RepoKind| RepoKind {
        id: String::new(),
        label: String::new(),
        ..kind.clone()
    };
    assert_eq!(values(consultation), values(documents));
}

#[test]
fn sixth_kind_file_needs_no_code_change() {
    // build.rs lists config/repo-kinds/*.json at build time and embeds each file,
    // sorted by stem; it reruns when the folder changes, so saving one more file
    // there and rebuilding adds that kind to repo_kind::all() with no Rust edit.
    // This validator is the same one every embedded file passes through.
    let bytes = br#"{"schema_version":1,"id":"research","label":"Research","capability_profile":"content_workspace","plugins":["mir-content","mir-core","mir-lifecycle-hooks","mir-mcp"],"mcp_tools_off":[],"except":["post-edit-check"],"policy":{"stop_audit":{}}}"#;
    let kind = repo_kind::validate("research", bytes).unwrap();
    assert_eq!(kind.id, "research");
    assert_eq!(kind.except, ["post-edit-check"]);
    assert!(repo_kind::find("research").is_none());
}
