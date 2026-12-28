from __future__ import annotations

import copy
import json
import subprocess
from pathlib import Path

import jsonschema
import pytest

from tools.template_assets import (
    AssetManifestError,
    build_adopter_payload,
    classify_tracked_files,
    load_manifest,
)

ROOT = Path(__file__).resolve().parents[1]


# @spec FR-003
def test_should_classify_every_tracked_surface_once_when_manifest_is_valid() -> None:
    manifest = load_manifest(ROOT / "config/template-assets.json")
    result = classify_tracked_files(ROOT, manifest)

    assert result["unclassified"] == []
    assert result["duplicate"] == []
    assert result["prohibited"] == []
    assert result["classified_count"] == result["tracked_count"]
    assert set(result["by_classification"]) == {
        "starter",
        "reference",
        "optional-consumer-tool",
        "template-maintainer-tool",
        "historical",
    }


def test_supplier_composition_record_is_removed_from_adopters() -> None:
    manifest = load_manifest(ROOT / "config/template-assets.json")
    boundary = json.loads((ROOT / "config/adopter-boundary.json").read_text())
    payload = build_adopter_payload(ROOT, manifest, boundary)
    record = next(item for item in payload["files"]
                  if item["path"] == "config/mir-derivatives.json")
    assert record["classification"] == "template-maintainer-tool"
    assert record["disposition"] == "remove"


# @spec FR-003
def test_should_fail_when_a_surface_has_no_or_multiple_classifications(tmp_path: Path) -> None:
    source = json.loads((ROOT / "config/template-assets.json").read_text())

    missing = copy.deepcopy(source)
    missing["rules"] = [rule for rule in missing["rules"] if rule["id"] != "root-metadata"]
    with pytest.raises(AssetManifestError, match="unclassified"):
        classify_tracked_files(ROOT, missing)

    duplicate = copy.deepcopy(source)
    duplicate["rules"].append(
        {
            "id": "duplicate-readme",
            "classification": "reference",
            "include": ["README.md"],
            "exclude": [],
            "reason": "Intentional invalid overlap for the contract test.",
        }
    )
    with pytest.raises(AssetManifestError, match="multiple"):
        classify_tracked_files(ROOT, duplicate)


# @spec FR-003 IR-001
def test_should_match_asset_schema_when_public_manifest_is_loaded() -> None:
    schema = json.loads((ROOT / "config/template-assets.schema.json").read_text())
    manifest = json.loads((ROOT / "config/template-assets.json").read_text())
    jsonschema.validate(manifest, schema)


# @spec FR-003
def test_should_return_nonstarter_classification_when_provider_sources_are_inspected() -> None:
    manifest = load_manifest(ROOT / "config/template-assets.json")
    rules = {rule["id"]: rule for rule in manifest["rules"]}

    starter_patterns = set(rules["minimal-starter"]["include"])
    legacy_patterns = set(rules["legacy-bootstrap-payload"]["include"])
    optional_patterns = set(rules["portable-plugin-provider"]["include"])

    assert {".agents/plugins/**", ".claude-plugin/**", "plugins/**"}.isdisjoint(
        starter_patterns
    )
    assert rules["legacy-bootstrap-payload"]["classification"] == "reference"
    assert "setup.sh" in legacy_patterns
    assert optional_patterns == {
        ".agents/plugins/**",
        ".claude-plugin/**",
        "plugins/**",
    }

    current = rules["current-decisions"]
    historical = rules["historical-decisions"]
    adr_84 = "docs/decisions/adr-84-harness-upgrade-guidance-and-runtime-hygiene.md"
    adr_85 = "docs/decisions/adr-85-global-policy-inheritance-and-agent-contracts.md"
    adr_88 = "docs/decisions/adr-88-active-plugin-component-admission.md"
    adr_89 = "docs/decisions/adr-89-dual-runtime-capability-management.md"
    adr_90 = "docs/decisions/adr-90-role-plugins-and-common-hooks.md"
    assert adr_84 in current["include"]
    assert adr_84 in historical["exclude"]
    assert adr_85 in current["include"]
    assert adr_85 in historical["exclude"]
    assert adr_88 in current["include"]
    assert adr_88 in historical["exclude"]
    assert adr_89 in current["include"]
    assert adr_89 in historical["exclude"]
    assert adr_90 in current["include"]
    assert adr_90 in historical["exclude"]
    assert set(current["include"]) == set(historical["exclude"])
    for number in ("91-stdio-mcp-package-admission", "92-central-platform-account-delivery"):
        assert f"docs/decisions/adr-{number}.md" in current["include"], number


# @spec FR-001 FR-003
def test_should_classify_native_cli_pin_with_setup_in_release_inventory(tmp_path: Path) -> None:
    subprocess.run(["git", "init", "--quiet", str(tmp_path)], check=True)
    config = tmp_path / "config"
    config.mkdir()
    (config / "cli-native-artifacts.json").write_text('{"targets": {}}')
    (tmp_path / "setup.sh").touch()

    manifest = load_manifest(ROOT / "config/template-assets.json")
    boundary = json.loads((ROOT / "config/adopter-boundary.json").read_text())
    assert classify_tracked_files(tmp_path, manifest)["by_classification"] == {"reference": 2}
    inventory = build_adopter_payload(tmp_path, manifest, boundary)
    entries = {
        item["path"]: (item["classification"], item["disposition"])
        for item in inventory["files"]
    }
    assert entries == {
        "config/cli-native-artifacts.json": ("reference", "remove"),
        "setup.sh": ("reference", "remove"),
    }


# @spec FR-001 FR-003
def test_should_match_exact_adopter_payload_when_release_inventory_is_generated() -> None:
    manifest = load_manifest(ROOT / "config/template-assets.json")
    boundary = json.loads((ROOT / "config/adopter-boundary.json").read_text())
    payload = json.loads((ROOT / "config/adopter-payload.json").read_text())

    assert payload == build_adopter_payload(ROOT, manifest, boundary)
    adr_79 = next(
        item
        for item in payload["files"]
        if item["path"] == "docs/decisions/adr-79-agent-guided-platform-scope.md"
    )
    assert adr_79["classification"] == "reference"
    assert adr_79["disposition"] == "remove"


def test_staged_payload_retires_python_tdd_helper() -> None:
    manifest = load_manifest(ROOT / "config/template-assets.json")
    boundary = json.loads((ROOT / "config/adopter-boundary.json").read_text())
    staged = build_adopter_payload(ROOT, manifest, boundary)
    paths = {item["path"]: item for item in staged["files"]}
    for name in ("tdd-matrix-guard.py", "tdd-guard.sh", "post-edit-self-ingest.sh"):
        assert f".claude/hooks/{name}" not in paths
    entry = paths[".claude/hooks/pre-commit-verification.sh"]
    assert (entry["classification"], entry["disposition"]) == ("reference", "remove")


# @spec FR-001 FR-003
def test_should_remove_provider_state_and_preserve_adopter_runtime_when_payload_is_built() -> None:
    manifest = load_manifest(ROOT / "config/template-assets.json")
    boundary = json.loads((ROOT / "config/adopter-boundary.json").read_text())
    payload = build_adopter_payload(ROOT, manifest, boundary)
    dispositions = {item["path"]: item["disposition"] for item in payload["files"]}

    assert dispositions["src/mir/cli/bootstrap.py"] == "remove"
    assert dispositions["tests/test_bootstrap_cli.py"] == "remove"
    assert dispositions["tasks/plan.md"] == "remove"
    assert dispositions["plugins/mir-lifecycle-hooks/hooks/windows_hook.py"] == "remove"
    assert dispositions["config/repos/mir-yoke.json"] == "remove"
    assert dispositions["scripts/mir.sh"] == "remove"
    assert dispositions["config/adopter-boundary.json"] == "remove"
    assert dispositions["config/cli-runtime-constraints.txt"] == "remove"
    assert dispositions["starter/HARNESS.md"] == "preserve"
    assert ".claude/agents/template-sync-validator.md" not in dispositions
    assert ".codex/agents/template-sync-validator.toml" not in dispositions

    classifications = {
        item["path"]: item["classification"] for item in payload["files"]
    }
    assert ".claude/agents/template-sync-validator.md" not in classifications
    assert ".codex/agents/template-sync-validator.toml" not in classifications

    markers = set(boundary["provider_markers"])
    assert ".claude/agents/template-sync-validator.md" not in markers
    assert ".codex/agents/template-sync-validator.toml" not in markers

    sources = json.loads((ROOT / "config/capability-sources.json").read_text())
    for pack in sources["profiles"]["packs"].values():
        assert ".claude/agents/template-sync-validator.md" not in pack["agents"]
