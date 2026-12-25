"""Protocol frames and answers of the Python MCP server."""

from __future__ import annotations

import copy
import json
import re
import subprocess
from pathlib import Path

import pytest
from mir_mcp_interpreters import INTERPRETERS

ROOT = Path(__file__).resolve().parents[1]
PACKAGE = ROOT / "plugins/mir-mcp"
VERSIONS = ["2026-07-28", "2025-11-25"]
TOOLS = [
    "ontology_validate",
    "ontology_lookup",
    "ontology_impact",
    "handoff_pins",
    "relations_query",
]
META = {
    "io.modelcontextprotocol/protocolVersion": VERSIONS[0],
    "io.modelcontextprotocol/clientInfo": {"name": "hermetic-test", "version": "1.0.0"},
    "io.modelcontextprotocol/clientCapabilities": {},
}
ERRORS = [
    "E_SCHEMA",
    "E_PATH",
    "E_CLOUD_SYNC",
    "E_PROTECTED",
    "E_LIMIT",
    "E_FORMAT",
    "E_VERSION",
    "E_IO",
    "E_GIT",
    "E_TIMEOUT",
    "E_CURSOR",
]
CACHE = {"ttlMs": 3600000, "cacheScope": "public"}


@pytest.fixture(
    params=INTERPRETERS,
    ids=[f"python-{i}" for i in range(len(INTERPRETERS))],
)
def interpreter(request) -> str:
    assert Path(request.param).is_file(), "Both compatibility interpreters must be available"
    return request.param


def _assert_instructions(text: str) -> None:
    codes = set(re.findall(r"E_[A-Z_]+", text))
    assert codes == {"E_PATH", "E_CLOUD_SYNC", "E_PROTECTED", "E_SCHEMA", "E_LIMIT", "E_CURSOR"}
    assert codes <= set(ERRORS)
    assert "page_size" in text and "next_cursor" in text
    assert "\n" not in text and len(text.encode()) <= 512


def _request(method: str, params: dict | None = None, *, modern: bool = True, identity=1) -> dict:
    values = copy.deepcopy(params or {})
    if modern:
        values["_meta"] = copy.deepcopy(META)
    return {"jsonrpc": "2.0", "id": identity, "method": method, "params": values}


def _run(interpreter: str, frames: list, *, package: Path = PACKAGE, cwd: Path) -> list[dict]:
    payload = b"".join(
        (json.dumps(frame, separators=(",", ":")).encode() if isinstance(frame, dict) else frame)
        + b"\n"
        for frame in frames
    )
    completed = subprocess.run(
        [interpreter, "-I", "-B", "-u", str(package / "mir_mcp.py")],
        input=payload,
        capture_output=True,
        cwd=cwd,
        env={},
        timeout=15,
        check=False,
    )
    assert completed.returncode == 0, completed.stderr.decode(errors="replace")
    assert b"Traceback" not in completed.stderr
    lines = completed.stdout.splitlines()
    assert lines, "Server must produce protocol output"
    results = []
    for line in lines:
        assert len(line) <= 16384
        value = json.loads(line)
        assert value["jsonrpc"] == "2.0"
        assert set(value) in ({"jsonrpc", "id", "result"}, {"jsonrpc", "id", "error"})
        results.append(value)
    return results


def _success(value: dict, *, modern: bool = True) -> dict:
    assert "error" not in value, value
    result = value["result"]
    if modern:
        assert result["resultType"] == "complete"
    else:
        assert "resultType" not in result
    return result


def _tool_result(value: dict, *, modern: bool = True) -> dict:
    result = _success(value, modern=modern)
    structured = result["structuredContent"]
    assert set(structured) == {"ok", "data", "error", "next_cursor", "profile_protections"}
    assert isinstance(structured["ok"], bool)
    assert result["isError"] is not structured["ok"]
    if structured["ok"]:
        assert result["content"] == []
    else:
        [item] = result["content"]
        assert set(item) == {"type", "text"} and item["type"] == "text"
        assert len(json.dumps(item["text"], ensure_ascii=False).encode()) <= 512
        assert json.loads(item["text"])["code"] == structured["error"]["code"]
    assert structured["profile_protections"] in {"available", "unavailable"}
    assert structured["error"] is None or (
        set(structured["error"]) == {"code"} and structured["error"]["code"] in ERRORS
    )
    return structured


def test_modern_discovery_and_direct_calls(interpreter: str, tmp_path: Path) -> None:
    replies = _run(
        interpreter,
        [
            _request("server/discover", identity=1),
            _request("tools/list", identity=2),
            _request(
                "tools/call",
                {
                    "name": "ontology_validate",
                    "arguments": {"target_root": str(tmp_path), "scope": "contract"},
                },
                identity=3,
            ),
        ],
        cwd=tmp_path,
    )
    assert [reply["id"] for reply in replies] == [1, 2, 3]
    discovery = _success(replies[0])
    assert discovery["supportedVersions"] == VERSIONS
    assert discovery["capabilities"] == {"tools": {}}
    _assert_instructions(discovery["instructions"])
    assert {key: discovery[key] for key in CACHE} == CACHE
    listed = _success(replies[1])
    assert {key: listed[key] for key in CACHE} == CACHE
    _assert_inventory(listed)
    assert _tool_result(replies[2])["ok"] is True
    assert not set(CACHE) & set(replies[2]["result"])


def test_the_list_has_room_for_the_longest_plain_request_id(
    interpreter: str, tmp_path: Path
) -> None:
    # `_run` refuses a line over the limit of an answer.
    [reply] = _run(interpreter, [_request("tools/list", identity="i" * 256)], cwd=tmp_path)
    assert reply["id"] == "i" * 256
    _assert_inventory(_success(reply))


def _assert_inventory(result: dict) -> None:
    assert "nextCursor" not in result
    assert [tool["name"] for tool in result["tools"]] == TOOLS
    fields = {
        "ontology_validate": {"scope"},
        "ontology_lookup": {"query", "limit"},
        "ontology_impact": {"paths"},
        "handoff_pins": {"paths"},
        "relations_query": {"adapter", "graph", "anchor", "purpose", "depth", "max_edges"},
    }
    required = {
        "ontology_validate": set(),
        "ontology_lookup": {"query"},
        "ontology_impact": {"paths"},
        "handoff_pins": {"paths"},
        "relations_query": {"anchor", "purpose"},
    }
    output_required = {
        "ontology_validate": {
            (): {"valid", "contract_version", "mapping_version", "counts", "findings"},
            ("properties", "counts"): {"errors", "warnings", "refs"},
            ("properties", "findings", "items"): {"code", "pointer"},
        },
        "ontology_lookup": {
            (): {"contract", "matches"},
            ("properties", "contract"): {"id", "version"},
            ("properties", "matches", "items"): {"pointer", "score", "label", "refs"},
        },
        "ontology_impact": {
            (): {
                "affected_entries",
                "checks_to_run",
                "stale_refs",
                "undeclared_check_links",
                "revalidate",
            },
            ("properties", "affected_entries", "items"): {"pointer", "refs"},
            ("properties", "stale_refs", "items"): {"pointer", "ref", "code"},
            ("properties", "undeclared_check_links", "items"): {"pointer", "ref"},
        },
        "handoff_pins": {
            (): {
                "repository_root",
                "head",
                "dirty",
                "sources",
                "mapping_path",
                "mapping_version",
                "mapping_sha256",
                "contract_id",
                "contract_version",
                "contract_sha256",
                "observed_at",
                "unknowns",
                "pin_inventory",
            },
            ("properties", "sources", "items"): {
                "path",
                "revision",
                "sha256",
                "modified_vs_head",
            },
            ("properties", "pin_inventory", "items"): {
                "pin",
                "pointer",
                "kind",
                "required",
                "availability",
            },
        },
        "relations_query": {
            (): {
                "anchor",
                "purpose",
                "scope",
                "source",
                "edges",
                "notices",
                "truncated",
                "resolved_anchors",
            },
            ("properties", "source"): {"graph", "sha256"},
            ("properties", "edges", "items"): {"source", "relation", "target", "source_line"},
        },
    }
    for tool in result["tools"]:
        assert set(tool) == {"name", "description", "inputSchema", "outputSchema", "annotations"}
        assert tool["description"] and "\n" not in tool["description"]
        assert len(tool["description"].encode()) <= 512
        assert tool["annotations"] == {
            "readOnlyHint": True,
            "destructiveHint": False,
            "openWorldHint": False,
        }
        schema = tool["inputSchema"]
        assert schema["type"] == "object" and schema["additionalProperties"] is False
        assert (
            set(schema["properties"])
            == {"target_root", "cursor", "page_size"} | fields[tool["name"]]
        )
        assert set(schema["required"]) == {"target_root"} | required[tool["name"]]
        assert schema["properties"]["target_root"]["type"] == "string"
        assert schema["properties"]["page_size"]["minimum"] == 1
        assert schema["properties"]["page_size"]["maximum"] == 64
        assert schema["properties"]["page_size"]["default"] == 16
        if tool["name"] == "ontology_lookup":
            assert schema["properties"]["limit"]["maximum"] == 16
        output = tool["outputSchema"]
        assert output["type"] == "object" and output["additionalProperties"] is False
        assert set(output["properties"]) == {
            "ok",
            "data",
            "error",
            "next_cursor",
            "profile_protections",
        }
        assert set(output["required"]) == {
            "ok",
            "data",
            "error",
            "next_cursor",
            "profile_protections",
        }
        assert set(output["properties"]["error"]["anyOf"][0]["required"]) == {"code"}
        data = output["properties"]["data"]["anyOf"][0]
        for path, expected in output_required[tool["name"]].items():
            nested = data
            for key in path:
                nested = nested[key]
            assert set(nested["required"]) == expected, (tool["name"], path)
    # The other parameters say what they are by name and type; the instructions explain paging.
    assert {
        (tool["name"], name)
        for tool in result["tools"]
        for name, schema in tool["inputSchema"]["properties"].items()
        if schema.get("description")
    } == {
        ("ontology_lookup", "query"),
        ("relations_query", "anchor"),
        ("relations_query", "purpose"),
        ("relations_query", "depth"),
    }
    assert len(json.dumps(result, sort_keys=True, separators=(",", ":")).encode()) <= 16384


def test_legacy_initialization_list_and_call(interpreter: str, tmp_path: Path) -> None:
    replies = _run(
        interpreter,
        [
            _request(
                "initialize",
                {
                    "protocolVersion": VERSIONS[1],
                    "capabilities": {},
                    "clientInfo": {"name": "test", "version": "1"},
                },
                modern=False,
            ),
            {"jsonrpc": "2.0", "method": "notifications/initialized"},
            _request("tools/list", modern=False, identity=2),
            _request(
                "tools/call",
                {
                    "name": "ontology_validate",
                    "arguments": {"target_root": str(tmp_path), "scope": "contract"},
                },
                modern=False,
                identity=3,
            ),
        ],
        cwd=tmp_path,
    )
    assert len(replies) == 3
    initialized = _success(replies[0], modern=False)
    assert initialized["protocolVersion"] == VERSIONS[1]
    assert initialized["capabilities"] == {"tools": {}}
    _assert_instructions(initialized["instructions"])
    assert set(_success(replies[1], modern=False)) == {"tools"}
    _assert_inventory(_success(replies[1], modern=False))
    assert _tool_result(replies[2], modern=False)["ok"] is True


CODEX_INITIALIZE = {
    "jsonrpc": "2.0",
    "id": 0,
    "method": "initialize",
    "params": {
        "protocolVersion": "2025-06-18",
        "capabilities": {
            "experimental": {"codex/auth-change": {}},
            "elicitation": {"form": {}, "url": {}},
        },
        "clientInfo": {"name": "codex-mcp-client", "title": "Codex", "version": "0.164.0"},
    },
}


def test_legacy_request_metadata_without_version_is_ordinary(
    interpreter: str, tmp_path: Path
) -> None:
    initialize = _request(
        "initialize",
        {
            "protocolVersion": VERSIONS[1],
            "capabilities": {},
            "clientInfo": {"name": "test", "version": "1"},
        },
        modern=False,
    )
    replies = _run(
        interpreter,
        [
            initialize,
            {"jsonrpc": "2.0", "method": "notifications/initialized"},
            {
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/list",
                "params": {"_meta": {"progressToken": 0}},
            },
        ],
        cwd=tmp_path,
    )
    assert [reply["id"] for reply in replies] == [1, 2]
    _assert_inventory(_success(replies[1], modern=False))


def test_versioned_metadata_after_legacy_initialization_stays_modern(
    interpreter: str, tmp_path: Path
) -> None:
    unsupported = _request("tools/list", identity=2)
    unsupported["params"]["_meta"]["io.modelcontextprotocol/protocolVersion"] = "1900-01-01"
    incomplete = _request("tools/list", identity=3)
    del incomplete["params"]["_meta"]["io.modelcontextprotocol/clientCapabilities"]
    replies = _run(
        interpreter,
        [
            CODEX_INITIALIZE,
            {"jsonrpc": "2.0", "method": "notifications/initialized"},
            unsupported,
            incomplete,
            _request("tools/list", identity=4),
        ],
        cwd=tmp_path,
    )
    assert [reply["id"] for reply in replies] == [0, 2, 3, 4]
    assert _success(replies[0], modern=False)["protocolVersion"] == VERSIONS[1]
    assert replies[1]["error"]["code"] == -32022
    assert replies[1]["error"]["data"] == {
        "code": "E_VERSION",
        "supported": VERSIONS,
        "requested": "1900-01-01",
    }
    assert replies[2]["error"]["data"] == {"code": "E_SCHEMA"}
    _assert_inventory(_success(replies[3]))


def test_unversioned_metadata_before_initialization_is_refused(
    interpreter: str, tmp_path: Path
) -> None:
    frame = {
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/list",
        "params": {"_meta": {"progressToken": 0}},
    }
    pending = copy.deepcopy(frame)
    pending["id"] = 2
    replies = _run(interpreter, [frame, CODEX_INITIALIZE, pending], cwd=tmp_path)
    assert replies[0]["error"]["code"] == -32602
    assert replies[0]["error"]["data"] == {"code": "E_SCHEMA"}
    assert replies[2]["id"] == 2
    assert replies[2]["error"]["data"] == {"code": "E_SCHEMA"}


@pytest.mark.parametrize(
    "key", ["io.modelcontextprotocol/protocolVersion", "io.modelcontextprotocol/clientCapabilities"]
)
def test_direct_modern_calls_require_version_and_capabilities(
    interpreter: str, tmp_path: Path, key: str
) -> None:
    frame = _request("tools/list")
    del frame["params"]["_meta"][key]
    reply = _run(interpreter, [frame], cwd=tmp_path)[0]
    assert reply["error"]["data"] == {"code": "E_SCHEMA"}


@pytest.mark.parametrize(
    "raw,code,reason",
    [(b"{malformed", -32700, "E_FORMAT"), (b"x" * 65537, -32600, "E_LIMIT")],
    ids=["malformed", "oversized"],
)
def test_malformed_oversized_frames_preserve_stdout_protocol(
    interpreter: str, tmp_path: Path, raw: bytes, code: int, reason: str
) -> None:
    replies = _run(interpreter, [raw, _request("tools/list", identity=7)], cwd=tmp_path)
    assert len(replies) == 2
    assert replies[0]["id"] is None
    assert replies[0]["error"]["code"] == code
    assert replies[0]["error"]["data"] == {"code": reason}
    assert replies[1]["id"] == 7
    _assert_inventory(_success(replies[1]))


def test_modern_client_info_is_optional(interpreter: str, tmp_path: Path) -> None:
    frame = _request("tools/list")
    del frame["params"]["_meta"]["io.modelcontextprotocol/clientInfo"]
    _assert_inventory(_success(_run(interpreter, [frame], cwd=tmp_path)[0]))
