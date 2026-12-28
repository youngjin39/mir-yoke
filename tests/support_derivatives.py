"""Rule projects for the derivative generator tests."""

import os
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
        return subprocess.run(
            [sys.executable, str(target), *args], capture_output=True, text=True, env=env
        )

    return root, run, "portable"


def role(root, name="sample", metadata="", body="Keep the supplied scope.\n"):
    return put(
        root,
        f".claude/agents/{name}.md",
        f"---\nname: {name}\ndescription: Sample role\n{metadata}---\n\n{body}",
    )


def mirror(root, name="sample"):
    return tomllib.loads((root / f".codex/agents/{name}.toml").read_text(encoding="utf-8"))


def success(result):
    assert result.returncode == 0, result.stdout + result.stderr
