"""mir policy: start the pinned native resolver of this repository."""
from __future__ import annotations

import codecs
import hashlib
import json
import os
import re
import subprocess
import sys
from pathlib import Path, PurePosixPath

HOME_ROOT = Path(__file__).resolve().parents[3]
QUERY_PIN = ".mir/bin/executor-query.json"


def _safe_path(relative: str) -> Path:
    path = HOME_ROOT
    for part in PurePosixPath(relative).parts:
        path /= part
        if path.is_symlink():
            raise ValueError("linked native query path")
    return path


def _pinned_query() -> Path | None:
    """The program that the pin file names; none for every pin that names it badly."""
    try:
        pin = json.loads(_safe_path(QUERY_PIN).read_bytes())
        if not isinstance(pin, dict) or set(pin) != {"path", "sha256"}:
            return None
        relative, digest = pin["path"], pin["sha256"]
        if (relative not in {".mir/bin/executor-query", ".mir/bin/executor-query.exe"}
                or not isinstance(digest, str) or re.fullmatch("[0-9a-f]{64}", digest) is None):
            return None
        executable = _safe_path(relative)
        if (not executable.is_file()
                or hashlib.sha256(executable.read_bytes()).hexdigest() != digest):
            return None
    except (OSError, ValueError, TypeError, RecursionError):
        return None
    return executable


def _native_query(argv: list[str]) -> int | None:
    """The answer of the resolver; none when it cannot answer."""
    if os.environ.get("MIR_NATIVE_HOOKS") == "0":
        return None
    try:
        if any(codecs.lookup(stream.encoding or "").name != "utf-8"
               for stream in (sys.stdout, sys.stderr)):
            return None
        executable = _pinned_query()
        if executable is None:
            return None
        result = subprocess.run(
            [str(executable), "--home-root", str(HOME_ROOT), *argv],
            capture_output=True, check=False,
        )
    except (OSError, ValueError, TypeError, AttributeError, LookupError):
        return None
    if result.returncode == 64:
        return None
    for stream, data in ((sys.stdout, result.stdout), (sys.stderr, result.stderr)):
        stream.flush()
        if hasattr(stream, "buffer"):
            stream.buffer.write(data)
        else:
            stream.write(data.decode("utf-8", errors="surrogateescape"))
    return result.returncode


def main(argv: list[str]) -> int:
    if argv and argv[0] == "resolve":
        result = _native_query(["policy-resolve", *argv[1:]])
        if result is not None:
            return result
        print("[mir policy] pinned native policy resolver unavailable or incompatible; "
              "no routing result", file=sys.stderr)
        return 2
    usage = ("usage: mir policy resolve --category CATEGORY "
             "[--repo-root PATH] [--format json|text]")
    if argv in (["--help"], ["-h"]):
        print(usage)
        return 0
    print(usage, file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
