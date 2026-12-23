"""Handoff packets, Stop payloads and the hook program for the handoff tests."""

from __future__ import annotations

import hashlib
import json
import os
import shutil
import subprocess
import sys
from pathlib import Path

import pytest

HANDLER_PYTHON = os.environ.get("MIR_HANDOFF_TEST_PYTHON", sys.executable)
PROMPT = (
    "Write a handoff for another agent.\n"
    "Sources: src/example.py\n"
    "May: read src/example.py; report findings\n"
    "May not: edit files; run tests\n"
    "Exclude: PRIVATE-CANARY-42\n"
)
PINS = "handoff pins:\n" + json.dumps(
    {
        "repository_root": "/example",
        "head": "a" * 40,
        "mapping_path": ".mir/ontology-map.json",
        "mapping_version": "1.1.0",
        "mapping_sha256": "b" * 64,
        "contract_id": "mir.common-semantics",
        "contract_version": "1.1.0",
        "contract_sha256": "c" * 64,
        "sources": [{"path": "src/example.py", "revision": "d" * 40, "sha256": "e" * 64}],
        "observed_at": "2026-10-22T01:02:03Z",
        "unknowns": [],
        "pin_inventory": [],
    },
    indent=2,
)

PIN_NAMES = [
    "repository_root",
    "head",
    "mapping.identity",
    "mapping.version",
    "mapping.digest",
    "contract.identity",
    "contract.version",
    "contract.digest",
    "sources[0].digest",
    "sources[0].revision",
]
SELF_CHECK = "; ".join(
    [
        "field " + name + "=present"
        for name in [
            "qualified target",
            "lifecycle",
            "temporal",
            "epistemic",
            "verification",
            "evidence",
            "unknowns",
            "may",
            "may not",
        ]
    ]
    + ["pin " + name + "=parent-supplied" for name in PIN_NAMES]
)


def packet(pins=PINS):
    return (
        "Qualified target: example:review\n"
        "Prompt SHA256: " + hashlib.sha256(PROMPT.encode()).hexdigest() + "\n"
        "Lifecycle: review\nTemporal: current\nEpistemic: parent-supplied\n"
        "Verification: unchecked\n" + pins + "\n"
        "Evidence: parent-supplied prompt; observed 2026-10-22T01:02:03Z\n"
        "Unknowns: recipient verification pending\n"
        "May: read src/example.py; report findings\n"
        "May not: edit files; run tests\n"
        "Self-check: " + SELF_CHECK + "\n"
    )


ROOT = Path(__file__).resolve().parents[1]
CRATE = ROOT / "native/handoff-packet"


@pytest.fixture(scope="module")
def binary():
    env = dict(os.environ)
    command = ["cargo", "build", "--release", "--locked"]
    if env.get("MIR_HANDOFF_CARGO_OFFLINE") == "1":
        command.append("--offline")
    subprocess.run(command, cwd=CRATE, env=env, check=True)
    target = Path(env.get("CARGO_TARGET_DIR", "target"))
    if not target.is_absolute():
        target = CRATE / target
    executable = "handoff-packet.exe" if os.name == "nt" else "handoff-packet"
    return target / "release" / executable


@pytest.fixture
def stop_repository(tmp_path):
    (tmp_path / ".git").mkdir()
    (tmp_path / "scripts").mkdir()
    # JSON-escape the path: Windows backslashes are not valid JSON escapes.
    pins = PINS.replace("/example", json.dumps(str(tmp_path))[1:-1])
    (tmp_path / "scripts/mir_ontology.py").write_text(f"print({pins!r})\n", encoding="utf-8")
    return tmp_path, pins


def stop_payload(repo, prompt, body, rows=(), shape="claude"):
    if shape == "claude":
        user = {"type": "user", "message": {"content": prompt}}
        assistant = {"type": "assistant", "message": {"content": body}}
    else:
        user = {"type": "response_item", "payload": {"role": "user", "content": prompt}}
        assistant = {"type": "response_item", "payload": {"role": "assistant", "content": body}}
    transcript = repo / "stop.jsonl"
    transcript.write_text(
        "".join(json.dumps(row) + "\n" for row in [user, *rows, assistant]), encoding="utf-8"
    )
    return json.dumps(
        {
            "hook_event_name": "Stop",
            "cwd": str(repo),
            "session_id": "native-stop",
            "transcript_path": str(transcript),
            "stop_hook_active": False,
            "last_assistant_message": body,
        }
    ).encode()


def shell_argv(shell, command):
    if shell == "cmd.exe":
        # Codex passes the command as one raw /C argument, without CRT escaping.
        return f'"{os.environ.get("COMSPEC", "cmd.exe")}" /C "{command}"'
    if shell == "bash":
        # Select Git Bash explicitly; System32/bash.exe may launch WSL instead.
        git = shutil.which("git")
        executable = Path(git).parent.parent / "bin/bash.exe" if git else None
        if executable is None or not executable.is_file():
            pytest.skip("Git Bash unavailable")
        return [str(executable), "-c", command]
    executable = shutil.which(shell)
    if executable is None:
        pytest.skip(f"{shell} unavailable")
    return [executable, "-NoProfile", "-Command", command]
