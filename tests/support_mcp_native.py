"""Native MCP server and its wire format."""

from __future__ import annotations

import json
import os
import shutil
import subprocess
import sys
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "plugins/mir-mcp/mir_mcp.py"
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
