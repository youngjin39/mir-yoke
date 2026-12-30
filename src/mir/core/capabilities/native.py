"""Place lock-pinned native artifacts and verify installed source trees."""

from __future__ import annotations

import hashlib
import json
import os
import platform
import re
import shutil
import stat
import subprocess
import sys
import tempfile
from contextlib import contextmanager
from pathlib import Path, PurePosixPath, PureWindowsPath
from urllib.parse import unquote, urlsplit

import httpx

_LOCAL_SOURCE = Path(".local/state/mir/local-source.json")


def _has_glibc() -> bool:
    """Whether this Linux has the C library of our programs; Alpine has musl, which starts none."""
    try:
        return (os.confstr("CS_GNU_LIBC_VERSION") or "").startswith("glibc")
    except (AttributeError, OSError, ValueError):
        return False


def host_target(system: str | None = None, machine: str | None = None) -> str | None:
    if system is None and platform.system() == "Linux" and not _has_glibc():
        return None
    system = system or platform.system()
    machine = (machine or platform.machine()).lower()
    arch = {"arm64": "aarch64", "aarch64": "aarch64", "amd64": "x86_64", "x86_64": "x86_64"}.get(
        machine
    )
    suffix = {
        "Darwin": "apple-darwin",
        "Linux": "unknown-linux-gnu",
        "Windows": "pc-windows-msvc",
    }.get(system)
    if not arch or not suffix or (system == "Windows" and arch != "x86_64"):
        return None
    return f"{arch}-{suffix}"


def validate_artifacts(records: object, plugins, *, portable: bool = False) -> dict:
    """Validate lock records, with stricter portability for published locks.

    Binary names are open, not a release inventory. A source-declared binary
    (for example project-hooks) may be omitted until published pins exist; no
    declaration synthesizes a URL, digest or installation.
    """
    if not isinstance(records, dict):
        raise ValueError("native artifacts must be an object")
    paths = set()
    for name, record in records.items():
        if not isinstance(name, str) or not name or not isinstance(record, dict):
            raise ValueError("invalid native artifact entry")
        if set(record) != {"plugin", "install_path", "targets"}:
            raise ValueError("invalid native artifact fields")
        plugin, path = record["plugin"], record["install_path"]
        if not isinstance(plugin, str) or plugin not in plugins:
            raise ValueError("native artifact plugin is unknown")
        if (
            not isinstance(path, str)
            or not path
            or "\\" in path
            or PureWindowsPath(path).drive
            or PurePosixPath(path).is_absolute()
            or any(part in {"", ".", ".."} for part in path.split("/"))
            or path.endswith(".exe")
        ):
            raise ValueError("unsafe native artifact install_path")
        key = (plugin, path)
        if any(
            p == plugin and (s == path or s.startswith(path + "/") or path.startswith(s + "/"))
            for p, s in paths
        ):
            raise ValueError("overlapping native artifact install paths")
        paths.add(key)
        if not isinstance(record["targets"], dict):
            raise ValueError("native artifact targets must be an object")
        for target, pin in record["targets"].items():
            if (
                not isinstance(target, str)
                or not isinstance(pin, dict)
                or set(pin) != {"url", "sha256", "size"}
                or not isinstance(pin["url"], str)
                or not pin["url"]
                or not isinstance(pin["sha256"], str)
                or re.fullmatch(r"[0-9a-f]{64}", pin["sha256"]) is None
                or type(pin["size"]) is not int
                or pin["size"] < 1
            ):
                raise ValueError("invalid native artifact target pin")
            url = pin["url"]
            parsed = urlsplit(url)
            if (
                parsed.scheme not in {"", "file", "http", "https"}
                and not PureWindowsPath(url).drive
            ):
                raise ValueError("unsupported native artifact URL")
            if portable and (
                parsed.scheme == "file"
                or PurePosixPath(url).is_absolute()
                or PureWindowsPath(url).drive
                or "\\" in url
            ):
                raise ValueError("native artifact source is not portable")
    return records


def _entries(plugin, records, target):
    for name, record in records.items():
        if record["plugin"] == plugin:
            path = record["install_path"]
            if target and target.endswith("windows-msvc"):
                path += ".exe"
            yield name, path, record["targets"].get(target)


def _verify(path, pin):
    if (
        pin is None
        or path.is_symlink()
        or not path.is_file()
        or path.stat().st_size != pin["size"]
        or hashlib.sha256(path.read_bytes()).hexdigest() != pin["sha256"]
    ):
        raise ValueError(f"native artifact integrity mismatch: {path.name}")


def _local_source_record() -> Path | None:
    named = os.environ.get("MIR_LOCAL_SOURCE")
    if named is not None:
        return Path(named)
    if os.name != "posix":
        return Path.home() / _LOCAL_SOURCE
    import pwd

    try:  # The account, not HOME: an agent session may run with a home of its own.
        return Path(pwd.getpwuid(os.getuid()).pw_dir) / _LOCAL_SOURCE
    except KeyError:
        return None


def _local_copies(record: Path) -> dict[str, str]:
    try:
        info = record.lstat()
    except (FileNotFoundError, NotADirectoryError):
        return {}
    if not stat.S_ISREG(info.st_mode) or (
        os.name == "posix" and (info.st_uid != os.getuid() or info.st_mode & 0o022)
    ):
        raise ValueError(f"unsafe local source record: {record}")
    try:
        value = json.loads(record.read_text(encoding="utf-8"))
    except (OSError, UnicodeDecodeError, json.JSONDecodeError, RecursionError) as exc:
        raise ValueError(f"unreadable local source record: {record}") from exc
    copies = value.get("copies") if isinstance(value, dict) else None
    if (
        not isinstance(copies, dict)
        or set(value) != {"schema_version", "copies"}
        or type(value["schema_version"]) is not int
        or value["schema_version"] != 1
        or not all(
            address.startswith("https://") and isinstance(path, str) and Path(path).is_absolute()
            for address, path in copies.items()
        )
    ):
        raise ValueError(f"invalid local source record: {record}")
    return copies


def local_copy(url: str) -> Path | None:
    """The machine's own copy of a published address, when the account record names one.

    An address of the record that ends with "/" stands for everything below it. The address
    stays the identity: digests, commits and receipts never name the copy.
    """
    record = _local_source_record()
    copies = _local_copies(record) if record is not None else {}
    if url in copies:
        return Path(copies[url])
    folder = max(
        (address for address in copies if address.endswith("/") and url.startswith(address)),
        key=len,
        default=None,
    )
    if folder is None:
        return None
    parts = url[len(folder):].split("/")
    if any(part in {"", ".", ".."} or set(part) & set("\\:%?#") for part in parts):
        return None
    return Path(copies[folder], *parts)


def _read(url, size):
    copy = local_copy(url)
    if copy is not None and copy.is_file():
        url = str(copy)
    parsed = urlsplit(url)
    if parsed.scheme in {"http", "https"}:
        with httpx.stream("GET", url, timeout=30, follow_redirects=True) as response:
            response.raise_for_status()
            data = bytearray()
            for chunk in response.iter_bytes(chunk_size=min(size + 1, 65536)):
                if len(data) + len(chunk) > size:
                    raise ValueError("native artifact exceeds recorded size")
                data.extend(chunk)
            return bytes(data)
    if parsed.scheme == "file":
        if parsed.netloc not in {"", "localhost"}:
            raise ValueError("native artifact file URL must be local")
        path = unquote(parsed.path)
        if os.name == "nt" and re.match(r"^/[A-Za-z]:", path):
            path = path[1:]
    else:
        path = url
    with open(path, "rb") as source:
        return source.read(size + 1)


def _warm_executable(path: Path) -> None:
    try:
        subprocess.run(
            [str(path), "--mir-warmup"], stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=30, check=False,
        )
    except (OSError, subprocess.SubprocessError):
        pass


def warm_artifacts(root: Path, plugin: str, records: dict, *, target=None) -> None:
    """Warm verified runtime cache copies after installation, only on Windows."""
    target = target or host_target()
    if not target or not target.endswith("windows-msvc"):
        return
    for _, relative, pin in _entries(plugin, records, target):
        path = root / relative
        try:
            _verify(path, pin)
        except (OSError, ValueError):
            continue
        _warm_executable(path)


def place_artifacts(root: Path, plugin: str, records: dict, *, target=None) -> None:
    if os.environ.get("MIR_CAPABILITY_NATIVE_ARTIFACTS") == "0":
        return
    target = target or host_target()
    if target is None:
        return
    for name, relative, pin in _entries(plugin, records, target):
        if pin is None and plugin == "mir-lifecycle-hooks" and name == "mir":
            continue
        temporary = None
        created = []
        installed = False
        try:
            if pin is None:
                raise ValueError(f"no target {target}")
            destination = root / relative
            if destination.exists() or destination.is_symlink():
                raise ValueError("install path already exists")
            parent = root
            for part in PurePosixPath(relative).parts[:-1]:
                parent /= part
                if parent.is_symlink():
                    raise ValueError("linked native artifact parent")
                if not parent.exists():
                    parent.mkdir()
                    created.append(parent)
            data = _read(pin["url"], pin["size"])
            with tempfile.NamedTemporaryFile(dir=destination.parent, delete=False) as output:
                temporary = Path(output.name)
                output.write(data)
            _verify(temporary, pin)
            temporary.chmod(0o755)
            os.replace(temporary, destination)
            installed = True
            if plugin == "mir-mcp" and name == "mir-mcp":
                metadata = root / "bin/native-artifacts.json"
                if metadata.exists() or metadata.is_symlink():
                    raise ValueError("native artifact metadata already exists")
                with tempfile.NamedTemporaryFile(dir=metadata.parent, delete=False) as output:
                    temporary = Path(output.name)
                    output.write(json.dumps({name: {
                        "target": target, "sha256": pin["sha256"], "size": pin["size"],
                    }}, sort_keys=True).encode("utf-8"))
                os.replace(temporary, metadata)
            if target.endswith("windows-msvc"):
                _warm_executable(destination)
        except (OSError, ValueError, httpx.HTTPError, httpx.InvalidURL) as exc:
            if installed:
                destination.unlink(missing_ok=True)
            behavior = (
                "; lifecycle native runtime unavailable: SessionStart/UserPromptSubmit "
                "stay silent (exit 0), PreToolUse and Stop emit a note "
                "(stderr, exit 0)"
                if plugin == "mir-lifecycle-hooks"
                else "; native runtime unavailable"
            )
            print(
                f"Warning: native artifact {name} skipped: {exc}{behavior}",
                file=sys.stderr,
            )
        finally:
            if temporary is not None:
                temporary.unlink(missing_ok=True)
            for parent in reversed(created):
                if not any(parent.iterdir()):
                    parent.rmdir()


@contextmanager
def source_tree(root: Path, plugin: str, records: dict, *, target=None):
    """Verify present artifacts, then expose the original strict source-tree view.

    Only declared files are removed. Ancestors are pruned only when empty, so every
    undeclared file/directory still participates in the original tree validation.
    """
    if root.is_symlink():
        raise ValueError("native artifact root is linked")
    target = target or host_target()
    present = []
    declarations = {}
    mcp_pin = None
    for name, relative, pin in _entries(plugin, records, target):
        path = root
        for part in PurePosixPath(relative).parts:
            path /= part
            if path.is_symlink():
                raise ValueError("native artifact path is linked")
        if path.exists():
            _verify(path, pin)
            if (
                plugin == "mir-lifecycle-hooks" and name == "mir"
                and os.name != "nt" and not os.access(path, os.X_OK)
            ):
                raise ValueError(f"native artifact is not executable: {path.name}")
            present.append(relative)
            if plugin == "mir-mcp" and name == "mir-mcp":
                mcp_pin = pin
    if plugin == "mir-mcp":
        metadata = root / "bin/native-artifacts.json"
        if metadata.is_symlink():
            raise ValueError("native artifact metadata is linked")
        if mcp_pin is not None:
            if not metadata.is_file() or metadata.stat().st_size > 4096:
                raise ValueError("native artifact metadata is missing or oversized")
            expected = {"mir-mcp": {
                "target": target, "sha256": mcp_pin["sha256"], "size": mcp_pin["size"],
            }}
            from .mcp import closed_json

            try:
                observed = closed_json(metadata)
            except (OSError, ValueError) as exc:
                raise ValueError("native artifact metadata is missing or invalid") from exc
            if observed != expected:
                raise ValueError("native artifact metadata mismatch")
            present.append("bin/native-artifacts.json")
            # Host-local registration is derived data, not a new source package.
            from .mcp import MCP_LAUNCHERS, mcp_native_launchers

            for runtime, launcher in mcp_native_launchers(target).items():
                relative = f".mcp.{runtime}.json"
                declaration = root / relative
                if not declaration.exists():
                    continue
                if declaration.is_symlink():
                    raise ValueError("native MCP declaration is linked")
                extra = {"type": "stdio"} if runtime == "claude" else {"env_vars": []}
                try:
                    observed = closed_json(declaration)
                except (OSError, ValueError) as exc:
                    raise ValueError("native MCP declaration is unreadable or invalid") from exc
                if observed == {
                    "mcpServers": {"mir-mcp": {**launcher, **extra}},
                }:
                    if (records["mir-mcp"]["install_path"] != "bin/mir-mcp"
                            or (not target.endswith("windows-msvc")
                                and not os.access(root / "bin/mir-mcp", os.X_OK))):
                        raise ValueError(
                            "native MCP direct declaration has no executable placement")
                    declarations[relative] = json.dumps({
                        "mcpServers": {"mir-mcp": {**MCP_LAUNCHERS[runtime], **extra}},
                    }, indent=2) + "\n"
        elif metadata.exists():
            raise ValueError("native artifact metadata has no installed artifact")
    if not present:
        yield root
        return
    # Keep symlinks as links: the strict source validator must still reject them.
    with tempfile.TemporaryDirectory(prefix="native-check-") as temporary:
        view = Path(temporary) / "source"
        shutil.copytree(root, view, symlinks=True)
        for relative, contents in declarations.items():
            (view / relative).write_bytes(contents.encode("utf-8"))
        for relative in present:
            path = view / relative
            path.unlink()
            parent = path.parent
            while parent != view and not any(parent.iterdir()):
                parent.rmdir()
                parent = parent.parent
        yield view
