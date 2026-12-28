"""Pinned-source fidelity and dual-runtime delivery for the writing skills."""

from __future__ import annotations

import hashlib
import json
import re
from pathlib import Path

import pytest

from mir.core.capabilities.config import load_capability_config
from mir.core.capabilities.manager import _validate_plugin
from scripts.verify_codex_sync import PLUGIN_SKILLS

ROOT = Path(__file__).resolve().parents[1]
PLUGIN = ROOT / "plugins" / "mir-content"
SKILLS = PLUGIN / "skills"


def test_no_ai_slop_is_the_upstream_text_apart_from_the_listed_edits() -> None:
    """petergyang/no-ai-slop 000650b, byte for byte, once our own edits are taken back."""
    skill = SKILLS / "no-ai-slop"
    entry, patterns, evaluation = (
        (skill / name).read_text(encoding="utf-8")
        for name in ("SKILL.md", "references/words-and-patterns.md", "references/eval.md")
    )
    entry = entry.split("\n## Provenance\n", 1)[0]
    for text, edits, digest in (
        (entry, (
            (entry.splitlines()[2],
             "description: Edit drafts into sharper, more human writing while preserving the "
             "writer's personal voice, or detect AI-slop patterns without rewriting. Use when the "
             "user wants a draft clearer, more direct, more opinionated, or less AI-sounding, or "
             "asks whether writing reads as AI."),
            ("For a requested edit or detection pass, read "
             "[words and patterns](references/words-and-patterns.md).\n\n", patterns),
            ("references/eval.md", "eval.md"),
            (" Exempt meaningful technical terms and proper names, such as a project or product "
             'name and "test harness".', ""),
            ("Banned as ornamental phrasing:", "Banned outright:"),
        ), "992b365f51a2f62cf4c1c5ed22049a9ee551dfea677550c1a72b371c0ceadd62"),
        (evaluation, (
            ("1. Are ornamental banned words, empty filler phrases, often-empty adverbs, "
             "and inflated claims removed, preserving quoted examples, meaningful technical "
             "terms and proper names, and adverbs and phrases that carry emphasis, uncertainty, "
             "contrast, self-awareness, or the writer's natural spoken rhythm?",
             "1. Are banned words, filler phrases, often-empty adverbs, and inflated claims "
             "removed unless quoted as examples?"),
        ), "8ad8d83ed1abe7fc054ad74966bfca64fc182bc71f59d701b24b962c39d11ad7"),
    ):
        for ours, upstream in edits:
            assert ours in text, ours
            text = text.replace(ours, upstream)
        assert hashlib.sha256(text.encode()).hexdigest() == digest


@pytest.mark.parametrize("skill,author,revision", [
    ("no-ai-slop", "Peter Yang", "000650b156983f5159695b441477f4e63b25dc85"),
    ("fluent-korean", "snflkd", "ce8683f0eba8cddb91de4dcd151425ff73e60498"),
])
def test_should_keep_mit_notices_and_pinned_provenance(skill, author, revision) -> None:
    root = SKILLS / skill
    notice = "\n".join(path.read_text() for path in root.rglob("*") if path.is_file())
    assert "MIT License" in notice
    assert f"Copyright (c) 2026 {author}" in notice
    assert "Permission is hereby granted, free of charge" in notice
    assert "THE SOFTWARE IS PROVIDED" in notice
    assert revision in notice


@pytest.mark.parametrize("skill", ["no-ai-slop", "fluent-korean"])
def test_should_register_one_common_provider_for_both_runtimes(skill: str) -> None:
    config = load_capability_config(ROOT / "config" / "capability-sources.json")
    assert skill in config.plugin_skills["mir-content"]
    assert skill in PLUGIN_SKILLS["mir-content"]
    catalog = json.loads((ROOT / "config" / "repo-agent-management.json").read_text())
    entry = catalog["catalog"]["skills"][skill]
    assert entry["status"] == "active"
    assert entry["scope"] == "universal"
    assert entry["source_path"] == f"plugins/mir-content/skills/{skill}/"
    assert config.runtime_support["supported"] == ["claude-code", "codex-cli", "codex-desktop"]
    digest = _validate_plugin(PLUGIN, "mir-content", package_kind="skills")
    assert re.fullmatch(r"[0-9a-f]{64}", digest)


@pytest.mark.parametrize("profile,includes_content", [
    ("hybrid_pipeline", True), ("content_workspace", True),
    ("code_app", False), ("infra_runtime", False),
])
def test_should_preserve_existing_profile_reachability(profile, includes_content) -> None:
    config = load_capability_config(ROOT / "config" / "capability-sources.json")
    _, pack = config.resolve_profile(profile)
    assert ("mir-content" in pack.plugins) is includes_content
