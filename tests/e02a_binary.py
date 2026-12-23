"""The one place where a test starts cargo: always in the ordinary target folder.

An empty folder of its own costs a test a build of the whole crate. A test that needs one says why.
"""

import os
import subprocess
from functools import cache
from pathlib import Path

CRATE = Path(__file__).resolve().parents[1] / "native/handoff-packet"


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
