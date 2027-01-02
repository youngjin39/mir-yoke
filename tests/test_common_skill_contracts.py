"""Portable common-skill contracts owned by the Mir Yoke provider."""

from __future__ import annotations

import json
import os
import re
import shutil
import subprocess
from pathlib import Path

import pytest
import yaml

ROOT = Path(__file__).parent.parent
SPEC_SKILL = ROOT / "plugins" / "mir-core" / "skills" / "spec-architect"


def _read_skill(plugin: str, skill: str) -> str:
    return (ROOT / "plugins" / plugin / "skills" / skill / "SKILL.md").read_text(encoding="utf-8")


def _read_spec(relative: str) -> str:
    return (SPEC_SKILL / relative).read_text(encoding="utf-8")


@pytest.mark.skipif(shutil.which("cargo") is None, reason="cargo unavailable")
def test_should_emit_completion_rule_and_method_pointer_from_native_sessionstart() -> None:
    from tests.support_handoff import binary as binary

    handler = binary.__wrapped__().with_name(
        "runtime-continuity.exe" if os.name == "nt" else "runtime-continuity"
    )
    completed = subprocess.run([str(handler)], capture_output=True, text=True, check=True)
    assert completed.stderr == ""
    # The line carries the completion rule and points to the method; it no longer lists the steps.
    assert (
        "Done only when every request-matrix cell has evidence that still covers the final state"
        in completed.stdout
    )
    assert "references/default-work-method.md" in completed.stdout
    assert "Default work method: 1" not in completed.stdout


def test_spec_relations_exist_only_in_the_graph() -> None:
    skill_files = (
        "SKILL.md",
        "references/00-completeness.md",
        "references/01-methodology.md",
        "references/02-ai-ready-gate.md",
        "references/03-reverse-recovery.md",
        "references/04-artifacts.md",
        "references/05-views.md",
    )
    retired_fields = ("traces_to", "allocated_to", "code_paths", "quality_links")

    assert "graph.yaml" in _read_spec("references/04-artifacts.md")
    for relative in skill_files:
        text = _read_spec(relative)
        for field in retired_fields:
            assert field not in text, f"{relative} names retired relation field {field}"


def test_portable_skills_do_not_require_mir_yoke_repository_state() -> None:
    bluebricks = _read_skill("mir-code", "bluebricks")
    governance = _read_skill("mir-core", "governance")
    memory_gc = _read_skill("mir-core", "memory-gc")
    knowledge = _read_skill("mir-content", "knowledge")
    automation = _read_skill("mir-core", "automation")
    verify = _read_skill("mir-core", "verify")

    assert "when present and relevant" in bluebricks
    assert "their absence is valid" in bluebricks
    assert "already owns `tasks/tdd.json`" in bluebricks
    assert "already repository-owned" in _read_skill("mir-code", "testing")
    assert "R20" not in governance
    assert "Phase 2" not in governance
    assert "mir memory gc" not in memory_gc
    normalized_knowledge = " ".join(knowledge.lower().split())
    assert "do not assume a shared service" in normalized_knowledge
    assert "agent-browser CLI" not in automation
    assert "21-element baseline" not in verify


def test_all_portable_skills_omit_provider_migration_milestones() -> None:
    forbidden = (
        "P15-I",
        "R20",
        "Phase 2",
        "21-element baseline",
        "mir memory gc",
        "agent-browser CLI",
    )

    for skill_path in sorted((ROOT / "plugins").glob("*/skills/*/SKILL.md")):
        text = skill_path.read_text(encoding="utf-8")
        for marker in forbidden:
            assert marker not in text, f"{skill_path.relative_to(ROOT)}: {marker}"


def test_the_skills_call_the_account_console_by_its_name() -> None:
    """A copied command works: no wrapper of only some projects, no variable without a value."""
    wrong = []
    for path in sorted((ROOT / "plugins").glob("*/skills/**/*.md")):
        text = path.read_text(encoding="utf-8")
        blocks = re.findall(r"^```(?:sh|bash|shell|zsh|console)?\n(.*?)^```", text, re.M | re.S)
        blocks += re.findall(r"`([^`\n]+ [^`\n]+)`", text)
        for block in blocks:
            unset = set(re.findall(r"\$\{?([A-Za-z_]\w*)", block))
            unset -= set(re.findall(r"(?:^|[\s;])([A-Za-z_]\w*)=", block))
            wrapper = re.findall(r"scripts/mir\.sh [a-z]", block)
            wrong += [f"{path.relative_to(ROOT)}: {word}" for word in sorted(unset) + wrapper]
    assert wrong == []


# How a reference names its source: `Inspired by <owner>/<repository> at <seven hex digits>.`, with
# the licence note in brackets before the full stop, or `Inspired by ADR-<number> item <number>.`
PROVENANCE = re.compile(
    r"Inspired by (?:([\w.-]+/[\w.-]+) at [0-9a-f]{7}(?: \(([^)]+)\))?|ADR-\d+ item \d+[a-z]?)"
    r"\.(?: |$)"
)
IDEAS_ONLY = "ideas only, no license; wording original"
LICENCE_NOTES = {
    "bear2u/natural-korean-skills": IDEAS_ONLY,
    "bugbug9999/token-diet": IDEAS_ONLY,
    "morluto/rea": "MIT",
}
# References that name no source of their own. Two of these skills keep the notice in one place:
# no-ai-slop in LICENSE, ontology in SOURCE.md. A new reference names its source or enters here.
WITHOUT_SOURCE = {
    "app-investigation": "platform-commands.md",
    "design": "domain-and-responsibility.md",
    "no-ai-slop": "eval.md words-and-patterns.md",
    "ontology": "SOURCE.md checker.md common-contract.json knowledge-supply.md mapping-guide.md",
    "repo-maintenance": "improvement-loop.md runtime-parity.md",
    "runtime-continuity": "default-work-method.md handoff-packet.md"
    " project-settings.md settings-catalog.json",
    "rust": "analysis.md porting.md structure.md",
    "selective-relations": "memory-relations.md selective-relations.md",
    "spec-architect": "00-completeness.md 01-methodology.md 02-ai-ready-gate.md"
    " 03-reverse-recovery.md 04-artifacts.md 05-views.md",
}
ENTRIES_WITH_SOURCE = set(
    (
        "app-investigation automation bluebricks clarify-intent code-review commit design"
        " governance knowledge korean-writing repo-maintenance testing ui-design verify"
    ).split()
)
UNLINKED = {
    "runtime-continuity/references/settings-catalog.json",  # Named as a path, for programs.
}


def _headings(path: Path) -> list[str]:
    return re.findall(r"^#+ (.+)$", path.read_text(encoding="utf-8"), re.MULTILINE)


def _lost_pointers(skill: Path, path: Path, text: str) -> list[str]:
    """Pointers into a file: a linked section, `NN §title` of a numbered reference, cited lines."""
    lost = []
    for target, section in re.findall(r"\]\(([^)#\s]*)#([^)\s]+)\)", text):
        titles = _headings(path.parent / target if target else path)
        slugs = [re.sub(r"[^\w -]", "", title.lower()).replace(" ", "-") for title in titles]
        if section not in slugs:
            lost.append(f"section #{section} of {target or path.name}")
    for number, title in re.findall(r"\b(0\d) §(\d\.\d|[\w-]+(?: (?!then)[a-z]+)?)", text):
        (aims,) = skill.glob(f"references/{number}-*.md")
        rows = re.findall(r"^\| \*\*(.+?)\*\*", aims.read_text(encoding="utf-8"), re.MULTILINE)
        words = title.lower().split()
        if not any(all(word in line.lower() for word in words) for line in _headings(aims) + rows):
            lost.append(f"{number} §{title}")
    for cited, first, last in re.findall(r"`([\w./-]+):(\d+)-(\d+)`", text):
        lines = ["", *(ROOT / cited).read_text(encoding="utf-8").splitlines(), ""]
        block = lines[int(first) : int(last) + 1]
        if not all(block) or lines[int(first) - 1] or lines[int(last) + 1]:
            lost.append(f"{cited}:{first}-{last} is not one whole block")
    return lost


def test_every_skill_is_whole() -> None:
    """One scan of every skill. That a linked file exists is held by test_link_integrity."""
    problems, unlinked, without_source, entries_with_source = [], set(), {}, set()
    for entry in sorted((ROOT / "plugins").glob("*/skills/*/SKILL.md")):
        skill, text = entry.parent, entry.read_text(encoding="utf-8")
        _, front, body = text.split("---\n", 2)
        meta = yaml.safe_load(front)
        description = meta["description"]
        if meta["name"] != skill.name or not 1 <= len(description) <= 1024:
            problems.append(f"{skill.name}: name {meta['name']}, {len(description)} characters")
        if promised := re.search(r"(\d+)-item", description):
            checklist = body.split("## Checklist\n", 1)[1].split("\n## ", 1)[0]
            items = [int(number) for number in re.findall(r"^(\d+)\. ", checklist, re.MULTILINE)]
            if items != list(range(1, int(promised[1]) + 1)):
                problems.append(f"{skill.name}: promises {promised[1]} items, has {items}")
        if extra := {path.name for path in skill.iterdir()} - {
            "SKILL.md",
            "LICENSE",
            "references",
            "scripts",
        }:
            problems.append(f"{skill.name}: unexpected {sorted(extra)}")

        linked = set(re.findall(r"\]\((references/[^)#\s]+)", text))
        for path in sorted([entry, *skill.glob("references/**/*")]):
            if path.is_dir():
                continue
            relative = path.relative_to(skill).as_posix()
            name, text = f"{skill.name}/{relative}", path.read_text(encoding="utf-8")
            named = [line for line in text.splitlines() if line.startswith("Inspired by ")]
            sources = [PROVENANCE.match(line) for line in named]
            for line, source in zip(named, sources, strict=True):
                if not source or source[2] != LICENCE_NOTES.get(source[1], source[2]):
                    problems.append(f"{name}: provenance {line!r}")
            if path == entry and sources:
                entries_with_source.add(skill.name)
            if path != entry and relative not in linked:
                unlinked.add(name)
            if path != entry and not sources:
                without_source.setdefault(skill.name, set()).add(path.name)
            if path != entry and sources and len(text.splitlines()) >= 50:
                problems.append(f"{name}: a borrowed idea takes 50 lines or more")
            if path.suffix == ".md":
                problems += [f"{name}: lost {lost}" for lost in _lost_pointers(skill, path, text)]
            if private := re.search(r"\b\d{17,20}\b|AskUserQuestion", text):
                problems.append(f"{name}: a channel id or a tool of one runtime: {private[0]}")
    assert problems == []
    assert unlinked == UNLINKED
    assert without_source == {skill: set(names.split()) for skill, names in WITHOUT_SOURCE.items()}
    assert entries_with_source == ENTRIES_WITH_SOURCE


def test_packs_and_templates_bring_the_core_skills() -> None:
    def config(name: str) -> dict:
        return json.loads((ROOT / "config" / name).read_text(encoding="utf-8"))

    packs = config("capability-sources.json")["profiles"]["packs"]
    assert [name for name, pack in packs.items() if "mir-core" not in pack["plugins"]] == []
    templates = config("repo-agent-management.json")["templates"]
    lists = {name: entry["default_skill_pack"]["core"] for name, entry in templates.items()}
    assert len(lists) > 1
    assert [name for name, skills in lists.items() if "spec-architect" not in skills] == []
