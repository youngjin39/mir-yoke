"""Git, limit and security cases of the Python MCP server that the native server replays."""

from __future__ import annotations

import hashlib
import json
import os
import subprocess
import sys
from pathlib import Path

import pytest
from mir_mcp_interpreters import INTERPRETERS

ROOT = Path(__file__).resolve().parents[1]
SERVER = ROOT / "plugins/mir-mcp/mir_mcp.py"

ENV = {
    "GIT_CONFIG_NOSYSTEM": "1",
    "GIT_CONFIG_SYSTEM": "/dev/null",
    "GIT_CONFIG_GLOBAL": "/dev/null",
    "GIT_ATTR_NOSYSTEM": "1",
    "GIT_TERMINAL_PROMPT": "0",
}
WINDOWS_GIT = next(
    (
        path
        for path in (
            r"C:\Program Files\Git\ucrt64\bin\git.exe",
            r"C:\Program Files\Git\mingw64\bin\git.exe",
        )
        if os.path.isfile(path)
    ),
    None,
)
PREFIX = [
    (WINDOWS_GIT if sys.platform == "win32" else "/usr/bin/git"),
    "--no-optional-locks",
    "--literal-pathspecs",
    "-c",
    "core.fsmonitor=false",
    "-c",
    "core.untrackedCache=false",
    "-c",
    "core.hooksPath=/dev/null",
    "-c",
    "core.attributesFile=/dev/null",
    "-c",
    "submodule.recurse=false",
]

# Refusal tables of the Git preflight: the Python tests and the native server read the same rows.
NONLOCAL_GIT_DIRECTORIES = [
    "missing",
    "gitfile",
    "symlink",
    pytest.param(
        "special",
        marks=pytest.mark.skipif(
            sys.platform == "win32", reason="Windows has no os.mkfifo for a filesystem FIFO"
        ),
    ),
]
METADATA_REDIRECTIONS = [
    ".git/commondir",
    ".git/objects/info/alternates",
    ".git/objects/info/http-alternates",
    ".git/config.worktree",
    ".git/modules",
    ".gitmodules",
]
UNSAFE_CONFIGS = [
    "[include]\npath = /outside/SENTINEL\n",
    '[includeIf "gitdir:*"]\npath = /outside/SENTINEL\n',
    "[InClUdE.path]\nvalue = /outside/SENTINEL\n",
    "[core]\nworktree = /outside/SENTINEL\n",
    "[core]\ngitDir = /outside/SENTINEL\n",
    "[extensions]\nworktreeConfig = true\n",
    "[extensions]\npartialClone = origin\n",
    '[remote "origin"]\npromisor = true\n',
    '[submodule "child"]\nactive = true\n',
    '[filter "probe"]\nclean = /outside/SENTINEL\n',
    "[core]\nbare = false\\\ncontinued\n",
    "[bad section\n",
    "unscoped = true\n",
    "[core]\n1invalid = true\n",
]
READ_REDIRECTION_KEYS = [("core", "excludesFile"), ("diff", "orderFile")]
READ_REDIRECTION_VALUES = ["/outside/GIT_REDIRECT_SENTINEL", ".git/info/exclude"]
FIXED_METADATA = [
    ".git/config",
    ".git/HEAD",
    ".git/index",
    ".git/objects",
    ".git/refs",
    ".git/refs/heads/main",
    ".git/packed-refs",
    ".git/shallow",
]


def setup_git(root, *args):
    return (
        subprocess.run(
            [
                PREFIX[0],
                "-c",
                "init.templateDir=",
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
                "-C",
                str(root),
                *args,
            ],
            capture_output=True,
            check=True,
            env=ENV,
        )
        .stdout.decode()
        .strip()
    )


@pytest.fixture
def repo(tmp_path):
    setup_git(tmp_path, "init", "-q")
    (tmp_path / "source.txt").write_bytes(b"source\n")
    setup_git(tmp_path, "add", "--", "source.txt")
    setup_git(tmp_path, "commit", "-qm", "initial")
    return tmp_path


def git_directory(root):
    metadata = root / ".git"
    (metadata / "refs/heads").mkdir(parents=True)
    (metadata / "objects").mkdir()
    (metadata / "HEAD").write_text("ref: refs/heads/main\n")
    (metadata / "refs/heads/main").write_text("a" * 40 + "\n")
    (metadata / "config").write_text("[core]\nrepositoryformatversion = 0\nbare = false\n")
    return metadata


@pytest.mark.parametrize("interpreter", INTERPRETERS, ids=INTERPRETERS)
def test_protocol_should_report_commit_pins_and_only_dirty_for_protected_change(interpreter, repo):
    (repo / ".env").write_text("PROTECTED_SENTINEL_INITIAL\n")
    setup_git(repo, "add", "--", ".env")
    setup_git(repo, "commit", "-qm", "protected fixture")
    head = setup_git(repo, "rev-parse", "HEAD")
    revision = setup_git(repo, "log", "-1", "--format=%H", "--", "source.txt")
    (repo / ".env").write_text("PROTECTED_SENTINEL_CHANGED\n")
    request = {
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {
            "_meta": {
                "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                "io.modelcontextprotocol/clientCapabilities": {},
            },
            "name": "handoff_pins",
            "arguments": {"target_root": str(repo), "paths": ["source.txt"]},
        },
    }
    result = subprocess.run(
        [interpreter, "-I", "-B", "-u", str(SERVER)],
        input=json.dumps(request) + "\n",
        text=True,
        capture_output=True,
        timeout=15,
    )
    assert result.returncode == 0, result.stderr
    assert result.stderr == ""
    assert "PROTECTED_SENTINEL" not in result.stdout
    assert len(result.stdout.encode()) <= 16384
    response = json.loads(result.stdout)["result"]["structuredContent"]
    assert response["ok"], response
    pins = response["data"]
    assert pins["head"] == head
    assert pins["dirty"] is True
    assert pins["sources"][0]["revision"] == revision
    assert pins["sources"][0]["modified_vs_head"] is False
    assert pins["sources"][0]["sha256"] == hashlib.sha256(b"source\n").hexdigest()
    assert not list(repo.rglob("*.pyc"))


@pytest.mark.parametrize("interpreter", INTERPRETERS)
def test_output_cap_and_stateless_cursor_bindings(interpreter, tmp_path):
    target = tmp_path / "target"
    (target / ".mir").mkdir(parents=True)
    (target / "source.py").write_text("def sample(): pass\n")
    mapping = target / ".mir/ontology-map.json"
    data = {
        "contract": {"id": "mir.common-semantics", "version": "1.1.0"},
        "domain": {
            "concepts": [
                {
                    "name": "sample",
                    "ref": "source.py",
                    "evidence": ["source.py#" + "x" * 200 + str(index) for index in range(100)],
                },
            ]
        },
    }
    mapping.write_text(json.dumps(data))
    meta = {
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientCapabilities": {},
    }

    def call(**extra):
        request = {
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "_meta": meta,
                "name": "ontology_lookup",
                "arguments": {
                    "target_root": str(target),
                    "query": "sample",
                    "page_size": 1,
                    **extra,
                },
            },
        }
        result = subprocess.run(
            [interpreter, "-I", "-B", "-u", str(SERVER)],
            input=json.dumps(request) + "\n",
            capture_output=True,
            text=True,
            timeout=15,
            env={},
        )
        assert result.returncode == 0 and result.stderr == ""
        assert len(result.stdout.encode()) <= 16384
        return json.loads(result.stdout)["result"]["structuredContent"]

    assert call()["error"] == {"code": "E_LIMIT"}
    data["domain"]["concepts"] = [{"name": "sample", "ref": "source.py"}] * 3
    mapping.write_text(json.dumps(data))
    first = call()
    second = call(cursor=first["next_cursor"])
    assert first["ok"] and second["ok"]
    assert second["data"]["matches"][0]["pointer"] != first["data"]["matches"][0]["pointer"]
    assert call(cursor=first["next_cursor"], page_size=2)["error"] == {"code": "E_CURSOR"}
    assert call(cursor="DO_NOT_DISCLOSE_SENTINEL")["error"] == {"code": "E_CURSOR"}


NO_TOMLLIB = (
    "import runpy, sys; sys.modules['tomllib'] = None; "
    "runpy.run_path(sys.argv[1], run_name='__main__')"
)
META = {
    "io.modelcontextprotocol/protocolVersion": "2026-07-28",
    "io.modelcontextprotocol/clientInfo": {"name": "test", "version": "1"},
    "io.modelcontextprotocol/clientCapabilities": {},
}


@pytest.fixture(params=INTERPRETERS)
def interpreter(request):
    return request.param


def call(interpreter, root, tool="handoff_pins", block_tomllib=False, **arguments):
    request = {
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {
            "_meta": META,
            "name": tool,
            "arguments": {"target_root": str(root), **arguments},
        },
    }
    blocker = ["-c", NO_TOMLLIB] if block_tomllib else []
    result = subprocess.run(
        [interpreter, "-I", "-B", "-u", *blocker, str(SERVER)],
        input=json.dumps(request) + "\n",
        text=True,
        capture_output=True,
        timeout=15,
    )
    assert result.returncode == 0, result.stderr
    assert result.stderr == ""
    assert len(result.stdout.encode()) <= 16384
    assert "DO_NOT_DISCLOSE_SENTINEL" not in result.stdout + result.stderr
    return json.loads(result.stdout)["result"]["structuredContent"]


@pytest.fixture
def target(tmp_path):
    root = tmp_path / "target"
    (root / ".mir").mkdir(parents=True)
    (root / ".mir/repo-profile.toml").write_text('[project]\nslug = "test"\n')
    (root / ".mir/ontology-map.json").write_text(
        json.dumps(
            {
                "schema": "mir-semantic-mapping/v1",
                "namespace": "test",
                "contract": {
                    "id": "mir.common-semantics",
                    "version": "1.1.0",
                    "version_range": ">=1.0.0 <2.0.0",
                },
                "domain": {"concepts": [{"name": "sample", "ref": "source.py"}]},
            }
        )
    )
    (root / "source.py").write_text("def sample(): pass\n")
    return root


@pytest.mark.parametrize(
    "path",
    [
        ".ENV.local",
        "nested/secrets/value",
        "data.DB-wal",
        "a.sqlite3",
        ".ssh/config",
        ".aws/config",
        ".gnupg/key",
        ".netrc",
        ".npmrc",
        ".pypirc",
        ".git-credentials",
        "Credentials.ini",
        "token.json",
        "tokens.json",
        "id_rsa.pub",
        "id_ed25519.pub",
        "cert.pem",
        "cert.key",
        "cert.p12",
        "cert.pfx",
        "cert.keystore",
    ],
)
def test_protected_direct_and_indirect(interpreter, target, path):
    candidate = target / path
    candidate.parent.mkdir(parents=True, exist_ok=True)
    candidate.write_text("DO_NOT_DISCLOSE_SENTINEL")
    assert call(interpreter, target, paths=[path])["error"] == {"code": "E_PROTECTED"}
    mapping = target / ".mir/ontology-map.json"
    data = json.loads(mapping.read_text())
    data["domain"]["concepts"][0]["ref"] = path
    mapping.write_text(json.dumps(data))
    for tool, kwargs in [
        ("ontology_lookup", {"query": "sample"}),
        ("ontology_impact", {"paths": ["source.py"]}),
        ("ontology_validate", {}),
    ]:
        assert call(interpreter, target, tool, **kwargs)["error"] == {"code": "E_PROTECTED"}
