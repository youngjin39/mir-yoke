"""The project settings reference names its catalogue and nothing private."""

import json
import re
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


def target(relative):
    plugin, path = relative.split("/", 1)
    return ROOT / "plugins" / plugin / "skills" / path


def test_project_settings_reference_links_catalog():
    text = target(
        "mir-lifecycle-hooks/runtime-continuity/references/project-settings.md"
    ).read_text(encoding="utf-8")
    for phrase in (
        "`references/settings-catalog.json`",
        "`harness/requests.jsonl`",
        "| `apply` |",
        "| `confirm` |",
        "| `never` |",
    ):
        assert phrase in text, phrase
    for prefix in ("Users", "Volumes", "home"):
        assert f"/{prefix}/" not in text
    assert "~/" not in text and ":\\" not in text and "://" not in text
    marketplace = json.loads((ROOT / ".claude-plugin/marketplace.json").read_text(encoding="utf-8"))
    assert marketplace["name"] not in text
    assert re.search(r"\bMir [A-Z]", text) is None
