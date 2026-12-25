from __future__ import annotations

import json
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
STARTER = ROOT / "starter"
SUPPORTED_FILES = {
    "AGENTS.md",
    "CLAUDE.md",
    "HARNESS.md",
    "README.md",
}


def test_supported_starter_is_one_small_document_only_payload() -> None:
    files = {
        path.relative_to(STARTER).as_posix()
        for path in STARTER.rglob("*")
        if path.is_file()
    }

    assert files == SUPPORTED_FILES
    assert all((STARTER / relative).suffix == ".md" for relative in files)


def test_starter_routes_agents_to_one_local_contract() -> None:
    harness = (STARTER / "HARNESS.md").read_text(encoding="utf-8")
    claude = (STARTER / "CLAUDE.md").read_text(encoding="utf-8")
    agents = (STARTER / "AGENTS.md").read_text(encoding="utf-8")

    for heading in (
        "## Outcome and completion",
        "## Current state sources",
        "## Authority and safety",
        "## Work style",
        "## Verification",
    ):
        assert heading in harness
    assert "{{PROJECT_NAME}}" in harness
    assert "<Project" not in harness
    assert "HARNESS.md" in claude
    assert "HARNESS.md" in agents
    assert agents.startswith("<!-- Mir Yoke publication derivative.")
    assert "scripts/generate_codex_derivatives.sh" not in agents


def test_public_contract_names_the_minimal_support_boundary() -> None:
    root_docs = "\n".join(
        (ROOT / relative).read_text(encoding="utf-8")
        for relative in ("README.md", "BOOTSTRAP.md", "CLAUDE.md", "ARCHITECTURE.md")
    ).lower()

    assert "starter/" in root_docs
    readme = " ".join((ROOT / "README.md").read_text(encoding="utf-8").split())
    boundary = readme.split("### Without an install", 1)[1].split("## ", 1)[0]
    assert "four Markdown files" in boundary
    assert "does not require" in boundary
    for optional in ("CLI", "memory database", "plugin", "hook", "sub-agent"):
        assert optional in boundary


def test_asset_manifest_classifies_the_minimal_starter() -> None:
    manifest = json.loads((ROOT / "config/template-assets.json").read_text())
    rules = {rule["id"]: rule for rule in manifest["rules"]}

    assert rules["minimal-starter"] == {
        "id": "minimal-starter",
        "classification": "starter",
        "include": ["starter/**"],
        "exclude": [],
        "reason": (
            "The only supported consumer payload: a small agent-adapted "
            "documentation baseline."
        ),
    }


def test_superseded_specification_stands_only_in_the_archive() -> None:
    tracked = subprocess.run(
        ["git", "ls-files", "--", "spec"], cwd=ROOT, check=True, capture_output=True, text=True
    ).stdout
    archive = " ".join((ROOT / "docs/_archive/README.md").read_text(encoding="utf-8").split())

    assert tracked == ""
    assert "`before-mir-central/spec/` holds the specification of August 2026" in archive
    assert "ADR-83 replaced it" in archive


def test_starter_points_sub_agent_routing_at_the_deployed_lock() -> None:
    harness = " ".join((STARTER / "HARNESS.md").read_text(encoding="utf-8").split())

    assert "`config/model-routing.lock.json`" in harness
    assert "never edit" in harness
