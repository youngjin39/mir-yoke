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
from collections.abc import Callable
from contextlib import contextmanager
from pathlib import Path, PurePosixPath, PureWindowsPath
from unicodedata import normalize
from urllib.parse import unquote, urlsplit

import httpx

_LOCAL_SOURCE = Path(".local/state/mir/local-source.json")


def host_target(system: str | None = None, machine: str | None = None) -> str | None:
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


class NativeArtifactError(RuntimeError):
    """An explicit native placement or launcher request could not be satisfied."""

    def __init__(self, reason: str, member: str) -> None:
        super().__init__(f"native artifact {reason}: {member}")
        self.reason = reason
        self.member = member


def _require_native_target(target: str | None, enabled: bool) -> str:
    if not enabled:
        raise NativeArtifactError("disabled", "native-artifacts")
    if target is None:
        raise NativeArtifactError("missing", "target")
    if not isinstance(target, str) or not re.fullmatch(
        r"(?:aarch64|x86_64)-(?:apple-darwin|unknown-linux-gnu)|x86_64-pc-windows-msvc",
        target,
    ):
        raise NativeArtifactError("invalid", "target")
    return target


def _check_native_parents(path: Path) -> Path:
    ancestor = Path(path.anchor)
    for parent in reversed(path.parents):
        try:
            mode = parent.lstat().st_mode
        except FileNotFoundError:
            continue
        if not stat.S_ISDIR(mode) or parent.is_junction():
            raise ValueError("native artifact parent is linked or not a directory")
        ancestor = parent
    return ancestor


def _check_native_path_lengths(path: Path, ancestor: Path) -> None:
    parts = path.relative_to(ancestor).parts
    if os.name == "nt":
        if any(len(part.encode("utf-16-le", errors="surrogatepass")) // 2 > 255 for part in parts):
            raise ValueError("native artifact path component is too long")
        return
    name_max = os.pathconf(ancestor, "PC_NAME_MAX")
    if name_max >= 0 and any(len(os.fsencode(part)) > name_max for part in parts):
        raise ValueError("native artifact path component is too long")
    if "PC_PATH_MAX" in os.pathconf_names:
        path_max = os.pathconf(ancestor, "PC_PATH_MAX")
        if path_max >= 0 and len(os.fsencode(path)) > path_max:
            raise ValueError("native artifact absolute path is too long")


def _preflight_native_outputs(root: Path, planned) -> None:
    if not planned:
        return
    try:
        if not stat.S_ISDIR(root.lstat().st_mode):
            raise ValueError("native artifact root is not a directory")
    except (OSError, ValueError) as exc:
        raise NativeArtifactError("invalid", planned[0][0]) from exc
    for name, outputs, _ in planned:
        try:
            for path in outputs:
                ancestor = _check_native_parents(path)
                _check_native_path_lengths(path, ancestor)
                try:
                    path.lstat()
                except FileNotFoundError:
                    continue
                raise ValueError("native artifact destination already exists")
        except (OSError, ValueError) as exc:
            raise NativeArtifactError("invalid", name) from exc


def place_artifacts_strict(
    root: Path,
    plugin: str,
    records: dict,
    *,
    target: str | None = None,
    enabled: bool = True,
    reader: Callable[[str, int], bytes] | None = None,
) -> None:
    """Verify all inputs before placing artifacts in a caller-owned staging tree."""
    target = _require_native_target(target, enabled)
    if reader is None:
        raise NativeArtifactError("missing", "reader")
    try:
        root = Path(os.fspath(root)).absolute()
    except (OSError, TypeError, ValueError) as exc:
        raise NativeArtifactError("invalid", "root") from exc
    if not isinstance(records, dict):
        raise NativeArtifactError("invalid", "native-artifacts")
    metadata = root / "bin/native-artifacts.json"
    planned = []
    destinations = set()
    for name, record in records.items():
        if not isinstance(record, dict):
            raise NativeArtifactError("invalid", name)
        if record.get("plugin") != plugin:
            continue
        try:
            validate_artifacts({name: record}, {plugin})
            _, relative, pin = next(_entries(plugin, {name: record}, target))
            if pin is None:
                raise NativeArtifactError("missing", name)
            destination = root / relative
            outputs = [destination]
            if plugin == "mir-mcp" and name == "mir-mcp":
                outputs.append(metadata)
            for path in outputs:
                for part in path.relative_to(root).parts:
                    device = part.partition(".")[0].rstrip(" ").upper()
                    if (
                        part.endswith((".", " "))
                        or "~" in part
                        or ":" in part
                        or re.fullmatch(r"CON|PRN|AUX|NUL|COM[1-9]|LPT[1-9]", device)
                    ):
                        raise ValueError("native artifact destination has a Win32 alias")
                key = PurePosixPath(normalize("NFD", normalize("NFD", path.as_posix()).casefold()))
                if any(
                    key == prior or key in prior.parents or prior in key.parents
                    for prior in destinations
                ):
                    raise ValueError("overlapping native artifact destinations")
                destinations.add(key)
        except (OSError, ValueError) as exc:
            raise NativeArtifactError("invalid", name) from exc
        planned.append((name, outputs, (pin["url"], pin["size"], pin["sha256"])))

    _preflight_native_outputs(root, planned)
    writes = []
    for name, outputs, (url, size, sha256) in planned:
        try:
            data = reader(url, size)
        except Exception as exc:
            raise NativeArtifactError("invalid", name) from exc
        if (
            type(data) is not bytes
            or len(data) != size
            or hashlib.sha256(data).hexdigest() != sha256
        ):
            raise NativeArtifactError("invalid", name)
        writes.append((name, outputs[0], data, True))
        if len(outputs) == 2:
            manifest = {name: {"target": target, "sha256": sha256, "size": size}}
            data = json.dumps(manifest, sort_keys=True).encode("utf-8")
            writes.append((name, outputs[1], data, False))

    _preflight_native_outputs(root, planned)
    temporary = None
    created = []
    installed = []
    try:
        for _member, destination, data, executable in writes:
            parent = root
            for part in destination.relative_to(root).parts[:-1]:
                parent /= part
                if not parent.exists():
                    parent.mkdir()
                    created.append(parent)
            with tempfile.NamedTemporaryFile(dir=destination.parent, delete=False) as output:
                temporary = Path(output.name)
                output.write(data)
            if executable:
                temporary.chmod(0o755)
            os.replace(temporary, destination)
            installed.append(destination)
            temporary = None
    except (OSError, ValueError) as exc:
        error = NativeArtifactError("write", _member)
        rollback_files = list(reversed(installed))
        if temporary is not None:
            rollback_files.append(temporary)
        for path in rollback_files:
            try:
                path.unlink(missing_ok=True)
            except (OSError, ValueError) as cleanup_error:
                error.add_note(f"could not unlink {path}: {cleanup_error}")
        for parent in reversed(created):
            try:
                if not any(parent.iterdir()):
                    parent.rmdir()
            except (OSError, ValueError) as cleanup_error:
                error.add_note(f"could not prune {parent}: {cleanup_error}")
        raise error from exc


@contextmanager
def disposable_native_tree(
    parent: Path, *, prefix: str, member: str, remove: Callable[[Path], None] | None = None
):
    """Allocate under a bound parent and remove only the directory created here."""
    if not parent.is_absolute() or ".." in parent.parts:
        raise NativeArtifactError("invalid", member)
    try:
        if _check_native_parents(parent / "view") != parent:
            raise ValueError("temporary parent is missing")
        parent_stat = parent.lstat()
        temporary = Path(tempfile.mkdtemp(prefix=prefix, dir=parent))
    except (OSError, ValueError) as exc:
        raise NativeArtifactError("invalid", member) from exc
    try:
        temporary_stat = temporary.lstat()
        if not stat.S_ISDIR(temporary_stat.st_mode):
            raise ValueError("allocated path is not a directory")
    except (OSError, ValueError) as exc:
        error = NativeArtifactError("cleanup incomplete", member)
        error.args = (f"{error}; cleanup incomplete: {temporary}",)
        raise error from exc

    def check_identity() -> None:
        if (
            _check_native_parents(temporary / "source") != temporary
            or not os.path.samestat(parent_stat, parent.lstat())
            or not os.path.samestat(temporary_stat, temporary.lstat())
        ):
            raise NativeArtifactError("mismatch", member)

    try:
        yield temporary, check_identity
    finally:
        failure = sys.exception()
        try:
            check_identity()
            (remove or shutil.rmtree)(temporary)
        except (OSError, ValueError, NativeArtifactError) as exc:
            error = NativeArtifactError(
                getattr(failure, "reason", None) or "cleanup incomplete",
                getattr(failure, "member", None) or member,
            )
            error.args = (f"{failure or exc}; cleanup incomplete: {temporary}",)
            raise error from (failure or exc)


@contextmanager
def _bound_source_view(parent: Path, plugin: str):
    with disposable_native_tree(parent, prefix="native-check-", member=plugin) as (path, _):
        yield path


@contextmanager
def source_tree(
    root: Path, plugin: str, records: dict, *, target=None, validate_only=False, view_parent=None
):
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
    if validate_only or not present:
        yield root
        return
    # Keep symlinks as links: the strict source validator must still reject them.
    temporary_view = (
        tempfile.TemporaryDirectory(prefix="native-check-")
        if view_parent is None
        else _bound_source_view(view_parent, plugin)
    )
    with temporary_view as temporary:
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
