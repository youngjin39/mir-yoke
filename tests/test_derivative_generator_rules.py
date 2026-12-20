"""Behavioral coverage for portable derivative boundaries."""

import json
import os
import re
import shutil
import subprocess
import sys
import tomllib
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[1]
def put(root, name, text):
    path = root / name
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")
    return path


@pytest.fixture
def rules_project(tmp_path):
    root = tmp_path.resolve() / "project"
    root.mkdir()
    put(root, "CLAUDE.md", "# Contract\nKeep scope.\n")
    target = root / "scripts/generate_codex_derivatives.py"
    target.parent.mkdir()
    shutil.copy2(ROOT / "scripts/generate_codex_derivatives.py", target)

    def run(*args, output=None):
        env = dict(os.environ)
        if output is not None:
            env["CODEX_DERIVATION_OUTPUT_ROOT"] = str(output)
        return subprocess.run([sys.executable, str(target), *args],
                              capture_output=True, text=True, env=env)

    return root, run, "portable"


def role(root, name="sample", metadata="", body="Keep the supplied scope.\n"):
    return put(root, f".claude/agents/{name}.md",
               f"---\nname: {name}\ndescription: Sample role\n{metadata}---\n\n{body}")


def mirror(root, name="sample"):
    return tomllib.loads((root / f".codex/agents/{name}.toml").read_text(encoding="utf-8"))


def success(result):
    assert result.returncode == 0, result.stdout + result.stderr


def test_unsupported_frontmatter_is_dropped(rules_project):
    root, run, _ = rules_project
    role(root, metadata=(
        'unknown: hidden\nx-private: hidden\nbackend: bad\\q\n'
        'model: bad\\q\nmodel_reasoning_effort: bad\\q\n'
        'claude_model: bad\\q\ncodex_model: bad\\q\n'
        'codex_model_reasoning_effort: bad\\q\n'))
    success(run())
    data = mirror(root)
    assert set(data) == {"name", "description", "developer_instructions"}
    assert "hidden" not in json.dumps(data)


def test_non_role_markdown_has_no_mirror_or_manifest_entry(rules_project):
    root, run, _ = rules_project
    put(root, ".claude/agents/README.md", "# Role sources\nThis file describes roles.\n")
    success(run())
    assert not list((root / ".codex/agents").glob("*.toml"))
    manifest = json.loads((root / ".codex-sync/manifest.json").read_text())
    assert all("README.md" not in m["source"] for m in manifest["mappings"])


def test_read_only_sandbox_uses_exact_denied_tools(rules_project):
    root, run, _ = rules_project
    for name, tools in [("unusual", "Edit, Bash, Write"), ("reviewer", ""),
                        ("similar", "Writer, NotebookEdit")]:
        role(root, name, f"disallowedTools: {tools}\n" if tools else "")
    success(run())
    assert mirror(root, "unusual")["sandbox_mode"] == "read-only"
    for name in ("reviewer", "similar"):
        assert "sandbox_mode" not in mirror(root, name)


def test_backend_metadata_corpus_remains_valid_toml(rules_project):
    root, run, _ = rules_project
    fields = ("backend", "model", "effort", "model_reasoning_effort", "claude_model",
              "codex_model", "codex_model_reasoning_effort")
    for index, field in enumerate(fields):
        role(root, f"sample-{index}", f"{field}: bad\\q\n")
    success(run())
    for index in range(len(fields)):
        assert mirror(root, f"sample-{index}")["name"] == f"sample-{index}"


def test_sources_without_memory_map_do_not_emit_manual_read(rules_project):
    root, run, _ = rules_project
    role(root)
    assert all("memory" not in p.read_text().lower()
               for p in [root / "CLAUDE.md", root / ".claude/agents/sample.md"])
    success(run())
    for path in [root / "AGENTS.md", *root.glob(".codex/**/*"),
                 *root.glob(".codex-sync/**/*")]:
        if path.is_file():
            assert re.search(r"memory[-_ ]map", path.read_text().lower()) is None
