"""The former Python executor keeps its bytes, and this repository runs without it."""
from __future__ import annotations

import hashlib
import json
from pathlib import Path

from support_archived_executor import ARCHIVE

ROOT = Path(__file__).resolve().parents[1]
# Files that the manifest leaves to each project, as Yoke held them.
OWN = {
    "tools/mir_executor/local.py":
        "c398bd016fac16f00b428a671276c46a614911acb2e4bac2f1f067f4f3cb6a6c",
    "tools/mir_executor/tests/local/test_local.py":
        "8a2b5c0b0d0059b5d6be62bdf1ea0483291545f19c2fce806533bdf8ddf22d97",
}


def test_the_archived_package_is_the_one_that_the_manifest_names():
    """The manifest stays: a fleet view compares the older copies of projects with it."""
    manifest = json.loads((ROOT / "tools/mir_executor/COMMON_MANIFEST.json").read_bytes())
    assert len(manifest["files"]) == 17
    for name, digest in (manifest["files"] | OWN).items():
        assert hashlib.sha256((ARCHIVE / name).read_bytes()).hexdigest() == digest, name


def test_the_repository_holds_no_executor_in_python():
    assert [path.name for path in (ROOT / "tools/mir_executor").rglob("*.*")
            if "__pycache__" not in path.parts] == ["COMMON_MANIFEST.json"]


def test_yoke_owns_only_declarative_brief_validation():
    config = json.loads((ROOT / "config/mir-executor.local.json").read_text())
    assert config["native_policy"] == {"version": 1, "brief_profile": {"name": "base_v1"}}
    # The switch belongs to a project with its own hook module, and is refused without one.
    assert "python_local_hooks" not in config
