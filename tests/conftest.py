"""Suite-wide checks that run around every test under tests/."""

from __future__ import annotations

import os
import sys
from collections.abc import Iterator
from pathlib import Path

import pytest

# Shared checks fail with the same detail as the test files that import them.
for _module in Path(__file__).parent.glob("support_*.py"):
    pytest.register_assert_rewrite(_module.stem, f"tests.{_module.stem}")


# A test that loads a script of a package leaves no bytecode in the package. A later test, which copies or checks
# the package, would find a folder there that the package does not have.
sys.dont_write_bytecode = True

# No test reads the local source that this account may have (ADR-80 rule 2).
os.environ["MIR_LOCAL_SOURCE"] = str(Path(__file__).with_name("no-local-source.json"))


# Where the tools of an account keep their files. A later test would use what one leaves here.
_HOMES = ("HOME", "CLAUDE_CONFIG_DIR", "CODEX_HOME", "CARGO_HOME", "RUSTUP_HOME")


def _places() -> dict[str, str | None]:
    return {"cwd": os.getcwd(), **{name: os.environ.get(name) for name in _HOMES}}


@pytest.fixture(autouse=True)
def _homes_and_working_directory_restored() -> Iterator[None]:
    # A test that leaves HOME on a temporary folder sends later cargo and rustup runs there:
    # the release job then downloaded whole toolchains under tests/ and the tree scans failed.
    before = _places()
    yield
    assert _places() == before, "the test left a home folder or the working directory changed"
