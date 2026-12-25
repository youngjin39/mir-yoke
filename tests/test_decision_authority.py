from __future__ import annotations

import re
from datetime import date
from pathlib import Path

import yaml

ROOT = Path(__file__).resolve().parents[1]
IDENTITY_ADR = ROOT / "docs/decisions/adr-78-public-template-identity-and-non-authority.md"
MINIMAL_ADR = ROOT / "docs/decisions/adr-81-minimal-starter-support-boundary.md"
PROJECT_AGENT_KIT_ADR = (
    ROOT / "docs/decisions/adr-83-project-agent-kit-recipe-and-supported-surfaces.md"
)
UPGRADE_ADR = (
    ROOT / "docs/decisions/adr-84-harness-upgrade-guidance-and-runtime-hygiene.md"
)
GLOBAL_POLICY_ADR = (
    ROOT / "docs/decisions/adr-85-global-policy-inheritance-and-agent-contracts.md"
)
PLATFORM_ADR = ROOT / "docs/decisions/adr-79-agent-guided-platform-scope.md"
ACTIVE_PLUGIN_ADR = (
    ROOT / "docs/decisions/adr-88-active-plugin-component-admission.md"
)
ROLE_PLUGIN_ADR = (
    ROOT / "docs/decisions/adr-90-role-plugins-and-common-hooks.md"
)
MANAGEMENT_ADR = (
    ROOT / "docs/decisions/adr-86-mir-harness-managed-repository-maintenance.md"
)
COMPOSITION_ADR = (
    ROOT
    / "docs/_archive/decisions"
    / "adr-82-product-planes-capability-packs-and-composition-historical.md"
)
PLATFORM_DELIVERY_ADR = (
    ROOT / "docs/decisions/adr-92-central-platform-account-delivery.md"
)


def _frontmatter(path: Path) -> dict[str, object]:
    return yaml.safe_load(path.read_text(encoding="utf-8").split("---", 2)[1])


def test_should_name_adr_92_first_as_the_governing_decision() -> None:
    index = (ROOT / "docs/decisions/INDEX.md").read_text(encoding="utf-8")
    current = index.split("## Current Authority", 1)[1].split("## Historical Decisions", 1)[0]
    records = re.findall(r"^\| \[ADR-(\d+)\]", current, re.MULTILINE)

    assert _frontmatter(PLATFORM_DELIVERY_ADR)["status"] == "accepted"
    assert records[0] == "92"
    assert {"73", "86", "90", "91"} <= set(records)


# @spec CR-001 CR-003 FR-008 QR-004
def test_should_make_adr_78_the_current_product_decision_when_indexed() -> None:
    metadata = _frontmatter(IDENTITY_ADR)
    index = (ROOT / "docs/decisions/INDEX.md").read_text(encoding="utf-8")

    assert metadata["status"] == "accepted"
    assert metadata["product_role"] == "public-template"
    assert metadata["provider_runtime"] == "none"
    assert metadata["standing_consumer_authority"] == "none"
    assert index.index("ADR-78") < index.index("ADR-77")


# @spec QR-001 QR-004
def test_should_make_adr_81_the_narrowest_support_decision_when_indexed() -> None:
    metadata = _frontmatter(MINIMAL_ADR)
    index = (ROOT / "docs/decisions/INDEX.md").read_text(encoding="utf-8")

    assert metadata["status"] == "accepted"
    assert metadata["supported_consumer_payload"] == "starter/"
    assert metadata["required_runtime"] == "none"
    assert index.index("ADR-81") < index.index("ADR-78")


def test_should_make_adr_83_the_current_supported_surface_decision() -> None:
    metadata = _frontmatter(PROJECT_AGENT_KIT_ADR)
    index = (ROOT / "docs/decisions/INDEX.md").read_text(encoding="utf-8")
    body = PROJECT_AGENT_KIT_ADR.read_text(encoding="utf-8")

    assert metadata["status"] == "accepted"
    assert metadata["supersedes"] == ["adr-82"]
    assert "(ADR-92) | the ordinary way into Mir Central" in body
    assert "required SQLite+FTS5 memory" in body
    assert "must not copy the full Mir package or CLI source" in body
    assert "post-release owner acceptance" in body
    assert index.index("ADR-83") < index.index("ADR-81")


def test_should_make_adr_86_the_current_management_precedence() -> None:
    metadata = _frontmatter(MANAGEMENT_ADR)
    body = " ".join(MANAGEMENT_ADR.read_text(encoding="utf-8").split())
    adr_78 = IDENTITY_ADR.read_text(encoding="utf-8")
    adr_83 = PROJECT_AGENT_KIT_ADR.read_text(encoding="utf-8")
    adr_84 = UPGRADE_ADR.read_text(encoding="utf-8")

    assert metadata["status"] == "accepted"
    assert metadata["amended"] == date(2026, 9, 6)
    assert "Harness-managed central capability supply system" in body
    assert "Consumers retain their goals, data, local policy, adapters, and execution" in body
    assert "Starter, Project Agent Kit, optional CLI" in body
    assert "ADR-86's 2026-09-06 amendment controls" in adr_78
    assert "ADR-86's 2026-09-06 amendment controls" in adr_83
    assert "ADR-86's 2026-09-06 amendment controls" in adr_84


def test_should_make_adr_84_the_current_upgrade_guidance_decision() -> None:
    metadata = _frontmatter(UPGRADE_ADR)
    index = (ROOT / "docs/decisions/INDEX.md").read_text(encoding="utf-8")
    guide = ROOT / "docs/operations/harness-engineering-upgrade.md"

    assert metadata["status"] == "accepted"
    assert metadata["amends"] == ["adr-74", "adr-83"]
    assert guide.is_file()
    assert index.index("ADR-84") < index.index("ADR-81")


def test_should_make_adr_85_the_current_runtime_policy_decision() -> None:
    metadata = _frontmatter(GLOBAL_POLICY_ADR)
    index = (ROOT / "docs/decisions/INDEX.md").read_text(encoding="utf-8")
    body = GLOBAL_POLICY_ADR.read_text(encoding="utf-8")
    amended = UPGRADE_ADR.read_text(encoding="utf-8")

    assert metadata["status"] == "accepted"
    assert metadata["amends"] == ["adr-09", "adr-84"]
    assert "operator-owned global policy" in body
    assert "Claude model frontmatter" in body
    assert "ADR-85 supersedes" in amended
    assert index.index("ADR-85") < index.index("ADR-84")


def test_should_separate_primary_compatibility_and_windows_reference_lanes() -> None:
    metadata = _frontmatter(PLATFORM_ADR)
    body = PLATFORM_ADR.read_text(encoding="utf-8")
    index = (ROOT / "docs/decisions/INDEX.md").read_text(encoding="utf-8")
    guide = (
        ROOT / "docs/operations/windows-wsl-reference-adaptation.md"
    ).read_text(encoding="utf-8")
    readme = (ROOT / "README.md").read_text(encoding="utf-8")

    assert metadata["status"] == "accepted"
    assert metadata["amended"] == __import__("datetime").date(2026, 9, 4)
    assert metadata["primary_automation"] == "macos"
    assert metadata["compatibility_lanes"] == ["linux", "wsl"]
    assert metadata["native_windows"] == "reference-adaptation-only"
    assert "failure does not invalidate a proven macOS" in body
    assert "A Git clone proves only that reference sources are available" in guide
    assert "Do not run Yoke" in guide
    assert "Cloning or pulling Yoke never installs" in readme
    assert index.index("ADR-79") < index.index("ADR-78")


def test_should_make_adr_88_the_active_plugin_supply_boundary() -> None:
    metadata = _frontmatter(ACTIVE_PLUGIN_ADR)
    index = (ROOT / "docs/decisions/INDEX.md").read_text(encoding="utf-8")
    body = ACTIVE_PLUGIN_ADR.read_text(encoding="utf-8")

    assert metadata["status"] == "accepted"
    assert metadata["amends"] == ["adr-74", "adr-75", "adr-76", "adr-83", "adr-85"]
    assert "Any digest change invalidates the" in body
    assert "Target-local `config/project-hooks.json`" in body
    assert "`.mcp.json` remain the project integration sources" in body
    assert index.index("ADR-88") < index.index("ADR-87")


def test_should_make_adr_90_the_role_plugin_and_common_hook_authority() -> None:
    metadata = _frontmatter(ROLE_PLUGIN_ADR)
    index = (ROOT / "docs/decisions/INDEX.md").read_text(encoding="utf-8")
    body = ROLE_PLUGIN_ADR.read_text(encoding="utf-8")
    issue_draft = (
        ROOT / "docs/operations/codex-plugin-agents-commands-feature-request.md"
    ).read_text(encoding="utf-8")

    assert metadata["status"] == "accepted"
    assert metadata["amends"] == ["adr-88", "adr-89"]
    assert "previously copied into each repository" in body
    assert "mir-lifecycle-hooks" in body
    assert "does not mean that plugin hooks were removed" in body
    assert "Neither host currently has an MCP server registered" in body
    assert "https://github.com/openai/codex/issues/18308" in issue_draft
    assert "issuecomment-5527444139" in issue_draft
    assert "namespaced command aliases" in issue_draft
    assert index.index("ADR-90") < index.index("ADR-89")


def test_should_preserve_adr_82_only_as_an_inert_reference() -> None:
    metadata = _frontmatter(COMPOSITION_ADR)
    body = " ".join(PROJECT_AGENT_KIT_ADR.read_text(encoding="utf-8").split())

    assert not list((ROOT / "docs/decisions").glob("adr-82-*"))
    assert metadata["status"] == "superseded"
    assert metadata["superseded_by"] == ["adr-83"]
    assert "docs/_archive/reference-templates/advanced-composition/" in body
    assert "of ADR-82 are not part of the product" in body


# @spec FR-008
def test_should_route_centralization_decisions_to_history_when_reading_current_authority() -> None:
    index = (ROOT / "docs/decisions/INDEX.md").read_text(encoding="utf-8")
    history = (ROOT / "docs/history/centralization/README.md").read_text(encoding="utf-8")

    assert "Current Authority" in index
    assert "Historical Decisions" in index
    assert "docs/history/centralization" in index
    for adr in ("ADR-26", "ADR-27", "ADR-48", "ADR-52", "ADR-54"):
        assert adr in history


def test_operations_guides_route_project_jobs_to_account_delivery() -> None:
    for filename in (
        "global-plugin-migration.md",
        "new-machine-setup.md",
        "harness-engineering-upgrade.md",
        "project-hooks-supply.md",
        "mir-executor-sync.md",
        "windows-wsl-reference-adaptation.md",
    ):
        guide = " ".join((ROOT / "docs/operations" / filename).read_text(encoding="utf-8").split())
        assert "README.md#central-delivery-second-form" in guide, filename
        assert (
            "for account delivery of the nine project jobs through `harness/project-hooks.json` "
            "on a host with `mir-project-hooks-plugin-v2`. Do not register the same job locally "
            "and through the declaration."
        ) in guide, filename
        assert "Repository-coupled hooks remain local." not in guide, filename
        if filename == "mir-executor-sync.md":
            assert "reserved for later slices" not in guide


def test_proposed_compact_delivery_decisions_name_the_exact_matcher_and_opt_in() -> None:
    adr_90_amendment = ROLE_PLUGIN_ADR.read_text(encoding="utf-8").rsplit("2026-12-01", 1)[1]
    adr_92 = (
        ROOT / "docs/decisions/adr-92-central-platform-account-delivery.md"
    ).read_text(encoding="utf-8")
    assert "`^compact$`" in adr_90_amendment
    assert "`^compact$`" in adr_92
    assert "opts an empty or existing repository in by writing" in " ".join(adr_92.split())
