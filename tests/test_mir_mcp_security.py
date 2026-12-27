"""Hermetic ADR-91 read boundaries, including both supported Python interpreters."""

from __future__ import annotations

import ast
import importlib.util
import json
import os
import subprocess
import sys
from pathlib import Path, PurePosixPath
from types import SimpleNamespace

import pytest
from mir_mcp_interpreters import INTERPRETERS
from support_mcp_native import REFERENCE, ask, structured
from support_mcp_server import META, PROTECTED_NAMES, call
from support_mcp_server import interpreter as interpreter
from support_mcp_server import target as target

ROOT = Path(__file__).resolve().parents[1]
SERVER = ROOT / "plugins/mir-mcp/mir_mcp.py"
# Each interpreter as found, plus one with tomllib blocked so the unavailable branch
# stays covered on hosts whose system Python is 3.11 or newer.
PROFILE_RUNTIMES = [(interpreter, False) for interpreter in INTERPRETERS] + [
    (INTERPRETERS[-1], True)
]


def load_server():
    spec = importlib.util.spec_from_file_location("mir_mcp_security", SERVER)
    module = importlib.util.module_from_spec(spec)
    # Compile from source so a test never writes __pycache__ into a plugin tree.
    exec(compile(SERVER.read_bytes(), str(SERVER), "exec"), module.__dict__)
    return module


def profile_available(interpreter, block_tomllib):
    probe = subprocess.run([interpreter, "-I", "-c", "import tomllib"], capture_output=True)
    return not block_tomllib and probe.returncode == 0


def refusals(rows):
    """The error code of every (name, tool, arguments) row, out of one server run."""
    raw = ask(REFERENCE, rows)
    assert "DO_NOT_DISCLOSE_SENTINEL" not in repr(raw)
    assert max(map(len, raw.values())) < 16384
    return {name: (structured(line)["error"] or {}).get("code") for name, line in raw.items()}


def test_input_paths_refuse_escape(target):
    paths = ["/etc/passwd", "sub/../source.py", "-option", "a\\b"]
    assert refusals([(path, "handoff_pins", {"target_root": str(target), "paths": [path]})
                     for path in paths]) == dict.fromkeys(paths, "E_PATH")


def test_protected_direct_and_indirect(target):
    for name in PROTECTED_NAMES:
        (target / name).parent.mkdir(parents=True, exist_ok=True)
        (target / name).write_text("DO_NOT_DISCLOSE_SENTINEL")
    indirect = target / "nested"
    (indirect / ".mir").mkdir()
    (indirect / "source.py").touch()
    (indirect / ".mir/ontology-map.json").write_text(json.dumps(
        {"domain": {"concepts": [{"name": "sample", "ref": "secrets/value"}]}}))
    rows = [(name, "handoff_pins", {"target_root": str(target), "paths": [name]})
            for name in PROTECTED_NAMES]
    rows += [(tool, tool, {"target_root": str(indirect), **arguments}) for tool, arguments in {
        "ontology_lookup": {"query": "sample"}, "ontology_impact": {"paths": ["source.py"]},
        "ontology_validate": {}, "handoff_pins": {"paths": ["source.py"]}}.items()]
    # A protected reference inside a map is hidden, and the rest of the map answers.
    assert refusals(rows) == {**dict.fromkeys(PROTECTED_NAMES, "E_PROTECTED"),
                              **dict.fromkeys(("ontology_lookup", "ontology_impact",
                                               "ontology_validate")), "handoff_pins": "E_GIT"}


def test_explicit_root_alias_is_normalized_and_served(interpreter, target, tmp_path):
    alias = tmp_path / "root-alias"
    alias.symlink_to(target, target_is_directory=True)
    result = call(interpreter, alias, "ontology_lookup", query="sample")
    assert result["ok"], result
    assert result["data"]["matches"][0]["refs"] == ["source.py"]


@pytest.mark.parametrize(
    "path,reason",
    [
        ("/" + "Users/alice/Library/CloudStorage/OneDrive/repo", "macOS CloudStorage"),
        ("/users/ALICE/library/cloudstorage/Dropbox/repo", "macOS CloudStorage"),
        ("/" + "Users/alice/Library/Mobile Documents/com~apple~CloudDocs/repo", "iCloud Drive"),
        ("/" + "Users/alice/Library/CloudStorage", "macOS CloudStorage"),
        ("/" + "Users/alice/projects/repo", None),
        ("/" + "home/alice/CloudStorage/repo", None),
        ("/" + "Users/alice/Library/CloudStorage-backup/repo", None),
    ],
)
def test_cloud_sync_reason_path_shape(monkeypatch, path, reason):
    module = load_server()
    check = module.cloud_sync_reason
    with monkeypatch.context() as patch:
        patch.setattr(module.os, "stat", lambda *args, **kwargs: SimpleNamespace())
        assert check(PurePosixPath(path)) == reason


def test_cloud_sync_reason_windows_attributes(monkeypatch):
    module = load_server()
    rows = [(attribute, Path("/")) for attribute in (0x80000, 0x100000, 0x40000, 0x400000, 0x1000)]
    for attribute, marked in [*rows, (0x1000, Path("/local")), (0x1000, Path("/local/repo"))]:

        def fake_stat(path, *, follow_symlinks, attribute=attribute, marked=marked):
            assert follow_symlinks is False
            return SimpleNamespace(st_file_attributes=attribute if path == marked else 0)

        with monkeypatch.context() as patch:
            patch.setattr(module.os, "stat", fake_stat)
            assert module.cloud_sync_reason(Path("/local/repo")) == "Windows cloud files"


def test_cloud_sync_local_root_is_accepted(target):
    module = load_server()
    guard = module.Guard(str(target))
    try:
        assert guard.root == target.resolve(strict=True)
    finally:
        guard.close()


def test_cloud_sync_refusal_checks_resolved_root_before_open(monkeypatch, target, tmp_path):
    module = load_server()
    alias = tmp_path / "root-alias"
    alias.symlink_to(target, target_is_directory=True)
    seen = []

    def reason(path):
        seen.append(path)
        return "macOS CloudStorage"

    def unexpected_open(*args, **kwargs):
        pytest.fail("Cloud-synced root must be refused before opening")

    with monkeypatch.context() as patch:
        patch.setattr(module, "cloud_sync_reason", reason)
        patch.setattr(module.os, "open", unexpected_open)
        with pytest.raises(module.Refusal, match="E_CLOUD_SYNC"):
            module.Guard(str(alias))
    assert seen == [target.resolve(strict=True)]


def test_resolved_escape_is_refused_before_component_open(interpreter, target, tmp_path):
    outside = tmp_path / "outside"
    outside.mkdir()
    (outside / "payload.txt").write_text("DO_NOT_DISCLOSE_SENTINEL")
    (target / "escape").symlink_to(outside, target_is_directory=True)
    wrapper = tmp_path / "containment.py"
    wrapper.write_text("""import json, runpy, sys
m = runpy.run_path(sys.argv[1])
guard = m["Guard"](sys.argv[2])
opened = []
def audit(event, args):
    if event == "open" and args[0] in ("escape", "payload.txt"):
        opened.append(args[0])
sys.addaudithook(audit)
try:
    guard.read("escape/payload.txt")
except m["Refusal"] as exc:
    code = exc.code
else:
    code = None
finally:
    guard.close()
print(json.dumps({"code": code, "opened": opened}))
""")
    completed = subprocess.run(
        [interpreter, "-I", "-B", "-u", str(wrapper), str(SERVER), str(target)],
        text=True, capture_output=True, timeout=15, env={},
    )
    assert completed.returncode == 0, completed.stderr
    assert completed.stderr == ""
    assert json.loads(completed.stdout) == {"code": "E_PATH", "opened": []}


@pytest.mark.parametrize("interpreter,block_tomllib", PROFILE_RUNTIMES)
def test_symlink_special_and_profile(interpreter, block_tomllib, target, tmp_path):
    outside = tmp_path / "outside"
    outside.write_text("DO_NOT_DISCLOSE_SENTINEL")
    (target / "link").symlink_to(outside)
    assert call(interpreter, target, paths=["link"])["error"] == {"code": "E_PATH"}
    (target / "internal-link").symlink_to(target / "source.py")
    assert call(interpreter, target, paths=["internal-link"])["error"] == {"code": "E_PATH"}
    if sys.platform != "win32":
        os.mkfifo(target / "fifo")
        assert call(interpreter, target, paths=["fifo"])["error"] == {"code": "E_PATH"}
    (target / ".mir/repo-profile.toml").write_text(
        '[project]\nslug="test"\n[safety]\nprotected_paths=["source.py"]\n'
    )
    result = call(
        interpreter, target, "ontology_lookup", query="sample", block_tomllib=block_tomllib
    )
    available = profile_available(interpreter, block_tomllib)
    assert result["ok"]
    assert result["profile_protections"] == ("available" if available else "unavailable")
    [match] = result["data"]["matches"][:1]
    assert ("source.py" in match["refs"]) is not available
    assert ("[protected1]" in match["refs"]) is available


def test_size_depth_and_stale_cursor(interpreter, target):
    mapping = target / ".mir/ontology-map.json"
    data = json.loads(mapping.read_text())
    data["domain"]["concepts"] *= 4
    mapping.write_text(json.dumps(data))
    result = call(interpreter, target, "ontology_lookup", query="sample", page_size=1)
    assert result["next_cursor"]
    cursor = result["next_cursor"]
    data["domain"]["concepts"].append({"name": "sample new", "ref": "source.py"})
    mapping.write_text(json.dumps(data))
    assert call(interpreter, target, "ontology_lookup", query="sample", page_size=1, cursor=cursor)[
        "error"
    ] == {"code": "E_CURSOR"}
    mapping.write_text("[" * 33 + "0" + "]" * 33)
    assert call(interpreter, target, "ontology_lookup", query="sample")["error"] == {
        "code": "E_LIMIT"
    }
    mapping.write_bytes(b" " * (1024 * 1024 + 1))
    assert call(interpreter, target, "ontology_lookup", query="sample")["error"] == {
        "code": "E_LIMIT"
    }


def test_guard_aggregate_count_deadline_and_race(target, monkeypatch):
    module = load_server()
    guard = module.Guard(str(target))
    for index in range(257):
        (target / f"item{index}").write_text("x")
    with pytest.raises(module.Refusal, match="E_LIMIT"):
        for index in range(257):
            guard.read(f"item{index}")
    guard.close()

    guard = module.Guard(str(target))
    guard.deadline = 0
    with pytest.raises(module.Refusal, match="E_TIMEOUT"):
        guard.read("source.py")
    guard.close()
    guard = module.Guard(str(target))
    for index in range(5):
        (target / f"large{index}").write_bytes(b"x" * (1024 * 1024))
    with pytest.raises(module.Refusal, match="E_LIMIT"):
        for index in range(5):
            guard.read(f"large{index}")
    guard.close()
    guard = module.Guard(str(target))
    original = module.windows_open if sys.platform == "win32" else module.os.open
    outside = target.parent / "outside"
    outside.write_text("DO_NOT_DISCLOSE_SENTINEL")

    def replace(path, *args, **kwargs):
        if path == (target / "source.py" if sys.platform == "win32" else "source.py"):
            (target / "source.py").unlink()
            (target / "source.py").symlink_to(outside)
        return original(path, *args, **kwargs)

    if sys.platform == "win32":
        monkeypatch.setattr(module, "windows_open", replace)
    else:
        monkeypatch.setattr(module.os, "open", replace)
    with pytest.raises(module.Refusal):
        guard.read("source.py")
    guard.close()


def test_profile_change_is_refused_before_read(target):
    module = load_server()
    guard = module.Guard(str(target))
    (target / ".mir/repo-profile.toml").write_text(
        '[repo]\nslug="test"\n[paths]\nprotected_paths=["source.py"]\n'
    )
    with pytest.raises(module.Refusal, match="E_PATH"):
        guard.read("source.py")
    guard.close()


def test_profile_repository_schema_protections(target):
    rows = []
    for section, key in [("paths", "protected_paths"), ("paths", "secret_paths"),
                         ("boundaries", "secrets")]:
        root = target / f"{section} {key}"
        (root / ".mir").mkdir(parents=True)
        (root / ".mir/repo-profile.toml").write_text(
            f'[repo]\nslug="test"\n[{section}]\n{key}=["source.py"]\n')
        rows.append((root.name, "handoff_pins", {"target_root": str(root),
                                                 "paths": ["source.py"]}))
    assert refusals(rows) == dict.fromkeys((name for name, *_ in rows), "E_PROTECTED")


def test_indivisible_output_and_graph_endpoint(interpreter, target):
    graph = target / "spec/graph.yaml"
    graph.parent.mkdir()
    (target / ".env").write_text("DO_NOT_DISCLOSE_SENTINEL")
    graph.write_text("edges:\n  - [REQ-1, implemented_in, .env]\n")
    assert call(interpreter, target, "relations_query", anchor="REQ-1", purpose="implementation")[
        "error"
    ] == {"code": "E_PROTECTED"}
    mapping = target / ".mir/ontology-map.json"
    data = json.loads(mapping.read_text())
    data["domain"]["concepts"][0]["name"] = "sample" + "x" * 4096
    mapping.write_text(json.dumps(data))
    assert call(interpreter, target, "ontology_lookup", query="sample")["error"] == {
        "code": "E_LIMIT"
    }


def private_index_admissions(tree):
    """Nodes that only the private Git index helper may use, in that helper alone.

    The helper serves the checker's own command line. ADR-91 forbids temporary
    files and environment input in the server, so the server must not reach it:
    see test_server_cannot_reach_the_checker_command_line_diff.
    """
    helpers = [node for node in tree.body
               if isinstance(node, ast.FunctionDef) and node.name == "private_git_index"]
    assert len(helpers) == 1
    environment = ast.dump(ast.parse("dict(os.environ)", mode="eval").body)
    reads = [node for node in ast.walk(helpers[0])
             if isinstance(node, ast.Call) and ast.dump(node) == environment]
    assert len(reads) == 1
    admitted = {id(node) for node in ast.walk(reads[0])
                if isinstance(node, ast.Attribute) and node.attr == "environ"}
    names = set()
    for node in ast.walk(helpers[0]):
        if (isinstance(node, ast.Attribute) and isinstance(node.value, ast.Name)
                and (node.value.id, node.attr) in {
                    ("shutil", "copyfileobj"), ("tempfile", "TemporaryDirectory")}):
            names.add(id(node.value))
    assert len(names) == 2
    return admitted | names


def test_server_cannot_reach_the_checker_command_line_diff():
    chain = {"private_git_index": "worktree_diff", "worktree_diff": "changed_paths",
             "changed_paths": "main", "main": "module"}

    server = ast.parse(SERVER.read_text(), feature_version=(3, 9))
    # A string counts too: getattr could carry it.
    named = {value for node in ast.walk(server)
             for value in (getattr(node, "attr", None), getattr(node, "id", None),
                           getattr(node, "value", None)) if isinstance(value, str)}
    assert not named & (set(chain) - {"main"})
    # The server has a main of its own. Under any alias the checker's is an attribute or a string.
    assert not [node for node in ast.walk(server)
                if getattr(node, "attr", None) == "main" or getattr(node, "value", None) == "main"]
    checker = ast.parse(
        (ROOT / "plugins/mir-mcp/ontology/scripts/ontology_check.py").read_text(),
        feature_version=(3, 9))
    users = {name: set() for name in chain}
    for item in checker.body:
        for node in ast.walk(item):
            if isinstance(node, ast.Name) and node.id in chain:
                users[node.id].add(getattr(item, "name", "module"))
    assert users == {name: {caller} for name, caller in chain.items()}


def test_static_closed_imports_and_no_environment():
    checker = ROOT / "plugins/mir-mcp/ontology/scripts/ontology_check.py"
    files = [
        SERVER,
        checker,
        ROOT / "plugins/mir-mcp/shared/relations_query.py",
    ]
    reviewed = {
        "__future__", "argparse", "base64", "datetime", "fnmatch", "hashlib",
        "importlib", "json", "os", "pathlib", "re", "selectors", "signal", "stat",
        "subprocess", "sys", "time", "tomllib",
    }
    for path in files:
        tree = ast.parse(path.read_text(), feature_version=(3, 9))
        allowed = reviewed | ({"ctypes", "msvcrt", "threading"} if path == SERVER else set())
        allowed |= {"contextlib", "shutil", "tempfile"} if path == checker else set()
        admitted = private_index_admissions(tree) if path == checker else set()
        loaders = []
        kernel_attributes = set()
        windows_imports = {
            child.lineno for branch in ast.walk(tree)
            if isinstance(branch, ast.If) and ast.dump(branch.test) == ast.dump(ast.parse(
                'sys.platform == "win32"', mode="eval"
            ).body)
            for child in branch.body if isinstance(child, ast.Import)
        }
        for node in ast.walk(tree):
            if isinstance(node, ast.Import):
                assert all(alias.name.split(".")[0] in allowed for alias in node.names)
                for alias in node.names:
                    if alias.name in {"ctypes", "msvcrt"}:
                        assert alias.asname is None and node.lineno in windows_imports
                    if alias.name in {"os", "shutil", "tempfile"}:
                        assert alias.asname is None
            if isinstance(node, ast.ImportFrom):
                assert (node.module or "").split(".")[0] in allowed
                assert (node.module or "").split(".")[0] not in {
                    "ctypes", "msvcrt", "os", "shutil", "tempfile",
                }
            if isinstance(node, ast.Name) and node.id in {"shutil", "tempfile"}:
                assert id(node) in admitted
            if isinstance(node, ast.Attribute):
                assert id(node) in admitted or node.attr not in {
                    "environ", "getenv", "putenv", "expanduser", "system", "popen",
                    "posix_spawn", "spawnv", "spawnve", "path_hooks", "meta_path",
                }
                if isinstance(node.value, ast.Name) and node.value.id == "kernel32":
                    assert node.attr in {"CreateFileW", "GetFinalPathNameByHandleW", "CloseHandle"}
                    kernel_attributes.add(node.attr)
                if isinstance(node.value, ast.Name) and node.value.id == "msvcrt":
                    assert node.attr == "open_osfhandle"
                assert node.attr not in {"windll", "CDLL", "oledll", "LoadLibrary"}
                if node.attr == "WinDLL":
                    loaders.append(node)
            if isinstance(node, ast.Call) and isinstance(node.func, ast.Name):
                assert node.func.id not in {"eval", "exec", "__import__"}
            if isinstance(node, ast.Call) and isinstance(node.func, ast.Attribute):
                if node.func.attr == "WinDLL":
                    assert path == SERVER
                    assert ast.dump(node) == ast.dump(ast.parse(
                        'ctypes.WinDLL("kernel32", use_last_error=True)', mode="eval"
                    ).body)
        assert len(loaders) == (1 if path == SERVER else 0)
        assert kernel_attributes == (
            {"CreateFileW", "GetFinalPathNameByHandleW", "CloseHandle"} if path == SERVER else set()
        )


def audit_run(interpreter, tmp_path, requests):
    wrapper = tmp_path / "audit.py"
    wrapper.write_text("""import os, runpy, subprocess, sys
def audit(event, args):
    if event == "open":
        mode, flags = args[1], args[2]
        writes = os.O_WRONLY | os.O_RDWR | os.O_CREAT | os.O_TRUNC | os.O_APPEND
        if (isinstance(mode, str) and any(c in mode for c in "wax+")) or flags & writes:
            raise AssertionError("write denied")
    if event.startswith("socket.") or event == "os.putenv":
        raise AssertionError("forbidden event")
    if event in ("os.remove", "os.rename", "os.mkdir", "os.rmdir", "os.chmod",
                 "os.chown", "os.utime", "os.symlink", "os.link", "os.truncate"):
        raise AssertionError("filesystem mutation denied")
    if event == "subprocess.Popen":
        raise AssertionError("child denied")
def trace(frame, event, arg):
    # Popen opens /dev/null before emitting its audit event. Observe entry too.
    if event == "call" and frame.f_code is subprocess.Popen.__init__.__code__:
        raise AssertionError("child denied")
sys.addaudithook(audit)
sys.setprofile(trace)
runpy.run_path(sys.argv[1], run_name="__main__")
""")
    return subprocess.run(
        [interpreter, "-I", "-B", "-u", str(wrapper), str(SERVER)],
        input=b"".join(requests),
        capture_output=True,
        timeout=15,
        env={},
    )


def test_runtime_audit_no_write_no_network(interpreter, target, tmp_path):
    (target / "spec").mkdir()
    (target / "spec/graph.yaml").write_text("edges:\n  - [REQ-1, implemented_in, source.py]\n")
    (target / ".env").write_text("DO_NOT_DISCLOSE_SENTINEL")
    requests = [b"{bad}\n"]
    cases = [
        ("ontology_validate", {"scope": "contract"}),
        ("ontology_validate", {"scope": "mapping"}),
        ("ontology_lookup", {"query": "sample"}),
        ("ontology_impact", {"paths": ["source.py"]}),
        ("handoff_pins", {"paths": ["source.py"]}),
        ("relations_query", {"anchor": "REQ-1", "purpose": "implementation"}),
        ("handoff_pins", {"paths": [".env"]}),
    ]
    for tool, arguments in cases:
        requests.append(
            (
                json.dumps(
                    {
                        "jsonrpc": "2.0",
                        "id": 1,
                        "method": "tools/call",
                        "params": {
                            "_meta": META,
                            "name": tool,
                            "arguments": {"target_root": str(target), **arguments},
                        },
                    }
                )
                + "\n"
            ).encode()
        )
    completed = audit_run(interpreter, tmp_path, requests)
    assert completed.returncode == 0, completed.stderr
    responses = [json.loads(line) for line in completed.stdout.splitlines()]
    assert len(responses) == 8
    assert responses[1]["result"]["structuredContent"]["ok"]
    assert completed.stderr == b""
    assert b"DO_NOT_DISCLOSE_SENTINEL" not in completed.stdout
    for index in (2, 3, 4, 6):
        assert responses[index]["result"]["structuredContent"]["ok"]
    assert responses[5]["result"]["structuredContent"]["error"] == {"code": "E_GIT"}
    assert responses[7]["result"]["structuredContent"]["error"] == {"code": "E_PROTECTED"}
    assert not list(target.rglob("*.pyc"))


@pytest.mark.parametrize("config", [
    '[extensions]\npartialClone = origin\n',
    '[remote "origin"]\npromisor = true\n',
], ids=["partial-clone", "promisor"])
def test_runtime_audit_refuses_network_git_before_spawn(interpreter, target, tmp_path, config):
    from support_mcp_server import git_directory

    metadata = git_directory(target)
    with (metadata / "config").open("a") as stream:
        stream.write(config + '[remote "origin"]\nurl = https://127.0.0.1:9/never-contact\n')
    request = {
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": {
            "_meta": META, "name": "handoff_pins",
            "arguments": {"target_root": str(target), "paths": ["source.py"]},
        },
    }
    # The shared audit harness denies every spawn (including helpers) and socket attempt.
    completed = audit_run(interpreter, tmp_path, [(json.dumps(request) + "\n").encode()])
    assert completed.returncode == 0, completed.stderr.decode(errors="replace")
    assert completed.stderr == b""
    result = json.loads(completed.stdout)["result"]["structuredContent"]
    assert result["ok"] is False
    assert result["error"] == {"code": "E_GIT"}
    assert result["data"]["head"] is result["data"]["dirty"] is None
    assert result["data"]["sources"][0]["sha256"]
