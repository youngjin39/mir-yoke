"""A test file lends nothing: what two files share lives in a `support_*.py` module."""

from __future__ import annotations

import ast
import subprocess
from pathlib import Path, PurePath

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
