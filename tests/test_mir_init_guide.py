"""The mir-init guide names every value the planner can print."""

from __future__ import annotations

import re
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
GUIDE = ROOT / "docs/operations/mir-init.md"
NATIVE = ROOT / "native/handoff-packet/src"

VALUE = re.compile(
    r'"([a-z][a-z0-9.@-]*(?:[/.][A-Za-z0-9._/-]+)?|\.mir/[a-z-]+\.json|HARNESS\.md)"'
)
SAMPLE = (
    "empty",
    "existing",
    "adopted",
    "blocked",
    "adoption-manifest",
    "malformed-marker",
    "shipped",
    "changed",
)


def _planner_values() -> set[str]:
    source = (NATIVE / "init_plan.rs").read_text(encoding="utf-8")
    values = set(VALUE.findall(source))
    # Keys read from marker files and the bare Git entry name are not printed values.
    return values - {"mode", "cli", "source", "provider", "commit", "revision", ".git"}


def test_guide_names_every_planner_value() -> None:
    guide = GUIDE.read_text(encoding="utf-8")
    values = _planner_values()
    for expected in SAMPLE:
        assert expected in values, expected
    missing = sorted(value for value in values if value not in guide)
    assert not missing, missing
    for expected in ("## Managed copies", "`managed`", "managed: "):
        assert expected in guide, expected


def test_guide_and_readme_carry_the_usage_line() -> None:
    source = (NATIVE / "mir_init.rs").read_text(encoding="utf-8")
    usage = re.search(r'"(usage: mir-init [^"\\]+)\\n"', source)
    assert usage is not None
    assert usage.group(1) in GUIDE.read_text(encoding="utf-8")
    readme = (ROOT / "README.md").read_text(encoding="utf-8")
    assert "docs/operations/mir-init.md" in readme
    assert "mir-init plan <target>" in readme


def test_guide_names_conversion_states_and_refusals() -> None:
    guide = GUIDE.read_text(encoding="utf-8")
    assert "## Conversion to the central form" in guide
    for name in (
        "refused",
        "convertible",
        "converted",
        "linked",
        "too-large",
        "unreadable",
        "record",
        "declaration-changed",
        "copy-changed",
        "generated-changed",
        "reference",
        "scan-limit",
    ):
        assert f"`{name}`" in guide, name
