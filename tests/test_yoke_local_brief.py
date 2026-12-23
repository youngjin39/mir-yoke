"""Yoke uses declarative validation and keeps its former hook module unchanged."""
from __future__ import annotations

import hashlib
import json
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


def test_yoke_owns_only_declarative_brief_validation():
    config = json.loads((ROOT / "config/mir-executor.local.json").read_text())
    assert config.get("native_policy") == {
        "version": 1, "brief_profile": {"name": "base_v1"},
    }
    assert config["python_local_hooks"] is False
    retained = {
        "tools/mir_executor/local.py":
            "c398bd016fac16f00b428a671276c46a614911acb2e4bac2f1f067f4f3cb6a6c",
        "tools/mir_executor/tests/local/test_local.py":
            "8a2b5c0b0d0059b5d6be62bdf1ea0483291545f19c2fce806533bdf8ddf22d97",
    }
    for path, digest in retained.items():
        assert hashlib.sha256((ROOT / path).read_bytes()).hexdigest() == digest
    # Supported consumers still receive the bridge and Python APIs.
    assert (ROOT / "tools/mir_executor/local_bridge.py").is_file()
    assert (ROOT / "tools/mir_executor/executor.py").is_file()
