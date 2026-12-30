"""`mir capability` of the Python package: it starts the native console that the package pins.

A target without such a pin keeps the installer in Python (`capability.py`). A pin that is there
and cannot be honoured is an error: nothing here goes back to Python then.
"""

from __future__ import annotations

import contextlib
import hashlib
import io
import json
import os
import re
import signal
import struct
import subprocess
import sys
import tempfile
import time
from collections.abc import Iterator
from pathlib import Path

_PACKAGE = Path(__file__).resolve().parents[1]
# In a wheel, and in a checkout.
_PINS = tuple(
    folder / "cli-native-artifacts.json"
    for folder in (_PACKAGE / "resources", _PACKAGE.parents[1] / "config")
)
_SECONDS = 120


def _pin() -> tuple[str, dict] | None:
    """The console of this package for this computer.

    The pin of the package decides, not a console that the account has from another release: the
    code that somebody chose installs with its own installer, forward and on the way back.
    """
    from mir.core.capabilities.native import host_target

    path = next((path for path in _PINS if path.is_file()), None)
    target = host_target()
    if path is None or target is None:
        return None
    document = json.loads(path.read_text(encoding="utf-8"))
    # A console from before this field starts Python for `capability`.
    if document.get("installer") is not True or target not in document["targets"]:
        return None
    pin = document["targets"][target]
    url, digest, size = (pin.get(name) for name in ("url", "sha256", "size"))
    if (  # The rules of config/cli-native-pin.jq.
        not (isinstance(url, str) and url.startswith("https://") and "@" not in url)
        or not (isinstance(digest, str) and re.fullmatch("[0-9a-f]{64}", digest))
        or not (type(size) is int and 0 < size <= 2147483647)
    ):
        raise ValueError(f"the pin for {target} is not valid")
    return target, pin


def _check(data: bytes, target: str, pin: dict) -> None:
    if len(data) != pin["size"]:
        raise ValueError("size mismatch")
    if hashlib.sha256(data).hexdigest() != pin["sha256"]:
        raise ValueError("SHA-256 mismatch")
    runs = False
    arm = target.startswith("aarch64-")
    if target.endswith("-apple-darwin") and len(data) >= 16:
        magic, processor, _, kind = struct.unpack_from("<4I", data)
        runs = (magic, processor, kind) == (0xFEEDFACF, 0x0100000C if arm else 0x01000007, 2)
    elif target.endswith("-linux-gnu") and len(data) >= 20:
        # 64 bits, little-endian; a program is of the kind "shared", as it can lie at any address.
        kind, processor = struct.unpack_from("<2H", data, 16)
        runs = (data[:6], kind, processor) == (b"\x7fELF\x02\x01", 3, 183 if arm else 62)
    elif target == "x86_64-pc-windows-msvc" and data[:2] == b"MZ" and len(data) >= 64:
        # The old header names the place of the real one: a program of 64 bits, and no library.
        start = struct.unpack_from("<I", data, 60)[0]
        if len(data) >= start + 26:
            machine, flags, magic = struct.unpack_from("<4xH16xHH", data, start)
            known = data[start : start + 4], machine, magic
            runs = known == (b"PE\0\0", 0x8664, 0x20B) and flags & 0x2002 == 2
    if not runs:
        raise ValueError(f"not a program for {target}")


def _fetch(pin: dict) -> bytes:
    from mir.core.capabilities.native import local_copy

    url, size = pin["url"], pin["size"]
    copy = local_copy(url)
    if copy is not None and copy.is_file():
        with copy.open("rb") as source:
            return source.read(size + 1)
    import httpx

    def secure(request: httpx.Request) -> None:
        if request.url.scheme != "https":
            raise ValueError("the download left HTTPS")

    end = time.monotonic() + _SECONDS
    data = bytearray()
    try:
        with (
            httpx.Client(
                follow_redirects=True, timeout=30, event_hooks={"request": [secure]}
            ) as client,
            client.stream("GET", url) as response,
        ):
            response.raise_for_status()
            for chunk in response.iter_bytes(65536):
                data += chunk
                if len(data) > size:
                    raise ValueError("size mismatch")
                if time.monotonic() > end:
                    raise ValueError(f"no whole download within {_SECONDS} seconds")
    except (httpx.HTTPError, httpx.InvalidURL) as exc:
        raise ValueError(f"no download of {url}: {exc or type(exc).__name__}") from exc
    return bytes(data)


def _kept(pin: dict) -> Path:
    """Beside the default capability home, one folder for each digest."""
    if sys.platform == "darwin":
        caches = Path.home() / "Library/Caches"
    else:
        caches = Path(os.environ.get("XDG_CACHE_HOME") or Path.home() / ".cache")
    name = "mir.exe" if sys.platform == "win32" else "mir"
    return caches / "mir/console" / pin["sha256"] / name


def _program() -> Path | None:
    """The checked console, or nothing when no pin names one for this computer."""
    try:
        found = _pin()
        if found is None:
            return None
        target, pin = found
        path = _kept(pin)
        if path.is_file() and os.access(path, os.X_OK):
            with contextlib.suppress(ValueError):  # A damaged file is replaced.
                _check(path.read_bytes(), target, pin)
                return path
        data = _fetch(pin)
        _check(data, target, pin)
        path.parent.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(dir=path.parent) as folder:
            fresh = Path(folder) / path.name
            fresh.write_bytes(data)
            fresh.chmod(0o755)
            fresh.replace(path)
        return path
    except (OSError, ValueError, KeyError, TypeError, AttributeError) as exc:
        raise _refusal(exc) from exc


def _refusal(exc: Exception) -> SystemExit:
    print(f"ERROR: pinned native Mir CLI: {' '.join(str(exc).split())}", file=sys.stderr)
    return SystemExit(1)


def _python(argv: list[str]) -> int:
    """The installer in Python, for a computer without a pin."""
    from . import capability

    if argv[:1] != ["digest"]:
        return capability.main(argv)
    import argparse

    from mir.core.capabilities import CapabilityError
    from mir.core.capabilities.manager import _tree_digest

    parser = argparse.ArgumentParser(prog="mir capability digest")
    parser.add_argument("folder", type=Path, help="a package, as its source ships it")
    try:
        print(_tree_digest(parser.parse_args(argv[1:]).folder))
    except CapabilityError as exc:
        print(f"ERROR: {exc}", file=sys.stderr)
        return 1
    return 0


def main(argv: list[str]) -> int:
    program = _program()
    if program is None:
        return _python(argv)
    # The console takes the place of this process: its words, streams, signals and exit code are
    # the ones of the command. Python ignores these two signals for itself.
    for name in ("SIGPIPE", "SIGXFSZ"):
        if hasattr(signal, name):
            signal.signal(getattr(signal, name), signal.SIG_DFL)
    command = [os.fspath(program), "capability", *argv]
    try:
        if sys.platform == "win32":  # There a shell would not wait for the new process.
            with _patient():
                return subprocess.run(command, check=False).returncode
        os.execv(program, command)
    except OSError as exc:
        raise _refusal(exc) from exc


@contextlib.contextmanager
def _patient() -> Iterator[None]:
    """An interrupt reaches the console as well. It ends on its own, after its undo."""
    held = signal.getsignal(signal.SIGINT)
    if held is signal.SIG_IGN:
        yield
        return
    signal.signal(signal.SIGINT, lambda *_: None)
    try:
        yield
    finally:
        signal.signal(signal.SIGINT, held)


def captured(argv: list[str], *, errors: bool) -> tuple[int, str]:
    """The same command for the bootstrap: its exit code and what it printed."""
    output = io.StringIO()
    told = contextlib.redirect_stderr(output) if errors else contextlib.nullcontext()
    with contextlib.redirect_stdout(output), told:
        try:
            program = _program()
        except SystemExit:
            return 1, output.getvalue()
        if program is None:
            return _python(argv), output.getvalue()
    with _patient():
        done = subprocess.run(
            [program, "capability", *argv],
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT if errors else None,
            encoding="utf-8",
            errors="replace",
            check=False,
        )
    if done.returncode == -signal.SIGINT:
        raise KeyboardInterrupt
    return done.returncode, done.stdout
