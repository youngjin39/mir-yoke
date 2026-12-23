"""Release executor and its pin for the query and policy tests."""

from __future__ import annotations

import hashlib
import json
import shutil

import pytest
from e02a_binary import build_binary


@pytest.fixture(scope="module")
def binary():
    return build_binary("executor-query", release=True)


def install_pin(binary, home):
    destination = home / ".mir/bin" / binary.name
    destination.parent.mkdir(parents=True)
    shutil.copy2(binary, destination)
    destination.chmod(0o755)
    (home / ".mir/bin/executor-query.json").write_text(
        json.dumps(
            {
                "path": destination.relative_to(home).as_posix(),
                "sha256": hashlib.sha256(destination.read_bytes()).hexdigest(),
            }
        )
    )
