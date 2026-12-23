"""Native MCP server and its wire format."""

from __future__ import annotations

import json
import os
import re
import shutil
import subprocess
import sys
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "plugins/mir-mcp/mir_mcp.py"
REFERENCE = [sys.executable, "-I", "-B", str(SCRIPT)]
META = {
    "io.modelcontextprotocol/protocolVersion": "2026-07-28",
    "io.modelcontextprotocol/clientCapabilities": {},
}


def request(method="tools/list", params=None, **extra):
    return {
        "jsonrpc": "2.0",
        "id": 1,
        "method": method,
        "params": {"_meta": META, **(params or {})},
        **extra,
    }


def wire(value):
    return json.dumps(value, ensure_ascii=False, separators=(",", ":")).encode() + b"\n"


@pytest.fixture(scope="session")
def native(tmp_path_factory):
    configured = os.environ.get("MIR_MCP_NATIVE_BINARY")
    if configured:
        binary = Path(configured)
    else:
        if shutil.which("cargo") is None:
            pytest.skip("cargo unavailable")
        target = tmp_path_factory.mktemp("mcp-target")
        env = {**os.environ, "CARGO_TARGET_DIR": str(target)}
        subprocess.run(
            ["cargo", "build", "--offline", "--locked"],
            cwd=ROOT / "native/mir-mcp",
            env=env,
            check=True,
            timeout=120,
        )
        binary = target / "debug" / ("mir-mcp.exe" if os.name == "nt" else "mir-mcp")
    assert binary.is_file(), "Build the native server before running this oracle"
    return [str(binary), "--reference-python", sys.executable, "--reference-script", str(SCRIPT)]


def run(command, payload):
    result = subprocess.run(command, input=payload, capture_output=True, timeout=20)
    assert result.returncode == 0, result.stderr
    assert result.stderr == b""
    return result.stdout


@pytest.fixture
def independent(native, tmp_path):
    """The native server with a reference that does not exist: no answer can come from Python."""
    absent = str(tmp_path / "absent-reference")
    return [native[0], "--reference-python", absent, "--reference-script", absent]


def ask(command, rows):
    """Send every (name, tool, arguments) row to one server run; return the raw answer by name."""
    payload = b"".join(
        wire(request("tools/call", {"name": tool, "arguments": arguments}, id=name))
        for name, tool, arguments in rows
    )
    result = subprocess.run(command, input=payload, capture_output=True, timeout=120)
    assert (result.returncode, result.stderr) == (0, b"")
    raw = {json.loads(line)["id"]: line for line in result.stdout.splitlines()}
    assert list(raw) == [name for name, _, _ in rows], "one answer for each row"
    return raw


def structured(raw):
    return json.loads(raw)["result"]["structuredContent"]


def both(command, rows, same=bytes):
    """One run of each server for the whole table: every answer is equal, then return them."""
    expected, actual = ask(REFERENCE, rows), ask(command, rows)
    for name, raw in expected.items():
        assert same(actual[name]) == same(raw), name
    return {name: structured(raw) for name, raw in actual.items()}


def still(raw):
    """Normalize only the observation clock and elapsed Git times, also in the text content."""
    reply = json.loads(re.sub(rb"after \d+(?:\.\d+)? s", b"after <elapsed> s", raw))
    result = reply["result"]
    if isinstance(result["structuredContent"]["data"], dict):
        result["structuredContent"]["data"].pop("observed_at", None)
    for content in result["content"]:
        value = json.loads(content["text"])
        if isinstance(value.get("data"), dict):
            value["data"].pop("observed_at", None)
        content["text"] = json.dumps(value, sort_keys=True)
    return reply
