"""Release evidence target and central reviewer fixture of the Project Agent Kit."""

from __future__ import annotations

import copy
import hashlib
import json
import os
import shutil
import subprocess
import sys
from pathlib import Path

from scripts.verify_project_agent_kit_evidence import content_hashes

ROOT = Path(__file__).resolve().parents[1]
DECLARATION_PATH = "harness/project-hooks.json"
CENTRAL_ASSET = Path("recipes/project-agent-kit/central") / DECLARATION_PATH

MEMORY_COMMANDS = ("memory_init", "memory_sync", "memory_doctor", "context_pull")
RENDER_COMMANDS = ("hook_render", "hook_parity")


def _git(root: Path, *args: str) -> str:
    completed = subprocess.run(
        ["git", *args],
        cwd=root,
        check=True,
        capture_output=True,
        text=True,
    )
    return completed.stdout.strip()


def _write_test_uvx(target: Path) -> Path:
    bin_dir = target / ".harness-runtime" / "bin"
    bin_dir.mkdir(parents=True, exist_ok=True)
    uvx = bin_dir / "uvx"
    uvx.write_text(
        "#!/bin/sh\n"
        "set -eu\n"
        'if [ "${1:-}" = --from ]; then shift 2; fi\n'
        '[ "${1:-}" = mir ] || exit 2\n'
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
        (ROOT / "release-evidence/project-agent-kit/fixture/purpose.md")
        .read_text(encoding="utf-8")
        .strip()
    )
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
            'one task-scoped `scripts/mir.sh context pull "<task query>" --db '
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
        "pyproject.toml": '[project]\nname = "sample-foundation"\nversion = "0.0.0"\n',
        "uv.lock": 'version = 1\nrevision = 1\nrequires-python = ">=3.11"\n',
        "src/harness_probe.py": 'def harness_probe() -> str:\n    return "ready"\n',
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
            'case "${1:-all}" in\n'
            "  lint) python3 -m py_compile src/harness_probe.py tests/test_harness_probe.py ;;\n"
            "  build) test -s pyproject.toml && test -s uv.lock && "
            "python3 -m py_compile src/harness_probe.py ;;\n"
            "  test) python3 tests/test_harness_probe.py ;;\n"
            '  all) "$0" lint && "$0" build && "$0" test ;;\n'
            "  *) exit 2 ;;\n"
            "esac\n"
        ),
        "scripts/mir.sh": (
            "#!/bin/sh\n"
            "set -eu\n"
            'root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)\n'
            'runtime="$root/.mir/runtime"\n'
            'mkdir -p "$runtime/home" "$runtime/cache" "$runtime/data" '
            '"$runtime/tmp" "$runtime/uv"\n'
            'export HOME="$runtime/home"\n'
            'export XDG_CACHE_HOME="$runtime/cache"\n'
            'export XDG_CONFIG_HOME="$runtime/config"\n'
            'export XDG_DATA_HOME="$runtime/data"\n'
            'export TMPDIR="$runtime/tmp"\n'
            'export UV_CACHE_DIR="$runtime/uv/cache"\n'
            'export UV_TOOL_DIR="$runtime/uv/tools"\n'
            'export UV_PYTHON_INSTALL_DIR="$runtime/uv/python"\n'
            f'exec uvx --from "git+https://github.com/youngjin39/mir-yoke@'
            f'{_git(ROOT, "rev-parse", "HEAD")}" mir "$@"\n'
        ),
        "scripts/memory-sync.sh": (
            "#!/bin/sh\n"
            "set -eu\n"
            'root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)\n'
            'cd "$root"\n'
            "if [ ! -f .mir/memory.db ]; then exit 2; fi\n"
            "exec scripts/mir.sh context sync --db .mir/memory.db --project-root .\n"
        ),
        ".githooks/pre-commit": (
            "#!/bin/sh\n"
            "set -eu\n"
            "phase=${PROJECT_AGENT_KIT_HOOK_PHASE:-commit}\n"
            'case "$phase" in direct|commit) ;; *) exit 2 ;; esac\n'
            "root=$(git rev-parse --show-toplevel)\n"
            '"$root/scripts/memory-sync.sh"\n'
            '"$root/scripts/verify.sh"\n'
            "log=$(git rev-parse --git-path project-agent-kit-pre-commit.log)\n"
            'printf \'%s:0\\n\' "$phase" >> "$log"\n'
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
        files["harness/project-agent-kit.json"] = json.dumps(changed_contract, indent=2) + "\n"
        files["docs/harness-bootstrap.md"] = files["docs/harness-bootstrap.md"].replace(
            _git(ROOT, "rev-parse", "HEAD"), "f" * 40
        )
    elif invalid_case == "product-in-probe":
        files["src/harness_probe.py"] = (
            "PRODUCT_ENDPOINT = 'https://example.invalid'\n\n"
            "def harness_probe() -> str:\n"
            '    return "ready"\n'
        )
    elif invalid_case == "conditional-memory-hook":
        files[".githooks/pre-commit"] = files[".githooks/pre-commit"].replace(
            '"$root/scripts/memory-sync.sh"\n',
            'if [ -f "$root/.mir/memory.db" ]; then "$root/scripts/memory-sync.sh"; fi\n',
        )
    elif invalid_case == "guarded-memory-hook":
        files[".githooks/pre-commit"] = files[".githooks/pre-commit"].replace(
            '"$root/scripts/memory-sync.sh"\n',
            '[ ! -f "$root/.mir/memory.db" ] || "$root/scripts/memory-sync.sh"\n',
        )
    elif invalid_case == "missing-fresh-session-context":
        files["HARNESS.md"] = files["HARNESS.md"].replace(
            "## Work style\nAt the start of each fresh session, before substantial work, run "
            'one task-scoped `scripts/mir.sh context pull "<task query>" --db '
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
        for name in RENDER_COMMANDS + MEMORY_COMMANDS if version == 3 else MEMORY_COMMANDS:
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


CENTRAL_PARITY = [
    "scripts/mir.sh",
    "generate-derivatives",
    "--project-root",
    ".",
    "--composition",
    "--check",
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
        "schema": "mir.derivatives@1",
        "repository": "sample",
        "renderer_contract": 1,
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
    _git(
        target,
        "-c",
        "core.hooksPath=/dev/null",
        "-c",
        "user.name=Evidence Test",
        "-c",
        "user.email=evidence@invalid",
        "commit",
        "--amend",
        "--no-edit",
        "-q",
    )
