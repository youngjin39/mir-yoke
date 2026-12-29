from __future__ import annotations

import shutil
import subprocess
import tomllib
from pathlib import Path

import pytest
from w1_golden import reference_source

ROOT = Path(__file__).resolve().parents[1]
TEMPLATE = ROOT / "templates" / "common-harness"


def test_should_provide_only_the_bounded_common_harness_sources() -> None:
    files = {
        path.relative_to(TEMPLATE).as_posix()
        for path in TEMPLATE.rglob("*")
        if path.is_file()
    }

    assert files == {
        ".claude/hooks/_lib/invocation_log.sh",
        ".claude/hooks/_lib/run-python.sh",
        ".claude/hooks/compact-resume.sh",
        ".claude/hooks/post-compact.sh",
        ".claude/hooks/pre-compact.sh",
        "harness/project-hooks.json",
        "harness_a.toml",
        "scripts/memory-sync.sh",
        "scripts/mir.sh",
        "scripts/render-hook-configs.py",
        "tasks/handoffs/session-handoff-LATEST.md",
    }
    assert not any(path.startswith(("src/mir/", "tools/", "plugins/")) for path in files)


def test_should_define_a_rehydratable_project_local_memory_index() -> None:
    config = tomllib.loads((TEMPLATE / "harness_a.toml").read_text(encoding="utf-8"))
    memory = config["memory"]

    assert memory["required"] is True
    assert memory["backend"] == "sqlite_fts5"
    assert memory["db_path"] == ".mir/memory.db"
    assert memory["vector_mode"] == "off"
    assert memory["external_archives"] == [
        {
            "slug": "project-harness",
            "root": ".",
            "mode": "indexed",
            "glob_include": [
                "PROJECT.md",
                "HARNESS.md",
                "docs/**/*.md",
                "tasks/**/*.md",
            ],
            # docs/**/*.md subsumes docs/_archive/**, so the template has to
            # exclude the archive or every project built from it indexes its own
            # retired records as current authority.
            "glob_exclude": ["docs/_archive/**"],
        }
    ]


def test_should_pin_external_mir_and_confine_its_runtime_state() -> None:
    wrapper = (TEMPLATE / "scripts/mir.sh").read_text(encoding="utf-8")
    sync = (TEMPLATE / "scripts/memory-sync.sh").read_text(encoding="utf-8")

    assert "git+https://github.com/youngjin39/mir-yoke@{{MIR_YOKE_REVISION}}" in wrapper
    for variable in (
        "HOME",
        "XDG_CACHE_HOME",
        "XDG_CONFIG_HOME",
        "XDG_DATA_HOME",
        "TMPDIR",
        "UV_CACHE_DIR",
        "UV_TOOL_DIR",
        "UV_PYTHON_INSTALL_DIR",
    ):
        assert f"export {variable}=" in wrapper
    assert "src/mir" not in wrapper
    assert "scripts/mir.sh context sync --db .mir/memory.db --project-root ." in sync


def test_should_leave_a_cold_resume_handoff_before_product_planning() -> None:
    handoff = (TEMPLATE / "tasks/handoffs/session-handoff-LATEST.md").read_text(
        encoding="utf-8"
    )
    normalized = " ".join(handoff.split())

    assert "Product planning and implementation have not started" in normalized
    assert "context_pull" in handoff
    assert "memory_init" in handoff
    assert "memory_sync" in handoff
    assert "memory_doctor" in handoff


def test_should_ship_one_portable_compact_hook_definition_and_renderer() -> None:
    import json

    hooks = json.loads(
        (TEMPLATE / "harness" / "project-hooks.json").read_text(encoding="utf-8")
    )
    events = hooks["events"]

    assert set(events) == {"PreCompact", "PostCompact", "SessionStart"}
    assert events["SessionStart"][0]["matcher"] == "^compact$"
    assert events["SessionStart"][0]["hooks"][0]["script"] == (
        ".claude/hooks/compact-resume.sh"
    )
    renderer = (TEMPLATE / "scripts" / "render-hook-configs.py").read_text(
        encoding="utf-8"
    )
    assert "harness/project-hooks.json" in renderer
    assert ".claude/settings.json" in renderer
    assert ".codex/hooks.json" in renderer


def test_should_keep_the_pinned_bytes_in_the_kit_compact_scripts() -> None:
    # Without `pre-compact.sh` since 2026-12-29: it records no state of the working tree any more.
    for relative in (
        ".claude/hooks/_lib/invocation_log.sh",
        ".claude/hooks/post-compact.sh",
        ".claude/hooks/compact-resume.sh",
    ):
        assert reference_source(relative).read_bytes() == (TEMPLATE / relative).read_bytes()


@pytest.mark.skipif(shutil.which("sh") is None, reason="POSIX sh is required")
def test_should_run_hook_python_from_the_project_root(tmp_path: Path) -> None:
    project = tmp_path / "project"
    shutil.copytree(TEMPLATE, project)
    stub = project / "scripts" / "mir.sh"
    stub.write_text('#!/bin/sh\nprintf "%s\\n" "$@"\n', encoding="utf-8")
    stub.chmod(0o755)

    result = subprocess.run(
        ["sh", str(project / ".claude" / "hooks" / "_lib" / "run-python.sh"), "hook.py"],
        capture_output=True, text=True, check=True,
    )

    assert result.stdout.splitlines() == [
        "run-python", "--project-root", str(project.resolve()), "--", "hook.py",
    ]
