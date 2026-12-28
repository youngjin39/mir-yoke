"""The one place where a test starts cargo: always in the ordinary target folder.

An empty folder of its own costs a test a build of the whole crate. A test that needs one says why.

A case gets a built program through `link_program`, not as a copy.
"""

import atexit
import errno
import os
import shutil
import subprocess
import tempfile
import threading
from functools import cache
from pathlib import Path

CRATE = Path(__file__).resolve().parents[1] / "native/handoff-packet"
# Chosen at import, before a test points TMPDIR at its own folder.
_TEMPORARY = tempfile.gettempdir()
_PROGRAMS: dict[tuple[Path, int], tuple[Path, tuple[int, int, int]]] = {}


def cargo(*arguments, crate=CRATE, **options):
    """Run cargo for a crate and return its target folder: `CARGO_TARGET_DIR`, or `target` in it."""
    environment = {"CARGO_BUILD_JOBS": "4", **os.environ}
    offline = ["--offline"] if environment.get("MIR_HANDOFF_CARGO_OFFLINE") == "1" else []
    command = ["cargo", *arguments, "--locked", *offline]
    subprocess.run(command, cwd=crate, env=environment, check=True, **options)
    return crate / (environment.get("CARGO_TARGET_DIR") or "target")


def build(*names, crate=CRATE, release=False):
    """Build these programs of a crate, or all of them, and return the folder that holds them."""
    chosen = [part for name in names for part in ("--bin", name)]
    profile = ["--release"] if release else []
    return cargo("build", *profile, *chosen, crate=crate) / ("release" if release else "debug")


def program(folder, name):
    return folder / (name + ".exe" if os.name == "nt" else name)


def binary(name, variable):
    override = os.environ.get(variable)
    if override:
        return Path(override)
    return build_binary(name)


@cache
def build_binary(name, release=False):
    return program(build(name, release=release), name)


def _state(program: Path) -> tuple[int, int, int]:
    info = program.stat()
    return info.st_size, info.st_mode, info.st_mtime_ns


def link_program(source: str | os.PathLike[str], target: Path) -> None:
    """Install `source` at `target` as a hard link to the private copy of this thread.

    macOS checks every new program file at its first start, so a case gets no copy of its
    own; and a rebuild cannot change the program midway.

    A LINK SHARES THE FILE. A case that changes the bytes or the mode of its program, or
    whose subject is the file itself, makes a copy (`shutil.copy2`), or removes the name
    first and writes a new file. On another disk than the temporary folder it is a copy.

    Threads never share a file: when one of them has just removed its link, macOS may kill
    the program that another one is starting (`tests/support/shared_program.rs` of the crate).
    """
    source = Path(source).resolve()
    key = source, threading.get_ident()
    if key not in _PROGRAMS:
        # The name holds the process: the Rust tests clear what a killed run left.
        folder = tempfile.mkdtemp(prefix=f"mir-test-programs-{os.getpid()}-", dir=_TEMPORARY)
        atexit.register(shutil.rmtree, folder, ignore_errors=True)
        copy = Path(shutil.copy2(source, folder))
        _PROGRAMS[key] = copy, _state(copy)
    copy, made = _PROGRAMS[key]
    assert _state(copy) == made, f"a case wrote through its link into the shared {source}"
    target.unlink(missing_ok=True)
    try:
        os.link(copy, target)
    except OSError as error:
        if error.errno != errno.EXDEV:
            raise
        shutil.copy2(source, target)
