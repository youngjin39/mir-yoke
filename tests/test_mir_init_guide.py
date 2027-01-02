"""The mir-init guide documents the planner and conversion command."""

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


PLANNER_SOURCES = (
    "init_plan.rs",
    *sorted(f"init_plan/{path.name}" for path in (NATIVE / "init_plan").glob("*.rs")),
    "mir_init.rs",
    "central_receipt.rs",
)


def _planner_values() -> set[str]:
    values: set[str] = set()
    for name in PLANNER_SOURCES:
        source = (NATIVE / name).read_text(encoding="utf-8")
        # Unit-test modules hold fixture strings, not printed values.
        values |= set(VALUE.findall(source.split("#[cfg(test)]\nmod tests", 1)[0]))
    # Input keys and the bare Git entry name are not printed values. The rest are read, never
    # printed: a generated-document banner key, a wrapper argument matched in Kit record
    # commands, the compact scripts matched in hook registrations, the file filter of the
    # guard helper search in the Git hooks folder, and the digests of known files.
    values = {value for value in values if not re.fullmatch("[0-9a-f]{64}", value)}
    return values - {
        "mode", "cli", "source", "provider", "commit", "revision", ".git", "command", "hooks",
        "description", "run-python", "pre-compact.sh", "post-compact.sh", "compact-resume.sh",
        "git-hook",
    }


def test_guide_names_every_planner_value() -> None:
    guide = GUIDE.read_text(encoding="utf-8")
    values = _planner_values()
    for expected in SAMPLE:
        assert expected in values, expected
    missing = sorted(value for value in values if value not in guide)
    assert not missing, missing
    for expected in ("## Managed copies", "`managed`", "managed: "):
        assert expected in guide, expected


def test_guide_and_readme_carry_the_usage() -> None:
    source = (NATIVE / "mir_init.rs").read_text(encoding="utf-8")
    usage = re.search(r'"(usage: mir-init [^"\\]+)\\n"', source)
    assert usage is not None
    guide = GUIDE.read_text(encoding="utf-8")
    assert usage.group(1) in guide
    lines = re.findall(r'"( {7}mir-init [^"\\]+)\\n"', source)
    assert len(lines) == 3  # apply, guide, account
    assert all(line in guide for line in lines), lines
    readme = (ROOT / "README.md").read_text(encoding="utf-8")
    assert "docs/operations/mir-init.md" in readme
    assert "docs/operations/three-cases.md" in readme
    # The installation puts `mir` on PATH and not `mir-init`, so a reader gets that name.
    assert "mir init guide <target>" in readme
    assert "mir init plan <target>" in readme
    assert "mir init apply <target>" in readme
    assert all(f"`{case}`" in readme for case in ("empty", "existing", "adopted", "blocked"))
    assert "the nine jobs a project can take" in readme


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
        "console-unavailable",
        "generated-changed",
        "registration-unproved",
        "registration-unreadable",
        "registration-generated",
        "reference",
        "scan-limit",
    ):
        assert f"`{name}`" in guide, name
    assert "remove the job's registration from the source named by the generated mark" in guide
    assert "runs a project's generator" in guide


def test_guide_describes_applying_the_conversion() -> None:
    guide = GUIDE.read_text(encoding="utf-8")
    _, heading, rest = guide.partition("## Applying the conversion\n")
    assert heading
    section = " ".join(rest.split("\n## ", 1)[0].split())
    for text in (
        "mir-init apply <target>",
        "mir-init: apply: target is blocked (<reason>)",
        "mir-init: apply: <target> is not the root of a Git work tree",
        "mir-init: apply: conversion refused",
        "conversion: refused",
        "refusal:",
        "conversion: converted",
        "applied: <op> <path>",
        "failed: <op> <path>",
        "remaining: <op> <path>",
        "host: plugin jobs of this project run only where "
        "`project-hooks capabilities` prints mir-project-hooks-plugin-v2",
        "It has converted real repositories on macOS.",
        "On Windows only the hosted test lane has run it.",
    ):
        assert text in section, text


def test_guide_describes_opt_in_without_a_kit_record() -> None:
    guide = GUIDE.read_text(encoding="utf-8")
    for text in (
        "`mkdir`",
        "`handoff-snapshot`",
        "`ignore-missing`",
        "| `duplicate-delivery` |",
        "`.claude/settings.local.json`",
        "writes no instruction file",
        "Without a Kit record, opt-in removes proven registrations for served jobs",
        "deletes served scripts whose exact bytes match a shipped",
        "Opt-in preserves excepted jobs; shared helpers go only in the copy pass of",
    ):
        assert text in guide, text
    removed = "no Project Agent Kit record in"
    assert removed not in guide
    assert removed not in (NATIVE / "mir_init.rs").read_text(encoding="utf-8")


def test_guide_names_every_key_and_value_of_the_stop_policy_family() -> None:
    guide = GUIDE.read_text(encoding="utf-8")
    source = (NATIVE / "stop_audit.rs").read_text(encoding="utf-8")
    keys = re.search(r"const STOP_KEYS: &\[&str\] = &\[([^\]]+)\];", source)
    assert keys is not None
    heading = "### A project's own values"
    assert heading in guide
    section = guide.split(heading, 1)[1].split("\n## ", 1)[0]
    assert "`harness/project-policy.json`" in section
    for key in re.findall(r'"([a-z_0-9]+)"', keys.group(1)):
        assert f"| `{key}` |" in section, key
    for value in re.findall(r'Some\("([a-z_0-9]+)"\) =>', source):
        assert f"`{value}`" in section, value
    assert "`tasks/sessions`" in section


def test_guide_names_the_commands_of_the_prompt_policy_family() -> None:
    guide = GUIDE.read_text(encoding="utf-8")
    section = guide.split("### A project's own values", 1)[1].split("\n## ", 1)[0]
    source = (NATIVE / "prompt_submit.rs").read_text(encoding="utf-8")
    commands = re.search(r"const COMMANDS: &\[&str\] = &\[([^\]]+)\];", source)
    assert commands is not None
    assert "Family `prompt_submit`" in section
    assert "| `command` |" in section
    for value in re.findall(r'"([^"]+)"', commands.group(1)):
        assert f"`{value}`" in section, value


def test_guide_names_every_key_and_value_of_the_compact_policy_families() -> None:
    guide = GUIDE.read_text(encoding="utf-8")
    section = guide.split("### A project's own values", 1)[1].split("\n## ", 1)[0]
    source = (NATIVE / "checkpoint.rs").read_text(encoding="utf-8")
    for family in ("pre_compact", "session_end"):
        keys = re.search(rf"const {family.upper()}_KEYS: &\[&str\] = &\[([^\]]+)\];", source)
        assert keys is not None, family
        table = section.split(f"Family `{family}`", 1)[1].split("\nFamily ", 1)[0]
        for key in re.findall(r'"([a-z_]+)"', keys.group(1)):
            assert f"| `{key}` |" in table, key
        for value in re.findall(r'Some\("([a-z_]+)"\) =>', source):
            assert f"`{value}`" in table, value


def test_guide_names_new_plugin_forms_and_registration_status() -> None:
    guide = GUIDE.read_text(encoding="utf-8")
    for job in (
        "stop-audit", "stop-failure-audit", "prompt-submit", "session-end",
        "post-edit-check", "post-edit-memory-sync",
    ):
        assert f"`project-hooks plugin {job}`" in guide
    registration = " ".join(guide.split())
    for expected in (
        "The plugin's hooks file registers `stop-audit` on `Stop`",
        "`stop-failure-audit` on `StopFailure` (Claude Code only)",
        "`prompt-submit` on `UserPromptSubmit`",
        "`session-end` on `SessionEnd`",
        "`post-edit-check` and `post-edit-memory-sync` on `PostToolUse`",
        "Codex 0.172.0 has no `StopFailure` event",
        "3-second `SessionEnd` timeout is Codex's maximum",
        "Claude Code allows 1.5 seconds total for a plugin's `SessionEnd` hooks",
        "registers `guard-launcher PreToolUse` on `PreToolUse` without a matcher",
        "`session-start` on `SessionStart` without a matcher",
        "`pre-merge-gate` on `PreToolUse` with matcher `^(Bash|PowerShell)$`",
    ):
        assert expected in registration, expected
    assert "registers none of them" not in registration


def test_guide_names_every_key_and_value_of_the_post_edit_policy_families() -> None:
    guide = GUIDE.read_text(encoding="utf-8")
    section = guide.split("### A project's own values", 1)[1].split("\n## ", 1)[0]
    for family in ("post_edit_check", "post_edit_memory_sync"):
        source = (NATIVE / f"{family}.rs").read_text(encoding="utf-8")
        keys = re.search(r"const POLICY_KEYS: &\[&str\] = &\[([^\]]+)\];", source)
        assert keys is not None, family
        table = section.split(f"Family `{family}`", 1)[1].split("\nFamily ", 1)[0]
        for key in re.findall(r'"([a-z_]+)"', keys.group(1)):
            assert f"| `{key}` |" in table, key
        values = re.findall(r'Some\("([a-z_]+)"\)', source)
        assert values, family
        for value in values:
            assert f"`{value}`" in table, value
