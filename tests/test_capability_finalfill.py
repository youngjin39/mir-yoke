"""Opt-in skills stay compact and are registered for both runtimes."""

import json
from pathlib import Path

import pytest

from mir.core.capabilities.config import load_capability_config
from scripts.verify_codex_sync import PLUGIN_SKILLS

ROOT = Path(__file__).resolve().parents[1]


@pytest.mark.parametrize("plugin,skill", [
    ("mir-content", "korean-writing"), ("mir-core", "app-investigation"),
    ("mir-core", "memory-evaluation"),
])
def test_should_register_compact_opt_in_skills_for_both_runtimes(plugin, skill):
    root = ROOT / "plugins" / plugin / "skills" / skill
    text = (root / "SKILL.md").read_text(encoding="utf-8")
    assert text.startswith(f"---\nname: {skill}\ndescription:")
    assert len(text.splitlines()) < 50
    config = load_capability_config(ROOT / "config/capability-sources.json")
    assert skill in config.plugin_skills[plugin]
    assert skill in PLUGIN_SKILLS[plugin]
    catalog = json.loads((ROOT / "config/repo-agent-management.json").read_text())
    entry = catalog["catalog"]["skills"][skill]
    assert entry["source_path"] == f"plugins/{plugin}/skills/{skill}/"
    assert entry["status"] == "active"
    assert entry["scope"] == "universal"
    assert all(p.suffix == ".md" for p in root.rglob("*") if p.is_file())
