"""`mir capability` in Python, with every change that a writer makes to a disk in `calls.log`.

A line is noted before the change, among the program calls: `make`, `write`, `move` or `remove`,
and the path; `run` is the script of the project that derives files. $MIR_CASE_STOPS names the
changes that do not happen, as `<number>:<how>`: the disk refuses (`fault`), an interrupt comes
(`INT`), or the program ends at once (`KILL`). The unfinished folder of an apply counts as one
change; so does a file with its temporary name.
"""

from __future__ import annotations

import errno
import os
import runpy
import signal
import subprocess
import tempfile
from contextlib import contextmanager
from pathlib import Path

from mir.cli import _console
from mir.core.capabilities import manager

ROOT = Path(os.environ["MIR_CASE_ROOT"])
STOPS = dict(stop.split(":") for stop in os.environ["MIR_CASE_STOPS"].split())
count, silent = 0, 0


def change(verb: str, path: Path | str, to: Path | str | None = None) -> None:
    global count
    if silent or Path(path).is_relative_to(ROOT / "tmp"):
        return
    count += 1
    line = [verb, str(path), *([] if to is None else [str(to)])]
    with (ROOT / "calls.log").open("a", encoding="utf-8") as log:
        log.write("\t".join(line) + "\n")
    how = STOPS.get(str(count))
    if how == "KILL":
        os.kill(os.getpid(), signal.SIGKILL)
    if how == "INT":
        raise KeyboardInterrupt
    if how == "fault":
        raise OSError(errno.ENOSPC, os.strerror(errno.ENOSPC), str(path), None, to and str(to))


@contextmanager
def silence():
    global silent
    silent += 1
    try:
        yield
    finally:
        silent -= 1


def noted(owner: object, name: str, verb: str, wanted=lambda *_: True) -> None:
    real = getattr(owner, name)

    def call(path, *args, **kwargs):
        if wanted(path):
            change(verb, path, args[0] if verb == "move" else None)
        with silence():
            return real(path, *args, **kwargs)

    setattr(owner, name, call)


class Stage(tempfile.TemporaryDirectory):
    """Files below the unfinished folder of an apply are no changes of their own."""

    def __init__(self, *args, **kwargs) -> None:
        self.apply = kwargs.get("prefix") == "apply-"
        if self.apply:
            change("make", Path(kwargs["dir"]) / "apply-00000000")
        super().__init__(*args, **kwargs)

    def cleanup(self) -> None:
        if self.apply:
            change("remove", self.name)
        with silence():
            super().cleanup()


def runs(args: list[str]) -> None:
    if args[-1].endswith("generate_codex_derivatives.sh"):
        change("run", args[-1])


def staged(path: Path | str) -> bool:
    return "/tmp/apply-" in str(path)


noted(manager, "_atomic_write_json", "write", lambda path: not staged(path))
noted(manager, "_atomic_write_bytes", "write")
noted(manager, "_rmtree", "remove")
noted(os, "replace", "move")
noted(Path, "mkdir", "make", lambda path: not path.exists() and not staged(path))
noted(Path, "rmdir", "remove")
noted(Path, "unlink", "remove", os.path.lexists)
tempfile.TemporaryDirectory = Stage
run = subprocess.run
subprocess.run = lambda args, **kwargs: (runs(args), run(args, **kwargs))[1]
_console._program = lambda: None  # Whatever console the package pins.
runpy.run_module("mir.cli", run_name="__main__", alter_sys=True)
