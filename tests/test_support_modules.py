"""A test file lends nothing: what two files share lives in a `support_*.py` module."""

from __future__ import annotations

import ast
import os
import re
import subprocess
from pathlib import Path, PurePath

from tests.e02a_binary import CRATE
from tests.support_handoff import binary

ROOT = Path(__file__).resolve().parents[1]
LOADERS = {
    "SourceFileLoader",
    "__import__",
    "import_module",
    "run_module",
    "run_path",
    "spec_from_file_location",
}


def _borrowed(tree: ast.AST, test_modules: set[str]) -> set[str]:
    """Test modules that the source imports, or loads by name or path."""
    names: set[str] = set()
    for node in ast.walk(tree):
        if isinstance(node, ast.Import):
            names.update(alias.name.rpartition(".")[2] for alias in node.names)
        elif isinstance(node, ast.ImportFrom):
            source = (node.module or "tests").rpartition(".")[2]
            names.add(source)
            if source == "tests":
                names.update(alias.name for alias in node.names)
        elif isinstance(node, ast.Call):
            called = node.func
            name = called.attr if isinstance(called, ast.Attribute) else getattr(called, "id", "")
            if name in LOADERS:
                texts = [part.value for part in ast.walk(node) if isinstance(part, ast.Constant)]
                paths = [PurePath(text).name for text in texts if isinstance(text, str)]
                names.update(path.removesuffix(".py").rpartition(".")[2] for path in paths)
    return names & test_modules


def test_no_test_file_is_loaded_by_another_file() -> None:
    listing = subprocess.run(
        ["git", "ls-files", "-z", "--", "*.py"], cwd=ROOT, check=True, capture_output=True
    )
    files = [ROOT / name for name in listing.stdout.decode().split("\0") if name]
    files = [path for path in files if path.is_file()]
    test_modules = {path.stem for path in files if path.stem.startswith("test_")}
    offenders = []
    for path in files:
        tree = ast.parse(path.read_text(encoding="utf-8"))
        for name in sorted(_borrowed(tree, test_modules)):
            offenders.append(f"{path.relative_to(ROOT).as_posix()} loads {name}")
    assert not offenders, "Move the shared code to a support_*.py module:\n" + "\n".join(offenders)


# Each keeps its own build for the reason beside it. Every other file asks `e02a_binary`.
OWN_BUILD = {
    "tests/e02a_binary.py": "the helper",
    "tests/support_executor_policy.py": "leaves with the Python tests of the policy",
    "tests/test_executor_hooks_native_parity.py": "leaves with the Python tests of the hooks",
}


def test_only_the_helper_starts_cargo() -> None:
    """A test that builds by itself fills a folder of its own, and that takes minutes."""
    listing = subprocess.run(["git", "ls-files", "-z", "--", "tests/*.py", "tools/*.py"],
                             cwd=ROOT, check=True, capture_output=True)
    files = [name for name in listing.stdout.decode().split("\0") if (ROOT / name).is_file()]
    start = re.compile(r"""\bcargo["']?,\s*["'](?:build|run|test)["']""")
    builders = {name for name in files if start.search((ROOT / name).read_text(encoding="utf-8"))}
    assert builders - set(OWN_BUILD) == set()


def test_build_environment(monkeypatch, tmp_path):
    target = tmp_path / "custom target"
    home = tmp_path / "cargo home"
    monkeypatch.setenv("CARGO_HOME", str(home))
    monkeypatch.setenv("CARGO_TARGET_DIR", str(target))
    monkeypatch.delenv("MIR_HANDOFF_CARGO_OFFLINE", raising=False)
    calls = []
    monkeypatch.setattr(subprocess, "run",
                        lambda command, **kwargs: calls.append((command, kwargs)))
    path = binary.__wrapped__()
    command, options = calls.pop()
    assert options["env"]["CARGO_HOME"] == str(home)
    assert options["env"]["CARGO_TARGET_DIR"] == str(target)
    assert "--locked" in command
    assert "--offline" not in command
    assert path == target / "release" / (
        "handoff-packet.exe" if os.name == "nt" else "handoff-packet"
    )
    monkeypatch.setenv("MIR_HANDOFF_CARGO_OFFLINE", "1")
    binary.__wrapped__()
    assert "--offline" in calls.pop()[0]
    monkeypatch.setenv("CARGO_TARGET_DIR", "relative target")
    assert binary.__wrapped__() == CRATE / "relative target/release" / path.name
    monkeypatch.delenv("CARGO_TARGET_DIR")
    monkeypatch.delenv("CARGO_HOME")
    assert binary.__wrapped__() == CRATE / "target/release" / path.name
    assert "CARGO_HOME" not in calls.pop()[1]["env"]
