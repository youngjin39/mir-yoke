"""Pinned, fail-closed capability synchronization for shared Mir plugins."""

from __future__ import annotations

import contextlib
import hashlib
import json
import os
import re
import secrets
import shutil
import stat
import subprocess
import sys
import tempfile
import time
import tomllib
import typing
import unicodedata
from collections.abc import Callable, Iterator, Mapping, Sequence
from contextlib import contextmanager
from copy import copy
from dataclasses import dataclass, replace
from datetime import UTC, datetime
from importlib.resources import files
from pathlib import Path, PurePosixPath
from subprocess import SubprocessError

from mir.core.adoption.runtime import _is_transient

from .config import (
    CapabilityConfig,
    CapabilityConfigError,
    CapabilityPack,
    load_capability_config,
    load_consumer_acknowledgements,
)
from .mcp import (
    MCP_LAUNCHERS,
    MCP_NAME,
    mcp_registration_launchers,
    validate_mcp_observation,
    validate_mcp_package,
)
from .native import (
    host_target,
    local_copy,
    place_artifacts,
    source_tree,
    validate_artifacts,
    warm_artifacts,
)
from .private_file import is_private, make_private, make_tree_inherit_parent

_SHA = re.compile(r"^[0-9a-f]{40}$")
_MARKDOWN_LINK = re.compile(r"\[[^\]]*\]\(([^)]+)\)")
_ACCOUNT_POINTER = Path(".local/state/mir/capability-home")
_MAX_POINTER_PATH_BYTES = 2047
_GENERATION_LEAVES = (".capability-generation.json", "owner.json")
_GENERATION_LIMIT = 4096
_SKILL_PLUGIN_ROOT_ENTRIES = {".claude-plugin", ".codex-plugin", "skills"}
_HOOK_PLUGIN_ROOT_ENTRIES = {
    ".claude-plugin",
    ".codex-plugin",
    "hooks",
    "skills",
}
_CLAUDE_SKILL_MANIFEST_KEYS = {
    "$schema",
    "author",
    "description",
    "homepage",
    "keywords",
    "license",
    "name",
    "repository",
    "version",
}
_CODEX_SKILL_MANIFEST_KEYS = {
    "author",
    "description",
    "homepage",
    "interface",
    "keywords",
    "license",
    "name",
    "repository",
    "skills",
    "version",
}
_CLAUDE_HOOK_MANIFEST_KEYS = _CLAUDE_SKILL_MANIFEST_KEYS
_CODEX_HOOK_MANIFEST_KEYS = _CODEX_SKILL_MANIFEST_KEYS


def _native_hook_command(name: str, event: str) -> str:
    base = "${CLAUDE_PLUGIN_ROOT}/bin/" + name
    unavailable = "exit 0"
    if event in {"PreToolUse", "Stop"}:
        unavailable = (
            f"printf '%s\\n' 'mir-lifecycle-hooks: native {name} unavailable for {event}' >&2; "
            "exit 0"
        )
    # Admission verifies lock-pinned bytes. Probe launchability without consuming
    # stdin or leaking unavailable-child output; these two hooks support warmup.
    return (
        f'if [ "${{MIR_NATIVE_HOOKS:-1}}" != 0 ] && [ -f "{base}" ] && '
        f'[ -x "{base}" ] && [ ! -L "{base}" ] && '
        f'"{base}" --mir-warmup </dev/null >/dev/null 2>&1; then '
        f'( exec "{base}" ); _mir_status=$?; '
        f'case "$_mir_status" in 64|126|127) ;; *) exit "$_mir_status" ;; esac; fi; '
        f'{unavailable}'
    )


def _windows_hook_command(name: str, event: str, words: str = "") -> str:
    # Codex puts the plugin folder in and gives the text to cmd.exe; it means what the text above
    # means. Only Codex starts it, and the programs learn that from the variable.
    base = '"${CLAUDE_PLUGIN_ROOT}\\bin\\' + f'{name}.exe"'
    unavailable = ""
    if words == " plugin session-start":
        unavailable = (
            f'(if not "%MIR_NATIVE_HOOKS%"=="0" echo [mir] {base} does not start: in this session '
            "the guard, the handoff and the project hooks are off. Tell the user; the plugin has to "
            "be installed again.)& "
        )
    elif name == "handoff-packet" and event in {"PreToolUse", "Stop"}:
        unavailable = (
            f">&2 echo mir-lifecycle-hooks: native {name} unavailable for {event}& "
        )
    return (
        'set "MIR_HOOK_CLIENT=codex"& '
        f'(if not "%MIR_NATIVE_HOOKS%"=="0" if exist {base} '
        f"({base} --mir-warmup <nul >nul 2>&1 && ({base}{words}& (if not errorlevel 64 exit)& "
        "(if errorlevel 128 exit)& (if errorlevel 65 if not errorlevel 126 exit))))& "
        f"{unavailable}exit 0"
    )


def _project_hook(event: str, timeout: int) -> dict[str, str | int]:
    executable = '"${CLAUDE_PLUGIN_ROOT}/bin/project-hooks"'
    command = _native_hook_command("project-hooks", event).replace(
        f"exec {executable} )", f"exec {executable} plugin {event} )"
    )
    if event == "session-start":
        # Each client shows this output to the session, so it says that the plugin is off.
        command = command.removesuffix("exit 0") + (
            '[ "${MIR_NATIVE_HOOKS:-1}" = 0 ] || echo "[mir] ${CLAUDE_PLUGIN_ROOT}/bin/'
            "project-hooks does not start: in this session the guard, the handoff and the "
            "project hooks are off. Tell the user; the plugin has to be installed again."
            '"; exit 0'
        )
    return {
        "type": "command",
        "command": command,
        "commandWindows": _windows_hook_command("project-hooks", event, f" plugin {event}"),
        "timeout": timeout,
    }


_HOOKS_SCHEMA = {
    "hooks": {
        "SessionStart": [
            {
                "hooks": [
                    {
                        "type": "command",
                        "command": _native_hook_command(
                            "runtime-continuity", "SessionStart"
                        ),
                        "commandWindows": _windows_hook_command(
                            "runtime-continuity", "SessionStart"
                        ),
                        "timeout": 2,
                    },
                    _project_hook("session-start", 30),
                ]
            },
            {"matcher": "^compact$", "hooks": [_project_hook("compact-resume", 30)]},
        ],
        "UserPromptSubmit": [
            {
                "hooks": [
                    {
                        "type": "command",
                        "command": _native_hook_command(
                            "handoff-packet", "UserPromptSubmit"
                        ),
                        "commandWindows": _windows_hook_command(
                            "handoff-packet", "UserPromptSubmit"
                        ),
                        "timeout": 8,
                    },
                    _project_hook("prompt-submit", 30),
                ]
            }
        ],
        "PreToolUse": [
            {
                "hooks": [
                    {
                        "type": "command",
                        "command": _native_hook_command(
                            "handoff-packet", "PreToolUse"
                        ),
                        "commandWindows": _windows_hook_command(
                            "handoff-packet", "PreToolUse"
                        ),
                        "timeout": 8,
                    },
                    {
                        "type": "command",
                        # The guard supervisor; a plain exit 0 fallback keeps it silent.
                        "command": _native_hook_command("guard-launcher", "guard").replace(
                            'exec "${CLAUDE_PLUGIN_ROOT}/bin/guard-launcher" )',
                            'exec "${CLAUDE_PLUGIN_ROOT}/bin/guard-launcher" PreToolUse )',
                        ),
                        "commandWindows": _windows_hook_command(
                            "guard-launcher", "PreToolUse", " PreToolUse"
                        ),
                        "timeout": 8,
                        # Codex refuses a tool call when it cannot run the guard.
                        "onFailure": "block",
                    },
                ]
            },
            {"matcher": "^(Bash|PowerShell)$", "hooks": [_project_hook("pre-merge-gate", 90)]},
        ],
        "Stop": [
            {
                "hooks": [
                    {
                        "type": "command",
                        "command": _native_hook_command(
                            "handoff-packet", "Stop"
                        ),
                        "commandWindows": _windows_hook_command(
                            "handoff-packet", "Stop"
                        ),
                        "timeout": 8,
                    },
                    _project_hook("stop-audit", 30),
                    _project_hook("closing-check", 30),
                ]
            }
        ],
        "PreCompact": [{"hooks": [_project_hook("pre-compact", 60)]}],
        "PostCompact": [{"hooks": [_project_hook("post-compact", 60)]}],
        "SessionEnd": [{"hooks": [_project_hook("session-end", 3)]}],
        "StopFailure": [{"hooks": [_project_hook("stop-failure-audit", 30)]}],
        "PostToolUse": [
            {
                "matcher": "^(Bash|PowerShell|apply_patch|Edit|Write)$",
                "hooks": [
                    _project_hook("post-edit-check", 30),
                    _project_hook("post-edit-memory-sync", 30),
                ],
            }
        ],
    }
}
_ACTIVE_PACKAGE_CREDENTIAL_PATTERNS = (
    re.compile(rb"https?://[^\s/@]+@", re.IGNORECASE),
    re.compile(rb"-----BEGIN [A-Z ]*PRIVATE KEY-----"),
    re.compile(rb"\bsk-(?:proj-)?[A-Za-z0-9_-]{20,}\b"),
    re.compile(rb"\b(?:ghp|gho|ghu|ghs|ghr|github_pat)_[A-Za-z0-9_]{20,}\b"),
    re.compile(rb"\bAKIA[0-9A-Z]{16}\b"),
    re.compile(rb"\bBearer\s+[A-Za-z0-9._~+/-]{20,}\b", re.IGNORECASE),
)
_MARKETPLACE_PATHS = (
    ".claude-plugin/marketplace.json",
    ".agents/plugins/marketplace.json",
)
_CLAUDE_MARKETPLACE_KEYS = {"$schema", "name", "description", "owner", "plugins"}
_CLAUDE_MARKETPLACE_PLUGIN_KEYS = {
    "name",
    "source",
    "description",
    "version",
    "author",
    "category",
}
_CODEX_MARKETPLACE_KEYS = {"name", "interface", "plugins"}
_CODEX_MARKETPLACE_PLUGIN_KEYS = {"name", "source", "policy", "category"}
_PLUGIN_VERSION = re.compile(r"^[A-Za-z0-9][A-Za-z0-9._-]*$")
_SESSION_ID = re.compile(r"^[A-Za-z0-9][A-Za-z0-9._:-]{0,255}$")
_CONSUMER_BINDING = re.compile(r"^[0-9a-f]{64}$")
_WINDOWS_NAME = re.compile(
    r'(?!(?:con|prn|aux|nul|com[1-9]|lpt[1-9])(?:\.|$))[^<>:"|?*\0-\x1f]*[^<>:"|?*\0-\x1f .]', re.I
)
_RUNTIMES = ("claude-code", "codex-cli-desktop")
# Active package kinds whose digest approval only the consumer-owned config can supply.
_CONSUMER_ACKNOWLEDGED_KINDS = frozenset({"mcp-stdio", "skills-hooks"})
_DERIVATIVE_STATIC_PATHS = (
    "AGENTS.md",
    ".agents/skills",
    ".claude/hooks/lib",
    ".claude/settings.json",
    ".codex/agents",
    ".codex/config.toml",
    ".codex/hooks.json",
    ".codex/hooks/lib",
    ".codex/README.md",
    ".codex-sync/manifest.json",
    ".codex-sync/staging/.agents/skills",
)
_DERIVATIVE_SOURCE_ROOTS = ("scripts", "src", "starter", "tests", "tools")
_SESSION_ENV = {
    "claude-code": ("CLAUDE_SESSION_ID", "CLAUDE_CODE_SESSION_ID"),
    "codex-cli-desktop": ("CODEX_THREAD_ID", "CODEX_SESSION_ID"),
}


class CapabilityError(RuntimeError):
    """Capability state is unsafe, divergent, or unavailable."""

    def __init__(self, *args: object, reason: str | None = None, member: str | None = None) -> None:
        super().__init__(*args)
        self.reason = reason
        self.member = member


Run = Callable[..., subprocess.CompletedProcess[str]]
Which = Callable[[str], str | None]


def _run_process(args: Sequence[str], **kwargs: object) -> subprocess.CompletedProcess[str]:
    return subprocess.run(args, **kwargs)  # noqa: S603 - fixed executable and argv-only calls


def _git_environment() -> dict[str, str]:
    environment = os.environ.copy()
    environment.update(
        {
            "GIT_CONFIG_NOSYSTEM": "1",
            "GIT_CONFIG_GLOBAL": os.devnull,
            "GIT_TERMINAL_PROMPT": "0",
            "GIT_OPTIONAL_LOCKS": "0",
        }
    )
    return environment


class GitClient:
    """Minimal git transport with no shell, prompts, hooks, or broad checkout."""

    def __init__(self, runner: Run = _run_process) -> None:
        self._runner = runner

    def _run(self, args: Sequence[str], *, cwd: Path | None = None) -> str:
        completed = self._runner(
            list(args),
            cwd=cwd,
            env=_git_environment(),
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            check=False,
        )
        if completed.returncode != 0:
            detail = completed.stderr.strip() or completed.stdout.strip() or "git failed"
            raise CapabilityError(detail)
        return completed.stdout

    def _local_copy(self, url: str) -> str | None:
        """The machine's own repository for this address."""
        try:
            copy = local_copy(url)
        except ValueError as exc:
            raise CapabilityError(str(exc)) from exc
        return None if copy is None else str(copy)

    def resolve(self, url: str, ref: str) -> str:
        output = self._run(
            [
                "git",
                "ls-remote",
                "--exit-code",
                self._local_copy(url) or url,
                f"refs/heads/{ref}",
                f"refs/tags/{ref}",
                f"refs/tags/{ref}^{{}}",
            ]
        )
        candidates: list[tuple[str, str]] = []
        for line in output.splitlines():
            fields = line.split()
            if len(fields) == 2 and _SHA.fullmatch(fields[0]):
                candidates.append((fields[1], fields[0]))
        if not candidates:
            raise CapabilityError(f"source ref not found: {ref}")
        peeled = [sha for name, sha in candidates if name.endswith("^{}")]
        return peeled[0] if peeled else candidates[0][1]

    def export(
        self,
        url: str,
        ref: str,
        commit: str,
        paths: Sequence[str],
        destination: Path,
    ) -> None:
        destination.mkdir(parents=True, exist_ok=False)
        self._run(["git", "init", "--quiet"], cwd=destination)
        self._run(["git", "remote", "add", "origin", url], cwd=destination)
        copy_of_url = self._local_copy(url)
        fetch = [
            "git",
            "-c",
            f"protocol.file.allow={'never' if copy_of_url is None else 'always'}",
            "fetch",
            "--quiet",
            "--depth=1",
            copy_of_url or "origin",
        ]
        try:
            self._run([*fetch, commit], cwd=destination)
        except CapabilityError:
            self._run([*fetch, ref], cwd=destination)
        fetched = self._run(["git", "rev-parse", "FETCH_HEAD^{commit}"], cwd=destination).strip()
        if fetched != commit:
            raise CapabilityError(
                f"fetched commit {fetched!r} does not match required commit {commit!r}"
            )
        gitmodules = self._run(
            ["git", "ls-tree", "--name-only", commit, "--", ".gitmodules"],
            cwd=destination,
        )
        if gitmodules.strip():
            raise CapabilityError("capability source contains a submodule declaration")
        listing = self._run(
            ["git", "ls-tree", "-z", "-r", "-t", commit, "--", *paths], cwd=destination
        )
        found_paths: set[str] = set()
        for line in listing.split("\0"):
            metadata, separator, raw_path = line.partition("\t")
            if not separator:
                continue
            mode = metadata.split(" ", 1)[0]
            if mode in {"120000", "160000"}:
                raise CapabilityError(f"remote symlink or submodule rejected: {raw_path}")
            if mode == "100755":
                raise CapabilityError(f"remote executable content rejected: {raw_path}")
            found_paths.add(raw_path)
        paths = [path for path in paths if path != ".mir/capability-lock.json"
                 or path in found_paths]
        for required in paths:
            prefix = f"{required}/"
            if required not in found_paths and not any(
                path.startswith(prefix) for path in found_paths
            ):
                raise CapabilityError(f"required capability path is missing: {required}")
        self._run(
            [
                "git",
                "-c",
                f"core.hooksPath={os.devnull}",
                "checkout",
                "--quiet",
                commit,
                "--",
                *paths,
            ],
            cwd=destination,
        )
        _rmtree(destination / ".git")


def _rmtree(path: Path) -> None:
    """Remove a tree; Git for Windows marks object files read-only, so clear that first."""

    def clear_read_only(
        function: Callable[..., object], failed: str, _error: BaseException
    ) -> None:
        # Retry a failed delete only, and never through a link: chmod follows links,
        # and a link's target may lie outside the tree.
        if (
            function not in (os.unlink, os.rmdir)
            or os.path.islink(failed)
            or os.path.isjunction(failed)
        ):
            raise _error
        os.chmod(failed, stat.S_IWRITE)
        function(failed)

    shutil.rmtree(path, onexc=clear_read_only)


def default_capability_home() -> Path:
    override = os.environ.get("MIR_CAPABILITY_HOME")
    if override:
        return Path(override).expanduser()
    if os.name == "nt":
        base = Path(os.environ.get("LOCALAPPDATA", Path.home() / "AppData" / "Local"))
        return base / "Mir" / "capabilities"
    if sys_platform() == "darwin":
        return Path.home() / "Library" / "Caches" / "mir" / "capabilities"
    return Path(os.environ.get("XDG_CACHE_HOME", Path.home() / ".cache")) / "mir" / "capabilities"


def sys_platform() -> str:
    """Small seam for platform-specific cache tests."""
    import sys

    return sys.platform


def _resolved_account_home(account_home: Path | None) -> Path | None:
    if os.name != "posix":
        return None
    import pwd

    try:
        if account_home is None:
            account_home = Path(pwd.getpwuid(os.getuid()).pw_dir)
        return account_home.resolve()
    except (KeyError, OSError, RuntimeError):
        return None


def _validate_account_pointer(payload: bytes) -> Path:
    path = payload[:-1]
    if (
        not payload.endswith(b"\n")
        or len(path) > _MAX_POINTER_PATH_BYTES
        or not path.startswith(b"/")
        or any(byte < 32 or byte == 127 for byte in path)
        or any(part in {b"", b".", b".."} for part in path[1:].split(b"/"))
    ):
        raise ValueError("invalid account pointer path")
    return Path(os.fsdecode(path))


@contextmanager
def _account_pointer_parent(account_home: Path, *, create: bool = False) -> Iterator[int]:
    flags = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW
    parent = os.open(account_home, flags)
    try:
        for component in _ACCOUNT_POINTER.parts[:-1]:
            if create:
                try:
                    os.mkdir(component, mode=0o700, dir_fd=parent)
                except FileExistsError:
                    pass
            child = os.open(component, flags, dir_fd=parent)
            os.close(parent)
            parent = child
        if os.fstat(parent).st_uid != os.getuid():
            raise PermissionError("pointer parent belongs to another user")
        yield parent
    finally:
        os.close(parent)


def _read_pointer_bytes(parent: int) -> bytes | None:
    try:
        descriptor = os.open(
            _ACCOUNT_POINTER.name, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK, dir_fd=parent
        )
    except FileNotFoundError:
        return None
    with os.fdopen(descriptor, "rb") as stream:
        metadata = os.fstat(stream.fileno())
        if not stat.S_ISREG(metadata.st_mode) or metadata.st_uid != os.getuid():
            raise PermissionError("pointer is not an account-owned regular file")
        return stream.read(_MAX_POINTER_PATH_BYTES + 2)


def _replace_account_pointer(parent: int, payload: bytes) -> None:
    name = _ACCOUNT_POINTER.name
    temporary = f".{name}.{secrets.token_hex(8)}"
    descriptor = os.open(
        temporary, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600, dir_fd=parent
    )
    try:
        with os.fdopen(descriptor, "wb") as stream:
            os.fchmod(stream.fileno(), 0o600)
            stream.write(payload)
            stream.flush()
            os.fsync(stream.fileno())
        os.replace(temporary, name, src_dir_fd=parent, dst_dir_fd=parent)
    except BaseException:
        try:
            os.unlink(temporary, dir_fd=parent)
        except OSError:
            pass
        raise


def _read_json(path: Path, *, contents: bytes | None = None) -> dict[str, object] | None:
    if contents is None and not path.is_file():
        return None
    try:
        value = json.loads(
            path.read_text(encoding="utf-8") if contents is None else contents.decode("utf-8")
        )
    except (OSError, json.JSONDecodeError) as exc:
        raise CapabilityError(f"invalid JSON state file: {path}") from exc
    if not isinstance(value, dict):
        raise CapabilityError(f"JSON state file must contain an object: {path}")
    return value


def _decode_generation_record(payload: bytes, *, owner: bool = False) -> dict[str, object]:
    def unique(pairs):
        result = dict(pairs)
        if len(result) != len(pairs):
            raise ValueError("duplicate generation field")
        return result

    def reject_constant(value):
        raise ValueError(f"invalid JSON constant {value}")

    def valid(value, rule):
        if not isinstance(rule, dict):
            return type(value) is rule if isinstance(rule, type) else rule(value)
        return (
            isinstance(value, dict)
            and value.keys() == rule.keys()
            and all(valid(value[key], check) for key, check in rule.items())
        )

    def hex_value(value, length=32):
        return isinstance(value, str) and re.fullmatch(rf"[0-9a-f]{{{length}}}", value) is not None

    def digest(value):
        return value is None or hex_value(value, 64)

    if len(payload) > _GENERATION_LIMIT:
        raise ValueError("generation record is too large")
    record = json.loads(
        payload.decode("utf-8"), object_pairs_hook=unique, parse_constant=reject_constant
    )
    identity = {"device": int, "inode": int}
    holder = {"pid": lambda v: type(v) is int and v > 0, "instance_id": hex_value}
    schema = {"schema_version": lambda v: type(v) is int and v == 1, "home": identity}
    if owner:
        schema.update(guard=identity, owner=holder, stable_confirmed=bool)
    elif isinstance(record, dict) and record.get("phase") in ("busy", "interrupted"):
        schema.update(
            phase=str, epoch=hex_value, prior_epoch=hex_value, guard=identity, owner=holder
        )
    else:
        pins = dict.fromkeys(("receipt_sha256", "registry_sha256", "ledger_sha256"), digest)
        pins["active"] = lambda v: v is None or valid(v, identity)
        schema.update(phase=lambda v: v == "stable", epoch=hex_value, pins=pins)
    if not valid(record, schema):
        raise ValueError("invalid generation record")
    return record


def _generation_supported() -> bool:
    return os.name == "posix" and os.open in os.supports_dir_fd


_PEER_DETACH_DIR_FD = os.open in os.supports_dir_fd  # Read once, from the platform's own os.open.


def _peer_detach_supported() -> bool:
    return os.name == "posix" and _PEER_DETACH_DIR_FD


def _read_generation(parent: int, home: tuple[int, int], *, owner: bool = False) -> dict | None:
    def fingerprint(info):
        return info.st_dev, info.st_ino, info.st_mode, info.st_uid, info.st_nlink, info.st_ctime_ns

    leaf = _GENERATION_LEAVES[owner]
    try:
        try:
            fd = os.open(leaf, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK, dir_fd=parent)
        except FileNotFoundError:
            return None
        with contextlib.ExitStack() as opened:
            _converted_lock_teardown(opened, "generation", lambda: leaf)(os.close, fd)
            before = os.fstat(fd)
            if before.st_mode != (stat.S_IFREG | 0o600) or before.st_uid != os.getuid():
                raise ValueError("unsafe generation leaf")
            payload = os.read(fd, _GENERATION_LIMIT + 1)
            named = os.stat(leaf, dir_fd=parent, follow_symlinks=False)
            if (
                before.st_nlink != 1
                or len(payload) != before.st_size
                or not (fingerprint(before) == fingerprint(os.fstat(fd)) == fingerprint(named))
            ):
                raise ValueError("generation leaf changed during read")
        record = _decode_generation_record(payload, owner=owner)
        if record["home"] != {"device": home[0], "inode": home[1]}:
            raise ValueError("generation home identity differs")
        return record
    except (OSError, ValueError, RecursionError) as exc:
        member = "generation-owner" if owner else "generation"
        raise CapabilityError(
            "cannot read generation record", reason="invalid", member=member
        ) from exc


def _replace_generation(parent, home, record, *, expected, recheck, owner=False):
    """Return 'landed' after verification, or raise with the publication disposition."""
    member = "generation-owner" if owner else "generation"
    fd = identity = None
    publication = "not-attempted"
    try:
        name = _GENERATION_LEAVES[owner]
        temporary = f"{name}.{secrets.token_hex(16)}.tmp"
        payload = json.dumps(record, sort_keys=True, separators=(",", ":")).encode()
        decoded = _decode_generation_record(payload, owner=owner)
        if decoded["home"] != {"device": home[0], "inode": home[1]}:
            raise ValueError("generation record has the wrong home")
        fd = os.open(temporary, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600, dir_fd=parent)
        info = os.fstat(fd)
        identity = info.st_dev, info.st_ino
        os.fchmod(fd, 0o600)
        if os.write(fd, payload) != len(payload):
            raise OSError("short generation write")
        os.fsync(fd)
        previous = _read_generation(parent, home, owner=owner)
        recheck()
        if json.dumps(previous, sort_keys=True) != json.dumps(expected, sort_keys=True):
            raise CapabilityError("predecessor changed", reason="mismatch", member=member)
        if _converted_entry_identity(parent, temporary) != identity:
            raise ValueError("generation temporary changed")
        publication = "uncertain"
        os.replace(temporary, name, src_dir_fd=parent, dst_dir_fd=parent)
        published_fd, fd = fd, None
        os.close(published_fd)
        os.fsync(parent)
        if _read_generation(parent, home, owner=owner) != record:
            raise ValueError("generation readback differs")
        recheck()
        return "landed"
    except BaseException as exc:
        error = exc
        if isinstance(exc, Exception) and not isinstance(exc, CapabilityError):
            error = CapabilityError("unsafe generation write", reason="invalid", member=member)
        error.publication = publication
        if fd is not None:
            try:
                with contextlib.ExitStack() as closing:
                    closing.callback(os.close, fd)
                    if identity is None:
                        info = os.fstat(fd)
                        identity = info.st_dev, info.st_ino
                    if _converted_entry_identity(parent, temporary) == identity:
                        os.unlink(temporary, dir_fd=parent)
            except BaseException as cleanup:
                with contextlib.suppress(BaseException):
                    error.add_note(f"generation temporary may remain: {cleanup}")
        if error is exc:
            raise
        raise error from exc


def _configured_provider_home(codex_home: Path, source_url: str) -> Path | None:
    """Recover a verified external provider root from persistent Codex state."""
    config_path = codex_home / "config.toml"
    if not config_path.is_file():
        return None
    try:
        config = tomllib.loads(config_path.read_text(encoding="utf-8"))
    except (OSError, tomllib.TOMLDecodeError):
        return None
    marketplaces = config.get("marketplaces")
    marketplace = marketplaces.get("mir-yoke") if isinstance(marketplaces, dict) else None
    if not isinstance(marketplace, dict) or marketplace.get("source_type") != "local":
        return None
    raw_source = marketplace.get("source")
    if not isinstance(raw_source, str):
        return None
    source = _codex_source_path(raw_source)
    if source.name != "active" or source.is_symlink() or not source.is_dir():
        return None
    receipt = _read_json(source.parent / "active.json")
    if receipt is None or receipt.get("source_url") != source_url:
        return None
    materialized_root = receipt.get("materialized_root")
    if not isinstance(materialized_root, str):
        return None
    if _codex_source_path(materialized_root) != source:
        return None
    return source.parent


def _strip_verbatim_prefix(source: str) -> str:
    """Drop the extended-length prefix Codex for Windows writes on local marketplace paths."""
    if source.startswith("\\\\?\\UNC\\"):
        return "\\\\" + source[len("\\\\?\\UNC\\"):]
    if source.startswith("\\\\?\\"):
        return source[len("\\\\?\\"):]
    return source


def _codex_source_path(source: str) -> Path:
    return Path(_strip_verbatim_prefix(source)).expanduser().resolve()


def _codex_provider_home(codex_home: Path, *, named: bool = False) -> Path | None:
    """Locate a real active provider (or, if named, the home the record names) before config."""
    config_path = codex_home / "config.toml"
    if not config_path.is_file():
        return None
    try:
        config = tomllib.loads(config_path.read_text(encoding="utf-8"))
    except (OSError, tomllib.TOMLDecodeError):
        return None
    marketplaces = config.get("marketplaces")
    marketplace = marketplaces.get("mir-yoke") if isinstance(marketplaces, dict) else None
    if not isinstance(marketplace, dict) or marketplace.get("source_type") != "local":
        return None
    raw_source = marketplace.get("source")
    if not isinstance(raw_source, str):
        return None
    source = _codex_source_path(raw_source)
    if source.name != "active" or not named and (source.is_symlink() or not source.is_dir()):
        return None
    return source.parent


def _home_publishing(path: Path) -> str | None:
    """Return 'busy' or 'interrupted' while a guarded writer may be publishing the home."""
    if not _generation_supported():
        return None
    try:
        fd = os.open(path, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    except OSError:
        return None
    try:
        info = os.fstat(fd)
        with contextlib.suppress(CapabilityError):
            marker = _read_generation(fd, (info.st_dev, info.st_ino))
            if marker is not None and marker["phase"] != "stable":
                return marker["phase"]
        os.stat(".apply.lock", dir_fd=fd, follow_symlinks=False)
        return "busy"
    except OSError:
        return None
    finally:
        os.close(fd)


def _atomic_write_json(path: Path, payload: dict[str, object]) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    descriptor, raw_temp = tempfile.mkstemp(prefix=f".{path.name}.", dir=path.parent)
    temp_path = Path(raw_temp)
    try:
        with os.fdopen(descriptor, "w", encoding="utf-8", newline="\n") as stream:
            json.dump(payload, stream, indent=2, sort_keys=True)
            stream.write("\n")
            stream.flush()
            os.fsync(stream.fileno())
        make_private(temp_path)
        os.replace(temp_path, path)
    finally:
        temp_path.unlink(missing_ok=True)


def _atomic_write_bytes(
    path: Path, payload: bytes, *, private: bool = False, mode: int | None = None
) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    descriptor, raw_temp = tempfile.mkstemp(prefix=f".{path.name}.", dir=path.parent)
    temp_path = Path(raw_temp)
    try:
        with os.fdopen(descriptor, "wb") as stream:
            stream.write(payload)
            stream.flush()
            if mode is not None:
                os.fchmod(stream.fileno(), mode)
                if stat.S_IMODE(os.fstat(stream.fileno()).st_mode) != mode:
                    raise OSError(f"mode {mode:o} was not applied to {path}")
            os.fsync(stream.fileno())
        if private:
            make_private(temp_path)
        os.replace(temp_path, path)
    finally:
        temp_path.unlink(missing_ok=True)


def _tree_digest(root: Path) -> str:
    if root.is_symlink() or not root.is_dir():
        raise CapabilityError(f"capability tree is not a real directory: {root}")
    digest = hashlib.sha256()
    for path in sorted(root.rglob("*"), key=lambda p: p.relative_to(root).parts):
        if path.is_symlink():
            raise CapabilityError(f"capability tree contains a symlink: {path}")
        is_file = path.is_file()
        if is_file and path.stat().st_mode & 0o111:
            raise CapabilityError(f"capability tree contains executable content: {path}")
        relative_path = path.relative_to(root)
        if _is_transient(relative_path):
            continue
        digest.update(relative_path.as_posix().encode())
        digest.update(b"\0")
        if is_file:
            digest.update(path.read_bytes())
        digest.update(b"\0")
    return digest.hexdigest()


# Git for Windows Bash at its default location; `bash` on a Windows PATH is usually WSL's launcher.
_WINDOWS_BASH = r"C:\Program Files\Git\bin\bash.exe"


def _legacy_tree_digest(root: Path) -> str:
    """Digest a provider tree as 0.8.0 did: native path order, so case-insensitive on Windows."""
    digest = hashlib.sha256()
    for path in sorted(root.rglob("*")):
        digest.update(path.relative_to(root).as_posix().encode())
        digest.update(b"\0")
        if path.is_file():
            digest.update(path.read_bytes())
        digest.update(b"\0")
    return digest.hexdigest()


def _file_digest(path: Path) -> str:
    if path.is_symlink() or not path.is_file():
        raise CapabilityError(f"capability file is missing or linked: {path}")
    return hashlib.sha256(path.read_bytes()).hexdigest()


def _reject_active_package_credentials(plugin_root: Path) -> None:
    for path in plugin_root.rglob("*"):
        if path.is_symlink() or not path.is_file():
            continue
        payload = path.read_bytes()
        if any(pattern.search(payload) for pattern in _ACTIVE_PACKAGE_CREDENTIAL_PATTERNS):
            raise CapabilityError(
                f"credential-bearing content rejected in active package: {path.name}"
            )


def _directory_identity(path: Path) -> tuple[int, int] | None:
    try:
        metadata = path.lstat()
    except OSError:
        return None
    if stat.S_ISLNK(metadata.st_mode) or not stat.S_ISDIR(metadata.st_mode):
        return None
    return metadata.st_dev, metadata.st_ino


def _legacy_lock_identity(path: Path) -> tuple[int, int] | None:
    try:
        info = path.lstat()
    except FileNotFoundError:
        return None
    except OSError as exc:
        raise CapabilityError(
            "unsafe generation guard", reason="invalid", member="generation-home"
        ) from exc
    if stat.S_ISDIR(info.st_mode):
        return info.st_dev, info.st_ino
    return None


def _validate_plugin(plugin_root: Path, expected_name: str, *, package_kind: str) -> str:
    if package_kind == "mcp-stdio":
        if expected_name != MCP_NAME:
            raise CapabilityError("mcp-stdio admits only mir-mcp")
        try:
            validate_mcp_package(plugin_root)
        except (ValueError, OSError) as exc:
            raise CapabilityError(str(exc)) from exc
        _reject_active_package_credentials(plugin_root)
        return _tree_digest(plugin_root)
    if package_kind == "skills":
        expected_entries = _SKILL_PLUGIN_ROOT_ENTRIES
        manifest_keys = {
            "claude": _CLAUDE_SKILL_MANIFEST_KEYS,
            "codex": _CODEX_SKILL_MANIFEST_KEYS,
        }
    elif package_kind == "skills-hooks":
        expected_entries = _HOOK_PLUGIN_ROOT_ENTRIES
        manifest_keys = {
            "claude": _CLAUDE_HOOK_MANIFEST_KEYS,
            "codex": _CODEX_HOOK_MANIFEST_KEYS,
        }
    else:
        raise CapabilityError(f"unsupported plugin package_kind: {package_kind}")
    entries = {path.name for path in plugin_root.iterdir()}
    if entries != expected_entries:
        extra = ", ".join(sorted(entries - expected_entries)) or "none"
        raise CapabilityError(f"plugin root content rejected in {expected_name}: {extra}")
    if package_kind == "skills-hooks":
        for runtime in ("claude", "codex"):
            manifest_entries = {
                path.name for path in (plugin_root / f".{runtime}-plugin").iterdir()
            }
            if manifest_entries != {"plugin.json"}:
                raise CapabilityError(
                    f"shared hook manifest content rejected in {expected_name}.{runtime}"
                )
    manifests: list[dict[str, object]] = []
    for runtime in ("claude", "codex"):
        manifest_path = plugin_root / f".{runtime}-plugin" / "plugin.json"
        payload = _read_json(manifest_path)
        if payload is None or payload.get("name") != expected_name:
            raise CapabilityError(f"invalid {runtime} manifest for {expected_name}")
        unexpected = set(payload) - manifest_keys[runtime]
        if unexpected:
            joined = ", ".join(sorted(unexpected))
            raise CapabilityError(
                f"remote plugin manifest keys rejected: {expected_name}.{runtime}: {joined}"
            )
        manifests.append(payload)
    if manifests[0].get("version") != manifests[1].get("version"):
        raise CapabilityError(f"dual-runtime manifest version drift for {expected_name}")
    version = manifests[0].get("version")
    if not isinstance(version, str) or _PLUGIN_VERSION.fullmatch(version) is None:
        raise CapabilityError(f"unsafe plugin version for {expected_name}")
    if manifests[1].get("skills") != "./skills/":
        raise CapabilityError(f"Codex skills path drift for {expected_name}")
    if package_kind == "skills-hooks":
        hook_entries = {path.name for path in (plugin_root / "hooks").iterdir()}
        if hook_entries != {"hooks.json"}:
            raise CapabilityError(f"shared hook content rejected in {expected_name}")
        if any("hooks" in manifest for manifest in manifests):
            raise CapabilityError(f"shared hook path drift for {expected_name}")
        hooks = _read_json(plugin_root / "hooks" / "hooks.json")
        if hooks != _HOOKS_SCHEMA:
            raise CapabilityError(f"shared hook schema drift for {expected_name}")
        scripts = plugin_root / "skills" / "runtime-continuity" / "scripts"
        if scripts.is_symlink() or (scripts.exists() and any(scripts.iterdir())):
            raise CapabilityError("shared handoff scripts rejected; native handlers only")
    skill_files = list((plugin_root / "skills").glob("*/SKILL.md"))
    if not skill_files:
        raise CapabilityError(f"plugin has no skills: {expected_name}")
    for markdown in plugin_root.rglob("*.md"):
        text = markdown.read_text(encoding="utf-8")
        if "archive/skills/" in text or "memory_gc_runner.py" in text:
            raise CapabilityError(f"plugin references an unavailable resource: {markdown}")
        for target in _MARKDOWN_LINK.findall(text):
            target = target.strip().split("#", 1)[0]
            if not target or "://" in target or target.startswith(("mailto:", "#")):
                continue
            if "\\" in target or PurePosixPath(target).is_absolute():
                raise CapabilityError(f"unsafe plugin link in {markdown}: {target}")
            resolved = (markdown.parent / target).resolve()
            try:
                resolved.relative_to(plugin_root.resolve())
            except ValueError as exc:
                raise CapabilityError(
                    f"plugin link escapes its root: {markdown}: {target}"
                ) from exc
            if not resolved.exists():
                raise CapabilityError(f"plugin link target is missing: {markdown}: {target}")
    if package_kind == "skills-hooks":
        _reject_active_package_credentials(plugin_root)
    return _tree_digest(plugin_root)


def _marketplace_entries(payload: dict[str, object], path: str) -> dict[str, dict[str, object]]:
    raw_entries = payload.get("plugins")
    if not isinstance(raw_entries, list):
        raise CapabilityError(f"marketplace plugins must be an array: {path}")
    entries: dict[str, dict[str, object]] = {}
    for raw_entry in raw_entries:
        if not isinstance(raw_entry, dict) or not isinstance(raw_entry.get("name"), str):
            raise CapabilityError(f"invalid marketplace plugin entry: {path}")
        name = raw_entry["name"]
        if name in entries:
            raise CapabilityError(f"duplicate marketplace plugin entry: {path}: {name}")
        entries[name] = raw_entry
    return entries


def _validate_marketplaces(root: Path, config: CapabilityConfig) -> dict[str, str]:
    claude_path, codex_path = _MARKETPLACE_PATHS
    claude = _read_json(root / claude_path)
    codex = _read_json(root / codex_path)
    if claude is None or codex is None:
        raise CapabilityError("capability marketplaces are missing")
    if claude.get("name") != "mir-yoke" or codex.get("name") != "mir-yoke":
        raise CapabilityError("capability marketplace name drift")
    if set(claude) - _CLAUDE_MARKETPLACE_KEYS:
        raise CapabilityError("Claude marketplace contains unsupported fields")
    if set(codex) - _CODEX_MARKETPLACE_KEYS:
        raise CapabilityError("Codex marketplace contains unsupported fields")
    claude_entries = _marketplace_entries(claude, claude_path)
    codex_entries = _marketplace_entries(codex, codex_path)
    expected_names = set(config.plugins)
    inventory_matches = (
        set(claude_entries) == expected_names and set(codex_entries) == expected_names
        if config.source_schema_version >= 3
        else expected_names <= set(claude_entries) and expected_names <= set(codex_entries)
    )
    if not inventory_matches:
        raise CapabilityError("capability marketplace inventory drift")
    for name, plugin_path in config.plugins.items():
        expected_path = f"./{plugin_path}"
        claude_entry = claude_entries[name]
        codex_entry = codex_entries[name]
        if set(claude_entry) - _CLAUDE_MARKETPLACE_PLUGIN_KEYS:
            raise CapabilityError(f"Claude marketplace plugin fields drift: {name}")
        if set(codex_entry) - _CODEX_MARKETPLACE_PLUGIN_KEYS:
            raise CapabilityError(f"Codex marketplace plugin fields drift: {name}")
        if claude_entry.get("source") != expected_path:
            raise CapabilityError(f"Claude marketplace source drift: {name}")
        if codex_entry.get("source") != {"source": "local", "path": expected_path}:
            raise CapabilityError(f"Codex marketplace source drift: {name}")
        if codex_entry.get("policy") != {
            "installation": "AVAILABLE",
            "authentication": "ON_INSTALL",
        }:
            raise CapabilityError(f"Codex marketplace policy drift: {name}")
        manifest = _read_json(root / plugin_path / ".claude-plugin" / "plugin.json")
        if manifest is None or claude_entry.get("version") != manifest.get("version"):
            raise CapabilityError(f"Claude marketplace version drift: {name}")
    return {path: _file_digest(root / path) for path in _MARKETPLACE_PATHS}


def _consumer_key(project_root: Path) -> str:
    return os.path.normcase(str(project_root.resolve()))


def _skill_names(checkout: Path, config: CapabilityConfig, plugins: Sequence[str]) -> set[str]:
    names: set[str] = set()
    for plugin in plugins:
        root = checkout / config.plugins[plugin] / "skills"
        names.update(path.parent.name for path in root.glob("*/SKILL.md"))
    return names


def _standalone_collisions(skill_names: set[str], project_root: Path, user_home: Path) -> list[str]:
    roots = (
        user_home / ".claude" / "skills",
        user_home / ".agents" / "skills",
        project_root / ".claude" / "skills",
        project_root / ".agents" / "skills",
    )
    collisions: list[str] = []
    for root in roots:
        for name in sorted(skill_names):
            candidate = root / name
            if candidate.exists() or candidate.is_symlink():
                collisions.append(str(candidate))
    return collisions


def cloud_sync_reason(path: Path) -> str | None:
    """Identify cloud storage from a resolved root without reading consumer state."""
    parts = tuple(part.casefold() for part in path.parts)
    if len(parts) >= 5 and parts[:2] == ("/", "users") and parts[3] == "library":
        if parts[4] == "cloudstorage":
            return "macOS CloudStorage"
        if parts[4] == "mobile documents":
            return "iCloud Drive"
    cloud_attributes = 0x80000 | 0x100000 | 0x40000 | 0x400000 | 0x1000
    for component in (path, *path.parents):
        attributes = getattr(os.stat(component, follow_symlinks=False), "st_file_attributes", 0)
        if attributes & cloud_attributes:
            return "Windows cloud files"
    return None


def _recovery_directory(path: Path) -> tuple[int, int] | None:
    try:
        info = path.lstat()
    except FileNotFoundError:
        return None
    if not stat.S_ISDIR(info.st_mode):
        raise CapabilityError(f"unsafe recovery directory: {path}")
    return info.st_dev, info.st_ino


def _recovery_file(
    path: Path,
    *,
    parent: int | None = None,
    stream_for: Callable[..., contextlib.AbstractContextManager[typing.BinaryIO]] | None = None,
) -> tuple[bytes, int] | None:
    try:
        fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK, dir_fd=parent)
    except FileNotFoundError:
        return None
    with (stream_for or os.fdopen)(fd, "rb") as stream:
        mode = os.fstat(stream.fileno()).st_mode
        if not stat.S_ISREG(mode):
            raise CapabilityError(f"unsafe recovery file: {path}")
        return stream.read(), stat.S_IMODE(mode)


def _converted_lock_teardown(stack, member, describe):
    def add_note(error, exc):
        try:
            error.add_note(f"{member} teardown failed: {exc}; {describe()}")
        except BaseException:
            with contextlib.suppress(BaseException):
                error.add_note("lock teardown failed")

    def register(action, *args):
        @stack.push
        def cleanup(_kind, first, _trace):
            try:
                action(*args)
            except BaseException as exc:
                if first is None:
                    add_note(exc, exc)
                    raise
                add_note(first, exc)

    return register


@dataclass
class _GenerationTransition:
    home: tuple[int, int]
    pins: Callable[[], dict]
    parent: int
    guard: int
    check: Callable[[], None]
    marker: dict | None
    owner: dict | None = None
    state: str = "ready"
    failure: BaseException | None = None

    def _check_record(self, *, owner=False):
        fd, expected = (self.guard, self.owner) if owner else (self.parent, self.marker)
        if _read_generation(fd, self.home, owner=owner) != expected:
            raise CapabilityError("record changed", reason="mismatch", member="generation")
        self.check()

    def _publish(self, record, state="keep", *, owner=False):
        self.state = "keep"
        fd, expected = (self.guard, self.owner) if owner else (self.parent, self.marker)
        recheck = self._check_record if owner else lambda: self._check_record(owner=True)
        options = dict(expected=expected, recheck=recheck, owner=owner)
        if _replace_generation(fd, self.home, record, **options) != "landed":
            error = CapabilityError("uncertain write", reason="interrupted", member="generation")
            error.publication = "uncertain"
            raise error
        self.state = state
        return record

    def _advance(self, phase):
        if self.state != "ready":
            raise CapabilityError("already started", reason="interrupted", member="generation")
        base = {key: self.owner[key] for key in ("schema_version", "home", "guard", "owner")}
        prior_epoch = self.marker["epoch"]
        epoch = secrets.token_hex(16)
        while epoch == prior_epoch:
            epoch = secrets.token_hex(16)
        new = dict(base, phase=phase, epoch=epoch, prior_epoch=prior_epoch)
        self.marker = self._publish(new, phase)

    def _generation_begin(self):
        if self.marker is not None:
            self._advance("busy")

    def _generation_finish(self, *, verified: bool, pins: dict | None = None):
        if self.marker is None:
            return
        if self.state != "busy":
            raise CapabilityError("not busy", reason="interrupted", member="generation")
        if verified:
            stable = {key: self.marker[key] for key in ("schema_version", "home", "epoch")}
            self.marker = self._publish(
                dict(stable, phase="stable", pins=self.pins() if pins is None else pins)
            )
            self.owner = self._publish(dict(self.owner, stable_confirmed=True), "done", owner=True)
        else:
            self.marker = self._publish(dict(self.marker, phase="interrupted"))

    def _generation_leave(self, primary: BaseException | None = None):
        if self.marker is None:
            return "release"
        try:
            if self.state == "busy":
                self._generation_finish(verified=False)
            if self.state == "ready" and self.pins() != self.marker["pins"]:
                self._advance("interrupted")
            if self.state in ("ready", "done"):
                self._check_record()
                self._check_record(owner=True)
                os.unlink(_GENERATION_LEAVES[True], dir_fd=self.guard)
                return "release"
        except BaseException as exc:
            if primary is None and not isinstance(exc, Exception):
                raise
            self.failure = exc
        if primary is not None:
            try:
                detail = self.failure or self.marker["phase"]
                primary.add_note(f"generation guard retained: {detail}")
            except BaseException:
                with contextlib.suppress(BaseException):
                    primary.add_note("generation guard retained")
        return "keep"


@contextmanager
def _converted_file_parent(
    parents: Mapping[Path, tuple[int, int] | None],
    path: Path,
    *,
    defer_close: Callable[..., object] | None = None,
) -> Iterator[int]:
    """Open the parent of path without links; a directory named in parents keeps its identity."""
    flags = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW
    with contextlib.ExitStack() as opened:
        defer = defer_close or opened.callback
        fd = os.open(path.anchor, flags)
        defer(os.close, fd)
        for parent in reversed(path.parents[:-1]):
            fd = os.open(parent.name, flags, dir_fd=fd)
            defer(os.close, fd)
            info = os.fstat(fd)
            if parent in parents and (info.st_dev, info.st_ino) != parents[parent]:
                raise CapabilityError(f"recovery parent changed: {parent}")
        yield fd


def _converted_entry_identity(parent: int, name: str) -> tuple[int, int] | None:
    try:
        info = os.stat(name, dir_fd=parent, follow_symlinks=False)
    except FileNotFoundError:
        return None
    return info.st_dev, info.st_ino


def _converted_path_key(path: Path) -> Path:
    return Path(unicodedata.normalize("NFC", str(path)).casefold())


class CapabilityManager:
    """Status, check, sync, and update operations for a project consumer."""

    _generation_expected = False
    _generation_transition: _GenerationTransition | None = None
    _reader_bound = 2.0
    _reader_busy: str | None = None
    _reader_clock = staticmethod(time.monotonic)
    _reader_sleep = staticmethod(time.sleep)

    def __init__(
        self,
        project_root: Path,
        *,
        config_path: Path | None = None,
        capability_home: Path | None = None,
        user_home: Path | None = None,
        account_home: Path | None = None,
        codex_home: Path | None = None,
        git: GitClient | None = None,
        command_runner: Run = _run_process,
        which: Which = shutil.which,
    ) -> None:
        self._init_args = dict(locals())  # A retried reader rebuilds from the same arguments.
        del self._init_args["self"]
        self.project_root = project_root.resolve()
        self._project_root_identity = _directory_identity(self.project_root)
        if self._project_root_identity is None:
            raise CapabilityError("project root is not a real directory")
        if reason := cloud_sync_reason(self.project_root):
            raise CapabilityError(
                f"project root is inside a cloud-synced folder ({reason}); "
                "Mir does not run there. Move the repository to a local folder."
            )
        self.user_home = (user_home or Path.home()).resolve()
        self._account_home = _resolved_account_home(account_home)
        raw_codex_home = os.environ.get("CODEX_HOME")
        configured_codex_home = codex_home or (
            Path(raw_codex_home) if raw_codex_home else self.user_home / ".codex"
        )
        self.codex_home = configured_codex_home.expanduser().resolve()
        self._codex_home_anchor = self.codex_home
        self._codex_home_identity = _directory_identity(self._codex_home_anchor)
        configured_capability_home = capability_home or default_capability_home()
        lookup = capability_home is None and "MIR_CAPABILITY_HOME" not in os.environ
        named = _codex_provider_home(self.codex_home, named=True) if lookup else None
        default_home = configured_capability_home

        def locate(publishing):
            """The base provider lookup; a home still publishing at the bound is never read."""
            codex_provider_candidate, configured_capability_home = None, default_home
            if lookup and not publishing:
                codex_provider_candidate = _codex_provider_home(self.codex_home)
                configured_capability_home = codex_provider_candidate or configured_capability_home
            local_config = self.project_root / "config" / "capability-sources.json"
            provider_config = (
                configured_capability_home / "active" / "config" / "capability-sources.json"
            )
            self._provider_only = False
            if config_path is not None:
                self.config_path = config_path
            elif local_config.exists() or local_config.is_symlink():
                self.config_path = local_config
            elif not publishing and provider_config.is_file() and not provider_config.is_symlink():
                self.config_path = provider_config
                self._provider_only = True
            else:
                bundled_config = Path(files("mir").joinpath("resources/capability-sources.json"))
                self.config_path = (
                    bundled_config
                    if bundled_config.is_file()
                    else Path(__file__).resolve().parents[4] / "config" / "capability-sources.json"
                )
                self._provider_only = True
            self.config = load_capability_config(self.config_path)
            # An approval is host-local consumer state: no capability-sources.json ever carries one.
            self._acknowledgements_path = (
                self.project_root / "config" / "capability-acknowledgements.local.json"
            )
            self._consumer_config_path = self.config_path
            self._enrollment_config = self.config
            self._config_declared_acknowledgements = (
                {} if self._provider_only else self.config.declared_digest_acknowledgements
            )
            self.config = self._with_consumer_acknowledgements(
                self.config,
                load_consumer_acknowledgements(self._acknowledgements_path),
            )
            if lookup and not publishing:
                verified_provider_home = _configured_provider_home(
                    self.codex_home, self.config.source_url
                )
                if codex_provider_candidate is not None and verified_provider_home is None:
                    raise CapabilityError("configured Codex provider is invalid")
                configured_capability_home = verified_provider_home or configured_capability_home
            return configured_capability_home, codex_provider_candidate

        # A home its Codex record names is waited on while a guarded writer publishes it.
        deadline, delay = self._reader_clock() + self._reader_bound, 0.01
        while True:
            publishing = named and _home_publishing(named)
            remaining = deadline - self._reader_clock()
            if publishing == "busy" and remaining > 0:
                self._reader_sleep(min(delay, remaining))
                delay = min(delay * 2, 0.1)
                continue
            try:
                configured_capability_home, candidate = locate(publishing)
            except Exception:
                if publishing or not (named and _home_publishing(named)):
                    raise
                continue
            if publishing or candidate or not (named and _home_publishing(named)):
                break
        configured_capability_home = named if publishing else configured_capability_home
        self.capability_home = configured_capability_home.expanduser().resolve()
        self._capability_home_anchor = self.capability_home
        self._capability_home_identity = _directory_identity(self._capability_home_anchor)
        self.git = git or GitClient()
        self.command_runner = command_runner
        self.which = which
        self.lock_path = self.project_root / ".mir" / "capability-lock.json"
        self.registry_path = self.capability_home / "consumers.json"
        self.consumer_bindings_path = self.capability_home / "consumer-bindings.json"
        self.active_path = self.capability_home / "active"
        self.active_receipt_path = self.capability_home / "active.json"
        if self.capability_home.exists() or self.capability_home.is_symlink():
            self._assert_capability_home_safe(allow_missing=False, adopt=True)
        self._reader_busy = publishing or None

    @property
    def provider_only(self) -> bool:
        return self._provider_only

    def _assert_project_root_identity(self) -> None:
        if _directory_identity(self.project_root) != self._project_root_identity:
            raise CapabilityError("project root identity changed")

    def _codex_home_identity_current(self, *, adopt: bool = False) -> bool:
        identity = _directory_identity(self._codex_home_anchor)
        if identity is None:
            return False
        if self._codex_home_identity is None:
            if adopt:
                self._codex_home_identity = identity
            return adopt
        return identity == self._codex_home_identity

    def _assert_capability_home_safe(
        self,
        *,
        create: bool = False,
        allow_missing: bool = True,
        adopt: bool = False,
    ) -> None:
        """Keep capability state anchored to its initialization-time directory."""
        if self._reader_busy:  # Located while publishing: the home was never verified.
            raise CapabilityError("capability home is busy", reason="busy", member="generation")
        anchor = self._capability_home_anchor
        current = Path(anchor.anchor)
        for component in anchor.parts[1:]:
            current /= component
            try:
                metadata = current.lstat()
            except FileNotFoundError:
                if not create:
                    if allow_missing:
                        return
                    raise CapabilityError("capability home is missing") from None
                anchor.mkdir(parents=True, exist_ok=True)
                return self._assert_capability_home_safe(allow_missing=False, adopt=True)
            except OSError as exc:
                raise CapabilityError("capability home is unsafe") from exc
            if stat.S_ISLNK(metadata.st_mode) or not stat.S_ISDIR(metadata.st_mode):
                raise CapabilityError("capability home is unsafe")
        identity = _directory_identity(anchor)
        if identity is None:
            raise CapabilityError("capability home is unsafe")
        if self._capability_home_identity is None:
            if adopt:
                self._capability_home_identity = identity
            else:
                raise CapabilityError("capability home identity is not established")
        elif identity != self._capability_home_identity:
            raise CapabilityError("capability home identity changed")

    @contextmanager
    def _capability_apply_guard(self) -> Iterator[None]:
        self._assert_capability_home_safe(create=True, allow_missing=False, adopt=True)
        guard = self.capability_home / ".apply.lock"
        try:
            guard.mkdir()
        except FileExistsError as exc:
            raise CapabilityError(f"another capability apply is active: {guard}") from exc
        with contextlib.ExitStack() as cleanup:
            opened = contextlib.ExitStack()
            _converted_lock_teardown(cleanup, "generation-home", lambda: guard)(opened.close)
            failure = owned = check = None
            probe, hook = _generation_supported(), False
            changed = CapabilityError("guard changed", reason="mismatch", member="generation")
            try:
                if probe:
                    owned = _legacy_lock_identity(guard)
                self._assert_capability_home_safe(allow_missing=False)
                hook = self._generation_guard_supported()
                if hook:
                    parent, lock, check = self._legacy_generation_open(opened, guard, owned)
                    self._generation_transition = self._generation_enter(
                        parent, lock, owned, check=check, expect_marker=self._generation_expected
                    )
                yield
            except BaseException as exc:
                failure = exc
                raise
            finally:
                transition = self._generation_transition
                sealed_rollback = (
                    hook
                    and failure is not None
                    and transition is not None
                    and transition.marker is not None
                    and transition.state == "done"
                )
                if not hook or self._generation_guard_release(failure):
                    try:
                        self._assert_capability_home_safe(allow_missing=False)
                    except CapabilityError:
                        pass
                    else:
                        try:
                            if check is not None:
                                check()
                            elif probe and not (owned and _legacy_lock_identity(guard) == owned):
                                raise changed
                        except BaseException as exc:
                            if failure is None:
                                raise
                            with contextlib.suppress(BaseException):
                                failure.add_note(f"generation guard retained: {exc}")
                        else:
                            try:
                                guard.rmdir()
                            except BaseException as exc:
                                if not sealed_rollback:
                                    raise
                                with contextlib.suppress(BaseException):
                                    failure.add_note(f"generation guard retained: {exc}")

    def _legacy_generation_open(self, opened, guard, identity):
        invalid, changed = "unsafe generation guard", "guard changed"
        try:
            parent, recheck = opened.enter_context(self._generation_home_fd())
            lock = os.open(guard.name, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW, dir_fd=parent)
            opened.callback(os.close, lock)
            info = os.fstat(lock)
        except OSError as exc:
            raise CapabilityError(invalid, reason="invalid", member="generation-home") from exc
        if identity != (info.st_dev, info.st_ino):
            raise CapabilityError(changed, reason="mismatch", member="generation")

        def check():
            try:
                home_info, lock_info = os.fstat(parent), os.fstat(lock)
                if (
                    (home_info.st_dev, home_info.st_ino) != self._capability_home_identity
                    or (lock_info.st_dev, lock_info.st_ino) != identity
                    or _converted_entry_identity(parent, guard.name) != identity
                ):
                    raise CapabilityError(changed, reason="mismatch", member="generation")
                recheck()
            except OSError as exc:
                raise CapabilityError(invalid, reason="invalid", member="generation-home") from exc

        return parent, lock, check

    def _generation_guard_supported(self) -> bool:
        supported = _generation_supported()
        if not supported and self._generation_expected:
            raise CapabilityError("unsupported platform", reason="interrupted", member="generation")
        return supported

    def _generation_guard_release(self, primary) -> bool:
        transition, self._generation_transition = self._generation_transition, None
        if transition is None:
            if getattr(primary, "publication", None) == "uncertain":
                primary.add_note("generation guard retained")
                return False
            return True
        if transition._generation_leave(primary) == "release":
            return True
        if primary is None:
            raise CapabilityError(
                "generation guard retained", reason="interrupted", member="generation"
            ) from transition.failure
        return False

    @contextmanager
    def _generation_home_fd(self):
        home, identity = self._capability_home_anchor, self._capability_home_identity
        parents = {home: identity}
        error = CapabilityError("unsafe home", reason="invalid", member="generation-home")

        def open_checked(stack):
            try:
                defer = _converted_lock_teardown(stack, "generation-home", lambda: home)
                fd = stack.enter_context(
                    _converted_file_parent(parents, home / "active", defer_close=defer)
                )
                if _directory_identity(home) != identity or os.fstat(fd).st_uid != os.getuid():
                    raise OSError("generation home is foreign or replaced")
                return fd
            except (CapabilityError, OSError) as exc:
                raise error from exc

        def recheck():
            with contextlib.ExitStack() as opened:
                open_checked(opened)

        with contextlib.ExitStack() as opened:
            yield open_checked(opened), recheck

    def _generation_pins(self):
        def fingerprint(info):
            return info.st_dev, info.st_ino, info.st_mode, info.st_size, info.st_ctime_ns

        def read(path, parent):
            @contextmanager
            def stream_for(fd, mode):
                with contextlib.ExitStack() as opened:
                    defer = _converted_lock_teardown(opened, "generation", lambda: path)
                    defer(os.close, fd)
                    resource = os.fdopen(fd, mode, closefd=False)
                    stream = resource.__enter__()
                    defer(resource.__exit__, None, None, None)
                    before = fingerprint(os.fstat(fd))
                    yield stream
                    after = fingerprint(os.fstat(fd))
                    named = os.stat(path, dir_fd=parent, follow_symlinks=False)
                    if not before == after == fingerprint(named):
                        raise ValueError("generation pin changed during read")

            return _recovery_file(path, parent=parent, stream_for=stream_for)

        with self._generation_home_fd() as (parent, recheck), contextlib.ExitStack() as opened:
            pins = {"active": None}
            try:
                flags = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW
                fd = None
                with contextlib.suppress(FileNotFoundError):
                    fd = os.open(self.active_path.name, flags, dir_fd=parent)
                if fd is not None:
                    defer = _converted_lock_teardown(opened, "generation", lambda: self.active_path)
                    defer(os.close, fd)
                    info = os.fstat(fd)
                    pins["active"] = {"device": info.st_dev, "inode": info.st_ino}
                paths = (self.active_receipt_path, self.registry_path, self.consumer_bindings_path)
                for key, path in zip(("receipt", "registry", "ledger"), paths, strict=True):
                    saved = read(Path(path.name), parent)
                    if saved and (not saved[0] or key == "ledger" and saved[1] != 0o600):
                        raise ValueError("generation pin has invalid bytes or mode")
                    pins[f"{key}_sha256"] = hashlib.sha256(saved[0]).hexdigest() if saved else None
                if fd is not None:
                    named = _converted_entry_identity(parent, self.active_path.name)
                    if named != (info.st_dev, info.st_ino):
                        raise ValueError("active directory changed during capture")
            except (CapabilityError, OSError, ValueError) as exc:
                raise CapabilityError("unsafe pin", reason="invalid", member="generation") from exc
            recheck()
            return pins

    def _generation_observe(self):
        """Return (phase, epoch, pins, guard) read-only; an ordinary failure is 'unobservable'."""
        if not _generation_supported():
            return "unsupported", None, None, None
        guard = None
        try:
            home = self._capability_home_identity
            if home is None:
                try:
                    os.lstat(self._capability_home_anchor)
                except FileNotFoundError:
                    return "absent-home", None, None, None
                raise OSError("capability home appeared after initialization")
            with self._generation_home_fd() as (parent, recheck):
                try:
                    os.stat(".apply.lock", dir_fd=parent, follow_symlinks=False)
                    guard = True
                except FileNotFoundError:
                    guard = False
                marker = _read_generation(parent, home)
                phase = "unmarked" if marker is None else marker["phase"]
                # A busy or interrupted marker decides alone; its pins may be mid-swap.
                pins = self._generation_pins() if phase in ("unmarked", "stable") else None
                recheck()
        except Exception:
            return "unobservable", None, None, guard
        if phase == "stable" and marker["pins"] != pins:
            phase = "drift"
        return phase, None if marker is None else marker["epoch"], pins, guard

    def _generation_read_bytes(self, path: Path, *, sync_parent: bool = False) -> bytes:
        leaf_fd = before = None
        with contextlib.ExitStack() as opened:
            defer = _converted_lock_teardown(opened, "generation", lambda: path)

            @contextmanager
            def stream_for(fd, mode):
                nonlocal leaf_fd, before
                leaf_fd = fd
                defer(os.close, fd)
                stream = os.fdopen(fd, mode, closefd=False)
                defer(stream.close)
                before = os.fstat(fd)
                yield stream
                named = os.stat(path.name, dir_fd=parent, follow_symlinks=False)
                if not os.path.samestat(before, named) or before.st_ctime_ns != named.st_ctime_ns:
                    raise CapabilityError("generation file changed during read")

            if path == self.lock_path:
                self._assert_project_lock_path_safe()
                identity = _directory_identity(path.parent)
                parents = {self.project_root: self._project_root_identity, path.parent: identity}
                directory = _converted_file_parent(parents, path, defer_close=defer)
                parent = opened.enter_context(directory)
            elif path.parent == self._capability_home_anchor:
                parent, recheck = opened.enter_context(self._generation_home_fd())
            else:
                raise CapabilityError("unsafe generation readback path")
            saved = _recovery_file(Path(path.name), parent=parent, stream_for=stream_for)
            if path == self.lock_path:
                if saved is not None and sync_parent:
                    os.fsync(parent)
                self._assert_project_lock_path_safe()
                if _directory_identity(path.parent) != identity:
                    raise CapabilityError("generation lock parent changed")
            else:
                recheck()
            if saved is None:
                raise FileNotFoundError(path)
            if path == self.lock_path:
                named = os.stat(path.name, dir_fd=parent, follow_symlinks=False)
                held = os.fstat(leaf_fd)
                if any(
                    not os.path.samestat(before, info) or before.st_ctime_ns != info.st_ctime_ns
                    for info in (held, named)
                ):
                    raise CapabilityError("generation file changed during read")
            return saved[0]

    def _generation_readback(
        self, path: Path, expected: bytes, *, sync_parent: bool = False
    ) -> bool:
        return self._generation_read_bytes(path, sync_parent=sync_parent) == expected

    def _generation_writer_start(self, transition):
        try:
            caller = self._generation_read_bytes(self.lock_path)
        except Exception as exc:
            error = CapabilityError("lock read failed", reason="interrupted", member="generation")
            raise error from exc
        start = transition.marker["pins"]
        transition._generation_begin()
        return start, caller

    def _generation_writer_finish(
        self, transition, start, receipt, lock, *, registry=None, ledger=None
    ):
        def intended(payload):
            return (json.dumps(payload, indent=2, sort_keys=True) + "\n").encode()

        cause = None
        try:
            receipt_digest = hashlib.sha256(intended(receipt)).hexdigest()
            expected_pins = dict(start, receipt_sha256=receipt_digest)
            if registry is not None:
                expected_pins["registry_sha256"] = hashlib.sha256(intended(registry)).hexdigest()
            if ledger is not None:
                expected_pins["ledger_sha256"] = hashlib.sha256(intended(ledger)).hexdigest()
            finalize = not isinstance(lock, bytes)
            expected_lock = intended(lock) if finalize else lock
            if self._generation_readback(self.lock_path, expected_lock, sync_parent=finalize) and (
                (pins := transition.pins()) == expected_pins
            ):
                transition.check()
                os.fsync(transition.parent)
                transition._generation_finish(verified=True, pins=pins)
                return
        except Exception as exc:
            if transition.state != "busy":
                raise
            cause = exc
        error = CapabilityError("verification failed", reason="interrupted", member="generation")
        try:
            transition._generation_finish(verified=False)
        except BaseException as exc:
            transition.failure = exc
        raise error from cause

    def _generation_enter(self, parent, guard, guard_identity, *, check, expect_marker: bool):
        """Enter with a callback that rechecks the supplied home and guard lease."""
        home = self._capability_home_identity
        prior = _read_generation(parent, home)
        check()
        edge = _GenerationTransition(home, self._generation_pins, parent, guard, check, prior)
        if prior is not None or expect_marker:
            if prior is None or prior["phase"] != "stable":
                raise CapabilityError("blocked marker", reason="interrupted", member="generation")
            if prior["pins"] != self._generation_pins():
                raise CapabilityError("pins changed", reason="mismatch", member="generation")
            identity = dict(zip(("device", "inode"), guard_identity, strict=True))
            holder = dict(pid=os.getpid(), instance_id=secrets.token_hex(16))
            owner = dict(schema_version=1, home=prior["home"], guard=identity, owner=holder)
            edge.owner = edge._publish(dict(owner, stable_confirmed=False), "ready", owner=True)
        return edge

    @staticmethod
    def _converted_caller_binding(lock, row, binding) -> str:
        source = lock.get("source") if lock else None
        plugins = lock.get("plugins") if lock else None
        commit, required = row.get("commit"), row.get("plugins")
        if (
            not lock
            or type(lock.get("schema_version")) is not int
            or lock.get("schema_version") != 2
            or lock.get("profile") != row.get("profile")
            or not isinstance(binding, str)
            or not _CONSUMER_BINDING.fullmatch(binding)
            or not (binding == lock.get("consumer_binding") == row.get("binding"))
            or not isinstance(commit, str)
            or not _SHA.fullmatch(commit)
            or not isinstance(source, dict)
            or source.get("commit") != commit
            or not isinstance(plugins, dict)
            or not isinstance(required, dict)
            or plugins.keys() != required.keys()
            or any(
                not isinstance(plugins[name], dict)
                or plugins[name].get("sha256") != digest
                or not isinstance(digest, str)
                or not _CONSUMER_BINDING.fullmatch(digest)
                for name, digest in required.items()
            )
        ):
            raise CapabilityError("invalid lock", reason="invalid", member="current-enrollment")
        return binding

    def _converted_lock_with_export_ref(self, lock: dict) -> dict:
        source = lock.get("source")
        if isinstance(source, dict) and isinstance(source.get("ref"), str) and source["ref"]:
            # A project's sync ref can differ from the export ref at the same commit.
            return {**lock, "source": {**source, "ref": self.config.source_ref}}
        return lock

    @staticmethod
    def _converted_check_consumer_row(row: dict) -> None:
        plugins = row.get("plugins")
        if (
            not all(isinstance(key, str) for key in row)
            or not isinstance(plugins, dict)
            or any(not isinstance(k, str) or not isinstance(v, str) for k, v in plugins.items())
            or not all(isinstance(row.get(key), str) for key in ("commit", "profile"))
            or ("binding" in row and not isinstance(row["binding"], str))
        ):
            raise CapabilityError("unverified prior state", reason="invalid", member="registry")

    def _detached_plugin_names(
        self, root: object, row: dict, bindings: dict[str, str], inventory: Mapping[str, str]
    ) -> set[str]:
        invalid = CapabilityError(
            "invalid detached consumer row", reason="invalid", member="registry"
        )
        if row["detached"] is not True or not isinstance(root, str) or "\0" in root:
            raise invalid
        self._converted_check_consumer_row(row)
        if not _SHA.fullmatch(row["commit"]) or any(
            not _CONSUMER_BINDING.fullmatch(digest) for digest in row["plugins"].values()
        ):
            raise invalid
        binding = bindings.get(root)
        if (
            not isinstance(binding, str)
            or not _CONSUMER_BINDING.fullmatch(binding)
            or row.get("binding") != binding
        ):
            raise CapabilityError(
                "invalid detached consumer binding", reason="invalid", member="bindings"
            )
        path = Path(root)
        if (
            not path.is_absolute()
            or path == path.parent
            or path.anchor == "//"
            or ".." in path.parts
            or os.path.normcase(str(path)) != root
            or os.name != "posix"
        ):
            raise invalid
        parts = path.parts
        for anchor in (
            self.project_root,
            self._capability_home_anchor,
            self._codex_home_anchor,
            self.user_home / ".claude",
        ):
            protected = Path(os.path.normcase(str(anchor))).parts
            if parts[: len(protected)] == protected or protected[: len(parts)] == parts:
                raise invalid
        return row["plugins"].keys() & inventory.keys()

    @staticmethod
    def _receipt_evidence_without_detached(
        previous: object, commit: object, rows: dict, current: str
    ) -> tuple[list[str], dict, dict]:
        """Keep same-commit receipt evidence except detached rows and the caller's discovery."""
        discovery: dict = {}
        installed: dict = {}
        if isinstance(previous, dict) and previous.get("commit") == commit:
            if isinstance(saved := previous.get("discovery"), dict):
                discovery = dict(saved)
            if isinstance(saved := previous.get("installation_sessions"), dict):
                installed = dict(saved)
        detached = sorted(key for key, row in rows.items() if row.get("detached") is True)
        for key in detached:
            discovery.pop(key, None)
            installed.pop(key, None)
        discovery.pop(current, None)
        return detached, discovery, installed

    @staticmethod
    def _without_detached_markers(rows: dict) -> dict:
        return {
            key: {field: value for field, value in row.items() if field != "detached"}
            for key, row in rows.items()
        }

    def _load_lock(self, *, regular: bool = False) -> dict[str, object] | None:
        self._assert_project_lock_path_safe()
        try:
            mode = self.lock_path.lstat().st_mode if regular else stat.S_IFREG
        except FileNotFoundError:
            return None
        if not stat.S_ISREG(mode):
            raise CapabilityError("project capability lock is not a regular file")
        options = dict(contents=self.lock_path.read_bytes()) if regular else {}
        lock = _read_json(self.lock_path, **options)
        if lock is not None:
            self._native_records(lock)
        return lock

    def _native_records(self, document: dict[str, object]) -> dict:
        try:
            return validate_artifacts(document.get("native_artifacts", {}), self.config.plugins)
        except ValueError as exc:
            raise CapabilityError(str(exc)) from exc

    def _provider_native_records(self, checkout: Path) -> dict:
        try:
            document = _read_json(checkout / ".mir/capability-lock.json") or {}
            return validate_artifacts(
                document.get("native_artifacts", {}), self.config.plugins, portable=True,
            )
        except (CapabilityError, ValueError, OSError) as exc:
            print(f"Warning: native artifacts skipped: {exc}; native hooks unavailable",
                  file=sys.stderr)
            return {}

    def _native_placement_plan(self, records: dict) -> dict:
        target = host_target()
        if os.environ.get("MIR_CAPABILITY_NATIVE_ARTIFACTS") == "0" or target is None:
            return {}
        planned = {}
        for name, record in records.items():
            pin = record["targets"].get(target)
            if pin:
                planned.setdefault(record["plugin"], []).append(
                    {"name": name, "target": target, "sha256": pin["sha256"]})
        return planned

    def _materialized_plugin(
        self, root: Path, name: str, *, package_kind: str, native_artifacts=None,
        digest_only: bool = False,
    ) -> str:
        if native_artifacts is None:
            receipt = _read_json(self.active_receipt_path) or {}
            native_artifacts = getattr(self, "_pending_native_artifacts", None)
            if native_artifacts is None:
                native_artifacts = self._native_records(receipt)
        try:
            with source_tree(root, name, native_artifacts) as view:
                return (_tree_digest(view) if digest_only else
                        _validate_plugin(view, name, package_kind=package_kind))
        except ValueError as exc:
            raise CapabilityError(str(exc)) from exc

    def _assert_project_lock_path_safe(self) -> None:
        """Ensure managed lock state cannot be redirected outside the project."""
        self._assert_project_root_identity()
        lock_parent = self.lock_path.parent
        if lock_parent.is_symlink() or (lock_parent.exists() and not lock_parent.is_dir()):
            raise CapabilityError("project .mir capability state path is unsafe")
        if self.lock_path.is_symlink():
            raise CapabilityError("project capability lock path is a symlink")
        try:
            lock_parent.resolve().relative_to(self.project_root)
        except ValueError as exc:
            raise CapabilityError("project capability lock path escapes repository") from exc

    def _load_registry(self) -> dict[str, object]:
        self._assert_capability_home_safe(allow_missing=True, adopt=True)
        return _read_json(self.registry_path) or {
            "schema_version": 1,
            "active_commit": None,
            "consumers": {},
        }

    def _load_consumer_bindings(self, *, strict_schema: bool = False) -> dict[str, str]:
        self._assert_capability_home_safe(allow_missing=True)
        try:
            metadata = self.consumer_bindings_path.lstat()
        except FileNotFoundError:
            return {}
        except OSError as exc:
            raise CapabilityError("consumer binding ledger is invalid") from exc
        if (
            stat.S_ISLNK(metadata.st_mode)
            or not stat.S_ISREG(metadata.st_mode)
            or not is_private(self.consumer_bindings_path, metadata)
        ):
            raise CapabilityError("consumer binding ledger is invalid")
        payload = _read_json(self.consumer_bindings_path)
        if strict_schema and (payload is None or type(payload.get("schema_version")) is not int):
            raise CapabilityError("consumer binding ledger is invalid")
        entries = payload.get("consumers")
        if payload.get("schema_version") != 1 or not isinstance(entries, dict):
            raise CapabilityError("consumer binding ledger is invalid")
        bindings: dict[str, str] = {}
        for root, binding in entries.items():
            if (
                not isinstance(root, str)
                or not isinstance(binding, str)
                or _CONSUMER_BINDING.fullmatch(binding) is None
            ):
                raise CapabilityError("consumer binding ledger is invalid")
            bindings[root] = binding
        return bindings

    def _current_binding_for_apply(
        self,
        lock: dict[str, object] | None,
        registry: dict[str, object],
        bindings: dict[str, str],
        current_key: str,
    ) -> str | None:
        if self.config.source_schema_version < 3:
            return None
        consumers = registry.get("consumers")
        entry = consumers.get(current_key) if isinstance(consumers, dict) else None
        ledger_binding = bindings.get(current_key)
        if lock is None and entry is None and ledger_binding is None:
            return secrets.token_hex(32)
        if (
            registry.get("schema_version") in {1, 2}
            and isinstance(entry, dict)
            and ledger_binding is None
            and "binding" not in entry
            and self._is_genuine_legacy_consumer_entry(current_key, entry)
        ):
            return secrets.token_hex(32)
        lock_binding = lock.get("consumer_binding") if isinstance(lock, dict) else None
        if (
            not isinstance(entry, dict)
            or not isinstance(lock_binding, str)
            or not isinstance(ledger_binding, str)
            or _CONSUMER_BINDING.fullmatch(lock_binding) is None
            or lock_binding != ledger_binding
            or entry.get("binding") != lock_binding
        ):
            raise CapabilityError("current consumer enrollment is invalid")
        entry_commit = entry.get("commit")
        root = self._registry_consumer_root(current_key)
        if (
            not isinstance(entry_commit, str)
            or _SHA.fullmatch(entry_commit) is None
            or root is None
            or not self._consumer_lock_matches(root, entry, entry_commit, lock_binding)
        ):
            raise CapabilityError("current consumer enrollment is invalid")
        return lock_binding

    def _is_genuine_legacy_consumer_entry(self, raw_root: str, entry: dict[str, object]) -> bool:
        """Accept an unbound consumer only when its historical schema-1 lock is intact."""
        root = self._registry_consumer_root(raw_root)
        commit = entry.get("commit")
        required = entry.get("plugins")
        if (
            root is None
            or set(entry) != {"commit", "plugins", "profile"}
            or not isinstance(commit, str)
            or _SHA.fullmatch(commit) is None
            or not isinstance(required, dict)
        ):
            return False
        legacy_mir = root / ".mir"
        legacy_lock_path = legacy_mir / "capability-lock.json"
        try:
            mir_mode = legacy_mir.lstat().st_mode
            lock_mode = legacy_lock_path.lstat().st_mode
        except OSError:
            return False
        if (
            stat.S_ISLNK(mir_mode)
            or not stat.S_ISDIR(mir_mode)
            or stat.S_ISLNK(lock_mode)
            or not stat.S_ISREG(lock_mode)
        ):
            return False
        return self._legacy_lock_fields_match(
            _read_json(legacy_lock_path), entry, commit, required
        )

    def _legacy_lock_fields_match(self, lock, entry, commit, required) -> bool:
        if lock is None:
            return False
        source = lock.get("source")
        locked_plugins = lock.get("plugins")
        locked_agents = lock.get("agents")
        registration = lock.get("registration")
        profile = lock.get("profile")
        if not isinstance(profile, str):
            return False
        try:
            _, pack = self._enrollment_config.resolve_profile(profile)
        except CapabilityConfigError:
            return False
        if (
            lock.get("schema_version") != 1
            or set(lock)
            != {
                "schema_version",
                "source",
                "profile",
                "plugins",
                "agents",
                "registration",
                "synced_at",
            }
            or "consumer_binding" in lock
            or not isinstance(source, dict)
            or source
            != {
                "url": self.config.source_url,
                "ref": self.config.source_ref,
                "commit": commit,
            }
            or not isinstance(locked_plugins, dict)
            or set(locked_plugins) != set(required)
            or entry.get("profile") != lock.get("profile")
            or not isinstance(locked_agents, dict)
            or set(locked_agents) != set(pack.agents)
            or not isinstance(registration, dict)
            or registration.get("status") not in {"restart-required", "active"}
            or not isinstance(lock.get("synced_at"), str)
        ):
            return False
        for path, metadata in locked_agents.items():
            if (
                not isinstance(metadata, dict)
                or metadata.get("project_path") != path
                or not isinstance(metadata.get("sha256"), str)
                or _CONSUMER_BINDING.fullmatch(metadata["sha256"]) is None
            ):
                return False
        return all(
            isinstance(digest, str)
            and _CONSUMER_BINDING.fullmatch(digest) is not None
            and metadata == {"path": self._enrollment_config.plugins.get(plugin), "sha256": digest}
            for plugin, digest in required.items()
            for metadata in (locked_plugins.get(plugin),)
        )

    def _profile(
        self, requested: str | None, lock: dict[str, object] | None, mcp: bool | None = None,
    ):
        value = requested or (lock.get("profile") if lock else None) or "default"
        if not isinstance(value, str):
            raise CapabilityError("capability lock profile is invalid")
        profile, pack = self.config.resolve_profile(value)
        if mcp is None:
            locked = lock.get("plugins") if lock else None
            mcp = isinstance(locked, dict) and MCP_NAME in locked
        if mcp:
            if MCP_NAME not in self.config.plugin_mcp:
                raise CapabilityError("MCP opt-in requires schema 5 mir-mcp admission")
            pack = CapabilityPack((*pack.plugins, MCP_NAME), pack.agents, pack.commands)
        return profile, pack

    def _managed_file_status(
        self,
        lock: dict[str, object] | None,
        selected_paths: Sequence[str],
        *,
        lock_key: str,
    ) -> dict[str, str]:
        locked_files = lock.get(lock_key, {}) if lock else {}
        if not isinstance(locked_files, dict):
            raise CapabilityError(f"capability lock {lock_key} field is invalid")
        result: dict[str, str] = {}
        for source_path in selected_paths:
            metadata = locked_files.get(source_path)
            target = self.project_root / source_path
            if not isinstance(metadata, dict) or not isinstance(metadata.get("sha256"), str):
                result[source_path] = "unlocked"
            elif not target.is_file() or target.is_symlink():
                result[source_path] = "missing"
            elif _file_digest(target) != metadata["sha256"]:
                result[source_path] = "diverged"
            else:
                result[source_path] = "unchanged"
        return result

    def _agent_status(
        self, lock: dict[str, object] | None, selected_agents: Sequence[str]
    ) -> dict[str, str]:
        return self._managed_file_status(lock, selected_agents, lock_key="agents")

    def _command_status(
        self, lock: dict[str, object] | None, selected_commands: Sequence[str]
    ) -> dict[str, str]:
        result = self._managed_file_status(lock, selected_commands, lock_key="commands")
        locked_commands = lock.get("commands", {}) if lock else {}
        if not isinstance(locked_commands, dict):
            raise CapabilityError("capability lock commands field is invalid")
        for source_path in selected_commands:
            metadata = locked_commands.get(source_path)
            if (
                result[source_path] == "unchanged"
                and isinstance(metadata, dict)
                and metadata.get("codex_skill") != self.config.commands[source_path]
            ):
                result[source_path] = "mapping-mismatch"
        return result

    def status(self, profile: str | None = None, *, _bracketed: bool = False) -> dict[str, object]:
        if not _bracketed:  # Consumer and provider-only status share one bracketed read.
            return self._status_scope(
                self._consistent_read(
                    "status", lambda r: r.status(profile, _bracketed=True), "ready"
                )
            )
        self._assert_capability_home_safe(allow_missing=True)
        if self._provider_only:
            return self._provider_status()
        lock = self._load_lock()
        resolved_profile, pack = self._profile(profile, lock)
        plugins = pack.plugins
        skill_names: set[str] = set()
        active_receipt = _read_json(self.active_receipt_path)
        if self.active_path.is_dir():
            skill_names = _skill_names(self.active_path, self.config, plugins)
        collisions = _standalone_collisions(
            skill_names or self._configured_skill_names(plugins),
            self.project_root,
            self.user_home,
        )
        registry = self._load_registry()
        consumer = None
        consumers = registry.get("consumers")
        if isinstance(consumers, dict):
            consumer = consumers.get(_consumer_key(self.project_root))
        lock_commit = None
        if lock and isinstance(lock.get("source"), dict):
            lock_commit = lock["source"].get("commit")
        active_commit = active_receipt.get("commit") if active_receipt else None
        active_integrity = self._active_integrity(lock, plugins)
        provider_ready = self._provider_status()["provider_ready"] is True
        consumer_integrity = self._consumer_integrity(lock, consumer, plugins)
        agent_status = self._agent_status(lock, pack.agents)
        command_status = self._command_status(lock, pack.commands)
        missing_project_paths = self._missing_project_paths()
        activation = self._activation_evidence(lock) if lock else {"status": "not-synced"}
        discovery = self._discovery_evidence(lock) if lock else {"status": "not-synced"}
        active_provider_commit = registry.get("active_commit")
        bindings = self._load_consumer_bindings()
        lock_binding = lock.get("consumer_binding") if isinstance(lock, dict) else None
        binding_valid = self.config.source_schema_version < 3 or (
            isinstance(consumer, dict)
            and isinstance(lock_binding, str)
            and bindings.get(_consumer_key(self.project_root)) == lock_binding
            and consumer.get("binding") == lock_binding
        )
        if not isinstance(consumer, dict):
            integration = "not-enrolled"
        elif not binding_valid:
            integration = "invalid"
        elif registry.get("schema_version") == 3 and "detached" in consumer:
            integration = "detached" if consumer["detached"] is True else "invalid"
        elif consumer.get("commit") != active_provider_commit:
            integration = "pending-local-update"
        elif consumer_integrity:
            integration = "active"
        else:
            integration = "invalid"
        ready = bool(
            lock
            and _SHA.fullmatch(str(lock_commit))
            and active_commit == lock_commit
            and active_integrity
            and isinstance(consumer, dict)
            and consumer.get("commit") == lock_commit
            and consumer_integrity
            and not collisions
            and not missing_project_paths
            and all(value == "unchanged" for value in agent_status.values())
            and all(value == "unchanged" for value in command_status.values())
            and activation.get("status") == "active"
            and discovery.get("status") == "verified"
            and integration != "detached"
        )
        return {
            "operation": "status",
            "dry_run": True,
            "ready": ready,
            "scope": "consumer",
            "provider_ready": provider_ready,
            "consumer": (
                {"status": "enrolled", "integration": integration}
                if isinstance(consumer, dict)
                else {"status": "not-enrolled"}
            ),
            "profile": resolved_profile,
            "plugins": list(plugins),
            "required_commit": lock_commit,
            "active_commit": active_commit,
            "active_integrity": active_integrity,
            "consumer_integrity": consumer_integrity,
            "collisions": collisions,
            "missing_project_paths": missing_project_paths,
            "agent_status": agent_status,
            "command_status": command_status,
            "command_skill_map": {path: self.config.commands[path] for path in pack.commands},
            "managed_surfaces": self._managed_surfaces(pack),
            "runtime_support": self.config.runtime_support,
            "registration": lock.get("registration") if lock else None,
            "activation": activation,
            "discovery": discovery,
        }

    def _status_scope(self, result: dict[str, object]) -> dict[str, object]:
        """A busy or interrupted status names the scope an accepted status of this manager has."""
        if "scope" in result:  # Every accepted status, consumer or provider, carries its scope.
            return result
        scope = "provider" if self._provider_only else "consumer"
        return {**result, "provider_ready": False, "scope": scope}

    def _provider_status(self) -> dict[str, object]:
        active_receipt = _read_json(self.active_receipt_path)
        registry = self._load_registry()
        active_plugins = active_receipt.get("plugins") if active_receipt else None
        active_config = self._active_config_path()
        config_bound = (
            isinstance(active_receipt, dict)
            and active_config is not None
            and active_receipt.get("config_sha256") == _file_digest(active_config)
        )
        configured_path = self.active_path / "config"
        legacy_fallback = (
            isinstance(active_receipt, dict)
            and "config_sha256" not in active_receipt
            and not configured_path.exists()
            and not configured_path.is_symlink()
        )
        activation = (
            self._activation_evidence(
                {
                    "plugins": {
                        name: {"sha256": digest} for name, digest in active_plugins.items()
                    },
                    "registration": {"status": "active"},
                }
            )
            if isinstance(active_plugins, dict)
            else {"status": "not-synced", "runtimes": {}}
        )
        provider_ready = bool(
            (config_bound or legacy_fallback)
            and isinstance(active_receipt, dict)
            and active_receipt.get("schema_version") == 2
            and isinstance(active_plugins, dict)
            and registry.get("active_commit") == active_receipt.get("commit")
            and registry.get("active_plugins") == active_plugins
            and self._provider_active_integrity(active_receipt)
            and activation.get("status") == "active"
            and self._provider_mcp_discovered(active_receipt, registry)
        )
        collisions = _standalone_collisions(
            self._configured_skill_names(tuple(self.config.plugins)),
            self.project_root,
            self.user_home,
        )
        return {
            "operation": "status",
            "dry_run": True,
            "scope": "provider",
            "provider_ready": provider_ready,
            "active_commit": active_receipt.get("commit") if active_receipt else None,
            "active_integrity": provider_ready,
            "activation": activation,
            "config_status": (
                "bound"
                if config_bound
                else "legacy-provider-fallback"
                if legacy_fallback
                else "missing-or-tampered"
            ),
            "collisions": collisions,
            "consumer": {"status": "not-enrolled", "collisions": collisions},
        }

    def _provider_mcp_discovered(
        self, receipt: dict[str, object], registry: dict[str, object],
    ) -> bool:
        active = receipt.get("plugins", {})
        expected = set(active) & set(self.config.plugin_mcp)
        if not expected:
            return True
        discovery = receipt.get("discovery")
        consumers = registry.get("consumers")
        if not isinstance(discovery, dict) or not isinstance(consumers, dict):
            return False
        verified: set[str] = set()
        for root, consumer in consumers.items():
            selected = consumer.get("plugins") if isinstance(consumer, dict) else None
            if not isinstance(selected, dict) or not expected & set(selected):
                continue
            if consumer.get("commit") != receipt.get("commit") or any(
                active.get(name) != digest for name, digest in selected.items()
            ):
                continue
            lock = {
                "source": {"commit": receipt.get("commit")},
                "plugins": {name: {"sha256": digest} for name, digest in selected.items()},
                "native_artifacts": self._native_records(receipt),
            }
            if self._discovery_evidence(lock, consumer_key=root)["status"] == "verified":
                verified.update(expected & set(selected))
        return verified == expected

    def _provider_active_integrity(self, receipt: dict[str, object]) -> bool:
        plugins = receipt.get("plugins")
        materialized = receipt.get("materialized_plugins")
        if not isinstance(plugins, dict) or not isinstance(materialized, dict):
            return False
        try:
            materialized_root = _codex_source_path(str(receipt.get("materialized_root")))
        except OSError:
            return False
        if (
            receipt.get("source_url") != self.config.source_url
            or materialized_root != self.active_path
        ):
            return False
        try:
            marketplaces = _validate_marketplaces(self.active_path, self.config)
            actual = {
                plugin: self._materialized_plugin(
                    self.active_path / path,
                    plugin,
                    package_kind=self.config.plugin_kinds[plugin],
                    native_artifacts=self._native_records(receipt),
                )
                for plugin, path in self.config.plugins.items()
            }
            # A provider-only observer has no approval of its own; it checks the approval the
            # activating consumer recorded, never the provider configuration's.
            acknowledgements = (
                self._receipt_acknowledgements(receipt) if self._provider_only else None
            )
            if self._provider_only and acknowledgements is None:
                return False
            self._assert_active_digest_acknowledgements(actual, tuple(plugins), acknowledgements)
        except (CapabilityError, OSError):
            return False
        return (
            materialized == actual
            and self._mcp_receipt_matches(receipt, actual)
            and all(actual.get(plugin) == digest for plugin, digest in plugins.items())
            and receipt.get("marketplaces")
            == {path: {"sha256": digest} for path, digest in marketplaces.items()}
        )

    def _active_config_path(self) -> Path | None:
        config_dir = self.active_path / "config"
        config_path = config_dir / "capability-sources.json"
        if (
            config_dir.is_symlink()
            or not config_dir.is_dir()
            or config_path.is_symlink()
            or not config_path.is_file()
        ):
            return None
        try:
            config_path.resolve().relative_to(self.active_path.resolve())
        except (OSError, ValueError):
            return None
        return config_path

    def _use_receipt_bound_active_config(self) -> None:
        receipt = _read_json(self.active_receipt_path)
        config_path = self._active_config_path()
        if (
            not isinstance(receipt, dict)
            or config_path is None
            or receipt.get("config_sha256") != _file_digest(config_path)
        ):
            raise CapabilityError("active provider configuration is missing or unbound")
        config = load_capability_config(config_path)
        if receipt.get("source_url") != config.source_url:
            raise CapabilityError("active provider configuration source drift")
        self.config_path = config_path
        self.config = self._with_consumer_acknowledgements(
            config, self.config.active_digest_acknowledgements,
        )

    def _use_previous_config_for_rollback(
        self, receipt: dict[str, object] | None
    ) -> CapabilityConfig | None:
        config_path = self._active_config_path()
        if not isinstance(receipt, dict) or config_path is None:
            return None
        if receipt.get("config_sha256") != _file_digest(config_path):
            return None
        previous = self.config
        acknowledgements = self._receipt_acknowledgements(receipt)
        if acknowledgements is None:
            return None
        self.config = self._with_consumer_acknowledgements(
            load_capability_config(config_path), acknowledgements,
        )
        return previous

    def _receipt_acknowledgements(self, receipt: dict[str, object]) -> dict[str, str] | None:
        """Read a receipt's consumer approvals; pre-0.13.35 receipts recorded only MCP ones.

        A legacy receipt's hook approval comes from the current consumer, never a provider.
        """
        if "consumer_digest_acknowledgements" in receipt:
            acknowledgements = receipt["consumer_digest_acknowledgements"]
            return acknowledgements if isinstance(acknowledgements, dict) else None
        legacy = receipt.get("mcp_digest_acknowledgements", {})
        if not isinstance(legacy, dict):
            return None
        return {
            **{name: digest for name, digest in self._consumer_digest_acknowledgements().items()
               if self.config.plugin_kinds.get(name) != "mcp-stdio"},
            **{name: digest for name, digest in legacy.items()
               if self.config.plugin_kinds.get(name) == "mcp-stdio"},
        }

    @staticmethod
    def _with_consumer_acknowledgements(
        config: CapabilityConfig, acknowledgements: dict[str, str],
    ) -> CapabilityConfig:
        """Provider configuration cannot renew a consumer's active-package approval."""
        return replace(config, active_digest_acknowledgements={
            name: digest for name, digest in acknowledgements.items()
            if config.plugin_kinds.get(name) in _CONSUMER_ACKNOWLEDGED_KINDS
        })

    def _consumer_digest_acknowledgements(self) -> dict[str, str]:
        return {name: digest for name, digest in self.config.active_digest_acknowledgements.items()
                if self.config.plugin_kinds.get(name) in _CONSUMER_ACKNOWLEDGED_KINDS}

    def _configured_skill_names(self, plugins: Sequence[str]) -> set[str]:
        return {skill for plugin in plugins for skill in self.config.plugin_skills.get(plugin, ())}

    def _assert_active_digest_acknowledgements(
        self, plugin_hashes: dict[str, str], selected_plugins: Sequence[str] = (),
        acknowledgements: dict[str, str] | None = None,
    ) -> None:
        if acknowledgements is None:
            acknowledgements = self.config.active_digest_acknowledgements
        missing = sorted(
            plugin for plugin in set(selected_plugins)
            if self.config.plugin_kinds.get(plugin) in _CONSUMER_ACKNOWLEDGED_KINDS
            and plugin not in acknowledgements
        )
        if missing:
            moved = sorted(set(missing) & set(self._config_declared_acknowledgements))
            raise CapabilityError(
                f"active package digest acknowledgement is missing: {', '.join(missing)}; review "
                "the package and add "
                + ", ".join(f"active_package_digest_acknowledgements.{name}" for name in missing)
                + f" to the host-local {self._acknowledgements_path} "
                "(capability-sources.json does not count)"
                + (
                    "; move "
                    + ", ".join(f"active_package_digest_acknowledgements.{name}" for name in moved)
                    + f" out of {self._consumer_config_path} into that file"
                    if moved else ""
                )
            )
        for plugin, expected in acknowledgements.items():
            actual = plugin_hashes.get(plugin)
            if actual != expected:
                raise CapabilityError(
                    f"active package digest acknowledgement is stale: {plugin}; review the "
                    f"package and renew active_package_digest_acknowledgements.{plugin} in the "
                    f"host-local {self._acknowledgements_path} with its exact tree digest "
                    "(capability-sources.json does not count)"
                )

    def _plugin_metadata(self, plugin: str, digest: str) -> dict[str, object]:
        return {
            "path": self.config.plugins[plugin],
            "package_kind": self.config.plugin_kinds[plugin],
            "sha256": digest,
            **({"mcp": self._mcp_contract(plugin)} if plugin in self.config.plugin_mcp else {}),
        }

    def _enrolled_plugin_matches(self, plugin: str, metadata: object, digest: str) -> bool:
        """Match locked identity exactly; a recorded MCP contract need only be well-formed.

        Launcher values, files, tools and schema source are derived by the code that
        enrolled the consumer and may legitimately differ from the current release.
        """
        expected = self._plugin_metadata(plugin, digest)
        if not isinstance(metadata, dict) or set(metadata) != set(expected):
            return False
        identity = ("path", "package_kind", "sha256")
        if any(metadata[key] != expected[key] for key in identity):
            return False
        if "mcp" not in expected:
            return True
        contract = metadata["mcp"]
        current = expected["mcp"]
        if not isinstance(contract, dict) or set(contract) != set(current):
            return False

        def names(value: object) -> bool:
            return (
                isinstance(value, list)
                and bool(value)
                and all(isinstance(item, str) and bool(item) for item in value)
                and len(set(value)) == len(value)
            )

        launchers = contract["launchers"]
        return (
            contract["path"] == metadata["path"]
            and contract["package_kind"] == metadata["package_kind"]
            and contract["server"] == plugin
            and contract["runtimes"] == current["runtimes"]
            and names(contract["files"])
            and names(contract["tools"])
            and contract["schema_source"] in contract["files"]
            and isinstance(launchers, dict)
            and set(launchers) == set(current["launchers"])
            and all(
                isinstance(launcher, dict)
                and {"command", "args"} <= set(launcher) <= {"command", "args", "cwd"}
                and isinstance(launcher["command"], str)
                and bool(launcher["command"])
                and isinstance(launcher["args"], list)
                and bool(launcher["args"])
                and all(isinstance(arg, str) and bool(arg) for arg in launcher["args"])
                and isinstance(launcher.get("cwd", "."), str)
                and bool(launcher.get("cwd", "."))
                for launcher in launchers.values()
            )
        )

    def _mcp_contract(self, plugin: str) -> dict[str, object]:
        return {
            **self.config.plugin_mcp[plugin],
            "runtimes": list(self.config.required_runtimes),
            "launchers": {
                runtime: {**launcher, "args": [*launcher["args"]]}
                for runtime, launcher in MCP_LAUNCHERS.items()
            },
            "schema_source": "mir_mcp.py",
        }

    def _mcp_packages(self, hashes: dict[str, str]) -> dict[str, object]:
        return {name: {"sha256": hashes[name], **self._mcp_contract(name)}
                for name in self.config.plugin_mcp}

    def _mcp_receipt_matches(self, receipt: dict[str, object], hashes: dict[str, str]) -> bool:
        return (receipt.get("mcp_packages") == self._mcp_packages(hashes)
                if self.config.plugin_mcp else not receipt.get("mcp_packages"))

    def _managed_surfaces(self, pack: CapabilityPack) -> dict[str, object]:
        surfaces: dict[str, object] = {
            "skills": {
                "delivery": "host-plugin",
                "plugins": [name for name in pack.plugins if name in self.config.plugin_skills],
                "inventory": {
                    plugin: list(self.config.plugin_skills[plugin]) for plugin in pack.plugins
                    if plugin in self.config.plugin_skills
                },
            },
            "agents": {
                "delivery": "claude-project-file-codex-generated-agent",
                "sources": list(pack.agents),
            },
            "commands": {
                "delivery": "claude-project-file-codex-plugin-skill",
                "mappings": {path: self.config.commands[path] for path in pack.commands},
            },
        }
        mcp_plugins = {name: self._mcp_contract(name) for name in pack.plugins
                       if name in self.config.plugin_mcp}
        if mcp_plugins:
            surfaces["mcp"] = {
                "delivery": "host-plugin-opt-in", "runtimes": list(self.config.required_runtimes),
                "plugins": mcp_plugins,
            }
        plugin_hooks = {
            plugin: list(self.config.plugin_hooks[plugin])
            for plugin in pack.plugins
            if plugin in self.config.plugin_hooks
        }
        project_hooks = self.config.project_integrations.get("hooks")
        if plugin_hooks or project_hooks is not None:
            surfaces["hooks"] = {
                "delivery": "host-plugin-and-target-local-generated",
                "global_plugins": plugin_hooks,
                "repository_coupled": project_hooks,
            }
        surfaces.update(
            {
                name: metadata
                for name, metadata in self.config.project_integrations.items()
                if name != "hooks"
            }
        )
        return surfaces

    def _missing_project_paths(self) -> list[str]:
        missing: list[str] = []
        for path in self.config.required_project_paths:
            try:
                target = self._project_target(path)
            except CapabilityError:
                missing.append(path)
                continue
            if not target.exists() or target.is_symlink():
                missing.append(path)
        return missing

    def _assert_derivative_paths_safe(self) -> None:
        paths = set((*self.config.required_project_paths, *_DERIVATIVE_STATIC_PATHS))
        for source_root in _DERIVATIVE_SOURCE_ROOTS:
            root = self._project_target(source_root)
            if root.is_symlink():
                raise CapabilityError(f"project derivative path is a symlink: {source_root}")
            if not root.is_dir():
                continue
            for source in root.rglob("CLAUDE.md"):
                if source.is_file() and not source.is_symlink():
                    paths.add(source.relative_to(self.project_root).with_name("AGENTS.md").as_posix())
        for relative in sorted(paths):
            target = self._project_target(relative)
            if target.is_symlink():
                raise CapabilityError(f"project derivative path is a symlink: {relative}")

    def _project_target(self, relative: str) -> Path:
        self._assert_project_root_identity()
        lexical = PurePosixPath(relative)
        if (
            not relative
            or "\\" in relative
            or lexical.is_absolute()
            or "." in lexical.parts
            or ".." in lexical.parts
            or lexical.as_posix() != relative
        ):
            raise CapabilityError(f"project target path is unsafe: {relative!r}")
        target = self.project_root / relative
        current = target.parent
        while current != self.project_root:
            if current.is_symlink():
                raise CapabilityError(f"project target parent is a symlink: {relative}")
            current = current.parent
        try:
            target.parent.resolve().relative_to(self.project_root)
        except ValueError as exc:
            raise CapabilityError(f"project target escapes repository: {relative}") from exc
        return target

    def _active_integrity(self, lock: dict[str, object] | None, plugins: Sequence[str]) -> bool:
        self._assert_capability_home_safe(allow_missing=True)
        if lock is None:
            return False
        locked_plugins = lock.get("plugins")
        if not isinstance(locked_plugins, dict):
            return False
        lock_schema = lock.get("schema_version")
        if lock_schema not in {1, 2}:
            return False
        if any(plugin not in self.config.plugins for plugin in plugins):
            return False
        active_receipt = _read_json(self.active_receipt_path)
        receipt_schema = active_receipt.get("schema_version") if active_receipt else None
        if receipt_schema not in {None, 1, 2}:
            return False
        if self.config.source_schema_version >= 3 and (lock_schema != 2 or receipt_schema != 2):
            return False
        materialized_plugins = (
            active_receipt.get("materialized_plugins") if active_receipt else None
        )
        try:
            marketplace_hashes = _validate_marketplaces(self.active_path, self.config)
            actual_plugin_hashes = {
                plugin: self._materialized_plugin(
                    self.active_path / self.config.plugins[plugin],
                    plugin,
                    package_kind=self.config.plugin_kinds[plugin],
                    native_artifacts=self._native_records(
                        active_receipt if active_receipt is not None else lock),
                )
                for plugin in self.config.plugins
            }
            self._assert_active_digest_acknowledgements(
                actual_plugin_hashes, tuple(active_receipt.get("plugins", {})) if active_receipt
                else plugins,
            )
        except (CapabilityError, OSError):
            return False
        if self.config.plugin_mcp and (
            not active_receipt
            or not self._mcp_receipt_matches(active_receipt, actual_plugin_hashes)
        ):
            return False
        for plugin in plugins:
            metadata = locked_plugins.get(plugin)
            if not isinstance(metadata, dict) or not isinstance(metadata.get("sha256"), str):
                return False
            if actual_plugin_hashes[plugin] != metadata["sha256"]:
                return False
            if plugin in self.config.plugin_mcp and metadata != self._plugin_metadata(
                plugin, actual_plugin_hashes[plugin],
            ):
                return False
        lock_marketplaces = lock.get("marketplaces")
        receipt_marketplaces = active_receipt.get("marketplaces") if active_receipt else None
        if lock_schema == 1 and lock_marketplaces is not None:
            return False
        if receipt_schema == 1 and (
            receipt_marketplaces is not None or materialized_plugins is not None
        ):
            return False
        if lock_schema == 2 and (
            lock_marketplaces is None
            or receipt_schema != 2
            or receipt_marketplaces is None
            or materialized_plugins is None
        ):
            return False
        if receipt_schema == 2 and (
            receipt_marketplaces is None or materialized_plugins != actual_plugin_hashes
        ):
            return False
        if receipt_schema == 2:
            registry = _read_json(self.registry_path)
            if self._schema2_active_union(registry, active_receipt, actual_plugin_hashes) is None:
                return False
        for evidence in (lock_marketplaces, receipt_marketplaces):
            if evidence is None:
                continue
            if not isinstance(evidence, dict):
                return False
            expected = {path: {"sha256": digest} for path, digest in marketplace_hashes.items()}
            if evidence != expected:
                return False
        return True

    def _schema2_active_union(
        self,
        registry: dict[str, object] | None,
        receipt: dict[str, object] | None,
        actual_plugin_hashes: dict[str, str],
        *,
        bindings: dict[str, str] | None = None,
    ) -> dict[str, str] | None:
        if (
            registry is None
            or receipt is None
            or registry.get("schema_version") not in {2, 3}
            or receipt.get("schema_version") != 2
        ):
            return None
        receipt_commit = receipt.get("commit")
        receipt_plugins = receipt.get("plugins")
        active_commit = registry.get("active_commit")
        active_plugins = registry.get("active_plugins")
        consumers = registry.get("consumers")
        if not (
            isinstance(receipt_commit, str)
            and _SHA.fullmatch(receipt_commit)
            and active_commit == receipt_commit
            and isinstance(receipt_plugins, dict)
            and receipt_plugins
            and isinstance(active_plugins, dict)
            and active_plugins == receipt_plugins
            and isinstance(consumers, dict)
        ):
            return None
        for plugin, digest in receipt_plugins.items():
            if (
                not isinstance(plugin, str)
                or plugin not in actual_plugin_hashes
                or not isinstance(digest, str)
                or actual_plugin_hashes[plugin] != digest
            ):
                return None
        if bindings is None:
            try:
                bindings = self._load_consumer_bindings()
            except CapabilityError:
                return None
        if registry.get("schema_version") == 3:
            try:
                if any(isinstance(row, dict) and "detached" in row for row in consumers.values()):
                    names = self._registered_plugin_names(
                        consumers, bindings, inventory=actual_plugin_hashes
                    )
                    if set(active_plugins) != names:
                        return None
                    return {name: actual_plugin_hashes[name] for name in active_plugins}
                registered_names = self._registered_plugin_names(consumers, bindings)
            except CapabilityError:
                return None
            return active_plugins if set(active_plugins) == registered_names else None
        consumer_union = self._consumer_union(
            consumers,
            receipt_commit,
            actual_plugin_hashes,
            bindings=bindings,
        )
        return consumer_union if consumer_union == active_plugins else None

    def _registry_consumer_root(self, raw_root: object) -> Path | None:
        if not isinstance(raw_root, str):
            return None
        raw_root = _strip_verbatim_prefix(raw_root)
        root = Path(raw_root)
        # Windows registry keys are normcase paths; retain the known filesystem spelling.
        if raw_root == _consumer_key(self.project_root):
            root = self.project_root
        if not root.is_absolute() or os.path.normcase(str(root)) != raw_root:
            return None
        current = Path(root.anchor)
        for component in root.parts[1:]:
            current /= component
            try:
                mode = current.lstat().st_mode
            except OSError:
                return None
            if stat.S_ISLNK(mode) or not stat.S_ISDIR(mode):
                return None
        try:
            canonical = os.path.normcase(str(root.resolve()))
        except OSError:
            return None
        return root if canonical == raw_root else None

    def _consumer_lock_matches(
        self,
        root: Path,
        entry: dict[str, object],
        commit: str,
        binding: str | None,
    ) -> bool:
        lock_path = root / ".mir" / "capability-lock.json"
        try:
            mir_mode = (root / ".mir").lstat().st_mode
            lock_mode = lock_path.lstat().st_mode
        except OSError:
            return False
        if (
            stat.S_ISLNK(mir_mode)
            or not stat.S_ISDIR(mir_mode)
            or stat.S_ISLNK(lock_mode)
            or not stat.S_ISREG(lock_mode)
        ):
            return False
        try:
            lock = _read_json(lock_path)
        except CapabilityError:
            return False
        return self._consumer_lock_fields_match(lock, entry, commit, binding, root)

    def _consumer_lock_fields_match(self, lock, entry, commit, binding, root) -> bool:
        source = lock.get("source") if lock else None
        locked_plugins = lock.get("plugins") if lock else None
        required = entry.get("plugins")
        if (
            not isinstance(source, dict)
            or source.get("commit") != commit
            or not isinstance(locked_plugins, dict)
            or not isinstance(required, dict)
            or set(locked_plugins) != set(required)
        ):
            return False
        if self.config.source_schema_version >= 3:
            if (
                lock.get("schema_version") != 2
                or source
                != {
                    "url": self.config.source_url,
                    "ref": self.config.source_ref,
                    "commit": commit,
                }
                or lock.get("consumer_binding") != binding
            ):
                return False
        if root is None:
            return self._consumer_plugin_fields_match(locked_plugins, required)
        try:
            receipt = _read_json(self.active_receipt_path)
            records = self._native_records(receipt or {})
            for plugin in required:
                with source_tree(
                    self.active_path / self.config.plugins[plugin],
                    plugin,
                    records,
                ):
                    pass
        except (CapabilityError, OSError, KeyError, ValueError):
            return False
        return self._consumer_plugin_fields_match(locked_plugins, required)

    def _consumer_plugin_fields_match(self, locked_plugins: dict, required: dict) -> bool:
        return all(
            (
                self._enrolled_plugin_matches(plugin, metadata, digest)
                if self.config.source_schema_version >= 3
                else isinstance(metadata, dict) and metadata.get("sha256") == digest
            )
            for plugin, digest in required.items()
            for metadata in (locked_plugins.get(plugin),)
        )

    def _consumer_union(
        self,
        consumers: object,
        commit: str,
        actual_plugin_hashes: dict[str, str],
        *,
        pending_key: str | None = None,
        bindings: dict[str, str] | None = None,
    ) -> dict[str, str] | None:
        if not isinstance(consumers, dict) or not consumers:
            return None
        if self.config.source_schema_version >= 3 and (
            bindings is None or not set(bindings).issubset(consumers)
        ):
            return None
        consumer_union: dict[str, str] = {}
        for raw_root, entry in consumers.items():
            root = self._registry_consumer_root(raw_root)
            if root is None or not isinstance(entry, dict) or entry.get("commit") != commit:
                return None
            required = entry.get("plugins")
            if not isinstance(required, dict) or not required:
                return None
            binding = bindings.get(raw_root) if bindings is not None else None
            if self.config.source_schema_version >= 3:
                if binding is None:
                    if "binding" in entry or not self._is_genuine_legacy_consumer_entry(
                        raw_root, entry
                    ):
                        return None
                elif (
                    not isinstance(binding, str)
                    or _CONSUMER_BINDING.fullmatch(binding) is None
                    or entry.get("binding") != binding
                ):
                    return None
            for plugin, digest in required.items():
                if (
                    not isinstance(plugin, str)
                    or plugin not in actual_plugin_hashes
                    or not isinstance(digest, str)
                    or actual_plugin_hashes[plugin] != digest
                ):
                    return None
                consumer_union[plugin] = digest
            if (
                raw_root != pending_key
                and binding is not None
                and not self._consumer_lock_matches(root, entry, commit, binding)
            ):
                return None
        return consumer_union

    def _consumer_integrity(
        self,
        lock: dict[str, object] | None,
        consumer: object,
        plugins: Sequence[str],
    ) -> bool:
        if lock is None or not isinstance(consumer, dict):
            return False
        locked_plugins = lock.get("plugins")
        required = consumer.get("plugins")
        source = lock.get("source")
        if (
            not isinstance(locked_plugins, dict)
            or not isinstance(required, dict)
            or not isinstance(source, dict)
            or consumer.get("commit") != source.get("commit")
            or not required
            or set(plugins) != set(locked_plugins)
            or set(required) != set(locked_plugins)
        ):
            return False
        for plugin in locked_plugins:
            metadata = locked_plugins.get(plugin)
            if (
                not isinstance(plugin, str)
                or plugin not in self.config.plugins
                or not isinstance(metadata, dict)
                or not isinstance(metadata.get("sha256"), str)
                or required.get(plugin) != metadata["sha256"]
            ):
                return False
        return True

    def _consistent_read(self, operation, call, ready_key="ready_to_apply"):
        """Accept one preview only between equal quiescent generation observations."""
        deadline, delay, reader = self._reader_clock() + self._reader_bound, 0.01, self
        phase, faults = self._reader_busy, 0  # Its constructor found the home publishing.
        while not self._reader_busy:
            try:
                reader = reader or type(self)(**self._init_args)
            except Exception:  # A rebuild during publication is retried like a torn body.
                phase = None
            else:
                before = reader._generation_observe()
                home = reader._capability_home_anchor == self._capability_home_anchor
                phase = (reader._reader_busy or before[0]) if home else None  # Another home: retry.
                if phase == "unsupported":
                    return call(reader)
                if phase == "interrupted":
                    break
                # A guard-free fault is persistent only when the next observation repeats it.
                faults = faults + 1 if phase == "unobservable" and not before[3] else 0
                if faults == 2:
                    return {**call(reader), "generation": phase}
                if not faults:
                    try:
                        result, error = call(reader), None
                    except Exception as exc:
                        result, error = None, exc
                    quiescent = phase in ("unmarked", "stable", "drift", "absent-home")
                    if quiescent and not before[3] and before == reader._generation_observe():
                        if error is not None:
                            raise error
                        return {**result, "generation": phase} if phase == "drift" else result
            remaining = deadline - self._reader_clock()
            if remaining <= 0:
                break
            self._reader_sleep(min(delay, remaining))
            delay, reader = min(delay * 2, 0.1), reader if faults == 1 else None
        reason = "interrupted" if phase == "interrupted" else "busy"
        neutral = {"operation": operation, "dry_run": True, ready_key: False, "reason": reason}
        return {**neutral, "member": "generation", "retryable": reason == "busy"}

    def check(
        self, profile: str | None = None, *, mcp: bool | None = None, _bracketed: bool = False
    ) -> dict[str, object]:
        if _bracketed:
            return self._execute("check", profile=profile, apply=False, mcp=mcp)
        return self._consistent_read("check", lambda r: r.check(profile, mcp=mcp, _bracketed=True))

    def sync(
        self,
        profile: str | None = None,
        *,
        apply: bool = False,
        mcp: bool | None = None,
        _bracketed: bool = False,
    ) -> dict[str, object]:
        if apply or _bracketed:
            return self._execute("sync", profile=profile, apply=apply, mcp=mcp)
        return self._consistent_read("sync", lambda r: r.sync(profile, mcp=mcp, _bracketed=True))

    def update(
        self,
        profile: str | None = None,
        *,
        apply: bool = False,
        mcp: bool | None = None,
        _bracketed: bool = False,
    ) -> dict[str, object]:
        if apply or _bracketed:
            return self._execute("update", profile=profile, apply=apply, mcp=mcp)
        return self._consistent_read(
            "update", lambda r: r.update(profile, mcp=mcp, _bracketed=True)
        )

    def _expected_runtime_skills(self, lock: dict[str, object]) -> set[str]:
        plugins = lock.get("plugins")
        if not isinstance(plugins, dict):
            raise CapabilityError("capability lock plugins field is invalid")
        return {
            f"{plugin}:{skill}"
            for plugin in plugins
            if plugin in self.config.plugin_skills
            for skill in self.config.plugin_skills[plugin]
        }

    def _expected_runtime_hooks(self, lock: dict[str, object]) -> set[str]:
        plugins = lock.get("plugins")
        if not isinstance(plugins, dict):
            raise CapabilityError("capability lock plugins field is invalid")
        return {
            f"{plugin}:{hook}"
            for plugin in plugins
            if plugin in self.config.plugin_hooks
            for hook in self.config.plugin_hooks[plugin]
        }

    def _current_session_id(self, runtime: str) -> str | None:
        for variable in _SESSION_ENV[runtime]:
            value = os.environ.get(variable)
            if value:
                return value
        return None

    def attest(
        self,
        runtime: str,
        observed_skills: Sequence[str],
        observed_hooks: Sequence[str] = (),
        *,
        observed_mcp: dict[str, object] | None = None,
        apply: bool = False,
        _bracketed: bool = False,
    ) -> dict[str, object]:
        if runtime not in _RUNTIMES:
            raise CapabilityError(f"unsupported runtime attestation: {runtime}")
        if apply:
            with self._capability_apply_guard():
                return self._attest(runtime, observed_skills, observed_hooks,
                                    observed_mcp=observed_mcp, apply=True)
        if _bracketed:
            return self._attest(runtime, observed_skills, observed_hooks,
                                observed_mcp=observed_mcp, apply=False)
        return self._consistent_read(
            "attest",
            lambda r: r.attest(
                runtime, observed_skills, observed_hooks, observed_mcp=observed_mcp, _bracketed=True
            ),
            "ready_to_attest",
        )

    def _attest(
        self,
        runtime: str,
        observed_skills: Sequence[str],
        observed_hooks: Sequence[str],
        *,
        observed_mcp: dict[str, object] | None,
        apply: bool,
    ) -> dict[str, object]:
        self._assert_capability_home_safe(allow_missing=True)
        if apply:
            self._assert_project_lock_path_safe()
        lock = self._load_lock()
        if lock is None:
            raise CapabilityError("capabilities must be synced before runtime attestation")
        locked_plugins = lock.get("plugins")
        if not isinstance(locked_plugins, dict) or not self._active_integrity(
            lock, tuple(locked_plugins)
        ):
            raise CapabilityError("active capability provider failed current validation")
        active_receipt = _read_json(self.active_receipt_path)
        source = lock.get("source")
        commit = source.get("commit") if isinstance(source, dict) else None
        if (
            active_receipt is None
            or not isinstance(commit, str)
            or active_receipt.get("commit") != commit
        ):
            raise CapabilityError("active provider receipt does not match the project lock")

        expected_skills = self._expected_runtime_skills(lock)
        expected_hooks = self._expected_runtime_hooks(lock)
        observed = {skill.strip() for skill in observed_skills if skill.strip()}
        observed_hook_set = {hook.strip() for hook in observed_hooks if hook.strip()}
        missing = sorted(expected_skills - observed)
        missing_hooks = sorted(expected_hooks - observed_hook_set)
        resolved_session = self._current_session_id(runtime)
        session_valid = bool(
            isinstance(resolved_session, str) and _SESSION_ID.fullmatch(resolved_session)
        )
        consumer_key = _consumer_key(self.project_root)
        installation_sessions = active_receipt.get("installation_sessions")
        installation_session = None
        if isinstance(installation_sessions, dict):
            consumer_sessions = installation_sessions.get(consumer_key)
            if isinstance(consumer_sessions, dict):
                installation_session = consumer_sessions.get(runtime)
        new_session = bool(
            session_valid
            and (
                not isinstance(installation_session, str)
                or resolved_session != installation_session
            )
        )

        activation = self._activation_evidence(lock, require_active_receipt=False)
        runtimes = activation.get("runtimes")
        runtime_evidence = runtimes.get(runtime) if isinstance(runtimes, dict) else None
        runtime_verified = bool(
            isinstance(runtime_evidence, dict) and runtime_evidence.get("verified") is True
        )
        mcp_valid = self._mcp_observations_valid(
            lock, runtime, resolved_session, observed_mcp, runtime_evidence,
        )
        attestation_kind = (
            "operator-observed-runtime-catalog-hooks-and-mcp"
            if any(name in self.config.plugin_mcp for name in locked_plugins)
            else "operator-observed-runtime-catalog-and-hooks"
        )
        result: dict[str, object] = {
            "operation": "attest",
            "dry_run": not apply,
            "runtime": runtime,
            "session_id": resolved_session,
            "missing_skills": missing,
            "missing_hooks": missing_hooks,
            "runtime_verified": runtime_verified,
            "new_session": new_session,
            "attestation_kind": attestation_kind,
            "mcp_verified": mcp_valid,
            "ready_to_attest": (
                not missing and not missing_hooks and runtime_verified and new_session and mcp_valid
            ),
        }
        if not apply:
            return result
        if missing:
            raise CapabilityError(
                "runtime skill discovery is missing expected skills: " + ", ".join(missing)
            )
        if missing_hooks:
            raise CapabilityError(
                "runtime hook discovery is missing expected hooks: " + ", ".join(missing_hooks)
            )
        if not mcp_valid:
            raise CapabilityError("MCP runtime evidence is missing, incomplete or stale")
        if not session_valid:
            raise CapabilityError(
                "runtime attestation requires a valid session id exposed by the "
                "current runtime environment"
            )
        if not new_session:
            raise CapabilityError("runtime attestation requires a new runtime session")
        if not runtime_verified:
            raise CapabilityError("runtime plugin installation could not be verified")

        plugins = lock.get("plugins")
        assert isinstance(plugins, dict)  # validated by _expected_runtime_skills
        plugin_hashes = {
            name: metadata["sha256"]
            for name, metadata in plugins.items()
            if isinstance(metadata, dict) and isinstance(metadata.get("sha256"), str)
        }
        discovery = active_receipt.setdefault("discovery", {})
        if not isinstance(discovery, dict):
            raise CapabilityError("active provider discovery receipt is invalid")
        consumer_discovery = discovery.setdefault(consumer_key, {})
        if not isinstance(consumer_discovery, dict):
            raise CapabilityError("consumer discovery receipt is invalid")
        timestamp = datetime.now(UTC).isoformat()
        consumer_discovery[runtime] = {
            "commit": commit,
            "plugins": plugin_hashes,
            "session_id": resolved_session,
            "observed_skills": sorted(observed),
            "observed_hooks": sorted(observed_hook_set),
            "attestation_kind": attestation_kind,
            **({"observed_mcp": observed_mcp} if observed_mcp else {}),
            "attested_at": timestamp,
        }
        active_receipt["updated_at"] = timestamp
        transition = self._generation_transition
        if transition is not None and transition.marker is not None:
            start, caller = self._generation_writer_start(transition)
        _atomic_write_json(self.active_receipt_path, active_receipt)
        if transition is not None and transition.marker is not None:
            self._generation_writer_finish(transition, start, active_receipt, caller)
        result.update({"dry_run": False, "status": "attested", "attested_at": timestamp})
        return result

    def _mcp_observations_valid(
        self, lock: dict[str, object], runtime: str, session: object,
        observations: object, runtime_evidence: object = None,
    ) -> bool:
        plugins = lock.get("plugins")
        if not isinstance(plugins, dict):
            return False
        expected = set(plugins) & set(self.config.plugin_mcp)
        if not expected:
            return not observations
        if not isinstance(observations, dict) or set(observations) != expected:
            return False
        if not isinstance(session, str):
            return False
        if runtime_evidence is None:
            executable = "claude" if runtime == "claude-code" else "codex"
            runtime_evidence = self._probe_runtime(
                executable, ["plugin", "list", "--json"],
                {name: {"sha256": digest} for name, digest in
                 (_read_json(self.active_receipt_path) or {}).get("plugins", {}).items()},
            )
        if not isinstance(runtime_evidence, dict) or runtime_evidence.get("verified") is not True:
            return False
        installed_plugins = runtime_evidence.get("plugins")
        if not isinstance(installed_plugins, dict):
            return False
        for name in expected:
            installed = installed_plugins.get(name)
            metadata = plugins.get(name)
            if (not isinstance(installed, dict) or installed.get("status") != "enabled"
                    or not isinstance(installed.get("installed_path"), str)
                    or not isinstance(metadata, dict)
                    or not isinstance(metadata.get("sha256"), str)):
                return False
            if not validate_mcp_observation(
                observations[name], digest=metadata["sha256"], runtime=runtime, session=session,
                installed=Path(_strip_verbatim_prefix(installed["installed_path"])),
                provider=self.active_path,
                native_artifacts=self._native_records(lock),
            ):
                return False
        return True

    def _discovery_evidence(
        self, lock: dict[str, object], *, consumer_key: str | None = None,
    ) -> dict[str, object]:
        self._assert_capability_home_safe(allow_missing=True)
        active_receipt = _read_json(self.active_receipt_path)
        consumer_key = consumer_key or _consumer_key(self.project_root)
        registry = _read_json(self.registry_path) or {}
        rows = registry.get("consumers")
        row = rows.get(consumer_key) if isinstance(rows, dict) else None
        if registry.get("schema_version") == 3 and isinstance(row, dict) and "detached" in row:
            active_receipt = None  # A detached row never claims stale receipt evidence.
        source = lock.get("source")
        plugins = lock.get("plugins")
        commit = source.get("commit") if isinstance(source, dict) else None
        expected_skills = self._expected_runtime_skills(lock)
        expected_hooks = self._expected_runtime_hooks(lock)
        assert isinstance(plugins, dict)  # validated by _expected_runtime_skills
        expected_plugins = {
            name: metadata.get("sha256")
            for name, metadata in plugins.items()
            if isinstance(metadata, dict)
        }
        installation_sessions = (
            active_receipt.get("installation_sessions")
            if isinstance(active_receipt, dict)
            else None
        )
        consumer_sessions = (
            installation_sessions.get(consumer_key)
            if isinstance(installation_sessions, dict)
            else None
        )
        consumer_receipts = None
        if isinstance(active_receipt, dict):
            discovery = active_receipt.get("discovery")
            if isinstance(discovery, dict):
                candidate = discovery.get(consumer_key)
                if isinstance(candidate, dict):
                    consumer_receipts = candidate

        evidence: dict[str, object] = {}
        required_runtimes = set(self.config.required_runtimes)
        verified = True
        for runtime in _RUNTIMES:
            required = runtime in required_runtimes
            receipt = (
                consumer_receipts.get(runtime) if isinstance(consumer_receipts, dict) else None
            )
            if not isinstance(receipt, dict):
                evidence[runtime] = {"status": "missing", "required": required}
                if required:
                    verified = False
                continue
            observed = receipt.get("observed_skills")
            observed_set = (
                {item for item in observed if isinstance(item, str)}
                if isinstance(observed, list)
                else set()
            )
            missing = sorted(expected_skills - observed_set)
            observed_hooks = receipt.get("observed_hooks")
            observed_hook_set = (
                {item for item in observed_hooks if isinstance(item, str)}
                if isinstance(observed_hooks, list)
                else set()
            )
            missing_hooks = sorted(expected_hooks - observed_hook_set)
            session_id = receipt.get("session_id")
            installation_session = (
                consumer_sessions.get(runtime) if isinstance(consumer_sessions, dict) else None
            )
            if receipt.get("commit") != commit or receipt.get("plugins") != expected_plugins:
                status = "provider-mismatch"
            elif not isinstance(session_id, str) or _SESSION_ID.fullmatch(session_id) is None:
                status = "session-invalid"
            elif isinstance(installation_session, str) and session_id == installation_session:
                status = "session-stale"
            elif missing:
                status = "skills-missing"
            elif missing_hooks:
                status = "hooks-missing"
            elif (
                expected_hooks
                and receipt.get("attestation_kind") not in {
                    "operator-observed-runtime-catalog-and-hooks",
                    "operator-observed-runtime-catalog-hooks-and-mcp",
                }
            ):
                status = "hook-attestation-invalid"
            elif not self._mcp_observations_valid(
                lock, runtime, session_id, receipt.get("observed_mcp"),
            ):
                status = "mcp-attestation-invalid"
            elif any(name in self.config.plugin_mcp for name in plugins) and receipt.get(
                "attestation_kind"
            ) != "operator-observed-runtime-catalog-hooks-and-mcp":
                status = "mcp-attestation-invalid"
            else:
                status = "verified"
            evidence[runtime] = {
                "status": status,
                "missing_skills": missing,
                "missing_hooks": missing_hooks,
                "required": required,
            }
            if required:
                verified = verified and status == "verified"
        if verified and any(name in self.config.plugin_mcp for name in plugins):
            for name in set(plugins) & set(self.config.plugin_mcp):
                signatures = {
                    (consumer_receipts[runtime]["observed_mcp"][name]["tools_list"]["sha256"],
                     consumer_receipts[runtime]["observed_mcp"][name]["tools_list"]["bytes"])
                    for runtime in self.config.required_runtimes
                }
                if len(signatures) != 1:
                    verified = False
                    for runtime in self.config.required_runtimes:
                        evidence[runtime]["status"] = "mcp-schema-parity-mismatch"
        return {
            "status": "verified" if verified else "incomplete",
            "required_runtimes": list(self.config.required_runtimes),
            "runtimes": evidence,
        }

    def finalize(
        self, *, apply: bool = False, after_restart: bool = False, _bracketed: bool = False
    ) -> dict[str, object]:
        if apply:
            with self._capability_apply_guard():
                return self._finalize(apply=True, after_restart=after_restart)
        if _bracketed:
            return self._finalize(apply=False, after_restart=after_restart)
        return self._consistent_read(
            "finalize",
            lambda r: r.finalize(after_restart=after_restart, _bracketed=True),
            "ready_to_finalize",
        )

    def _finalize(self, *, apply: bool, after_restart: bool) -> dict[str, object]:
        self._assert_capability_home_safe(allow_missing=True)
        if apply:
            self._assert_project_lock_path_safe()
        lock = self._load_lock()
        if lock is None:
            raise CapabilityError("capabilities must be synced before activation can be finalized")
        locked_plugins = lock.get("plugins")
        if not isinstance(locked_plugins, dict) or not self._active_integrity(
            lock, tuple(locked_plugins)
        ):
            raise CapabilityError("active capability provider failed current validation")
        evidence = self._activation_evidence(lock, require_active_receipt=False)
        discovery = self._discovery_evidence(lock)
        result: dict[str, object] = {
            "operation": "finalize",
            "dry_run": not apply,
            "after_restart": after_restart,
            "activation": evidence,
            "discovery": discovery,
        }
        if not apply:
            result["ready_to_finalize"] = (
                evidence.get("status") == "verified" and discovery.get("status") == "verified"
            )
            return result
        if not after_restart:
            raise CapabilityError("finalize --apply requires --after-restart attestation")
        if evidence.get("status") != "verified":
            raise CapabilityError("runtime plugin installation could not be verified")
        if discovery.get("status") != "verified":
            raise CapabilityError("required runtime skill discovery receipts are incomplete")
        registration = lock.get("registration")
        if not isinstance(registration, dict):
            raise CapabilityError("capability lock registration field is invalid")
        registration["status"] = "active"
        registration["finalized_at"] = datetime.now(UTC).isoformat()
        transition = self._generation_transition
        if transition is not None and transition.marker is not None:
            start, _ = self._generation_writer_start(transition)
        _atomic_write_json(self.lock_path, lock)
        active_receipt = _read_json(self.active_receipt_path) or {"schema_version": 1}
        active_receipt["activation"] = evidence.get("runtimes")
        active_receipt["finalized_at"] = registration["finalized_at"]
        _atomic_write_json(self.active_receipt_path, active_receipt)
        if transition is not None and transition.marker is not None:
            self._generation_writer_finish(transition, start, active_receipt, lock)
        result["dry_run"] = False
        result["activation"] = {**evidence, "status": "active"}
        return result

    def _activation_evidence(
        self,
        lock: dict[str, object],
        *,
        require_active_receipt: bool = True,
    ) -> dict[str, object]:
        registration = lock.get("registration")
        plugins = lock.get("plugins")
        if not isinstance(registration, dict) or not isinstance(plugins, dict):
            return {"status": "invalid-lock", "runtimes": {}}
        runtime_plugins = plugins
        active_receipt = _read_json(self.active_receipt_path)
        if isinstance(active_receipt, dict) and isinstance(active_receipt.get("plugins"), dict):
            runtime_plugins = {
                name: {"sha256": digest}
                for name, digest in active_receipt["plugins"].items()
                if isinstance(name, str) and isinstance(digest, str)
            }
        runtime_results = {
            "claude-code": self._probe_runtime(
                "claude", ["plugin", "list", "--json"], runtime_plugins
            ),
            "codex-cli-desktop": self._probe_runtime(
                "codex", ["plugin", "list", "--json"], runtime_plugins
            ),
        }
        verified = all(
            runtime_results[runtime].get("verified") is True
            for runtime in self.config.required_runtimes
        )
        if not verified:
            status = "cli-evidence-missing"
        elif require_active_receipt and registration.get("status") != "active":
            status = "restart-required"
        else:
            status = "active" if registration.get("status") == "active" else "verified"
        return {
            "status": status,
            "required_runtimes": list(self.config.required_runtimes),
            "runtimes": runtime_results,
        }

    def _runtime_cwd(self, executable: str) -> Path:
        if executable == "codex" and self.codex_home.is_dir():
            return self.codex_home
        if executable == "claude" and self.user_home.is_dir():
            return self.user_home
        return self.project_root

    def _codex_config(self) -> dict[str, object] | None:
        config_path = self.codex_home / "config.toml"
        if not config_path.is_file():
            return None
        try:
            payload = tomllib.loads(config_path.read_text(encoding="utf-8"))
        except (OSError, tomllib.TOMLDecodeError):
            return None
        return payload if isinstance(payload, dict) else None

    def _codex_persistence_error(self, config: dict[str, object] | None, plugin: str) -> str | None:
        if config is None:
            return "codex-config-missing-or-invalid"
        marketplaces = config.get("marketplaces")
        marketplace = marketplaces.get("mir-yoke") if isinstance(marketplaces, dict) else None
        if not isinstance(marketplace, dict):
            return "codex-marketplace-missing"
        if marketplace.get("source_type") != "local":
            return "codex-marketplace-not-local"
        source = marketplace.get("source")
        if not isinstance(source, str):
            return "codex-marketplace-source-missing"
        try:
            source_path = _codex_source_path(source)
        except OSError:
            return "codex-marketplace-source-invalid"
        if source_path != self.active_path:
            return "codex-marketplace-source-mismatch"
        plugins = config.get("plugins")
        plugin_config = plugins.get(f"{plugin}@mir-yoke") if isinstance(plugins, dict) else None
        if not isinstance(plugin_config, dict) or plugin_config.get("enabled") is not True:
            return "codex-plugin-not-persistently-enabled"
        return None

    def _codex_enabled_plugins(self, config: dict[str, object] | None) -> set[str] | None:
        if config is None:
            return None
        plugins = config.get("plugins")
        if not isinstance(plugins, dict):
            return set()
        return {
            name.removesuffix("@mir-yoke")
            for name, metadata in plugins.items()
            if isinstance(name, str)
            and name.endswith("@mir-yoke")
            and isinstance(metadata, dict)
            and metadata.get("enabled") is True
        }

    def _codex_path_safe(self, candidate: Path) -> bool:
        if self._codex_home_identity is not None and not self._codex_home_identity_current():
            return False
        if self._codex_home_identity is None and (
            self._codex_home_anchor.exists() or self._codex_home_anchor.is_symlink()
        ):
            return False
        try:
            relative = candidate.relative_to(self._codex_home_anchor)
        except ValueError:
            return False
        current = Path(self._codex_home_anchor.anchor)
        for component in (*self._codex_home_anchor.parts[1:], *relative.parts):
            current /= component
            try:
                mode = current.lstat().st_mode
            except FileNotFoundError:
                break
            except OSError:
                return False
            if stat.S_ISLNK(mode) or not stat.S_ISDIR(mode):
                return False
        try:
            candidate.resolve().relative_to(self._codex_home_anchor)
        except (OSError, ValueError):
            return False
        return True

    def _codex_cache_path(
        self, entry: dict[str, object], plugin: str
    ) -> tuple[Path | None, str | None]:
        version = entry.get("version")
        if not isinstance(version, str) or _PLUGIN_VERSION.fullmatch(version) is None:
            return None, "codex-plugin-version-invalid"
        cache_path = self._codex_home_anchor / "plugins" / "cache" / "mir-yoke" / plugin / version
        if not self._codex_path_safe(cache_path):
            return None, "codex-plugin-cache-path-unsafe"
        return cache_path, None

    def _probe_runtime(
        self,
        executable: str,
        args: Sequence[str],
        locked_plugins: dict[str, object],
    ) -> dict[str, object]:
        try:
            self._assert_capability_home_safe(allow_missing=True)
        except CapabilityError:
            return {"verified": False, "reason": "capability-home-unsafe"}
        resolved = self.which(executable)
        if resolved is None:
            return {"verified": False, "reason": "cli-missing"}
        if executable == "codex" and (
            self._codex_home_identity is None
            or not self._codex_path_safe(self._codex_home_anchor / "plugins" / "cache")
        ):
            return {"verified": False, "reason": "codex-home-unsafe"}
        completed = self.command_runner(
            [resolved, *args],
            cwd=self._runtime_cwd(executable),
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            check=False,
        )
        if completed.returncode != 0:
            return {
                "verified": False,
                "reason": "list-failed",
                "detail": completed.stderr.strip(),
            }
        try:
            payload = json.loads(completed.stdout)
        except json.JSONDecodeError:
            return {"verified": False, "reason": "invalid-json"}
        entries = _plugin_entries(payload)
        codex_config = self._codex_config() if executable == "codex" else None
        evidence: dict[str, object] = {}
        verified = True
        expected_names = set(locked_plugins)
        if executable == "codex":
            configured = self._codex_enabled_plugins(codex_config)
            if configured != expected_names:
                evidence["persistent-config"] = {
                    "status": "enabled-set-mismatch",
                    "expected": sorted(expected_names),
                    "configured": sorted(configured) if configured is not None else None,
                }
                verified = False
        unexpected = sorted(
            {
                name
                for entry in entries
                if (name := _plugin_name(entry)) in self.config.plugins
                and name not in expected_names
                and (entry.get("enabled") is True or entry.get("status") == "enabled")
            }
        )
        for name in unexpected:
            evidence[name] = {"status": "unexpected-enabled"}
            verified = False
        for name, metadata in locked_plugins.items():
            expected = metadata.get("sha256") if isinstance(metadata, dict) else None
            matches = [entry for entry in entries if _plugin_name(entry) == name]
            project_rows: list[dict[str, object]] = []
            if executable == "claude" and len(matches) > 1:
                # A repository that switches the plugin on adds its own row beside the account
                # row. The account row alone is the install record.
                account_rows = [entry for entry in matches if entry.get("scope") == "user"]
                if len(account_rows) == 1:
                    project_rows = [entry for entry in matches if entry is not account_rows[0]]
                    matches = account_rows
            if len(matches) != 1:
                evidence[name] = {"status": "missing-or-duplicate"}
                verified = False
                continue
            entry = matches[0]
            enabled = entry.get("enabled") is True or entry.get("status") == "enabled"
            claude_scope_mismatch = executable == "claude" and entry.get("scope") != "user"
            if executable == "codex":
                persistence_error = self._codex_persistence_error(codex_config, name)
                installed_path, cache_error = self._codex_cache_path(entry, name)
                path_error = persistence_error or cache_error
            else:
                raw_path = _installed_path(entry)
                installed_path = (
                    Path(_strip_verbatim_prefix(raw_path)).expanduser()
                    if raw_path is not None else None
                )
                path_error = None if installed_path is not None else "installed-path-missing"
            if not enabled:
                evidence[name] = {"status": "disabled"}
                verified = False
            elif claude_scope_mismatch:
                evidence[name] = {
                    "status": "scope-mismatch",
                    "actual_scope": entry.get("scope"),
                    "expected_scope": "user",
                }
                verified = False
            elif path_error is not None or installed_path is None:
                evidence[name] = {"status": path_error or "installed-path-missing"}
                verified = False
            elif any(_installed_path(row) != _installed_path(entry) for row in project_rows):
                # Such a row would serve other bytes than the ones verified below.
                evidence[name] = {"status": "project-row-path-mismatch"}
                verified = False
            else:
                try:
                    actual = self._materialized_plugin(
                        installed_path, name, package_kind=self.config.plugin_kinds[name],
                        digest_only=name not in self.config.plugin_mcp,
                    )
                except CapabilityError:
                    actual = None
                if actual != expected:
                    evidence[name] = {
                        "status": "digest-mismatch",
                        "installed_path": str(installed_path),
                    }
                    verified = False
                else:
                    evidence[name] = {
                        "status": "enabled",
                        "installed_path": str(installed_path),
                        "sha256": actual,
                    }
        return {"verified": verified, "plugins": evidence}

    def _execute(
        self, operation: str, *, profile: str | None, apply: bool, mcp: bool | None = None,
    ) -> dict[str, object]:
        lock = self._load_lock()
        resolved_profile, pack = self._profile(profile, lock, mcp)
        remote_commit = self.git.resolve(self.config.source_url, self.config.source_ref)
        locked_commit = None
        if lock and isinstance(lock.get("source"), dict):
            locked_commit = lock["source"].get("commit")
        current_key = _consumer_key(self.project_root)
        registry = self._load_registry()
        consumers = registry.get("consumers")
        current_consumer = consumers.get(current_key) if isinstance(consumers, dict) else None
        active_commit = registry.get("active_commit")
        pending_local_update = (
            operation == "update"
            and registry.get("schema_version") == 3
            and isinstance(current_consumer, dict)
            and isinstance(active_commit, str)
            and _SHA.fullmatch(active_commit) is not None
            and current_consumer.get("commit") != active_commit
        )
        if pending_local_update:
            self._use_receipt_bound_active_config()
        elif (
            operation in {"sync", "check"}
            and lock and locked_commit and locked_commit == active_commit
            and registry.get("schema_version") == 3
            and isinstance(lock.get("profile"), str)
            and lock.get("profile") in self.config.packs
        ):
            # Update preserves modern project configs. A fresh CLI must not export
            # retired paths from that older pack against the newly locked commit.
            enrolled = self.config.packs[lock["profile"]]
            if any(
                isinstance(entries := lock.get(kind), dict) and set(paths) - entries.keys()
                for kind, paths in (("agents", enrolled.agents), ("commands", enrolled.commands))
            ):
                active = copy(self)
                active._use_receipt_bound_active_config()
                agents = tuple(p for p in self.config.agents if p in active.config.agents)
                commands = {p: s for p, s in self.config.commands.items()
                            if p in active.config.commands}
                self = copy(self)
                self.config = replace(self.config, agents=agents, commands=commands)
                pack = replace(
                    pack,
                    agents=tuple(p for p in pack.agents if p in agents),
                    commands=tuple(p for p in pack.commands if p in commands),
                )
        if pending_local_update:
            resolved_profile, pack = self._profile(profile, lock, mcp)
            remote_commit = self.git.resolve(self.config.source_url, self.config.source_ref)
        if (
            operation == "sync"
            and not pending_local_update
            and self.config.source_schema_version >= 4
            and isinstance(locked_commit, str)
            and _SHA.fullmatch(locked_commit)
            and locked_commit != remote_commit
        ):
            locked_plugins = lock.get("plugins") if lock else None
            if not isinstance(locked_plugins, dict):
                raise CapabilityError("capability lock plugins field is invalid")
            missing_selected = sorted(set(pack.plugins) - set(locked_plugins))
            if missing_selected:
                raise CapabilityError(
                    "capability source update required before sync: the current lock lacks "
                    "newly selected plugins ("
                    + ", ".join(missing_selected)
                    + "); run 'mir capability update --apply'"
                )
        desired_commit = (
            active_commit
            if pending_local_update
            else locked_commit
            if operation == "sync"
            and isinstance(locked_commit, str)
            and _SHA.fullmatch(locked_commit)
            else remote_commit
        )
        if not isinstance(desired_commit, str) or _SHA.fullmatch(desired_commit) is None:
            raise CapabilityError("required capability commit is invalid")
        with tempfile.TemporaryDirectory(prefix="mir-capability-check-") as raw_temp:
            checkout = Path(raw_temp) / "checkout"
            target_config = self.config
            if operation == "update" and not pending_local_update:
                probe = Path(raw_temp) / "config-probe"
                self.git.export(
                    self.config.source_url, self.config.source_ref, desired_commit,
                    ["config/capability-sources.json"], probe,
                )
                target_config = load_capability_config(probe / "config/capability-sources.json")
            export_paths = [
                "config/capability-sources.json",
                *_MARKETPLACE_PATHS,
                *target_config.plugins.values(),
                *target_config.agents,
                *target_config.commands,
            ]
            if target_config.repo_kinds is not None:
                export_paths.append(target_config.repo_kinds)
            self.git.export(
                self.config.source_url,
                self.config.source_ref,
                desired_commit,
                [*export_paths, ".mir/capability-lock.json"],
                checkout,
            )
            if operation == "update" and not pending_local_update:
                self.config = self._with_consumer_acknowledgements(
                    load_capability_config(checkout / "config" / "capability-sources.json"),
                    load_consumer_acknowledgements(self._acknowledgements_path),
                )
                resolved_profile, pack = self._profile(profile, lock, mcp)
            native_artifacts = self._provider_native_records(checkout)
            plugin_hashes = {
                name: _validate_plugin(
                    checkout / path,
                    name,
                    package_kind=self.config.plugin_kinds[name],
                )
                for name, path in self.config.plugins.items()
            }
            active_names = registry.get("active_plugins", {})
            self._assert_active_digest_acknowledgements(
                plugin_hashes,
                tuple(set(pack.plugins) | set(active_names)),
            )
            marketplace_hashes = _validate_marketplaces(checkout, self.config)
            for name, expected_skills in self.config.plugin_skills.items():
                actual_skills = {
                    path.parent.name
                    for path in (checkout / self.config.plugins[name] / "skills").glob("*/SKILL.md")
                }
                if actual_skills != set(expected_skills):
                    raise CapabilityError(f"remote plugin skill inventory drift: {name}")
            agent_hashes = {path: _file_digest(checkout / path) for path in self.config.agents}
            command_hashes = {path: _file_digest(checkout / path) for path in self.config.commands}
            skill_names = _skill_names(checkout, self.config, pack.plugins)
            collisions = _standalone_collisions(skill_names, self.project_root, self.user_home)
            agent_changes = self._agent_changes(lock, agent_hashes, pack.agents)
            command_changes = self._command_changes(lock, command_hashes, pack.commands)
            retired = self._retired_files(lock, agent_changes, command_changes)
            missing_project_paths = self._missing_project_paths()
            result: dict[str, object] = {
                "operation": operation,
                "dry_run": not apply,
                "profile": resolved_profile,
                "plugins": list(pack.plugins),
                "locked_commit": locked_commit,
                "remote_commit": remote_commit,
                "required_commit": desired_commit,
                "update_available": bool(locked_commit and locked_commit != remote_commit),
                "pending_local_update": pending_local_update,
                "collisions": collisions,
                "missing_project_paths": missing_project_paths,
                "agent_changes": agent_changes,
                "command_changes": command_changes,
                "command_skill_map": {path: self.config.commands[path] for path in pack.commands},
                "native_artifacts": self._native_placement_plan(native_artifacts),
                "managed_surfaces": self._managed_surfaces(pack),
                "runtime_support": self.config.runtime_support,
            }
            if operation == "check" or not apply:
                # Apply re-runs this enrollment check; the preview must share its verdict.
                enrollment_valid = True
                try:
                    self._current_binding_for_apply(
                        lock, registry, self._load_consumer_bindings(), current_key
                    )
                except CapabilityError:
                    enrollment_valid = False
                result["ready_to_apply"] = (
                    enrollment_valid
                    and not collisions
                    and not missing_project_paths
                    and not any(value == "diverged" for value in agent_changes.values())
                    and not any(value == "diverged" for value in command_changes.values())
                )
                return result
            if collisions:
                joined = "\n- ".join(collisions)
                raise CapabilityError(
                    "standalone skill collision detected; move or disable it explicitly before "
                    f"applying (nothing was removed):\n- {joined}"
                )
            if missing_project_paths:
                joined = ", ".join(missing_project_paths)
                raise CapabilityError(f"required project harness paths are missing: {joined}")
            divergent_agents = [
                path for path, state in agent_changes.items() if state == "diverged"
            ]
            if divergent_agents:
                joined = ", ".join(divergent_agents)
                raise CapabilityError(
                    "project-local agents diverged from the trusted source or prior lock; "
                    f"refusing overwrite: {joined}"
                )
            divergent_commands = [
                path for path, state in command_changes.items() if state == "diverged"
            ]
            if divergent_commands:
                joined = ", ".join(divergent_commands)
                raise CapabilityError(
                    "project-local command diverged from the trusted source or prior lock; "
                    f"refusing overwrite: {joined}"
                )
            registration = self._apply(
                checkout=checkout,
                native_artifacts=native_artifacts,
                commit=desired_commit,
                profile=resolved_profile,
                selected_plugins=pack.plugins,
                selected_agents=pack.agents,
                selected_commands=pack.commands,
                plugin_hashes=plugin_hashes,
                marketplace_hashes=marketplace_hashes,
                agent_hashes=agent_hashes,
                command_hashes=command_hashes,
                retired=retired,
                update_config=(operation == "update"
                               and self._enrollment_config.source_schema_version == 1),
            )
            result["dry_run"] = False
            result["applied"] = True
            result["materialized_root"] = str(self.active_path)
            result["registration_status"] = registration["status"]
            result["account_pointer"] = registration["account_pointer"]
            if "previous_capability_cleanup" in registration:
                result["previous_capability_cleanup"] = registration["previous_capability_cleanup"]
            result.update((k, v) for k, v in registration.items() if k.startswith("detached_"))
            if registration["status"] != "restart-required":
                raise CapabilityError(
                    "runtime plugin registration failed; inspect capability status evidence"
                )
            return result

    def _retired_files(
        self, lock: dict | None, agent_changes: dict[str, str], command_changes: dict[str, str]
    ) -> dict[str, str]:
        """Report files outside both deliverable inventories and pin removals to old bytes."""
        removals = {}
        for kind, inventory, changes in (
            ("agents", self.config.agents, agent_changes),
            ("commands", self.config.commands, command_changes),
        ):
            previous = lock.get(kind, {}) if lock else {}
            if not isinstance(previous, dict):
                raise CapabilityError(f"capability lock {kind} field is invalid")
            for path in sorted(previous.keys() - set(inventory)):
                metadata = previous[path]
                digest = metadata.get("sha256") if isinstance(metadata, dict) else None
                # A lock alone must never nominate an arbitrary project file for deletion.
                if (
                    not re.fullmatch(rf"\.claude/{kind}/[^/\\:\0]+\.md", path)
                    or not isinstance(digest, str)
                    or not re.fullmatch("[0-9a-f]{64}", digest)
                    or metadata.get("project_path") != path
                    or any(
                        _converted_path_key(Path(path)) == _converted_path_key(Path(current))
                        for current in inventory
                    )
                ):
                    raise CapabilityError(f"invalid retired {kind} path or lock entry: {path}")
                target = self._project_target(path)
                try:
                    mode = target.lstat().st_mode
                except FileNotFoundError:
                    continue
                if not stat.S_ISREG(mode):
                    changes[path] = "diverged"
                elif _file_digest(target) == digest:
                    changes[path] = "remove"
                    removals[path] = digest
                else:
                    changes[path] = "kept-locally-changed"
        return removals

    def _check_retired_files(self, lock, removals):
        changes = {}
        current = self._retired_files(lock, changes, changes)
        if current != removals or "diverged" in changes.values():
            raise CapabilityError("retired file plan changed before apply")

    def _agent_changes(
        self,
        lock: dict[str, object] | None,
        desired: dict[str, str],
        selected_agents: Sequence[str],
    ) -> dict[str, str]:
        previous = lock.get("agents", {}) if lock else {}
        if not isinstance(previous, dict):
            raise CapabilityError("capability lock agents field is invalid")
        selected = set(selected_agents)
        changes: dict[str, str] = {}
        for path, digest in desired.items():
            old = previous.get(path)
            old_digest = old.get("sha256") if isinstance(old, dict) else None
            target = self._project_target(path)
            if path not in selected:
                if path in self.config.provider_local_agents:
                    if not target.exists() and not target.is_symlink():
                        changes[path] = "absent"
                    elif (
                        target.is_file()
                        and not target.is_symlink()
                        and _file_digest(target) == digest
                    ):
                        changes[path] = "provider-local"
                    else:
                        changes[path] = "provider-local-diverged"
                    continue
                if not target.exists() and not target.is_symlink():
                    changes[path] = "absent"
                elif (
                    target.is_file()
                    and not target.is_symlink()
                    and _file_digest(target)
                    in {
                        digest,
                        old_digest,
                    }
                ):
                    changes[path] = "remove"
                else:
                    changes[path] = "diverged"
                continue
            if old_digest is not None:
                if (
                    not target.is_file()
                    or target.is_symlink()
                    or _file_digest(target) != old_digest
                ):
                    changes[path] = "diverged"
                elif old_digest == digest:
                    changes[path] = "unchanged"
                else:
                    changes[path] = "update"
            elif target.is_file() and not target.is_symlink():
                changes[path] = "unchanged" if _file_digest(target) == digest else "diverged"
            elif target.exists() or target.is_symlink():
                changes[path] = "diverged"
            else:
                changes[path] = "add"
        return changes

    def _command_changes(
        self,
        lock: dict[str, object] | None,
        desired: dict[str, str],
        selected_commands: Sequence[str],
    ) -> dict[str, str]:
        previous = lock.get("commands", {}) if lock else {}
        if not isinstance(previous, dict):
            raise CapabilityError("capability lock commands field is invalid")
        selected = set(selected_commands)
        changes: dict[str, str] = {}
        for path, digest in desired.items():
            old = previous.get(path)
            old_digest = old.get("sha256") if isinstance(old, dict) else None
            target = self._project_target(path)
            if path not in selected:
                if not target.exists() and not target.is_symlink():
                    changes[path] = "absent"
                elif (
                    target.is_file()
                    and not target.is_symlink()
                    and _file_digest(target) in {digest, old_digest}
                ):
                    changes[path] = "remove"
                else:
                    changes[path] = "diverged"
                continue
            if old_digest is not None:
                if (
                    not target.is_file()
                    or target.is_symlink()
                    or _file_digest(target) != old_digest
                ):
                    changes[path] = "diverged"
                elif old_digest == digest:
                    changes[path] = "unchanged"
                else:
                    changes[path] = "update"
            elif target.is_file() and not target.is_symlink():
                changes[path] = "unchanged" if _file_digest(target) == digest else "diverged"
            elif target.exists() or target.is_symlink():
                changes[path] = "diverged"
            else:
                changes[path] = "add"
        return changes

    def _assert_global_version(
        self,
        commit: str,
        selected_plugins: Sequence[str],
        plugin_hashes: dict[str, str],
        bindings: dict[str, str],
        pending_binding: str | None,
    ) -> dict[str, object]:
        registry = self._load_registry()
        consumers = registry.get("consumers")
        schema_version = registry.get("schema_version")
        if schema_version not in {1, 2, 3} or not isinstance(consumers, dict):
            raise CapabilityError("global consumer registry is invalid")
        if self.config.source_schema_version < 3:
            for key, row in consumers.items() if schema_version == 3 else ():
                if isinstance(row, dict) and "detached" in row:
                    # Bound and well formed; the legacy union then verifies the lock by path.
                    self._detached_plugin_names(key, row, bindings, {})
            return registry
        if schema_version in {1, 2} and consumers:
            active_receipt = _read_json(self.active_receipt_path)
            active_commit = registry.get("active_commit")
            if (
                not isinstance(active_receipt, dict)
                or active_receipt.get("commit") != active_commit
                or not isinstance(active_commit, str)
            ):
                raise CapabilityError("global consumer registry is invalid")
            try:
                legacy = active_receipt.get("schema_version") == 1
                names = set(self.config.plugins)
                if legacy:
                    names = set()
                    for entry in consumers.values():
                        required = entry.get("plugins") if isinstance(entry, dict) else None
                        if not isinstance(required, dict):
                            raise CapabilityError("legacy consumer plugins are invalid")
                        names.update(required)
                active_hashes = {
                    plugin: self._materialized_plugin(
                        self.active_path / self.config.plugins[plugin],
                        plugin,
                        package_kind="skills" if legacy else self.config.plugin_kinds[plugin],
                    )
                    for plugin in names
                    if plugin in self.config.plugins
                }
                if legacy:
                    active_hashes = {
                        plugin: _legacy_tree_digest(self.active_path / self.config.plugins[plugin])
                        for plugin in active_hashes
                    }
                if legacy and (
                    active_receipt.get("source_url") != self.config.source_url
                    or _codex_source_path(str(active_receipt.get("materialized_root")))
                    != self.active_path
                    or active_receipt.get("plugins") != active_hashes
                ):
                    raise CapabilityError("legacy active receipt is invalid")
            except (CapabilityError, OSError) as exc:
                raise CapabilityError("global consumer registry is invalid") from exc
            if (
                self._consumer_union(
                    consumers,
                    active_commit,
                    active_hashes,
                    bindings=bindings,
                )
                is None
            ):
                raise CapabilityError("global consumer registry is invalid")
            return registry
        if any(isinstance(row, dict) and "detached" in row for row in consumers.values()):
            reader = copy(self)
            reader._returning_caller = _consumer_key(self.project_root)
            reader._registered_plugin_names(consumers, bindings, inventory=plugin_hashes)
            return registry
        self._registered_plugin_names(consumers, bindings)
        return registry

    def _verify_legacy_schema3_prior(self) -> dict[str, str]:
        """Prove the prior registration under the legacy apply guard without sampling peers."""

        def read_document(path):
            if path.is_symlink():
                raise ValueError("unsafe prior document")
            return _read_json(path)

        def same(value, expected):
            return json.dumps(value, sort_keys=True) == json.dumps(expected, sort_keys=True)

        member = "prior-state"
        try:
            self._assert_capability_home_safe(allow_missing=False)
            active = _directory_identity(self.active_path)
            if active is None or os.path.isjunction(self.active_path):
                raise ValueError("unsafe active directory")
            member = "registry"
            registry = read_document(self.registry_path) or {}
            schema, rows = registry.get("schema_version"), registry.get("consumers")
            if type(schema) is not int or schema != 3 or not isinstance(rows, dict) or not rows:
                raise ValueError("invalid prior registry")
            for key in rows:
                path = Path(key)
                canonical = os.path.normcase(os.path.normpath(_strip_verbatim_prefix(key)))
                absolute = path.is_absolute() and path.anchor not in (key, "//")
                names = not path.drive or all(map(_WINDOWS_NAME.fullmatch, path.parts[1:]))
                names = names and path.drive[:3] not in ("\\\\.", "\\\\?")
                if not absolute or not names or "\0" in key or key != canonical:
                    raise ValueError("invalid consumer key")
            member = "active-receipt"
            receipt = read_document(self.active_receipt_path) or {}
            if type(receipt.get("schema_version")) is not int or receipt["schema_version"] != 2:
                raise ValueError("invalid prior receipt")
            member = "bindings"
            bindings = self._load_consumer_bindings(strict_schema=True)
            if rows.keys() != bindings.keys() or any(
                not isinstance(row, dict) or row.get("binding") != bindings[key]
                for key, row in rows.items()
            ):
                raise ValueError("unbound consumer registry")
            member = "active-config"
            prior = copy(self)
            prior._use_receipt_bound_active_config()
            member = "active-receipt"
            prior._provider_only = True
            prior._returning_caller = _consumer_key(self.project_root)
            verify_inventory = prior._provider_active_integrity
            if prior.config.source_schema_version < 3 or not verify_inventory(receipt):
                raise ValueError("unverified active inventory")
            member = "registry"
            union = prior._schema2_active_union(
                registry, receipt, receipt["materialized_plugins"], bindings=bindings
            )
            if union is None or any(
                row["plugins"].items() - union.items()
                for row in rows.values()
                if row["commit"] == registry["active_commit"] and "detached" not in row
            ):
                raise ValueError("unverified consumer union")
            member = "current-enrollment"
            key, lock = _consumer_key(self.project_root), prior._load_lock(regular=True)
            if lock is not None or key in rows:
                row = rows.get(key, {})
                binding = prior._converted_caller_binding(lock, row, bindings.get(key))
                enrolled = prior._converted_lock_with_export_ref(lock)
                commit, config = row["commit"], prior.config
                expected = dict(url=config.source_url, ref=config.source_ref, commit=commit)
                if enrolled["source"] != expected or (
                    commit == registry["active_commit"]
                    and not prior._consumer_lock_fields_match(enrolled, row, commit, binding, None)
                ):
                    raise ValueError("unverified caller source or selections")
            member = "runtime-registration"
            if not prior._legacy_prior_registration_matches(union):
                raise ValueError("unverified runtime registration")
            member = "prior-state"
            self._assert_capability_home_safe(allow_missing=False)
            if (
                not same(read_document(self.registry_path), registry)
                or not same(read_document(self.active_receipt_path), receipt)
                or self._load_consumer_bindings(strict_schema=True) != bindings
                or not same(prior._load_lock(regular=True), lock)
                or _directory_identity(self.active_path) != active
                or self._active_config_path() != prior.config_path
                or _file_digest(prior.config_path) != receipt["config_sha256"]
                or not verify_inventory(receipt)
            ):
                raise ValueError("prior state changed during observation")
            return union
        except Exception as exc:
            if isinstance(exc, CapabilityError) and exc.member in _RUNTIMES:
                member = exc.member
        raise CapabilityError("unverified legacy prior", reason="mismatch", member=member) from None

    def _legacy_prior_registration_matches(self, union: dict[str, str]) -> bool:
        def read_config():
            path = self.codex_home / "config.toml"
            if not self._codex_home_identity_current() or path.is_symlink():
                raise ValueError("unsafe Codex config")
            return self._codex_config() or {}

        def read_list(runtime, *args):
            executable = "claude" if runtime == _RUNTIMES[0] else "codex"
            if (resolved := self.which(executable)) is None:
                raise ValueError("runtime CLI missing")
            result = self.command_runner(
                [resolved, *args],
                cwd=self._runtime_cwd(executable),
                stdin=subprocess.DEVNULL,
                capture_output=True,
                encoding="utf-8",
                timeout=30,
                check=False,
            )
            if result.returncode != 0:
                raise ValueError("runtime list failed")
            return json.loads(result.stdout)

        expected = ("mir-yoke", str(self.active_path), tuple(sorted(union)))
        return self._observe_prior_runtime(read_list, read_config) == dict.fromkeys(
            _RUNTIMES, expected
        )

    def _legacy_peer_faults(self, rows, bindings, commits) -> set[str]:
        """Sample attached peers under the apply guard; only verified local faults detach."""
        invalid = CapabilityError("invalid peer lock path", reason="invalid", member="project-lock")
        caller, faults, seen = _consumer_key(self.project_root), set(), set()
        homes = self._capability_home_anchor, self._codex_home_anchor, self.user_home / ".claude"
        shared = self.registry_path, self.consumer_bindings_path, self.active_receipt_path
        anchors = self.project_root, *homes
        for path in (*anchors, *shared, self.lock_path, self.lock_path.parent):
            try:
                seen.add(os.stat(path)[1:3])
            except FileNotFoundError:
                pass
            except OSError:
                raise invalid from None
        for key, row in rows.items():
            if key == caller or "detached" in row or row["commit"] not in commits:
                continue
            root = Path(_strip_verbatim_prefix(key))
            path = Path(root.anchor)
            try:
                for name in (*root.parts[1:], ".mir"):
                    path /= name
                    info = os.lstat(path)
                    if not stat.S_ISDIR(info.st_mode) or info[1:3] in seen:
                        raise invalid
                if self._registry_consumer_root(key) is None:
                    raise invalid
                path /= self.lock_path.name
                info = os.lstat(path)
                if not stat.S_ISREG(info.st_mode):
                    raise invalid
                flags = os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_NONBLOCK", 0)
                with open(os.open(path, flags), "rb") as stream:
                    if os.fstat(stream.fileno())[1:3] != info[1:3] or info[1:3] in seen:
                        raise invalid
                    seen.add(info[1:3])
                    data = stream.read()
            except FileNotFoundError:
                faults.add(key)
                continue
            except (OSError, ValueError):
                raise invalid from None
            try:
                lock = json.loads(data.decode("utf-8"))
                lock = lock if isinstance(lock, dict) else None
                binding = self._converted_caller_binding(lock, row, bindings.get(key))
                lock, commit = self._converted_lock_with_export_ref(lock), commits[1]
                source = dict(url=self.config.source_url, ref=self.config.source_ref, commit=commit)
                if row["commit"] == commit and (
                    lock["source"] != source
                    or not self._consumer_lock_fields_match(lock, row, commit, binding, None)
                ):
                    raise CapabilityError("peer enrollment changed")
            except (ValueError, RecursionError, CapabilityError):
                faults.add(key)
        above = set()
        for parent in (p for a in anchors if faults for p in a.parents):
            with contextlib.suppress(OSError):
                above.add(os.stat(parent)[1:3])
        for key in faults:
            self._detached_plugin_names(key, dict(rows[key], detached=True), bindings, {})
            try:  # A faulted root must not alias an ancestor of a protected path.
                if os.lstat(_strip_verbatim_prefix(key))[1:3] in above:
                    raise invalid
            except FileNotFoundError:
                continue
            except OSError:
                raise invalid from None
        return faults

    def _registered_plugin_names(
        self,
        consumers: object,
        bindings: dict[str, str],
        *,
        inventory: Mapping[str, str] | None = None,
        schema: int = 3,
    ) -> set[str]:
        if not isinstance(consumers, dict):
            raise CapabilityError("global consumer registry is invalid")
        names: set[str] = set()
        for root, entry in consumers.items():
            if schema == 3 and isinstance(entry, dict) and "detached" in entry:
                if inventory is None:
                    raise CapabilityError(
                        "unverified detached consumer row", reason="invalid", member="registry"
                    )
                if root == getattr(self, "_returning_caller", None) and entry["detached"] is True:
                    self._converted_check_consumer_row(entry)
                    names.update(entry["plugins"].keys() & inventory.keys())
                    continue
                names.update(self._detached_plugin_names(root, entry, bindings, inventory))
                continue
            if not isinstance(root, str) or not isinstance(entry, dict):
                raise CapabilityError("global consumer registry is invalid")
            commit_value = entry.get("commit")
            plugins = entry.get("plugins")
            profile = entry.get("profile")
            binding = bindings.get(root)
            if (
                not isinstance(commit_value, str)
                or _SHA.fullmatch(commit_value) is None
                or not isinstance(plugins, dict)
                or not isinstance(profile, str)
                or not isinstance(binding, str)
                or entry.get("binding") != binding
                or _CONSUMER_BINDING.fullmatch(binding) is None
            ):
                raise CapabilityError("global consumer registry is invalid")
            try:
                self.config.resolve_profile(profile)
            except CapabilityConfigError as exc:
                raise CapabilityError("global consumer registry is invalid") from exc
            for plugin, digest in plugins.items():
                if (
                    not isinstance(plugin, str)
                    or plugin not in self.config.plugins
                    or not isinstance(digest, str)
                    or _CONSUMER_BINDING.fullmatch(digest) is None
                ):
                    raise CapabilityError("global consumer registry is invalid")
                names.add(plugin)
        return names

    def _assert_agents_unchanged(self, lock: dict[str, object] | None) -> None:
        if lock is None:
            return
        previous = lock.get("agents")
        if not isinstance(previous, dict):
            raise CapabilityError("capability lock agents field is invalid")
        for source_path, metadata in previous.items():
            if not isinstance(source_path, str) or not isinstance(metadata, dict):
                raise CapabilityError("capability lock agent entry is invalid")
            if source_path not in self.config.agents:
                continue
            digest = metadata.get("sha256")
            target = self._project_target(source_path)
            if (
                not isinstance(digest, str)
                or not target.is_file()
                or target.is_symlink()
                or _file_digest(target) != digest
            ):
                raise CapabilityError(
                    f"project-local agent diverged from its lock; refusing overwrite: {source_path}"
                )

    def _assert_commands_unchanged(
        self, lock: dict[str, object] | None, *, allow_mapping_update: bool = False
    ) -> None:
        if lock is None or "commands" not in lock:
            return
        previous = lock.get("commands")
        if not isinstance(previous, dict):
            raise CapabilityError("capability lock commands field is invalid")
        for source_path, metadata in previous.items():
            if not isinstance(source_path, str) or not isinstance(metadata, dict):
                raise CapabilityError("capability lock command entry is invalid")
            if source_path not in self.config.commands:
                continue
            digest = metadata.get("sha256")
            codex_skill = metadata.get("codex_skill")
            target = self._project_target(source_path)
            if (
                not isinstance(digest, str)
                or (
                    not allow_mapping_update
                    and codex_skill != self.config.commands.get(source_path)
                )
                or not target.is_file()
                or target.is_symlink()
                or _file_digest(target) != digest
            ):
                raise CapabilityError(
                    "project-local command or Codex skill mapping diverged from its lock; "
                    "refusing overwrite: "
                    f"{source_path}"
                )

    def _generation_rollback_read(self, path, *, sync=False, with_mode=False):
        root, identity = self.project_root, self._project_root_identity
        if path.is_relative_to(self._capability_home_anchor):
            root, identity = self._capability_home_anchor, self._capability_home_identity
        parents, target = {root: identity}, path
        for directory in reversed(path.parents):
            if directory != root and directory.is_relative_to(root):
                if (identity := _recovery_directory(directory)) is None:
                    target = directory
                    break
                parents[directory] = identity
        changed = CapabilityError(f"rollback path changed during read: {path}")

        before = saved = None
        with _converted_file_parent(parents, target) as parent, contextlib.ExitStack() as opened:

            def stream_for(fd, mode):
                nonlocal before
                opened.callback(os.close, fd)
                before = os.fstat(fd)
                return os.fdopen(fd, mode, closefd=False)

            if target == path:
                saved = _recovery_file(Path(path.name), parent=parent, stream_for=stream_for)
            if sync and path == self.lock_path:
                os.fsync(parent)
            with _converted_file_parent(parents, target):
                if saved is None:
                    if _converted_entry_identity(parent, target.name) is not None:
                        raise changed
                    return None
                named = os.stat(path.name, dir_fd=parent, follow_symlinks=False)
                if not os.path.samestat(before, named) or before.st_ctime_ns != named.st_ctime_ns:
                    raise changed
                return saved if with_mode else saved[0]

    def _generation_rollback_tree(self, path, *, expected=None):
        before = path.lstat()
        if expected is not None and {"device": before.st_dev, "inode": before.st_ino} != expected:
            raise CapabilityError(f"rollback active identity changed: {path}")
        if stat.S_ISDIR(mode := before.st_mode):
            value = {child.name: self._generation_rollback_tree(child) for child in path.iterdir()}
        elif not stat.S_ISREG(mode) or (value := self._generation_rollback_read(path)) is None:
            raise CapabilityError(f"unsafe rollback tree entry: {path}")
        after = path.lstat()
        if not os.path.samestat(before, after) or before.st_ctime_ns != after.st_ctime_ns:
            raise CapabilityError(f"rollback tree entry changed: {path}")
        return before.st_mode, value

    def _generation_rollback_finish(self, transition, pins, active, snapshots, exc):
        try:
            if snapshots is None:
                return ()
            for path, expected in snapshots.items():
                if self._generation_rollback_read(path, sync=True) != expected:
                    return (path,)
            if pins["active"] is not None and (
                self._generation_rollback_tree(self.active_path, expected=pins["active"]) != active
            ):
                return (self.active_path,)
            if (restored := transition.pins()) == pins:
                transition.check()
                os.fsync(transition.parent)
                transition._generation_finish(verified=True, pins=restored)
        except BaseException as error:
            with contextlib.suppress(BaseException):
                exc.add_note(f"generation rollback verification failed: {error}")
        return ()

    def _apply(
        self,
        *,
        checkout: Path,
        native_artifacts: dict,
        commit: str,
        profile: str,
        selected_plugins: Sequence[str],
        selected_agents: Sequence[str],
        selected_commands: Sequence[str],
        plugin_hashes: dict[str, str],
        marketplace_hashes: dict[str, str],
        agent_hashes: dict[str, str],
        command_hashes: dict[str, str],
        retired: dict[str, str] | None = None,
        update_config: bool = False,
    ) -> dict[str, object]:
        with self._capability_apply_guard():
            self._assert_project_lock_path_safe()
            previous_lock = self._load_lock()
            self._check_retired_files(previous_lock, retired or {})
            self._assert_agents_unchanged(previous_lock)
            previous_source = previous_lock.get("source") if previous_lock else None
            previous_commit = (
                previous_source.get("commit") if isinstance(previous_source, dict) else None
            )
            self._assert_commands_unchanged(
                previous_lock, allow_mapping_update=previous_commit != commit
            )
            bindings = self._load_consumer_bindings()
            consumer_key = _consumer_key(self.project_root)
            pending_binding = self._current_binding_for_apply(
                previous_lock,
                self._load_registry(),
                bindings,
                consumer_key,
            )
            registry = self._assert_global_version(
                commit,
                selected_plugins,
                plugin_hashes,
                bindings,
                pending_binding,
            )
            schema3 = self.config.source_schema_version >= 3 and registry["schema_version"] == 3
            rows, proof = registry["consumers"], None
            commits = registry.get("active_commit"), commit
            worth = (  # A marker, or a peer _legacy_peer_faults would sample.
                "detached" in row
                or (key != consumer_key and "detached" not in row and row["commit"] in commits)
                for key, row in rows.items()
            )
            sampled = schema3 and _peer_detach_supported() and any(worth)
            if sampled:
                # Prove the live prior registration before any effect; defer an unused refusal.
                try:
                    proof = self._verify_legacy_schema3_prior()
                    # The proof read its own documents: tie it to the rows this attempt writes.
                    for member, held, read in (
                        ("bindings", bindings, self._load_consumer_bindings),
                        ("registry", registry, lambda: _read_json(self.registry_path)),
                    ):
                        with contextlib.suppress(Exception):
                            disk = json.dumps(read(), sort_keys=True)
                            if disk == json.dumps(held, sort_keys=True):
                                continue
                        raise CapabilityError("state changed", reason="mismatch", member=member)
                except CapabilityError as exc:
                    proof = exc
                early = self._legacy_peer_faults(rows, bindings, commits)
                if early or any("detached" in row for row in rows.values()):
                    if isinstance(proof, Exception):
                        raise proof
                for key in early:
                    rows[key]["detached"] = True
            retired_modes: dict[Path, int] = {}
            managed_file_snapshots = {
                self._project_target(path): (
                    self._project_target(path).read_bytes()
                    if self._project_target(path).is_file()
                    else None
                )
                for path in (*self.config.agents, *self.config.commands)
            }
            if update_config:
                config_target = self._project_target("config/capability-sources.json")
                if config_target.is_symlink():
                    raise CapabilityError("project capability config path is a symlink")
                managed_file_snapshots[config_target] = config_target.read_bytes()
            state_paths = (
                self.lock_path,
                self.registry_path,
                self.consumer_bindings_path,
                self.active_receipt_path,
            )
            state_snapshots = {
                path: path.read_bytes() if path.is_file() else None for path in state_paths
            }
            previous_active_receipt = _read_json(self.active_receipt_path)
            self._assert_capability_home_safe(allow_missing=False)
            try:
                stale_entries = list(self.capability_home.iterdir())
            except OSError:
                stale_entries = []
            for stale in stale_entries:
                if stale.name.startswith(".active.stale-"):
                    try:
                        if stat.S_ISDIR(stale.lstat().st_mode) and not os.path.isjunction(stale):
                            _rmtree(stale)
                    except OSError:
                        pass
            stage_parent = self.capability_home / "tmp"
            stage_parent.mkdir(parents=True, exist_ok=True)
            with tempfile.TemporaryDirectory(prefix="apply-", dir=stage_parent) as raw_stage:
                staged_active = Path(raw_stage) / "active"
                staged_active.mkdir()
                config_target = staged_active / "config" / "capability-sources.json"
                config_target.parent.mkdir(parents=True, exist_ok=True)
                shutil.copy2(checkout / "config" / "capability-sources.json", config_target)
                if (repo_kinds := self.config.repo_kinds) is not None:
                    source = checkout / repo_kinds
                    try:
                        if not stat.S_ISDIR(source.lstat().st_mode) or os.path.isjunction(source):
                            raise CapabilityError(f"{repo_kinds} must be a real directory")
                        entries = list(source.iterdir())
                        if not entries:
                            raise CapabilityError(f"{repo_kinds} must contain JSON files")
                        for entry in entries:
                            if not entry.name.endswith(".json") or not stat.S_ISREG(
                                entry.lstat().st_mode
                            ):
                                raise CapabilityError(
                                    f"unexpected entry in {repo_kinds}: {entry.name}"
                                )
                        target = staged_active / repo_kinds
                        target.mkdir()
                        for entry in entries:
                            shutil.copy2(entry, target / entry.name, follow_symlinks=False)
                    except OSError as exc:
                        raise CapabilityError(f"cannot stage {repo_kinds}: {exc}") from exc
                for relative in (
                    ".claude-plugin/marketplace.json",
                    ".agents/plugins/marketplace.json",
                ):
                    source = checkout / relative
                    target = staged_active / relative
                    target.parent.mkdir(parents=True, exist_ok=True)
                    shutil.copy2(source, target)
                for plugin_path in self.config.plugins.values():
                    source = checkout / plugin_path
                    target = staged_active / plugin_path
                    target.parent.mkdir(parents=True, exist_ok=True)
                    shutil.copytree(source, target)

                for name, path in self.config.plugins.items():
                    place_artifacts(staged_active / path, name, native_artifacts)
                    if name == MCP_NAME:
                        provider_lock = (
                            _read_json(checkout / ".mir/capability-lock.json") or {}
                            if MCP_NAME in native_artifacts else {}
                        )
                        source = provider_lock.get("source")
                        source_commit = source.get("commit") if isinstance(source, dict) else None
                        launchers = mcp_registration_launchers(
                            staged_active / path, native_artifacts, source_commit)
                        if launchers != MCP_LAUNCHERS:
                            for runtime, launcher in launchers.items():
                                extra = ({"type": "stdio"} if runtime == "claude"
                                         else {"env_vars": []})
                                _atomic_write_json(staged_active / path / f".mcp.{runtime}.json", {
                                    "mcpServers": {MCP_NAME: {**launcher, **extra}},
                                })
                staged_hashes = {
                    name: self._materialized_plugin(
                        staged_active / path, name, package_kind=self.config.plugin_kinds[name],
                        native_artifacts=native_artifacts)
                    for name, path in self.config.plugins.items()
                }
                staged_marketplaces = _validate_marketplaces(staged_active, self.config)
                if staged_hashes != plugin_hashes or staged_marketplaces != marketplace_hashes:
                    raise CapabilityError("staged capability inventory drift")
                self._assert_active_digest_acknowledgements(staged_hashes, selected_plugins)

                backup = self.capability_home / ".active.previous"
                if self.active_path.is_symlink() or (
                    self.active_path.exists() and not self.active_path.is_dir()
                ):
                    raise CapabilityError("global active capability path is not a real directory")
                if backup.is_symlink() or (backup.exists() and not backup.is_dir()):
                    raise CapabilityError("global capability backup path is unsafe")
                if backup.exists():
                    raise CapabilityError(
                        "a prior capability backup exists; inspect it before applying"
                    )

                old_active_moved = False
                new_active_published = False
                registration_attempted = False
                derivatives_attempted = False
                candidate_active_plugins = tuple(selected_plugins)
                transition = self._generation_transition
                if transition is not None and transition.marker is not None:
                    identity = _directory_identity(staged_active)
                    if identity is None:
                        raise CapabilityError(
                            "invalid staged active directory", reason="invalid", member="generation"
                        )
                    active = {"device": identity[0], "inode": identity[1]}
                    prior = transition.marker["pins"]
                    prior_empty = prior["receipt_sha256"] is None
                    old_tree = rollback_snapshots = None
                    with contextlib.suppress(Exception):
                        combined = state_snapshots | managed_file_snapshots
                        checked = {path: self._generation_rollback_read(path) for path in combined}
                        if checked == combined:
                            rollback_snapshots = combined
                        if prior["active"]:
                            old_tree = self._generation_rollback_tree(
                                self.active_path, expected=prior["active"]
                            )
                    transition._generation_begin()
                try:
                    if self.active_path.exists():
                        os.replace(self.active_path, backup)
                        old_active_moved = True
                    os.replace(staged_active, self.active_path)
                    new_active_published = True
                    # Rename preserves the private TemporaryDirectory staging ACL.
                    # Repair after publication so inheritance uses the client parent.
                    make_tree_inherit_parent(self.active_path)

                    for source_path in selected_agents:
                        _atomic_write_bytes(
                            self._project_target(source_path),
                            (checkout / source_path).read_bytes(),
                        )
                    for source_path in (
                        set(self.config.agents)
                        - set(selected_agents)
                        - set(self.config.provider_local_agents)
                    ):
                        self._project_target(source_path).unlink(missing_ok=True)
                    if update_config and previous_lock:
                        for source_path in self.config.provider_local_agents:
                            if source_path in previous_lock.get("agents", {}):
                                self._project_target(source_path).unlink(missing_ok=True)
                    for source_path in selected_commands:
                        _atomic_write_bytes(
                            self._project_target(source_path),
                            (checkout / source_path).read_bytes(),
                        )
                    for source_path in set(self.config.commands) - set(selected_commands):
                        self._project_target(source_path).unlink(missing_ok=True)
                    for source_path, digest in (retired or {}).items():
                        target = self._project_target(source_path)
                        if target.is_symlink() or not target.is_file():
                            raise CapabilityError(f"unsafe retired file: {source_path}")
                        if os.name == "posix":
                            saved = self._generation_rollback_read(target, with_mode=True)
                            if saved is None:
                                raise CapabilityError(f"retired file changed: {source_path}")
                            body, retired_modes[target] = saved
                        else:
                            body = target.read_bytes()
                        if hashlib.sha256(body).hexdigest() != digest:
                            raise CapabilityError(f"retired file changed: {source_path}")
                        target.unlink()
                        managed_file_snapshots[target] = body
                        if transition is not None and transition.marker is not None:
                            if rollback_snapshots is not None:
                                rollback_snapshots[target] = body

                    selected_hashes = {plugin: plugin_hashes[plugin] for plugin in selected_plugins}
                    consumers = registry.setdefault("consumers", {})
                    if not isinstance(consumers, dict):
                        raise CapabilityError("global consumer registry is invalid")
                    consumers[consumer_key] = {
                        "commit": commit,
                        "plugins": selected_hashes,
                        "profile": profile,
                        **({"binding": pending_binding} if pending_binding is not None else {}),
                    }
                    pending_bindings = dict(bindings)
                    if pending_binding is not None:
                        pending_bindings[consumer_key] = pending_binding
                    can_migrate = self.config.source_schema_version >= 3 and all(
                        isinstance(entry, dict)
                        and isinstance(entry.get("binding"), str)
                        and pending_bindings.get(root) == entry.get("binding")
                        for root, entry in consumers.items()
                    )
                    if not can_migrate:
                        active_hashes = self._consumer_union(
                            consumers,
                            commit,
                            plugin_hashes,
                            pending_key=consumer_key,
                            bindings=pending_bindings,
                        )
                        if active_hashes is None:
                            raise CapabilityError("global consumer registry entry is invalid")
                    else:
                        active_names = self._registered_plugin_names(
                            consumers,
                            pending_bindings,
                            schema=registry["schema_version"],
                            inventory=plugin_hashes,
                        )
                        if not active_names:
                            raise CapabilityError("global consumer registry entry is invalid")
                        active_hashes = {plugin: plugin_hashes[plugin] for plugin in active_names}
                    candidate_active_plugins = tuple(sorted(active_hashes))
                    self._assert_active_digest_acknowledgements(
                        plugin_hashes, candidate_active_plugins,
                    )
                    if MCP_NAME in active_hashes and sys_platform() == "win32":
                        import platform
                        import sys

                        machine = platform.machine().lower()
                        bits = 32 if sys.maxsize <= 2**32 else 64
                        if machine not in {"amd64", "x86_64"} or bits == 32:
                            raise CapabilityError(
                                "MCP native Windows activation is not admitted for "
                                f"{machine} with {bits}-bit Python"
                            )
                    if (can_migrate and registry["schema_version"] in (1, 2)) or (
                        # An old-source downgrade to schema 2 keeps no marker it cannot read.
                        self.config.source_schema_version < 3 and registry["schema_version"] == 3
                    ):
                        registry["consumers"] = self._without_detached_markers(consumers)
                    registry["schema_version"] = 3 if can_migrate else 2
                    registry["active_commit"] = commit
                    registry["active_plugins"] = active_hashes

                    registration_attempted = True
                    self._pending_native_artifacts = native_artifacts
                    try:
                        registration = self._install_and_verify(
                            self._registration_plan(
                                candidate_active_plugins,
                                # Native install/add may retain an existing cache.
                                # Refresh every managed package before verifying candidate bytes.
                                remove_plugins=tuple(sorted(self.config.plugins)),
                            ),
                            {plugin: {"sha256": digest}
                             for plugin, digest in active_hashes.items()},
                        )
                    finally:
                        del self._pending_native_artifacts
                    if registration["status"] != "restart-required":
                        raise CapabilityError("runtime plugin registration failed")
                    if update_config:
                        _atomic_write_bytes(
                            self._project_target("config/capability-sources.json"),
                            (checkout / "config/capability-sources.json").read_bytes(),
                        )
                    derivatives_attempted = True
                    self._regenerate_agent_derivatives()
                    timestamp = datetime.now(UTC).isoformat()
                    lock: dict[str, object] = {
                        "schema_version": 2,
                        "source": {
                            "url": self.config.source_url,
                            "ref": self.config.source_ref,
                            "commit": commit,
                        },
                        "profile": profile,
                        "plugins": {
                            plugin: self._plugin_metadata(plugin, plugin_hashes[plugin])
                            for plugin in selected_plugins
                        },
                        "marketplaces": {
                            path: {"sha256": digest} for path, digest in marketplace_hashes.items()
                        },
                        "agents": {
                            path: {"sha256": agent_hashes[path], "project_path": path}
                            for path in selected_agents
                        },
                        "commands": {
                            path: {
                                "sha256": command_hashes[path],
                                "project_path": path,
                                "codex_skill": self.config.commands[path],
                            }
                            for path in selected_commands
                        },
                        "registration": {"status": registration["status"]},
                        **(
                            {"consumer_binding": pending_binding}
                            if pending_binding is not None
                            else {}
                        ),
                        "synced_at": timestamp,
                    }
                    if native_artifacts:
                        lock["native_artifacts"] = native_artifacts
                    # Last peer sample before the documents; a late detachment keeps the union.
                    late = self._legacy_peer_faults(rows, bindings, commits) if sampled else ()
                    if late and isinstance(proof, Exception):
                        raise proof
                    for key in late:
                        rows[key]["detached"] = True
                    changed = late and set(active_hashes) != self._registered_plugin_names(
                        rows, pending_bindings, inventory=plugin_hashes
                    )
                    for path, body in state_snapshots.items() if late else ():
                        changed = changed or (path.read_bytes() if path.is_file() else None) != body
                    if changed:
                        raise CapabilityError("state changed", reason="mismatch", member="registry")
                    detached, preserved_discovery, preserved_installation_sessions = (
                        self._receipt_evidence_without_detached(
                            previous_active_receipt, commit, rows if schema3 else {}, consumer_key
                        )
                    )
                    preserved_installation_sessions[consumer_key] = {
                        runtime: value
                        for runtime in _RUNTIMES
                        if (value := self._current_session_id(runtime)) is not None
                    }
                    active_receipt: dict[str, object] = {
                        "schema_version": 2,
                        "commit": commit,
                        "source_url": self.config.source_url,
                        "plugins": active_hashes,
                        "materialized_plugins": plugin_hashes,
                        **({"mcp_packages": self._mcp_packages(plugin_hashes)}
                           if self.config.plugin_mcp else {}),
                        **({"consumer_digest_acknowledgements":
                            self._consumer_digest_acknowledgements()}
                           if self.config.source_schema_version >= 4 else {}),
                        "marketplaces": {
                            path: {"sha256": digest} for path, digest in marketplace_hashes.items()
                        },
                        "materialized_root": str(self.active_path),
                        "config_sha256": _file_digest(
                            checkout / "config" / "capability-sources.json"
                        ),
                        "discovery": preserved_discovery,
                        "installation_sessions": preserved_installation_sessions,
                        "updated_at": timestamp,
                    }
                    self._assert_capability_home_safe(allow_missing=False)
                    if native_artifacts:
                        active_receipt["native_artifacts"] = native_artifacts
                    _atomic_write_json(self.active_receipt_path, active_receipt)
                    _atomic_write_json(self.registry_path, registry)
                    _atomic_write_json(
                        self.consumer_bindings_path,
                        {"schema_version": 1, "consumers": pending_bindings},
                    )
                    self._assert_project_root_identity()
                    _atomic_write_json(self.lock_path, lock)
                    if detached:
                        names = {name for key in detached for name in rows[key]["plugins"]}
                        names -= plugin_hashes.keys()
                        registration["detached_peers"] = detached
                        registration["detached_plugins_dropped"] = sorted(names)
                except BaseException as exc:
                    try:
                        self._assert_capability_home_safe(allow_missing=False)
                    except CapabilityError:
                        capability_rollback_safe = False
                    else:
                        capability_rollback_safe = True
                    if capability_rollback_safe:
                        if new_active_published and self.active_path.exists():
                            _rmtree(self.active_path)
                        if old_active_moved and backup.exists():
                            os.replace(backup, self.active_path)
                    try:
                        self._assert_project_root_identity()
                    except CapabilityError:
                        project_rollback_safe = False
                    else:
                        project_rollback_safe = True
                    if project_rollback_safe:
                        for path, body in managed_file_snapshots.items():
                            if body is None:
                                path.unlink(missing_ok=True)
                            elif path in retired_modes:
                                _atomic_write_bytes(path, body, mode=retired_modes[path])
                            else:
                                _atomic_write_bytes(path, body)
                    derivatives_rollback = True
                    if derivatives_attempted and project_rollback_safe:
                        derivatives_rollback = self._regenerate_agent_derivatives(
                            raise_on_error=False
                        )
                    elif not project_rollback_safe:
                        derivatives_rollback = False
                    if capability_rollback_safe:
                        for path, body in state_snapshots.items():
                            if path == self.lock_path and not project_rollback_safe:
                                continue
                            if body is None:
                                path.unlink(missing_ok=True)
                            else:
                                _atomic_write_bytes(path, body, private=True)
                    runtime_rollback = True
                    if registration_attempted and capability_rollback_safe:
                        candidate_config = self._use_previous_config_for_rollback(
                            previous_active_receipt
                        )
                        restorer = copy(self)
                        restorer._returning_caller = consumer_key
                        try:
                            runtime_rollback = restorer._rollback_runtime_registration(
                                candidate_active_plugins, previous_active_receipt
                            )
                        finally:
                            if candidate_config is not None:
                                self.config = candidate_config
                    rollback_complete = (
                        capability_rollback_safe and runtime_rollback and derivatives_rollback
                    )
                    if (
                        transition is not None
                        and transition.state == "busy"
                        and rollback_complete
                        and not derivatives_attempted
                        and not (registration_attempted and prior_empty)
                        and (previous_active_receipt is None) == prior_empty
                    ):
                        self._generation_rollback_finish(
                            transition, prior, old_tree, rollback_snapshots, exc
                        )
                    detail = "complete" if rollback_complete else "incomplete"
                    if not isinstance(exc, Exception) and rollback_complete:
                        raise
                    raise CapabilityError(
                        f"capability apply failed and local rollback was {detail}: {exc}"
                    ) from exc
                else:
                    self._assert_capability_home_safe(allow_missing=False)
                    if backup.exists():
                        try:
                            _rmtree(backup)
                        except OSError:
                            stale = self.capability_home / f".active.stale-{secrets.token_hex(8)}"
                            try:
                                os.replace(backup, stale)
                            except OSError:
                                registration["previous_capability_cleanup"] = "blocked"
                            else:
                                registration["previous_capability_cleanup"] = "deferred"
            registration["account_pointer"] = self._publish_account_pointer()
            if transition is not None and transition.marker is not None:
                self._generation_writer_finish(
                    transition,
                    {"active": active},
                    active_receipt,
                    lock,
                    registry=registry,
                    ledger={"schema_version": 1, "consumers": pending_bindings},
                )
            return registration

    def _publish_account_pointer(self) -> dict[str, str]:
        if self._account_home is None:
            return {"status": "skipped", "reason": "account-home-unavailable"}
        if self.user_home != self._account_home:
            return {"status": "skipped", "reason": "different-user-home"}
        console = self.active_path / "plugins/mir-lifecycle-hooks/bin/mir"
        try:
            executable = (
                stat.S_ISREG(console.lstat().st_mode)
                and console.resolve(strict=True) == console
                and os.access(console, os.X_OK)
            )
        except (OSError, RuntimeError):
            executable = False
        if not executable:
            return {"status": "skipped", "reason": "console-unavailable"}
        payload = os.fsencode(self.capability_home) + b"\n"
        try:
            _validate_account_pointer(payload)
        except ValueError:
            return {"status": "skipped", "reason": "invalid-capability-home"}
        try:
            with _account_pointer_parent(self._account_home, create=True) as parent:
                if _read_pointer_bytes(parent) == payload:
                    return {"status": "unchanged"}
                _replace_account_pointer(parent, payload)
        except OSError:
            return {"status": "skipped", "reason": "pointer-unwritable"}
        return {"status": "published"}

    def _regenerate_agent_derivatives(self, *, raise_on_error: bool = True) -> bool:
        import sys

        try:
            self._assert_project_root_identity()
            self._assert_derivative_paths_safe()
        except CapabilityError:
            if raise_on_error:
                raise
            return False
        script = self.project_root / "scripts" / "generate_codex_derivatives.py"
        if script.is_file() and not script.is_symlink():
            command = [sys.executable, str(script)]
        else:
            script = script.with_suffix(".sh")
            windows = sys_platform() == "win32"
            if windows:
                bash = _WINDOWS_BASH if os.path.isfile(_WINDOWS_BASH) else None
            else:
                bash = self.which("bash")
            if bash is None or not script.is_file() or script.is_symlink():
                if raise_on_error:
                    raise CapabilityError(
                        "agent pack activation requires "
                        + (f"Git for Windows Bash ({_WINDOWS_BASH})" if windows else "Bash")
                        + " and scripts/generate_codex_derivatives.sh"
                    )
                return False
            command = [bash, "scripts/generate_codex_derivatives.sh" if windows else str(script)]
        completed = self.command_runner(
            command,
            cwd=self.project_root,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            check=False,
        )
        if completed.returncode != 0:
            if raise_on_error:
                detail = completed.stderr.strip() or completed.stdout.strip() or "unknown error"
                raise CapabilityError(f"agent derivative regeneration failed: {detail}")
            return False
        return True

    def _rollback_runtime_registration(
        self,
        selected_plugins: Sequence[str],
        previous_active_receipt: dict[str, object] | None,
    ) -> bool:
        try:
            self._assert_capability_home_safe(allow_missing=False)
        except CapabilityError:
            return False
        previous_plugins = (
            previous_active_receipt.get("plugins") if previous_active_receipt else None
        )
        if self.active_path.exists() and (
            not isinstance(previous_active_receipt, dict)
            or not isinstance(previous_plugins, dict)
            or not previous_plugins
        ):
            return False
        if isinstance(previous_plugins, dict) and previous_plugins:
            receipt_schema = previous_active_receipt.get("schema_version")
            if receipt_schema not in {1, 2}:
                return False
            if self.config.plugin_mcp and receipt_schema != 2:
                return False
            if self.config.source_schema_version >= 4 and self._receipt_acknowledgements(
                previous_active_receipt
            ) != self._consumer_digest_acknowledgements():
                return False
            restored_lock = self._load_lock()
            lock_schema = restored_lock.get("schema_version") if restored_lock else None
            registry = self._load_registry()
            registry_schema = registry.get("schema_version")
            if lock_schema not in {None, 1, 2} or registry_schema not in {1, 2, 3}:
                return False
            if restored_lock and isinstance(restored_lock.get("plugins"), dict):
                for name, metadata in restored_lock["plugins"].items():
                    if name in self.config.plugin_mcp and (
                        lock_schema != 2 or not isinstance(metadata, dict)
                        or metadata != self._plugin_metadata(name, previous_plugins.get(name))
                    ):
                        return False
            if (lock_schema == 2 or registry_schema == 2) and receipt_schema != 2:
                return False
            try:
                marketplace_hashes = _validate_marketplaces(self.active_path, self.config)
                actual_materialized = {
                    name: self._materialized_plugin(
                        self.active_path / path,
                        name,
                        package_kind=self.config.plugin_kinds[name],
                    )
                    for name, path in self.config.plugins.items()
                }
                self._assert_active_digest_acknowledgements(
                    actual_materialized, tuple(previous_plugins),
                )
            except (CapabilityError, OSError):
                return False
            if not self._mcp_receipt_matches(previous_active_receipt, actual_materialized):
                return False
            if receipt_schema == 2:
                materialized = previous_active_receipt.get("materialized_plugins")
                expected_marketplaces = {
                    path: {"sha256": digest} for path, digest in marketplace_hashes.items()
                }
                if (
                    registry.get("schema_version") not in {2, 3}
                    or registry.get("active_plugins") != previous_plugins
                    or previous_active_receipt.get("marketplaces") != expected_marketplaces
                    or materialized != actual_materialized
                ):
                    return False
                if (
                    self._schema2_active_union(
                        registry,
                        previous_active_receipt,
                        actual_materialized,
                    )
                    is None
                ):
                    return False
            expected = {
                name: {"sha256": digest}
                for name, digest in previous_plugins.items()
                if (
                    isinstance(name, str)
                    and name in self.config.plugins
                    and isinstance(digest, str)
                    and (receipt_schema != 2 or materialized.get(name) == digest)
                )
            }
            if len(expected) != len(previous_plugins):
                return False
            if expected:
                if any(
                    actual_materialized[name] != metadata["sha256"]
                    for name, metadata in expected.items()
                ):
                    return False
                restored = self._install_and_verify(
                    self._registration_plan(
                        tuple(sorted(expected)),
                        # Restore exact prior package bytes; selected caches need the same refresh.
                        remove_plugins=tuple(
                            sorted(set(self.config.plugins) | set(selected_plugins))
                        ),
                    ),
                    expected,
                )
                return restored.get("status") == "restart-required"

        commands = {
            "claude": [
                *(
                    ["plugin", "uninstall", f"{plugin}@mir-yoke", "--scope", "user"]
                    for plugin in selected_plugins
                ),
                ["plugin", "marketplace", "remove", "mir-yoke", "--scope", "user"],
            ],
            "codex": [
                *(
                    ["plugin", "remove", f"{plugin}@mir-yoke", "--json"]
                    for plugin in selected_plugins
                ),
                ["plugin", "marketplace", "remove", "mir-yoke", "--json"],
            ],
        }
        success = True
        for executable, command_group in commands.items():
            try:
                self._assert_capability_home_safe(allow_missing=False)
            except CapabilityError:
                return False
            resolved = self.which(executable)
            if resolved is None:
                continue
            for args in command_group:
                try:
                    self._assert_capability_home_safe(allow_missing=False)
                    completed = self.command_runner(
                        [resolved, *args],
                        cwd=self._runtime_cwd(executable),
                        stdin=subprocess.DEVNULL,
                        capture_output=True,
                        text=True,
                        encoding="utf-8",
                        errors="replace",
                        check=False,
                    )
                except Exception:
                    success = False
                else:
                    success = success and completed.returncode == 0
        return success

    def _registration_plan(
        self,
        selected_plugins: Sequence[str],
        *,
        remove_plugins: Sequence[str] = (),
    ) -> dict[str, object]:
        claude_commands: list[list[str]] = [
            ["claude", "plugin", "marketplace", "add", str(self.active_path), "--scope", "user"]
        ]
        claude_commands.extend(
            ["claude", "plugin", "uninstall", f"{plugin}@mir-yoke", "--scope", "user"]
            for plugin in remove_plugins
        )
        claude_commands.extend(
            ["claude", "plugin", "install", f"{plugin}@mir-yoke", "--scope", "user"]
            for plugin in selected_plugins
        )
        codex_commands: list[list[str]] = [
            ["codex", "plugin", "marketplace", "add", str(self.active_path), "--json"]
        ]
        codex_commands.extend(
            ["codex", "plugin", "remove", f"{plugin}@mir-yoke", "--json"]
            for plugin in remove_plugins
        )
        codex_commands.extend(
            ["codex", "plugin", "add", f"{plugin}@mir-yoke", "--json"]
            for plugin in selected_plugins
        )
        return {
            "status": "pending",
            "automatic_execution": True,
            "claude_code": claude_commands,
            "codex_cli_desktop": codex_commands,
            "codex_ide_extension": "unsupported; project-local agents and instructions only",
            "after_agent_update": ["python3", "scripts/generate_codex_derivatives.py"],
            "required_runtimes": list(self.config.required_runtimes),
            "next_step": (
                "start new sessions for every required runtime, review and trust the exact "
                "installed hook digest, attest each discovered skill catalog and observed "
                "hook, "
                + ("supply --mcp-evidence for installed digest, exact tools, safe calls and B4, "
                   if MCP_NAME in selected_plugins else "")
                + "then run capability finalize --apply --after-restart"
            ),
        }

    def _observe_prior_runtime(self, read_list, read_codex_config):
        registration, root = {}, str(self.active_path)
        errors = (OSError, ValueError, KeyError, TypeError, RecursionError, SubprocessError)
        for runtime in _RUNTIMES:
            try:
                payload = read_list(runtime, "plugin", "marketplace", "list", "--json")
                markets = _converted_marketplace_names(runtime, payload)
                # Bare rows cannot establish that an installed plugin belongs to another market.
                entries, enabled = [], set()
                for name, market, entry in _restore_plugin_entries(
                    read_list(runtime, "plugin", "list", "--json")
                ):
                    status = entry.get("status") == "enabled"
                    if (
                        ("status" in entry and entry["status"] not in ("enabled", "disabled"))
                        or ("enabled" in entry and type(entry["enabled"]) is not bool)
                        or ("enabled" in entry and "status" in entry and entry["enabled"] != status)
                    ):
                        raise ValueError("invalid runtime plugin enablement")
                    if market is not None and market != "mir-yoke":
                        continue
                    if market is None:
                        raise ValueError("ambiguous runtime plugin marketplace")
                    cache = None
                    if runtime == _RUNTIMES[0]:
                        cache = self.user_home / ".claude/plugins/cache/mir-yoke" / name
                    self._check_prior_plugin_source(entry, self.config.plugins.get(name), cache)
                    entries.append((name, entry))
                    if entry.get("enabled", status) is True:
                        enabled.add(name)
                names = {name for name, _ in entries}
                claude = runtime == _RUNTIMES[0]
                rows = payload if claude else payload["marketplaces"]
                row = None
                if "mir-yoke" in markets:
                    (row,) = (row for row in rows if row["name"] == "mir-yoke")
                if not claude:
                    persistent = read_codex_config()
                    plugins = persistent.get("plugins", {})
                    marketplaces = persistent.get("marketplaces", {})
                    if not isinstance(plugins, dict) or not isinstance(marketplaces, dict):
                        raise ValueError("invalid Codex config")
                    keys = {
                        key.removesuffix("@mir-yoke")
                        for key in plugins
                        if key.endswith("@mir-yoke")
                    }
                    market = marketplaces.get("mir-yoke")
                    source = None
                    scopes = [market or {}, *(plugins[f"{name}@mir-yoke"] for name in keys)]
                    scoped = all(
                        isinstance(item, dict) and item.get("scope", "user") == "user"
                        for item in scopes
                    )
                    named = all(key.count("@") == 1 and all(key.split("@")) for key in plugins)
                    if not scoped or not named:
                        raise ValueError("incompatible or ambiguous Codex persistence")
                    if market is not None:
                        source = dict(sourceType=market["source_type"], source=market["source"])
                    listed_source = row["marketplaceSource"] if row is not None else None
                    if (
                        names != keys
                        or enabled != self._codex_enabled_plugins(persistent)
                        or (row is None) != (market is None)
                        or source != listed_source
                        or any(
                            entry.get("marketplaceSource", source) != source for _, entry in entries
                        )
                    ):
                        raise CapabilityError(
                            "inconsistent Codex registration",
                            reason="mismatch",
                            member="runtime-registration",
                        )
                if row is None:
                    if entries:
                        registration[runtime] = ("mir-yoke", "", ())
                    continue
                local = dict(root=root, marketplaceSource=dict(sourceType="local", source=root))
                if claude:
                    local = dict(source="directory", path=root, installLocation=root)
                if local.keys() - row.keys():
                    raise ValueError("missing prior marketplace source")
                source = root if local.items() <= row.items() else ""
                if len(entries) != len(enabled) or (
                    claude and any(entry.get("scope") != "user" for _, entry in entries)
                ):
                    source = ""
                if row.get("scope", "user") != "user" or any(
                    entry.get("scope", "user") != "user" for _, entry in entries
                ):
                    source = ""
                registration[runtime] = ("mir-yoke", source, tuple(sorted(n for n, _ in entries)))
            except Exception as exc:
                aggregate = getattr(exc, "member", None) == "runtime-registration"
                if not isinstance(exc, errors) and aggregate:
                    raise
                raise CapabilityError(str(exc), reason="invalid", member=runtime) from exc
        return registration

    def _check_prior_plugin_source(self, entry, expected, cache=None):
        allowed = (
            ()
            if expected is None
            else (expected, f"./{expected}", str(self.active_path / expected))
        )
        for field in (
            "source",
            "sourcePath",
            "readFromFolder",
            "installedPath",
            "installPath",
            "installed_path",
            "path",
            "installLocation",
        ):
            if field not in entry:
                continue
            source = entry[field]
            # Claude reports its per-version cache copy as the install path.
            if field == "installPath" and cache is not None:
                if expected is None or not isinstance(source, str) or Path(source).parent != cache:
                    raise ValueError("invalid prior plugin cache")
                continue
            if (
                field == "source"
                and isinstance(source, dict)
                and source.keys() == {"source", "path"}
                and source["source"] == "local"
            ):
                source = source["path"]
            if source not in allowed:
                raise ValueError("invalid prior plugin source")

    def _update_claude_project_rows(
        self, resolved: str, locked_plugins: dict[str, object]
    ) -> list[dict[str, object]]:
        def run(argv: list[str], cwd: Path):
            return self.command_runner(
                [resolved, *argv[1:]],
                cwd=cwd,
                stdin=subprocess.DEVNULL,
                capture_output=True,
                text=True,
                encoding="utf-8",
                errors="replace",
                check=False,
            )

        try:
            listed = run(["claude", "plugin", "list", "--json"], self._runtime_cwd("claude"))
            if listed.returncode != 0:
                return [{"status": "project-row-list-failed"}]
            entries = _plugin_entries(json.loads(listed.stdout))
        except (OSError, json.JSONDecodeError):
            return [{"status": "project-row-list-failed"}]

        results = []
        for name in locked_plugins:
            matches = [row for row in entries if _plugin_name(row) == name]
            users = [row for row in matches if row.get("scope") == "user"]
            if len(users) != 1:
                continue
            account_path = _installed_path(users[0])
            for row in matches:
                if _installed_path(row) == account_path:
                    continue
                project = row.get("projectPath")
                if not isinstance(project, str) or not project or not Path(project).is_dir():
                    results.append({
                        "status": "project-row-unreachable",
                        "plugin": name,
                        "project_path": project,
                    })
                    continue
                argv = [
                    "claude", "plugin", "update", f"{name}@mir-yoke", "--scope", "project", "--json"
                ]
                completed = run(argv, Path(project))
                results.append({
                    "argv": argv,
                    "project_path": project,
                    "exit_code": completed.returncode,
                    "status": "ok" if completed.returncode == 0 else "failed",
                })
        return results

    def _install_and_verify(
        self,
        registration: dict[str, object],
        locked_plugins: dict[str, object],
    ) -> dict[str, object]:
        try:
            self._assert_capability_home_safe(allow_missing=False)
        except CapabilityError:
            return {
                "claude-code": {"status": "capability-home-unsafe"},
                "codex-cli-desktop": {"status": "capability-home-unsafe"},
                "status": "failed",
            }
        command_groups = {
            "claude-code": registration["claude_code"],
            "codex-cli-desktop": registration["codex_cli_desktop"],
        }
        attempts: dict[str, object] = {}
        for runtime, raw_commands in command_groups.items():
            if not isinstance(raw_commands, list):
                attempts[runtime] = {"status": "invalid-plan"}
                continue
            executable = "claude" if runtime == "claude-code" else "codex"
            resolved = self.which(executable)
            if resolved is None:
                attempts[runtime] = {"status": "cli-missing"}
                continue
            if executable == "codex":
                if self._codex_home_identity is None and self._codex_home_anchor.exists():
                    if not self._codex_home_identity_current(adopt=True):
                        attempts[runtime] = {"status": "codex-home-unsafe"}
                        continue
                if not self._codex_path_safe(self._codex_home_anchor / "plugins" / "cache"):
                    attempts[runtime] = {"status": "codex-home-unsafe"}
                    continue
                self.codex_home.mkdir(parents=True, exist_ok=True)
                if not self._codex_home_identity_current(adopt=True):
                    attempts[runtime] = {"status": "codex-home-unsafe"}
                    continue
            results: list[dict[str, object]] = []
            for raw_command in raw_commands:
                if not isinstance(raw_command, list) or not all(
                    isinstance(item, str) for item in raw_command
                ):
                    results.append({"status": "invalid-command"})
                    continue
                if executable == "codex" and not self._codex_path_safe(
                    self._codex_home_anchor / "plugins" / "cache"
                ):
                    results.append({"status": "codex-home-unsafe"})
                    continue
                try:
                    self._assert_capability_home_safe(allow_missing=False)
                except CapabilityError:
                    results.append({"status": "capability-home-unsafe"})
                    continue
                completed = self.command_runner(
                    [resolved, *raw_command[1:]],
                    cwd=self._runtime_cwd(executable),
                    stdin=subprocess.DEVNULL,
                    capture_output=True,
                    text=True,
                    encoding="utf-8",
                    errors="replace",
                    check=False,
                )
                results.append(
                    {
                        "argv": raw_command,
                        "exit_code": completed.returncode,
                        "status": "ok" if completed.returncode == 0 else "failed",
                    }
                )
            if executable == "claude" and all(item["status"] == "ok" for item in results):
                results.extend(self._update_claude_project_rows(resolved, locked_plugins))
            attempts[runtime] = {"status": "attempted", "commands": results}

        evidence = {
            "claude-code": self._probe_runtime(
                "claude", ["plugin", "list", "--json"], locked_plugins
            ),
            "codex-cli-desktop": self._probe_runtime(
                "codex", ["plugin", "list", "--json"], locked_plugins
            ),
        }
        native_artifacts = getattr(self, "_pending_native_artifacts", {})
        if native_artifacts and (host_target() or "").endswith("windows-msvc"):
            for runtime in evidence.values():
                for name, plugin in runtime.get("plugins", {}).items():
                    if plugin.get("status") != "enabled":
                        continue
                    installed = Path(plugin["installed_path"])
                    # The published active tree was already warmed during placement.
                    if installed != self.active_path / self.config.plugins[name]:
                        warm_artifacts(installed, name, native_artifacts)
        registration["install_attempts"] = attempts
        registration["evidence"] = evidence
        registration["required_runtimes"] = list(self.config.required_runtimes)
        registration["status"] = (
            "restart-required"
            if all(
                evidence[runtime].get("verified") is True
                for runtime in self.config.required_runtimes
            )
            else "registration-failed"
        )
        return registration


def _converted_marketplace_names(runtime: str, payload: object) -> set[str]:
    if runtime == "codex-cli-desktop":
        if not isinstance(payload, dict) or payload.keys() != {"marketplaces"}:
            raise ValueError("expected a Codex marketplace list")
        payload = payload["marketplaces"]
    if not isinstance(payload, list):
        raise ValueError("expected runtime marketplaces")
    names = set()
    for row in payload:
        # Only the name decides absence; other source kinds carry other row metadata.
        if not isinstance(row, dict) or not isinstance(row.get("name"), str) or not row["name"]:
            raise ValueError("invalid runtime marketplace row")
        names.add(row["name"])
    return names


def _restore_plugin_entries(
    payload: object,
) -> Iterator[tuple[str, str | None, dict[str, object]]]:
    if isinstance(payload, dict):
        fields = [field for field in ("installed", "plugins") if field in payload]
        if len(fields) != 1:
            raise ValueError("expected one runtime plugin list")
        payload = payload[fields[0]]
    if not isinstance(payload, list):
        raise ValueError("expected a runtime plugin list")
    for entry in payload:
        if not isinstance(entry, dict):
            raise ValueError("expected a runtime plugin row")
        names, markets = set(), set()
        for field in ("id", "pluginId", "name", "marketplaceName"):
            if field not in entry:
                continue
            value = entry[field]
            if not isinstance(value, str):
                raise ValueError("expected a string in the runtime plugin identity")
            if field == "marketplaceName":
                markets.add(value)
            elif "@" not in value:
                names.add(value)
            else:
                name, market = value.split("@", 1)
                if not market:
                    raise ValueError("empty market in the runtime plugin identifier")
                names.add(name)
                markets.add(market)
        if len(names) != 1 or "" in names or len(markets) > 1:
            raise ValueError("inconsistent runtime plugin identity")
        if any(not market or "@" in market for market in markets):
            raise ValueError("invalid runtime plugin marketplace")
        yield next(iter(names)), next(iter(markets), None), entry


def _plugin_entries(payload: object) -> list[dict[str, object]]:
    if isinstance(payload, list):
        return [entry for entry in payload if isinstance(entry, dict)]
    if isinstance(payload, dict):
        installed = payload.get("installed")
        if isinstance(installed, list):
            return [entry for entry in installed if isinstance(entry, dict)]
        plugins = payload.get("plugins")
        if isinstance(plugins, list):
            return [entry for entry in plugins if isinstance(entry, dict)]
    return []


def _plugin_name(entry: dict[str, object]) -> str | None:
    value = entry.get("name")
    if isinstance(value, str) and value:
        return value
    for field in ("id", "pluginId"):
        identifier = entry.get(field)
        if isinstance(identifier, str) and identifier:
            return identifier.split("@", 1)[0]
    return None


def _installed_path(entry: dict[str, object]) -> str | None:
    for field in ("installedPath", "installPath", "installed_path", "path"):
        value = entry.get(field)
        if isinstance(value, str) and value:
            return value
    return None
