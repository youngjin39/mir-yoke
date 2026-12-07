"""Closed ADR-91 package contract, shared by admission and package tests."""

from __future__ import annotations

import ast
import json
import os
import re
import stat
import subprocess
import sys
from collections.abc import Callable
from pathlib import Path, PurePosixPath, PureWindowsPath
from urllib.parse import urlsplit

from jsonschema import Draft202012Validator, ValidationError, validators
from jsonschema.exceptions import SchemaError

from . import native
from .config import MCP_FILES, MCP_NAME, MCP_TOOLS
from .native import _verify, host_target

_START_TIMEOUT = 3

_VERSION = re.compile(r"[0-9]+\.[0-9]+\.[0-9]+(?:[-+][A-Za-z0-9.-]+)?")


def sys_platform() -> str:
    """Small seam for host-specific receipt validation tests."""
    import sys

    return sys.platform


def _require(condition: bool, message: str) -> None:
    if not condition:
        raise ValueError(f"MCP package rejected: {message}")


def closed_json(path: Path) -> dict:
    def unique(pairs):
        result = {}
        for key, value in pairs:
            _require(key not in result, f"duplicate key: {key}")
            result[key] = value
        return result

    value = json.loads(path.read_text(encoding="utf-8"), object_pairs_hook=unique)
    _require(isinstance(value, dict), "JSON must be an object")
    return value


def mcp_launcher(script: str) -> dict:
    return {"command": "python3", "args": ["-I", "-B", "-u", script]}


# Codex passes args verbatim and resolves cwd "." to the installed plugin root.
MCP_LAUNCHERS = {
    "claude": mcp_launcher("${CLAUDE_PLUGIN_ROOT}/mir_mcp.py"),
    "codex": {**mcp_launcher("./mir_mcp.py"), "cwd": "."},
}


def _native_binary(target: str) -> str:
    return "mir-mcp.exe" if target.endswith("windows-msvc") else "mir-mcp"


def _native_launcher(root: str, target: str) -> dict:
    return {
        "command": f"{root}/bin/{_native_binary(target)}",
        "args": ["--reference-python", "python3", "--reference-script", f"{root}/mir_mcp.py"],
    }


def mcp_native_launchers(target: str) -> dict:
    """Return the closed direct declarations for an already verified native placement."""
    return {
        "claude": _native_launcher("${CLAUDE_PLUGIN_ROOT}", target),
        "codex": {**_native_launcher(".", target), "cwd": "."},
    }


def probe_native_start(
    installed: Path, target: str, *, run: Callable[..., subprocess.CompletedProcess[str]]
) -> None:
    """Probe a byte-verified stage through the caller's process seam."""
    argv = [str(installed / "bin" / _native_binary(target)), "--mir-warmup"]
    result = run(
        argv,
        cwd=installed,
        env={},
        stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        timeout=_START_TIMEOUT,
        check=False,
    )
    result.check_returncode()


def mcp_registration_launchers(
    installed: Path, records: dict, source_commit: str | None = None,
) -> dict:
    """Choose direct launch only after verifying a host-native placement against the lock."""
    target = host_target()
    if os.environ.get("MIR_CAPABILITY_NATIVE_ARTIFACTS") == "0" or target is None:
        return MCP_LAUNCHERS
    try:
        pin = records[MCP_NAME]["targets"][target]
        if (not isinstance(source_commit, str)
                or re.fullmatch(r"[0-9a-f]{40}", source_commit) is None
                or urlsplit(pin["url"]).path.split("/")[-3:-1]
                != ["download", f"native-{source_commit[:12]}"]):
            return MCP_LAUNCHERS
        backend = {"kind": "native", "target": target, "artifact_sha256": pin["sha256"]}
        if _backend_valid(backend, installed, records):
            try:
                result = subprocess.run(
                    [str(installed / "bin" / _native_binary(target)), "--mir-warmup"],
                    stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                    stderr=subprocess.DEVNULL, timeout=_START_TIMEOUT, check=False,
                )
                if result.returncode == 0:
                    return mcp_native_launchers(target)
                reason = f"exit {result.returncode}"
            except (OSError, subprocess.SubprocessError) as exc:
                reason = str(exc)
            print(f"Warning: native mir-mcp start probe failed: {reason}; "
                  "retaining Python launcher", file=sys.stderr)
    except (KeyError, TypeError, ValueError, OSError):
        pass
    return MCP_LAUNCHERS


def mcp_registration_launchers_strict(
    installed: Path,
    records: dict,
    source_commit: str | None = None,
    *,
    target: str | None = None,
    enabled: bool = True,
) -> dict:
    """Return native declarations for a verified placement without a start probe."""
    target = native._require_native_target(target, enabled)
    try:
        installed = Path(os.fspath(installed))
        target = str.__str__(target)
        record = records[MCP_NAME]
        native.validate_artifacts({MCP_NAME: record}, {MCP_NAME})
        selected = record["targets"][target]
        size = selected["size"]
        if type(size) is not int or size < 1:
            raise ValueError("invalid native artifact size")
        pin = {
            "url": str.__str__(selected["url"]),
            "sha256": str.__str__(selected["sha256"]),
            "size": size,
        }
        checked_records = {
            MCP_NAME: {
                "plugin": str.__str__(record["plugin"]),
                "install_path": str.__str__(record["install_path"]),
                "targets": {target: pin},
            },
        }
        if isinstance(source_commit, str):
            source_commit = str.__str__(source_commit)
        installed = installed.absolute()
        native._check_native_parents(installed / "bin" / _native_binary(target))
        if (
            isinstance(source_commit, str)
            and re.fullmatch(r"[0-9a-f]{40}", source_commit) is not None
            and urlsplit(pin["url"]).path.split("/")[-3:-1]
            == ["download", f"native-{source_commit[:12]}"]
        ):
            backend = {"kind": "native", "target": target, "artifact_sha256": pin["sha256"]}
            if _native_backend_valid(backend, installed, checked_records, target):
                return mcp_native_launchers(target)
    except (KeyError, TypeError, ValueError, OSError, RecursionError) as exc:
        raise native.NativeArtifactError("invalid", MCP_NAME) from exc
    raise native.NativeArtifactError("invalid", MCP_NAME)


def write_native_declarations(
    installed: Path,
    records: dict,
    source_commit: str,
    *,
    target: str,
    writer: Callable[..., None],
) -> None:
    """Materialize strict launcher declarations using the caller's private writer."""
    launchers = mcp_registration_launchers_strict(installed, records, source_commit, target=target)
    for runtime, launcher in launchers.items():
        member = f".mcp.{runtime}.json"
        extra = {"type": "stdio"} if runtime == "claude" else {"env_vars": []}
        value = {"mcpServers": {MCP_NAME: {**launcher, **extra}}}
        payload = (json.dumps(value, indent=2) + "\n").encode()
        path = installed / member
        try:
            writer(path, payload, private=True)
            observed = path.read_bytes()
        except OSError as exc:
            raise native.NativeArtifactError("write", member) from exc
        if observed != payload:
            raise native.NativeArtifactError("mismatch", member)


def mcp_observed_launcher(runtime: str, installed: Path, *, native: bool = False) -> dict:
    """The process an operator observes each client launch from the installed root."""
    claude = runtime == "claude-code"
    root = str(installed) if claude else "."
    if native:
        target = host_target()
        if target is None:
            raise ValueError("direct MCP launcher requires a supported native target")
        launcher = _native_launcher(root, target)
    else:
        launcher = mcp_launcher(f"{root}/mir_mcp.py")
    if not claude:
        launcher["cwd"] = str(installed)
    return {**launcher, "env": {}}


def _installed_observed_launcher(runtime: str, installed: Path) -> dict:
    key = "claude" if runtime == "claude-code" else "codex"
    declaration = closed_json(installed / f".mcp.{key}.json")
    server = declaration["mcpServers"][MCP_NAME]
    extra = {"type": "stdio"} if key == "claude" else {"env_vars": []}
    if server == {**MCP_LAUNCHERS[key], **extra}:
        return mcp_observed_launcher(runtime, installed)
    target = host_target()
    if target and server == {**mcp_native_launchers(target)[key], **extra}:
        return mcp_observed_launcher(runtime, installed, native=True)
    raise ValueError("installed MCP launcher mismatch")


def _max_utf8_length(validator, maximum, instance, schema):
    # The stdio server bounds strings by UTF-8 bytes, including receipt arguments.
    if isinstance(instance, str) and len(instance.encode("utf-8")) > maximum:
        yield ValidationError("string exceeds the server's UTF-8 byte bound")


_InputValidator = validators.extend(
    Draft202012Validator,
    {"maxLength": _max_utf8_length},
    # The server accepts only exact ints, never integral floats such as 3.0.
    type_checker=Draft202012Validator.TYPE_CHECKER.redefine(
        "integer", lambda checker, instance: type(instance) is int
    ),
)


def _input_schemas(package: Path) -> dict:
    """Read the installed server's single schema definition as data, never code."""
    tree = ast.parse((package / "mir_mcp.py").read_text(encoding="utf-8"))
    declarations = [
        node.value for node in tree.body if isinstance(node, ast.Assign)
        and any(isinstance(target, ast.Name) and target.id == "INPUT_SCHEMAS"
                for target in node.targets)
    ]
    _require(len(declarations) == 1, "input schema declaration")
    schemas = ast.literal_eval(declarations[0])
    _require(isinstance(schemas, dict) and set(schemas) == set(MCP_TOOLS), "input schemas")
    for schema in schemas.values():
        _InputValidator.check_schema(schema)
    return schemas


def validate_mcp_package(package: Path) -> None:
    """Inspect data only; never import or execute the candidate package."""
    _require(not package.is_symlink() and package.is_dir(), "root must be a real directory")
    directories = {
        parent.as_posix()
        for file in MCP_FILES
        for parent in Path(file).parents
        if parent != Path(".")
    }
    found = set()
    for path in package.rglob("*"):
        relative = path.relative_to(package).as_posix()
        mode = path.lstat().st_mode
        _require(not stat.S_ISLNK(mode), "symlink")
        if stat.S_ISDIR(mode):
            _require(relative in directories, f"undeclared directory: {relative}")
        else:
            _require(stat.S_ISREG(mode), "special file")
            _require(not mode & 0o111, "executable file")
            found.add(relative)
    _require(found == set(MCP_FILES), "eight-file inventory drift")
    manifests = []
    for runtime in ("claude", "codex"):
        manifest = closed_json(package / f".{runtime}-plugin/plugin.json")
        keys = {"name", "version", "description", "mcpServers"}
        if runtime == "codex":
            keys |= {"author", "interface"}
            author = manifest.get("author")
            interface = manifest.get("interface")
            _require(isinstance(author, dict) and set(author) == {"name"}, "author metadata")
            _require(
                isinstance(interface, dict)
                and set(interface)
                == {
                    "displayName",
                    "shortDescription",
                },
                "interface metadata",
            )
            _require(
                all(
                    isinstance(value, str) and bool(value.strip())
                    for value in [*author.values(), *interface.values()]
                ),
                "metadata strings",
            )
        _require(set(manifest) == keys, "manifest keys")
        _require(manifest["name"] == MCP_NAME, "manifest name")
        version = manifest["version"]
        _require(isinstance(version, str) and _VERSION.fullmatch(version) is not None, "version")
        _require(
            isinstance(manifest["description"], str) and bool(manifest["description"].strip()),
            "description",
        )
        _require(manifest["mcpServers"] == f"./.mcp.{runtime}.json", "declaration reference")
        server = {
            **MCP_LAUNCHERS[runtime],
            **({"type": "stdio"} if runtime == "claude" else {"env_vars": []}),
        }
        _require(
            closed_json(package / f".mcp.{runtime}.json")
            == {
                "mcpServers": {MCP_NAME: server},
            },
            "closed stdio launcher and empty environment",
        )
        manifests.append(manifest)
    _require(manifests[0]["version"] == manifests[1]["version"], "version parity")
    _require(manifests[0]["description"] == manifests[1]["description"], "description parity")


def _backend_valid(backend: object, installed: Path, records: dict) -> bool:
    if not isinstance(backend, dict):
        return False
    if backend == {"kind": "python"}:
        return True
    if set(backend) != {"kind", "target", "artifact_sha256"} or backend["kind"] != "native":
        return False
    target = host_target()
    if target is None or backend["target"] != target:
        return False
    return _native_backend_valid(backend, installed, records, target)


def _native_backend_valid(backend: dict, installed: Path, records: dict, target: str) -> bool:
    record = records.get(MCP_NAME)
    if (not isinstance(record, dict) or record.get("plugin") != MCP_NAME
            or record.get("install_path") != "bin/mir-mcp"):
        return False
    targets = record.get("targets")
    if not isinstance(targets, dict):
        return False
    pin = targets.get(target)
    if not isinstance(pin, dict) or backend["artifact_sha256"] != pin["sha256"]:
        return False
    directory = installed / "bin"
    artifact = directory / _native_binary(target)
    manifest = directory / "native-artifacts.json"
    if (directory.is_symlink() or manifest.is_symlink() or not manifest.is_file()
            or manifest.stat().st_size > 4096):
        return False
    if closed_json(manifest) != {MCP_NAME: {
        "target": target, "sha256": pin["sha256"], "size": pin["size"],
    }}:
        return False
    _verify(artifact, pin)
    return target.endswith("windows-msvc") or os.access(artifact, os.X_OK)


def validate_mcp_observation(
    observation: object,
    *,
    digest: str,
    runtime: str,
    session: str,
    installed: Path,
    provider: Path,
    native_artifacts: dict | None = None,
) -> bool:
    """Validate attestor-observed backend and integrity, without proving process execution."""
    if not isinstance(observation, dict) or set(observation) != {
        "installed_sha256",
        "client",
        "client_version",
        "session_id",
        "session_cwd",
        "platform",
        "interpreter",
        "backend",
        "server",
        "protocol_version",
        "launcher",
        "tools",
        "safe_calls",
        "tools_list",
    }:
        return False

    def text(value):
        return isinstance(value, str) and 0 < len(value.strip()) <= 4096

    def sha(value):
        return isinstance(value, str) and re.fullmatch(r"[0-9a-f]{64}", value) is not None

    try:
        cwd = Path(observation["session_cwd"])
        cwd = cwd.resolve() if cwd.is_absolute() else None
        interpreter = observation["interpreter"]
        tools = observation["tools"]
        calls = observation["safe_calls"]
        budget = observation["tools_list"]
        launcher = observation["launcher"]
        backend = observation["backend"]
        version = interpreter["version"]
        windows = sys_platform() == "win32"
        executable = (
            PureWindowsPath(interpreter["executable"]) if windows
            else PurePosixPath(interpreter["executable"])
        )
        if (
            observation["installed_sha256"] != digest
            or observation["client"] != runtime
            or not text(observation["client_version"])
            or observation["session_id"] != session
            or cwd is None
            or not cwd.is_dir()
            or cwd.is_relative_to(provider.resolve())
            or observation["platform"] not in {"macos", "linux", "wsl", "windows"}
            or (observation["platform"] == "windows") != windows
            or not isinstance(interpreter, dict)
            or set(interpreter) != {"executable", "version"}
            or not executable.is_absolute()
            or (windows and re.fullmatch(r"[A-Za-z]:", executable.drive) is None)
            or not isinstance(version, str)
            or re.fullmatch(r"3\.\d+\.\d+", version) is None
            or int(version.split(".")[1]) < 11
            or not _backend_valid(backend, installed, native_artifacts or {})
            or observation["server"] != MCP_NAME
            or observation["protocol_version"] not in {"2026-07-28", "2025-11-25"}
            or launcher != _installed_observed_launcher(runtime, installed)
            or (launcher["command"] != "python3" and backend["kind"] != "native")
            or not isinstance(tools, list)
            or len(tools) != len(MCP_TOOLS)
            or [tool["name"] for tool in tools] != list(MCP_TOOLS)
            or any(
                set(tool) != {"name", "raw_name"} or not text(tool["raw_name"]) for tool in tools
            )
            or len({tool["raw_name"] for tool in tools}) != len(MCP_TOOLS)
            or not isinstance(calls, dict)
            or set(calls) != set(MCP_TOOLS)
        ):
            return False
        schemas = _input_schemas(installed)
        for name, call in calls.items():
            if (
                not isinstance(call, dict)
                or set(call) != {"arguments", "result_sha256", "is_error", "ok"}
                or call["is_error"] is not False
                or call["ok"] is not True
                or not sha(call["result_sha256"])
                or not isinstance(call["arguments"], dict)
                or not _InputValidator(schemas[name]).is_valid(call["arguments"])
                or not Path(call["arguments"]["target_root"]).is_absolute()
            ):
                return False
        if (
            not isinstance(budget, dict)
            or set(budget)
            != {
                "sha256",
                "bytes",
                "tokens",
                "tokenizer",
                "initial_tokens",
                "after_call_tokens",
                "deferred_loading",
            }
            or not sha(budget["sha256"])
            or not text(budget["tokenizer"])
            or budget["deferred_loading"] not in {"observed", "eager"}
        ):
            return False
        for key, maximum in (
            ("bytes", 16384),
            ("tokens", 6000),
            ("initial_tokens", None),
            ("after_call_tokens", None),
        ):
            value = budget[key]
            if (
                type(value) is not int
                or value < (1 if key in {"bytes", "tokens"} else 0)
                or (maximum is not None and value > maximum)
            ):
                return False
    except (KeyError, TypeError, ValueError, OSError, SyntaxError, SchemaError):
        return False
    return True
