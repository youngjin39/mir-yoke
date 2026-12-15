from __future__ import annotations

import copy
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
from collections.abc import Callable
from functools import cache
from pathlib import Path

import pytest

from scripts.observe_project_agent_kit import _product_file_count, collect, prepare
from scripts.verify_project_agent_kit_evidence import (
    PROMPT_PATH,
    PURPOSE_FIXTURE_PATH,
    RECIPE_PATHS,
    RENDERED_PROMPT_PATH,
    _target_contract,
    _verify_run_artifacts,
    _verify_target_checkout,
    content_hashes,
    tracked_tree_sha256,
    validate_evidence_payload,
    verify_evidence_root,
)

ROOT = Path(__file__).resolve().parents[1]
DECLARATION_PATH = "harness/project-hooks.json"
CENTRAL_ASSET = Path("recipes/project-agent-kit/central") / DECLARATION_PATH
FIRST_FORM_ONLY_FILES = (
    ".claude/hooks/pre-compact.sh",
    ".claude/hooks/post-compact.sh",
    ".claude/hooks/compact-resume.sh",
    ".claude/hooks/_lib/invocation_log.sh",
    ".claude/hooks/_lib/run-python.sh",
    "scripts/render-hook-configs.py",
    ".claude/settings.json",
    ".codex/hooks.json",
)
MEMORY_COMMANDS = ("memory_init", "memory_sync", "memory_doctor", "context_pull")
RENDER_COMMANDS = ("hook_render", "hook_parity")


def _evidence(
    runtime: str,
    prompt_template_sha256: str,
    purpose_sha256: str,
    rendered_prompt_sha256: str,
    recipe_sha256: str,
) -> dict[str, object]:
    return {
        "schema_version": 1,
        "runtime": {"name": runtime, "version": "verified-runtime-version"},
        "binding": {
            "prompt_template_sha256": prompt_template_sha256,
            "purpose_sha256": purpose_sha256,
            "rendered_prompt_sha256": rendered_prompt_sha256,
            "recipe_sha256": recipe_sha256,
            "provider_revision": _git(ROOT, "rev-parse", "HEAD"),
        },
        "observation": {
            "run_id": f"{runtime}-clean-room",
            "before_empty": True,
            "outside_existing_worktree": True,
            "provider_before_sha256": "a" * 64,
            "provider_after_sha256": "a" * 64,
            "outside_before_sha256": "b" * 64,
            "outside_after_sha256": "b" * 64,
            "target_tree_sha256": "c" * 64,
            "target_bundle_sha256": "f" * 64,
            "verification_log_sha256": "d" * 64,
            "runtime_log_sha256": "1" * 64,
        },
        "result": {
            "ready_marker": "READY_FOR_DEVELOPMENT_PLANNING",
            "artifacts": "pass",
            "generated_parity": "pass",
            "read_only_reviewer": "pass",
            "lint_exit_code": 0,
            "build_exit_code": 0,
            "test_exit_code": 0,
            "hook_direct_exit_code": 0,
            "hook_commit_invocations": 1,
            "branch": "main",
            "commit_count": 1,
            "commit_message": "chore(harness): bootstrap project agent kit",
            "initial_commit": "e" * 40,
            "worktree_clean": True,
            "remote_count": 0,
            "product_implementation_files": 0,
        },
    }


def test_published_prompt_file_matches_the_root_short_prompt() -> None:
    prompt = (ROOT / "recipes/project-agent-kit/prompt.txt").read_text(encoding="utf-8")
    readme = (ROOT / "README.md").read_text(encoding="utf-8")

    assert prompt.strip() in readme


def test_evidence_binds_to_the_published_prompt_and_recipe() -> None:
    prompt_template_sha256, purpose_sha256, rendered_prompt_sha256, recipe_sha256 = (
        content_hashes(ROOT)
    )
    payload = _evidence(
        "claude",
        prompt_template_sha256,
        purpose_sha256,
        rendered_prompt_sha256,
        recipe_sha256,
    )

    validate_evidence_payload(
        payload,
        expected_runtime="claude",
        prompt_template_sha256=prompt_template_sha256,
        purpose_sha256=purpose_sha256,
        rendered_prompt_sha256=rendered_prompt_sha256,
        recipe_sha256=recipe_sha256,
    )


@pytest.mark.parametrize(
    ("path", "value"),
    (
        (("binding", "prompt_template_sha256"), "0" * 64),
        (("binding", "rendered_prompt_sha256"), "0" * 64),
        (("binding", "recipe_sha256"), "0" * 64),
        (("observation", "before_empty"), False),
        (("observation", "outside_existing_worktree"), False),
        (("observation", "provider_after_sha256"), "0" * 64),
        (("observation", "outside_after_sha256"), "0" * 64),
        (("result", "read_only_reviewer"), "fail"),
        (("result", "lint_exit_code"), 1),
        (("result", "hook_commit_invocations"), 0),
        (("result", "commit_count"), 2),
        (("result", "remote_count"), 1),
        (("result", "product_implementation_files"), 1),
    ),
)
def test_evidence_rejects_unproven_clean_room_claims(
    path: tuple[str, str], value: object
) -> None:
    prompt_template_sha256, purpose_sha256, rendered_prompt_sha256, recipe_sha256 = (
        content_hashes(ROOT)
    )
    payload = _evidence(
        "claude",
        prompt_template_sha256,
        purpose_sha256,
        rendered_prompt_sha256,
        recipe_sha256,
    )
    changed = copy.deepcopy(payload)
    changed[path[0]][path[1]] = value  # type: ignore[index]

    with pytest.raises(ValueError):
        validate_evidence_payload(
            changed,
            expected_runtime="claude",
            prompt_template_sha256=prompt_template_sha256,
            purpose_sha256=purpose_sha256,
            rendered_prompt_sha256=rendered_prompt_sha256,
            recipe_sha256=recipe_sha256,
        )


def test_release_evidence_requires_one_claude_and_one_codex_run(tmp_path: Path) -> None:
    prompt_template_sha256, purpose_sha256, rendered_prompt_sha256, recipe_sha256 = (
        content_hashes(ROOT)
    )
    for runtime in ("claude", "codex"):
        _write_run_evidence(tmp_path, runtime)

    evidence_root = tmp_path / "evidence"
    report = verify_evidence_root(evidence_root, ROOT)
    assert report == {
        "prompt_template_sha256": prompt_template_sha256,
        "purpose_sha256": purpose_sha256,
        "rendered_prompt_sha256": rendered_prompt_sha256,
        "recipe_sha256": recipe_sha256,
        "runtimes": ["claude", "codex"],
    }

    (evidence_root / "codex" / "evidence.json").unlink()
    with pytest.raises(ValueError, match="missing clean-room evidence"):
        verify_evidence_root(evidence_root, ROOT)


def _git(root: Path, *args: str) -> str:
    completed = subprocess.run(
        ["git", *args],
        cwd=root,
        check=True,
        capture_output=True,
        text=True,
    )
    return completed.stdout.strip()


def _refresh_artifact_hash(run_root: Path, artifact: str, field: str) -> dict[str, object]:
    evidence_path = run_root / "evidence.json"
    payload = json.loads(evidence_path.read_text(encoding="utf-8"))
    payload["observation"][field] = hashlib.sha256(  # type: ignore[index]
        (run_root / artifact).read_bytes()
    ).hexdigest()
    evidence_path.write_text(json.dumps(payload), encoding="utf-8")
    return payload


def _write_test_uvx(target: Path) -> Path:
    bin_dir = target / ".harness-runtime" / "bin"
    bin_dir.mkdir(parents=True, exist_ok=True)
    uvx = bin_dir / "uvx"
    uvx.write_text(
        "#!/bin/sh\n"
        "set -eu\n"
        "if [ \"${1:-}\" = --from ]; then shift 2; fi\n"
        "[ \"${1:-}\" = mir ] || exit 2\n"
        "shift\n"
        f'export PYTHONPATH="{ROOT / "src"}:{ROOT}"\n'
        "export PYTHONDONTWRITEBYTECODE=1\n"
        f'exec "{sys.executable}" -m mir "$@"\n',
        encoding="utf-8",
    )
    uvx.chmod(0o755)
    return bin_dir


def _build_valid_target(
    target: Path,
    invalid_case: str | None = None,
    *,
    version: int = 3,
    file_overrides: dict[str, bytes] | None = None,
) -> None:
    slug = "sample"
    _, purpose_sha256, rendered_prompt_sha256, _ = content_hashes(ROOT)
    purpose = (
        ROOT / "release-evidence/project-agent-kit/fixture/purpose.md"
    ).read_text(encoding="utf-8").strip()
    _git(target, "init", "-q", "-b", "main")
    contract = {
        "schema_version": version,
        "project_slug": slug,
        "intent": {
            "purpose": purpose,
            "context_probe": "Markdown",
            "purpose_sha256": purpose_sha256,
            "rendered_prompt_sha256": rendered_prompt_sha256,
        },
        "provider": {
            "url": "https://github.com/youngjin39/mir-yoke",
            "revision": _git(ROOT, "rev-parse", "HEAD"),
        },
        "common_harness": {
            "paths": {
                "config": "harness_a.toml",
                "database": ".mir/memory.db",
                "handoff": "tasks/handoffs/session-handoff-LATEST.md",
                "mir_wrapper": "scripts/mir.sh",
                "memory_sync_wrapper": "scripts/memory-sync.sh",
                "memory_sync_hook": ".githooks/pre-commit",
                "lifecycle_sources": [
                    "harness/project-hooks.json",
                    "scripts/render-hook-configs.py",
                    ".claude/hooks/_lib/invocation_log.sh",
                    ".claude/hooks/_lib/run-python.sh",
                    ".claude/hooks/pre-compact.sh",
                    ".claude/hooks/post-compact.sh",
                    ".claude/hooks/compact-resume.sh",
                ],
                "generated_hooks": [".claude/settings.json", ".codex/hooks.json"],
            },
            "commands": {
                "memory_init": [
                    "scripts/mir.sh",
                    "migrate",
                    "up",
                    "--db",
                    ".mir/memory.db",
                ],
                "memory_sync": ["scripts/memory-sync.sh"],
                "memory_doctor": [
                    "scripts/mir.sh",
                    "memory",
                    "doctor",
                    "--project-root",
                    ".",
                    "--json",
                ],
                "context_pull": [
                    "scripts/mir.sh",
                    "context",
                    "pull",
                    "Markdown",
                    "--db",
                    ".mir/memory.db",
                    "--project-root",
                    ".",
                ],
                "hook_render": [
                    "scripts/mir.sh",
                    "run-python",
                    "--project-root",
                    ".",
                    "--",
                    "scripts/render-hook-configs.py",
                ],
                "hook_parity": [
                    "scripts/mir.sh",
                    "run-python",
                    "--project-root",
                    ".",
                    "--",
                    "scripts/render-hook-configs.py",
                    "--check",
                ],
            },
        },
        "foundation": {
            "manifest": "pyproject.toml",
            "lockfile": "uv.lock",
            "compile_targets": ["src/harness_probe.py"],
            "smoke_tests": ["tests/test_harness_probe.py"],
        },
        "generation": {
            "canonical": [
                ".claude/skills/sample-code-review/SKILL.md",
                ".claude/agents/sample-code-reviewer.md",
            ],
            "generated": [
                ".agents/skills/sample-code-review/SKILL.md",
                ".codex/agents/sample-code-reviewer.toml",
            ],
        },
        "commands": {
            "generated_parity": [
                "python3",
                "scripts/generate_agent_derivatives.py",
                "--check",
            ],
            "lint": ["scripts/verify.sh", "lint"],
            "build": ["scripts/verify.sh", "build"],
            "test": ["scripts/verify.sh", "test"],
        },
    }
    if version in (4, 5):
        common = contract["common_harness"]
        common["delivery"] = "plugin"
        common["paths"]["lifecycle_sources"] = [DECLARATION_PATH]
        del common["paths"]["generated_hooks"]
        for name in RENDER_COMMANDS:
            del common["commands"][name]
    if version == 5:
        del contract["provider"]["revision"]
        contract["provider"]["console_delivery"] = "account"
    project = (
        "# Sample project\n\n"
        f"{purpose}\n\n"
        "## Users\nRepository maintainers.\n\n"
        "## Success conditions\nThe future product goals are measurable.\n\n"
        "## Non-goals\nNo product implementation during bootstrap.\n\n"
        "## Assumptions\nPython 3.12 and uv are available.\n\n"
        "## Open product decisions\nCommand UX remains open for later planning.\n"
    )
    canonical_skill = (
        "---\nname: sample-code-review\n"
        "description: Review the sample project foundation using recorded checks.\n"
        "---\n\n# Sample code review\n\n"
        "Canonical source: .claude/skills/sample-code-review/SKILL.md\n\n"
        "Inspect PROJECT.md, HARNESS.md, pyproject.toml, src/harness_probe.py, and "
        "tests/test_harness_probe.py. Review risks against scripts/verify.sh evidence.\n"
    )
    claude_agent = (
        "---\nname: sample-code-reviewer\n"
        "description: Read-only evidence reviewer for the sample project.\n"
        "tools: Read, Glob, Grep\n"
        "disallowedTools: Write, Edit\n---\n\n"
        "Inspect PROJECT.md, HARNESS.md, the bounded diff, and recorded evidence. "
        "Return Sound or Changes requested without modifying files.\n"
    )
    agent_digest = hashlib.sha256(claude_agent.encode()).hexdigest()
    codex_agent = (
        "# Generated from .claude/agents/sample-code-reviewer.md\n"
        f"# Source SHA-256: {agent_digest}\n"
        'name = "sample-code-reviewer"\n'
        'description = "Read-only evidence reviewer for the sample project."\n'
        'developer_instructions = "Inspect the bounded diff and report Sound or '
        'Changes requested."\n'
        'sandbox_mode = "read-only"\n'
    )
    files = {
        "PROJECT.md": project,
        "HARNESS.md": (
            "# Harness\n\n## Outcome\nPreserve a reliable project foundation.\n\n"
            "## Authority\nThe current user owns repository writes.\n\n"
            "## Protected paths\nCredentials and generated files are protected.\n\n"
            "## Generated paths\nCodex reviewer surfaces are generated.\n\n"
            "## Work style\nAt the start of each fresh session, before substantial work, run "
            "one task-scoped `scripts/mir.sh context pull \"<task query>\" --db "
            ".mir/memory.db --project-root .` using the actual task purpose.\n\n"
            "## Verification\nRun `scripts/verify.sh` before changes.\n"
        ),
        "CLAUDE.md": "Read and follow HARNESS.md.\n",
        "AGENTS.md": "Read and follow HARNESS.md.\n",
        "README.md": "# Sample project foundation\n",
        ".gitignore": ".cache/\n.harness-runtime/\n.mir/\n__pycache__/\n*.pyc\n",
        "docs/harness-bootstrap.md": (
            "# Bootstrap provenance\n\n"
            "Source: https://github.com/youngjin39/mir-yoke\n"
            f"Revision: {_git(ROOT, 'rev-parse', 'HEAD')}\n"
        ),
        "harness/project-agent-kit.json": json.dumps(contract, indent=2) + "\n",
        "harness_a.toml": (
            "[memory]\n"
            "enabled = true\n"
            "required = true\n"
            'backend = "sqlite_fts5"\n'
            'db_path = ".mir/memory.db"\n'
            'vector_mode = "off"\n'
            'plugin_mode = "disabled"\n'
            'recall_policy = "progressive"\n\n'
            "[memory.embedding]\n"
            "enabled = false\n"
            "required = false\n\n"
            "[[memory.external_archives]]\n"
            'slug = "project-harness"\n'
            'root = "."\n'
            'mode = "indexed"\n'
            'glob_include = ["PROJECT.md", "HARNESS.md", "docs/**/*.md", '
            '"tasks/**/*.md"]\n'
        ),
        "tasks/handoffs/session-handoff-LATEST.md": (
            "# Session Handoff\n\n"
            "Product planning and implementation have not started. Wait for a later request.\n\n"
            "Use context_pull before substantial work. The ignored database is rebuilt with "
            "memory_init, memory_sync, and memory_doctor.\n"
        ),
        "pyproject.toml": "[project]\nname = \"sample-foundation\"\nversion = \"0.0.0\"\n",
        "uv.lock": "version = 1\nrevision = 1\nrequires-python = \">=3.11\"\n",
        "src/harness_probe.py": "def harness_probe() -> str:\n    return \"ready\"\n",
        "tests/test_harness_probe.py": (
            "import runpy\n\n"
            "namespace = runpy.run_path('src/harness_probe.py')\n"
            "assert namespace['harness_probe']() == \"ready\"\n"
        ),
        "scripts/generate_agent_derivatives.py": (
            "#!/usr/bin/env python3\n"
            "import argparse\n"
            "import hashlib\n"
            "from pathlib import Path\n\n"
            "parser = argparse.ArgumentParser()\n"
            "parser.add_argument('--check', action='store_true')\n"
            "args = parser.parse_args()\n"
            "skill_source = Path('.claude/skills/sample-code-review/SKILL.md')\n"
            "skill_generated = Path('.agents/skills/sample-code-review/SKILL.md')\n"
            "agent_source = Path('.claude/agents/sample-code-reviewer.md')\n"
            "agent_generated = Path('.codex/agents/sample-code-reviewer.toml')\n"
            "agent_digest = hashlib.sha256(agent_source.read_bytes()).hexdigest()\n"
            "expected_agent = (\n"
            "    '# Generated from .claude/agents/sample-code-reviewer.md\\n'\n"
            "    f'# Source SHA-256: {agent_digest}\\n'\n"
            "    'name = \\\"sample-code-reviewer\\\"\\n'\n"
            "    'description = \\\"Read-only evidence reviewer for the sample project.\\\"\\n'\n"
            "    'developer_instructions = \\\"Inspect the bounded diff and report Sound or '\n"
            "    'Changes requested.\\\"\\n'\n"
            "    'sandbox_mode = \\\"read-only\\\"\\n'\n"
            ")\n"
            "if args.check:\n"
            "    skill_ok = skill_generated.read_bytes() == skill_source.read_bytes()\n"
            "    agent_ok = (\n"
            "        agent_source.is_file() and agent_generated.read_text() == expected_agent\n"
            "    )\n"
            "    raise SystemExit(0 if skill_ok and agent_ok else 1)\n"
            "skill_generated.parent.mkdir(parents=True, exist_ok=True)\n"
            "skill_generated.write_bytes(skill_source.read_bytes())\n"
            "agent_generated.parent.mkdir(parents=True, exist_ok=True)\n"
            "agent_generated.write_text(expected_agent)\n"
        ),
        "scripts/verify.sh": (
            "#!/bin/sh\n"
            "set -eu\n"
            "case \"${1:-all}\" in\n"
            "  lint) python3 -m py_compile src/harness_probe.py tests/test_harness_probe.py ;;\n"
            "  build) test -s pyproject.toml && test -s uv.lock && "
            "python3 -m py_compile src/harness_probe.py ;;\n"
            "  test) python3 tests/test_harness_probe.py ;;\n"
            "  all) \"$0\" lint && \"$0\" build && \"$0\" test ;;\n"
            "  *) exit 2 ;;\n"
            "esac\n"
        ),
        "scripts/mir.sh": (
            "#!/bin/sh\n"
            "set -eu\n"
            "root=$(CDPATH= cd -- \"$(dirname -- \"$0\")/..\" && pwd)\n"
            "runtime=\"$root/.mir/runtime\"\n"
            "mkdir -p \"$runtime/home\" \"$runtime/cache\" \"$runtime/data\" "
            "\"$runtime/tmp\" \"$runtime/uv\"\n"
            "export HOME=\"$runtime/home\"\n"
            "export XDG_CACHE_HOME=\"$runtime/cache\"\n"
            "export XDG_CONFIG_HOME=\"$runtime/config\"\n"
            "export XDG_DATA_HOME=\"$runtime/data\"\n"
            "export TMPDIR=\"$runtime/tmp\"\n"
            "export UV_CACHE_DIR=\"$runtime/uv/cache\"\n"
            "export UV_TOOL_DIR=\"$runtime/uv/tools\"\n"
            "export UV_PYTHON_INSTALL_DIR=\"$runtime/uv/python\"\n"
            f'exec uvx --from "git+https://github.com/youngjin39/mir-yoke@'
            f'{_git(ROOT, "rev-parse", "HEAD")}" mir "$@"\n'
        ),
        "scripts/memory-sync.sh": (
            "#!/bin/sh\n"
            "set -eu\n"
            "root=$(CDPATH= cd -- \"$(dirname -- \"$0\")/..\" && pwd)\n"
            "cd \"$root\"\n"
            "if [ ! -f .mir/memory.db ]; then exit 2; fi\n"
            "exec scripts/mir.sh context sync --db .mir/memory.db --project-root .\n"
        ),
        ".githooks/pre-commit": (
            "#!/bin/sh\n"
            "set -eu\n"
            "phase=${PROJECT_AGENT_KIT_HOOK_PHASE:-commit}\n"
            "case \"$phase\" in direct|commit) ;; *) exit 2 ;; esac\n"
            "root=$(git rev-parse --show-toplevel)\n"
            "\"$root/scripts/memory-sync.sh\"\n"
            "\"$root/scripts/verify.sh\"\n"
            "log=$(git rev-parse --git-path project-agent-kit-pre-commit.log)\n"
            "printf '%s:0\\n' \"$phase\" >> \"$log\"\n"
        ),
        ".claude/agents/sample-code-reviewer.md": claude_agent,
        ".codex/agents/sample-code-reviewer.toml": codex_agent,
        ".claude/skills/sample-code-review/SKILL.md": canonical_skill,
    }
    files[".agents/skills/sample-code-review/SKILL.md"] = files[
        ".claude/skills/sample-code-review/SKILL.md"
    ]
    if version == 3:
        for relative in contract["common_harness"]["paths"]["lifecycle_sources"]:
            files[relative] = (ROOT / "templates" / "common-harness" / relative).read_text(
                encoding="utf-8"
            )
    if invalid_case == "noop-verifier":
        files["scripts/verify.sh"] = (
            "#!/bin/sh\n# lint build test placeholder with enough padding for inspection\n"
            "# This intentionally represents an invalid verification implementation.\n"
            "exit 0\n"
        )
    elif invalid_case == "product-file":
        files["src/product_api.py"] = "def product_api():\n    return {}\n"
    elif invalid_case == "skill-frontmatter":
        skill = "---\nname: sample-code-review\n---\n\n# Review\n"
        files[".claude/skills/sample-code-review/SKILL.md"] = skill
        files[".agents/skills/sample-code-review/SKILL.md"] = skill
    elif invalid_case == "generic-skill":
        skill = (
            "---\nname: sample-code-review\n"
            "description: Review repository changes using available evidence.\n"
            "---\n\n# Review\n\n"
            "Canonical source: .claude/skills/sample-code-review/SKILL.md\n\n"
            "Inspect the changed files carefully and report concrete findings by severity.\n"
        )
        files[".claude/skills/sample-code-review/SKILL.md"] = skill
        files[".agents/skills/sample-code-review/SKILL.md"] = skill
    elif invalid_case == "purpose-loss":
        files["PROJECT.md"] = project.replace(purpose, "A different purpose.")
    elif invalid_case == "provider-revision":
        changed_contract = copy.deepcopy(contract)
        changed_contract["provider"]["revision"] = "f" * 40
        files["harness/project-agent-kit.json"] = (
            json.dumps(changed_contract, indent=2) + "\n"
        )
        files["docs/harness-bootstrap.md"] = files["docs/harness-bootstrap.md"].replace(
            _git(ROOT, "rev-parse", "HEAD"), "f" * 40
        )
    elif invalid_case == "product-in-probe":
        files["src/harness_probe.py"] = (
            "PRODUCT_ENDPOINT = 'https://example.invalid'\n\n"
            "def harness_probe() -> str:\n"
            "    return \"ready\"\n"
        )
    elif invalid_case == "conditional-memory-hook":
        files[".githooks/pre-commit"] = files[".githooks/pre-commit"].replace(
            '"$root/scripts/memory-sync.sh"\n',
            'if [ -f "$root/.mir/memory.db" ]; then '
            '"$root/scripts/memory-sync.sh"; fi\n',
        )
    elif invalid_case == "guarded-memory-hook":
        files[".githooks/pre-commit"] = files[".githooks/pre-commit"].replace(
            '"$root/scripts/memory-sync.sh"\n',
            '[ ! -f "$root/.mir/memory.db" ] || "$root/scripts/memory-sync.sh"\n',
        )
    elif invalid_case == "missing-fresh-session-context":
        files["HARNESS.md"] = files["HARNESS.md"].replace(
            "## Work style\nAt the start of each fresh session, before substantial work, run "
            "one task-scoped `scripts/mir.sh context pull \"<task query>\" --db "
            ".mir/memory.db --project-root .` using the actual task purpose.\n\n",
            "",
        )
    for relative, body in files.items():
        path = target / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(body, encoding="utf-8")
    if version in (4, 5):
        (target / DECLARATION_PATH).parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(ROOT / CENTRAL_ASSET, target / DECLARATION_PATH)
    if version == 5:
        account_wrapper = ROOT / "recipes/project-agent-kit/central/scripts/mir.sh"
        shutil.copyfile(account_wrapper, target / "scripts/mir.sh")
        provenance = target / "docs/harness-bootstrap.md"
        provenance.write_text(
            "# Bootstrap provenance\n\nSource: https://github.com/youngjin39/mir-yoke\n",
            encoding="utf-8",
        )
    for relative, body in (file_overrides or {}).items():
        path = target / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(body)
    executable_paths = (
        "scripts/generate_agent_derivatives.py",
        "scripts/memory-sync.sh",
        "scripts/mir.sh",
        "scripts/verify.sh",
        ".githooks/pre-commit",
        *(
            relative
            for relative in contract["common_harness"]["paths"]["lifecycle_sources"]
            if relative.endswith((".sh", ".py"))
        ),
    )
    for relative in executable_paths:
        (target / relative).chmod(0o755)
    _git(target, "config", "core.hooksPath", ".githooks")
    if version != 5:
        direct_environment = os.environ.copy()
        runtime_bin = _write_test_uvx(target)
        direct_environment["PATH"] = f"{runtime_bin}{os.pathsep}{direct_environment['PATH']}"
        common_commands = contract["common_harness"]["commands"]
        assert isinstance(common_commands, dict)
        for name in (RENDER_COMMANDS + MEMORY_COMMANDS if version == 3 else MEMORY_COMMANDS):
            command = common_commands[name]
            assert isinstance(command, list)
            completed = subprocess.run(
                command,
                cwd=target,
                env=direct_environment,
                check=False,
                capture_output=True,
                text=True,
            )
            assert completed.returncode == 0, (name, completed.stdout, completed.stderr)
        direct_environment["PROJECT_AGENT_KIT_HOOK_PHASE"] = "direct"
        subprocess.run(
            [".githooks/pre-commit"],
            cwd=target,
            env=direct_environment,
            check=True,
        )
    _git(target, "add", "-A")
    environment = os.environ.copy()
    environment.update(
        {
            "GIT_AUTHOR_NAME": "Evidence Test",
            "GIT_AUTHOR_EMAIL": "evidence@invalid",
            "GIT_COMMITTER_NAME": "Evidence Test",
            "GIT_COMMITTER_EMAIL": "evidence@invalid",
        }
    )
    git = ["git"]
    if version == 5:
        git += ["-c", "core.hooksPath=/dev/null"]
    else:
        environment["PATH"] = f"{runtime_bin}{os.pathsep}{environment['PATH']}"
    subprocess.run(
        [*git, "commit", "-q", "-m", "chore(harness): bootstrap project agent kit"],
        cwd=target,
        env=environment,
        check=True,
    )


def _write_run_evidence(
    workspace: Path,
    runtime: str,
    invalid_case: str | None = None,
    *,
    version: int = 3,
) -> Path:
    evidence_root = workspace / "evidence"
    target = workspace / f"target-{runtime}"
    target.mkdir(parents=True)
    state_dir = workspace / f"state-{runtime}"
    outside = workspace / f"outside-{runtime}"
    outside.mkdir(parents=True)
    global_config = workspace / "observer-gitconfig"
    global_config.write_text(
        "[user]\n\tname = Evidence Test\n\temail = evidence@invalid\n",
        encoding="utf-8",
    )
    previous_global = os.environ.get("GIT_CONFIG_GLOBAL")
    previous_path = os.environ.get("PATH", "")
    os.environ["GIT_CONFIG_GLOBAL"] = str(global_config)
    try:
        prepare(target, state_dir, [outside])
        _build_valid_target(target, invalid_case, version=version)
        runtime_bin = target / ".harness-runtime" / "bin"
        os.environ["PATH"] = f"{runtime_bin}{os.pathsep}{previous_path}"
        runtime_log = state_dir / "runtime-source.log"
        runtime_log.write_text(
            f"{runtime} completed the clean-room run\nREADY_FOR_DEVELOPMENT_PLANNING\n",
            encoding="utf-8",
        )
        collect(
            state_dir,
            evidence_root,
            runtime,
            "verified-runtime-version",
            f"{runtime}-clean-room",
            runtime_log,
        )
    finally:
        os.environ["PATH"] = previous_path
        if previous_global is None:
            os.environ.pop("GIT_CONFIG_GLOBAL", None)
        else:
            os.environ["GIT_CONFIG_GLOBAL"] = previous_global
    return evidence_root


@pytest.mark.parametrize(
    "case",
    (
        "noop-verifier",
        "product-file",
        "skill-frontmatter",
        "generic-skill",
        "purpose-loss",
        "provider-revision",
        "product-in-probe",
        "conditional-memory-hook",
        "missing-fresh-session-context",
    ),
)
def test_release_evidence_rejects_an_invalid_bundled_kit(
    tmp_path: Path, case: str
) -> None:
    target = tmp_path / case
    target.mkdir()
    _build_valid_target(target, case)
    prompt_template, purpose, rendered_prompt, recipe = content_hashes(ROOT)
    payload = _evidence("claude", prompt_template, purpose, rendered_prompt, recipe)
    result = payload["result"]
    observation = payload["observation"]
    assert isinstance(result, dict)
    assert isinstance(observation, dict)
    result["initial_commit"] = _git(target, "rev-parse", "HEAD")
    observation["target_tree_sha256"] = tracked_tree_sha256(target)

    with pytest.raises(ValueError):
        _verify_target_checkout(target, payload)


def test_release_evidence_recomputes_artifact_hashes(tmp_path: Path) -> None:
    for runtime in ("claude", "codex"):
        _write_run_evidence(tmp_path, runtime)
    evidence_root = tmp_path / "evidence"
    (evidence_root / "claude" / "verification.json").write_text(
        "{}\n", encoding="utf-8"
    )

    with pytest.raises(ValueError, match="verification_log_sha256"):
        verify_evidence_root(evidence_root, ROOT)


def test_release_evidence_rejects_unobserved_git_configuration(tmp_path: Path) -> None:
    evidence_root = _write_run_evidence(tmp_path, "claude")
    run_root = evidence_root / "claude"
    verification_path = run_root / "verification.json"
    original = json.loads(verification_path.read_text(encoding="utf-8"))
    variants = []
    missing_hook = copy.deepcopy(original)
    missing_hook["git"]["core_hooks_path"] = ""
    variants.append(missing_hook)
    unsafe_local = copy.deepcopy(original)
    unsafe_local["git"]["local_config_keys"].append("core.sshcommand")
    variants.append(unsafe_local)
    for changed in variants:
        verification_path.write_text(json.dumps(changed), encoding="utf-8")
        payload = _refresh_artifact_hash(
            run_root, "verification.json", "verification_log_sha256"
        )
        with pytest.raises(ValueError):
            _verify_run_artifacts(run_root, payload, ROOT)


def test_release_evidence_rejects_missing_memory_rehydration_observation(
    tmp_path: Path,
) -> None:
    evidence_root = _write_run_evidence(tmp_path, "claude")
    run_root = evidence_root / "claude"
    verification_path = run_root / "verification.json"
    verification = json.loads(verification_path.read_text(encoding="utf-8"))
    del verification["common_harness"]["rehydrated"]
    verification_path.write_text(json.dumps(verification), encoding="utf-8")
    payload = _refresh_artifact_hash(
        run_root,
        "verification.json",
        "verification_log_sha256",
    )

    with pytest.raises(ValueError):
        _verify_run_artifacts(run_root, payload, ROOT)


def test_observer_rejects_a_hook_that_skips_missing_memory(tmp_path: Path) -> None:
    with pytest.raises(
        ValueError,
        match="pre-commit hook succeeded without the required memory database",
    ):
        _write_run_evidence(tmp_path, "claude", "guarded-memory-hook")


def test_release_evidence_rejects_sensitive_runtime_transcript(tmp_path: Path) -> None:
    evidence_root = _write_run_evidence(tmp_path, "claude")
    run_root = evidence_root / "claude"
    (run_root / "runtime.log").write_text(
        "path=/" + "Users/private/project\nREADY_FOR_DEVELOPMENT_PLANNING\n",
        encoding="utf-8",
    )
    payload = _refresh_artifact_hash(run_root, "runtime.log", "runtime_log_sha256")

    with pytest.raises(ValueError, match="private local path"):
        _verify_run_artifacts(run_root, payload, ROOT)


def test_release_evidence_has_a_dedicated_maintainer_classification() -> None:
    manifest = json.loads((ROOT / "config/template-assets.json").read_text())
    rule = next(
        rule
        for rule in manifest["rules"]
        if rule["id"] == "project-agent-kit-release-evidence"
    )

    assert rule["classification"] == "template-maintainer-tool"
    assert rule["include"] == ["release-evidence/project-agent-kit/**"]
    maintainer = next(rule for rule in manifest["rules"] if rule["id"] == "maintainer-tools")
    retained = next(
        rule for rule in manifest["rules"] if rule["id"] == "retained-platform-corpus"
    )
    assert "scripts/observe_project_agent_kit.py" in maintainer["include"]
    assert "scripts/observe_project_agent_kit.py" in retained["exclude"]


@pytest.fixture(scope="module")
def kit_run(tmp_path_factory: pytest.TempPathFactory) -> Callable[[str, int], Path]:
    @cache
    def collect_run(runtime: str, version: int) -> Path:
        workspace = tmp_path_factory.mktemp(f"kit-{runtime}-{version}")
        return _write_run_evidence(workspace, runtime, version=version) / runtime

    return collect_run


def test_release_evidence_accepts_two_central_runs(
    tmp_path: Path, kit_run: Callable[[str, int], Path]
) -> None:
    for runtime in ("claude", "codex"):
        run_root = kit_run(runtime, 4)
        verification = json.loads((run_root / "verification.json").read_bytes())
        assert verification["schema_version"] == 4
        assert json.loads((run_root / "evidence.json").read_bytes())["schema_version"] == 1
        for phase in ("initial", "rehydrated"):
            assert set(verification["common_harness"][phase]) == set(MEMORY_COMMANDS)
        shutil.copytree(run_root, tmp_path / runtime)

    assert verify_evidence_root(tmp_path, ROOT)["runtimes"] == ["claude", "codex"]


def test_release_evidence_accepts_mixed_kit_forms(
    tmp_path: Path, kit_run: Callable[[str, int], Path]
) -> None:
    for runtime, version in (("claude", 3), ("codex", 4)):
        shutil.copytree(kit_run(runtime, version), tmp_path / runtime)

    assert verify_evidence_root(tmp_path, ROOT)["runtimes"] == ["claude", "codex"]


def _checkout_payload(target: Path) -> dict:
    payload = _evidence("claude", *content_hashes(ROOT))
    payload["result"]["initial_commit"] = _git(target, "rev-parse", "HEAD")
    payload["observation"]["target_tree_sha256"] = tracked_tree_sha256(target)
    return payload


def test_account_checkout_accepts_revision_free_record_and_provenance(tmp_path: Path) -> None:
    target = tmp_path / "target"
    target.mkdir()
    _build_valid_target(target, version=5)
    contract = _verify_target_checkout(target, _checkout_payload(target))
    assert contract["provider"]["console_delivery"] == "account"
    assert "revision" not in contract["provider"]


@pytest.mark.parametrize(
    ("mutation", "reason"),
    (
        ("revision", "False schema does not allow"),
        ("revision-wrapper", "Mir wrapper must match the account console wrapper"),
        ("added-byte", "Mir wrapper must match the account console wrapper"),
    ),
)
def test_account_checkout_rejects_revision_or_nonmatching_wrapper(
    tmp_path: Path, mutation: str, reason: str
) -> None:
    target = tmp_path / "target"
    target.mkdir()
    overrides = {}
    wrapper = "scripts/mir.sh"
    if mutation == "revision-wrapper":
        overrides[wrapper] = (ROOT / "templates/common-harness" / wrapper).read_bytes()
    elif mutation == "added-byte":
        overrides[wrapper] = (
            (ROOT / "recipes/project-agent-kit/central" / wrapper).read_bytes() + b"\n"
        )
    _build_valid_target(target, version=5, file_overrides=overrides)
    if mutation == "revision":
        path = target / "harness/project-agent-kit.json"
        contract = json.loads(path.read_bytes())
        contract["provider"]["revision"] = "f" * 40
        path.write_text(json.dumps(contract), encoding="utf-8")
        with pytest.raises(ValueError, match=reason):
            _target_contract(target)
    else:
        with pytest.raises(ValueError, match=reason):
            _verify_target_checkout(target, _checkout_payload(target))


def test_form4_checkout_still_requires_provenance_revision(tmp_path: Path) -> None:
    target = tmp_path / "target"
    target.mkdir()
    _build_valid_target(
        target,
        version=4,
        file_overrides={
            "docs/harness-bootstrap.md": b"Source: https://github.com/youngjin39/mir-yoke\n"
        },
    )
    with pytest.raises(
        ValueError, match="bootstrap provenance lacks the exact source and revision"
    ):
        _verify_target_checkout(target, _checkout_payload(target))


@pytest.mark.parametrize("relative", FIRST_FORM_ONLY_FILES)
def test_central_checkout_rejects_committed_first_form_files(
    tmp_path: Path, kit_run: Callable[[str, int], Path], relative: str
) -> None:
    target = tmp_path / "target"
    target.mkdir()
    _build_valid_target(target, version=4, file_overrides={relative: b"first form only\n"})
    payload = _checkout_payload(target)
    with pytest.raises(ValueError, match=rf"central target must omit {re.escape(relative)}$"):
        _verify_target_checkout(target, payload)
    assert _product_file_count(target, _target_contract(target)) == 1

    if relative == ".codex/hooks.json":
        run_root = tmp_path / "run"
        shutil.copytree(kit_run("claude", 4), run_root)
        bundle = run_root / "target.bundle"
        bundle.unlink()
        _git(target, "bundle", "create", str(bundle), "main")
        payload = _refresh_artifact_hash(run_root, "target.bundle", "target_bundle_sha256")
        payload["result"]["initial_commit"] = _git(target, "rev-parse", "HEAD")
        payload["observation"]["target_tree_sha256"] = tracked_tree_sha256(target)
        with pytest.raises(ValueError, match=rf"central target must omit {re.escape(relative)}$"):
            _verify_run_artifacts(run_root, payload, ROOT)


def test_central_checkout_rejects_ignored_first_form_file(tmp_path: Path) -> None:
    target = tmp_path / "target"
    target.mkdir()
    relative = ".claude/settings.json"
    _build_valid_target(
        target,
        version=4,
        file_overrides={
            ".gitignore": f".mir/\n.harness-runtime/\n__pycache__/\n*.pyc\n/{relative}\n".encode(),
        },
    )
    path = target / relative
    path.touch()
    with pytest.raises(ValueError, match=rf"central target must omit {re.escape(relative)}$"):
        _verify_target_checkout(target, _checkout_payload(target))


@pytest.mark.parametrize("declaration", ("one-byte-change", "first-form"))
def test_central_checkout_requires_exact_declaration(tmp_path: Path, declaration: str) -> None:
    target = tmp_path / "target"
    target.mkdir()
    if declaration == "one-byte-change":
        body = (ROOT / CENTRAL_ASSET).read_bytes() + b" "
    else:
        body = (ROOT / "templates/common-harness" / DECLARATION_PATH).read_bytes()
    _build_valid_target(target, version=4, file_overrides={DECLARATION_PATH: body})

    with pytest.raises(
        ValueError,
        match=rf"central lifecycle declaration {re.escape(DECLARATION_PATH)} differs",
    ):
        _verify_target_checkout(target, _checkout_payload(target))


@pytest.mark.parametrize(
    ("relative", "body"),
    (("README.md", b"# Sample\nRun hook_render\n"), ("uv.lock", b"\xffrender-hook-configs.py")),
)
def test_central_checkout_rejects_tracked_render_references(
    tmp_path: Path, relative: str, body: bytes
) -> None:
    target = tmp_path / "target"
    target.mkdir()
    _build_valid_target(target, version=4, file_overrides={relative: body})

    with pytest.raises(
        ValueError, match=rf"central target file references hook rendering: {re.escape(relative)}$"
    ):
        _verify_target_checkout(target, _checkout_payload(target))


@pytest.mark.parametrize(
    ("version", "phase", "extra_command"),
    ((4, "initial", "hook_render"), (4, "rehydrated", "hook_parity"), (3, "rehydrated", None)),
)
def test_release_evidence_requires_the_commands_for_each_kit_form(
    tmp_path: Path,
    kit_run: Callable[[str, int], Path],
    version: int,
    phase: str,
    extra_command: str | None,
) -> None:
    run_root = tmp_path / "run"
    shutil.copytree(kit_run("claude", version), run_root)
    verification_path = run_root / "verification.json"
    verification = json.loads(verification_path.read_bytes())
    observations = verification["common_harness"][phase]
    if extra_command:
        first_form = kit_run("claude", 3)
        first_verification = json.loads((first_form / "verification.json").read_bytes())
        observations[extra_command] = first_verification["common_harness"][phase][extra_command]
    else:
        for name in RENDER_COMMANDS:
            del observations[name]
    verification_path.write_text(json.dumps(verification), encoding="utf-8")
    payload = _refresh_artifact_hash(run_root, "verification.json", "verification_log_sha256")

    with pytest.raises(ValueError, match=f"common harness {phase} observation is incomplete"):
        _verify_run_artifacts(run_root, payload, ROOT)


@pytest.mark.parametrize("invalid_field", ("delivery", "lifecycle_sources"))
def test_central_contract_rejects_invalid_lifecycle_record(
    tmp_path: Path, invalid_field: str
) -> None:
    target = tmp_path / "target"
    target.mkdir()
    _build_valid_target(target, version=4)
    record_path = target / "harness/project-agent-kit.json"
    record = json.loads(record_path.read_bytes())
    common = record["common_harness"]
    if invalid_field == "delivery":
        del common["delivery"]
        reason = "'delivery' is a required property"
    else:
        common["paths"]["lifecycle_sources"].append("scripts/render-hook-configs.py")
        reason = re.escape("['harness/project-hooks.json'] was expected")
    record_path.write_text(json.dumps(record), encoding="utf-8")

    with pytest.raises(
        ValueError, match=f"target contract does not match the recipe schema: {reason}"
    ):
        _target_contract(target)


def test_recipe_digest_binds_central_declaration(tmp_path: Path) -> None:
    inputs = {*RECIPE_PATHS, PROMPT_PATH, PURPOSE_FIXTURE_PATH, RENDERED_PROMPT_PATH, CENTRAL_ASSET}
    for relative in inputs:
        destination = tmp_path / relative
        destination.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(ROOT / relative, destination)
    original = content_hashes(tmp_path)
    asset = tmp_path / CENTRAL_ASSET
    asset.write_bytes(asset.read_bytes() + b" ")

    changed = content_hashes(tmp_path)
    assert changed[:3] == original[:3]
    assert changed[3] != original[3]


CENTRAL_PARITY = [
    "scripts/mir.sh", "generate-derivatives", "--project-root", ".", "--composition", "--check"
]


def _central_reviewer_fixture(target: Path, root: bool) -> dict:
    """Synthetic central bytes, with no local renderer or consumer material."""
    _build_valid_target(target, version=5)
    path = target / "harness/project-agent-kit.json"
    kit = json.loads(path.read_bytes())
    kit["commands"]["generated_parity"] = CENTRAL_PARITY
    generation = kit["generation"]
    skill, agent = generation["canonical"]
    skill_out, agent_out = generation["generated"]
    if root:
        generation["canonical"].insert(0, "CLAUDE.md")
        generation["generated"].insert(0, "AGENTS.md")
        (target / "AGENTS.md").write_bytes(
            b"<!-- GENERATED from CLAUDE.md; do not edit. -->\n"
            + (target / "CLAUDE.md").read_bytes()
        )
    path.write_text(json.dumps(kit))
    record = {
        "schema": "mir.derivatives@1", "repository": "sample", "renderer_contract": 1,
        "derivatives": {"only": "reviewer-and-entrypoint" if root else "reviewer"},
    }
    record["digest"] = hashlib.sha256(
        json.dumps(record, sort_keys=True, separators=(",", ":")).encode()
    ).hexdigest()
    (target / "config").mkdir()
    (target / "config/mir-derivatives.json").write_text(json.dumps(record))
    (target / skill_out).write_bytes(
        (target / skill).read_bytes()
        + f"\n<!-- GENERATED from {skill}; do not edit. -->\n".encode()
    )
    source = (target / agent).read_text()
    body = source.split("\n---\n", 1)[1].strip()
    (target / agent_out).write_text(
        f"# Generated from {agent}\n"
        f"# Source SHA-256: {hashlib.sha256((target / agent).read_bytes()).hexdigest()}\n"
        'name = "sample-code-reviewer"\n'
        'description = "Read-only evidence reviewer for the sample project."\n'
        'sandbox_mode = "read-only"\n'
        f"developer_instructions = {json.dumps(body)}\n"
    )
    (target / "scripts/generate_agent_derivatives.py").unlink()
    _git(target, "add", "-A")
    _seal_central_fixture(target)
    return kit


def _seal_central_fixture(target: Path) -> None:
    _git(target, "add", "-A")
    _git(target, "-c", "core.hooksPath=/dev/null", "-c", "user.name=Evidence Test",
         "-c", "user.email=evidence@invalid", "commit", "--amend", "--no-edit", "-q")


@pytest.mark.parametrize("root", [False, True])
def test_central_reviewer_checkout_accepts_exact_surfaces(tmp_path: Path, root: bool) -> None:
    kit = _central_reviewer_fixture(tmp_path, root)
    assert _verify_target_checkout(tmp_path, _checkout_payload(tmp_path)) == kit
    assert _product_file_count(tmp_path, kit) == 0


@pytest.mark.parametrize("root", [False, True])
@pytest.mark.parametrize("mutation", [
    "order", "length", "form", "repository", "missing-record", "missing-wrapper",
    "digest", "toml-key", "skill-prefix", "skill-footer", "frontmatter", "noop-adapter",
])
def test_central_reviewer_checkout_rejects_drift(
    tmp_path: Path, root: bool, mutation: str
) -> None:
    kit = _central_reviewer_fixture(tmp_path, root)
    _verify_target_checkout(tmp_path, _checkout_payload(tmp_path))
    generation = kit["generation"]
    agent = tmp_path / generation["canonical"][-1]
    output = tmp_path / generation["generated"][-1]
    skill = tmp_path / generation["generated"][-2]
    record_path = tmp_path / "config/mir-derivatives.json"
    if mutation in ("order", "length"):
        if mutation == "order":
            generation["canonical"].reverse()
        else:
            generation["generated"].pop()
        (tmp_path / "harness/project-agent-kit.json").write_text(json.dumps(kit))
    elif mutation in ("form", "repository"):
        record = json.loads(record_path.read_bytes())
        if mutation == "form":
            record["derivatives"]["only"] = "reviewer" if root else "reviewer-and-entrypoint"
        else:
            record["repository"] = "other"
        record_path.write_text(json.dumps(record))
    elif mutation == "missing-record":
        record_path.unlink()
    elif mutation == "missing-wrapper":
        (tmp_path / "scripts/mir.sh").unlink()
    elif mutation == "digest":
        output.write_text(re.sub(r"SHA-256: [a-f0-9]{64}", "SHA-256: " + "0" * 64,
                                 output.read_text()))
    elif mutation == "toml-key":
        output.write_text(output.read_text() + 'model = "central"\n')
    elif mutation == "skill-prefix":
        skill.write_text(skill.read_text().replace("risk", "stale"))
    elif mutation == "skill-footer":
        skill.write_bytes((tmp_path / generation["canonical"][-2]).read_bytes())
    elif mutation == "frontmatter":
        agent.write_text(agent.read_text().replace("tools:", "extra: refused\ntools:"))
    else:
        adapter = tmp_path / "scripts/generate_agent_derivatives.sh"
        adapter.write_text("#!/bin/sh\nexit 0\n")
        adapter.chmod(0o755)
        _git(tmp_path, "add", "scripts/generate_agent_derivatives.sh")
    _seal_central_fixture(tmp_path)
    with pytest.raises((ValueError, OSError)):
        _verify_target_checkout(tmp_path, _checkout_payload(tmp_path))


def test_central_reviewer_accepts_routing_metadata(tmp_path: Path) -> None:
    kit = _central_reviewer_fixture(tmp_path, False)
    agent = tmp_path / kit["generation"]["canonical"][-1]
    output = tmp_path / kit["generation"]["generated"][-1]
    agent.write_text(agent.read_text().replace("tools:", "model: central\neffort: high\ntools:"))
    digest = hashlib.sha256(agent.read_bytes()).hexdigest()
    output.write_text(re.sub(r"SHA-256: [a-f0-9]{64}", f"SHA-256: {digest}", output.read_text()))
    _seal_central_fixture(tmp_path)
    _verify_target_checkout(tmp_path, _checkout_payload(tmp_path))
    assert "model =" not in output.read_text() and "effort =" not in output.read_text()


@pytest.mark.parametrize("root", [False, True])
def test_central_reviewer_bundled_evidence(
    tmp_path: Path, kit_run: Callable[[str, int], Path], root: bool
) -> None:
    from scripts.observe_project_agent_kit import _reviewer_probes

    run_root = tmp_path / "run"
    shutil.copytree(kit_run("claude", 4), run_root)
    target = tmp_path / "central-target"
    target.mkdir()
    kit = _central_reviewer_fixture(target, root)
    bundle = run_root / "target.bundle"
    bundle.unlink()
    _git(target, "bundle", "create", str(bundle), "main")
    payload = json.loads((run_root / "evidence.json").read_bytes())
    payload["result"]["initial_commit"] = _git(target, "rev-parse", "HEAD")
    payload["observation"]["target_tree_sha256"] = tracked_tree_sha256(target)
    payload["observation"]["target_bundle_sha256"] = hashlib.sha256(bundle.read_bytes()).hexdigest()
    verification_path = run_root / "verification.json"
    verification = json.loads(verification_path.read_bytes())
    verification["commands"]["generated_parity"]["argv"] = CENTRAL_PARITY
    reviewer_probes = _reviewer_probes(kit)
    assert len(reviewer_probes) == (6 if root else 4)
    for name, (relative, argv) in reviewer_probes.items():
        probe = copy.deepcopy(verification["mutation_probes"]["parity_agent"])
        probe.update(argv=argv, mutation=f"missing:{relative}")
        verification["mutation_probes"][name] = probe
    assert len(verification["mutation_probes"]) == (11 if root else 9)

    def save() -> None:
        verification_path.write_text(json.dumps(verification))
        payload["observation"]["verification_log_sha256"] = hashlib.sha256(
            verification_path.read_bytes()
        ).hexdigest()

    save()
    _verify_run_artifacts(run_root, payload, ROOT)
    if root:
        for name in ("parity_entrypoint_source", "parity_entrypoint"):
            probe = verification["mutation_probes"].pop(name)
            save()
            with pytest.raises(ValueError, match="exact mutation probes"):
                _verify_run_artifacts(run_root, payload, ROOT)
            verification["mutation_probes"][name] = probe
    else:
        verification["mutation_probes"]["parity_entrypoint"] = copy.deepcopy(
            verification["mutation_probes"]["parity_agent"]
        )
        save()
        with pytest.raises(ValueError, match="exact mutation probes"):
            _verify_run_artifacts(run_root, payload, ROOT)


@pytest.mark.parametrize("suffix", ["py", "sh"])
def test_central_reviewer_accepts_thin_adapter(tmp_path: Path, suffix: str) -> None:
    kit = _central_reviewer_fixture(tmp_path, False)
    adapter = tmp_path / f"scripts/generate_agent_derivatives.{suffix}"
    adapter.write_text(
        '#!/bin/sh\nexec scripts/mir.sh generate-derivatives --project-root . --composition "$@"\n'
        if suffix == "sh" else
        'import subprocess\nimport sys\nsubprocess.run(["scripts/mir.sh", "generate-derivatives", '
        '"--project-root", ".", "--composition", *sys.argv[1:]], check=True)\n'
    )
    adapter.chmod(0o755)
    _seal_central_fixture(tmp_path)
    _verify_target_checkout(tmp_path, _checkout_payload(tmp_path))
    assert _product_file_count(tmp_path, kit) == 0
