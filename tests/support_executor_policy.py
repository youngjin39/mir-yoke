"""Pinned executor homes and snapshots for the executor policy tests."""

from __future__ import annotations

import json
import os
import re
import runpy
import shutil
import sqlite3
import subprocess
import sys
from pathlib import Path

import pytest
from e02a_binary import link_program
from support_archived_executor import ARCHIVE as ARCHIVE

ROOT = Path(__file__).resolve().parents[1]
CRATE = ROOT / "native/handoff-packet"
SUPPORT = runpy.run_path(str(ROOT / "tests/fixtures/executor_execute_support.py"))
DISPATCH = runpy.run_path(str(ROOT / "tests/fixtures/executor_dispatch_cli_support.py"))


@pytest.fixture(scope="module")
def binary():
    if shutil.which("cargo") is None:
        pytest.skip("cargo unavailable")
    command = ["cargo", "build", "--release", "--locked", "--bin", "executor-query"]
    if os.environ.get("MIR_HANDOFF_CARGO_OFFLINE") == "1":
        command.append("--offline")
    subprocess.run(command, cwd=CRATE, check=True)
    target = Path(os.environ.get("CARGO_TARGET_DIR", "target"))
    if not target.is_absolute():
        target = CRATE / target
    return target / "release" / ("executor-query.exe" if os.name == "nt" else "executor-query")


def pinned_home(binary, tmp_path, case="success"):
    import hashlib

    root = tmp_path / "pinned home"
    launcher = SUPPORT["seed"](root, case)
    destination = root / ".mir/bin" / binary.name
    destination.parent.mkdir(parents=True)
    link_program(binary, destination)
    (destination.parent / "executor-query.json").write_text(
        json.dumps(
            {
                "path": destination.relative_to(root).as_posix(),
                "sha256": hashlib.sha256(destination.read_bytes()).hexdigest(),
            }
        ),
        encoding="utf-8",
    )
    environment = SUPPORT["environment"](root, case, launcher)
    for key in (
        "MIR_EXECUTOR_IMPL",
        "MIR_EXECUTOR_QUERY_IMPL",
        "MIR_EXECUTOR_EXECUTE_IMPL",
        "MIR_EXECUTOR_CANCEL_IMPL",
        "MIR_EXECUTOR_DISPATCH_IMPL",
        "MIR_EXECUTOR_RESUME_IMPL",
        "MIR_EXECUTOR_SWEEP_IMPL",
        "MIR_NATIVE_HOOKS",
    ):
        environment.pop(key, None)
    return root, launcher, environment


def invoke_pinned(root, environment, arguments, **kwargs):
    return subprocess.run(
        [sys.executable, "-m", "tools.mir_executor", *arguments],
        cwd=root,
        env=environment,
        timeout=60,
        check=False,
        **kwargs,
    )


def invoke(binary, root, environment, arguments, *, cwd=None):
    environment = environment.copy()
    environment["MIR_EXECUTOR_PYTHON"] = sys.executable
    return subprocess.run(
        [str(binary), "--home-root", str(root), *arguments],
        cwd=cwd or root,
        env=environment,
        capture_output=True,
        timeout=45,
        check=False,
    )


def stream_bytes(value, root, launcher):
    # Mask only fixture identity and nondeterministic runtime values. Preserve
    # every other byte, including CRLF and trailing whitespace.
    for path, token in ((launcher, b"<codex>"), (root, b"<root>")):
        value = value.replace(repr(str(path))[1:-1].encode(), token)
        value = value.replace(str(path).encode(), token)
    value = re.sub(rb"duration=\d+\.\d+s", b"duration=<duration>s", value)
    return re.sub(rb"(?<=\[BACKGROUND\] job_id=)[0-9a-f]{32}", b"<job-id>", value)


GENERATOR = runpy.run_path(
    str(
        Path(__file__).resolve().parents[1]
        / "native/handoff-packet/tests/fixtures/generate_executor_hub_profile.py"
    )
)


def snapshot(root, launcher, result, dispatch):
    if dispatch:
        value = DISPATCH["snapshot"](root, result)
        value.pop("git_status")
    else:
        value = SUPPORT["snapshot"](root, launcher, result)
    for stream in ("stdout", "stderr"):
        normalized = stream_bytes(getattr(result, stream), root, launcher)
        if dispatch:
            normalized = re.sub(rb"""mir-wt-[^/\\\s"']+""", b"mir-wt-<temp>", normalized)
            normalized = re.sub(rb"\b[0-9a-f]{32}\b", b"<id>", normalized)
        value[stream + "_bytes"] = normalized
    return value


def jobs(root):
    if not (root / "tasks/jobs.db").exists():
        return []
    with sqlite3.connect(root / "tasks/jobs.db") as connection:
        connection.row_factory = sqlite3.Row
        return [dict(row) for row in connection.execute("SELECT * FROM jobs")]
