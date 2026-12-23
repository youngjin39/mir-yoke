"""Release executor and its pin for the query and policy tests."""

from __future__ import annotations

import hashlib
import json
import os
import shutil
import subprocess
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[1]
CRATE = ROOT / "native/handoff-packet"


@pytest.fixture(scope="module")
def binary():
    command = ["cargo", "build", "--release", "--locked", "--bin", "executor-query"]
    if os.environ.get("MIR_HANDOFF_CARGO_OFFLINE") == "1":
        command.append("--offline")
    subprocess.run(command, cwd=CRATE, check=True)
    target = Path(os.environ.get("CARGO_TARGET_DIR", "target"))
    if not target.is_absolute():
        target = CRATE / target
    suffix = ".exe" if os.name == "nt" else ""
    return target / "release" / ("executor-query" + suffix)


def install_pin(binary, home):
    destination = home / ".mir/bin" / binary.name
    destination.parent.mkdir(parents=True)
    shutil.copy2(binary, destination)
    destination.chmod(0o755)
    (home / ".mir/bin/executor-query.json").write_text(
        json.dumps(
            {
                "path": destination.relative_to(home).as_posix(),
                "sha256": hashlib.sha256(destination.read_bytes()).hexdigest(),
            }
        )
    )
