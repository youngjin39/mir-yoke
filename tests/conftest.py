"""Suite-wide checks that run around every test under tests/."""

from __future__ import annotations

import os
from collections.abc import Iterator
from pathlib import Path

import pytest

# Shared checks fail with the same detail as the test files that import them.
for _module in Path(__file__).parent.glob("support_*.py"):
    pytest.register_assert_rewrite(_module.stem, f"tests.{_module.stem}")


# No test reads the local source that this account may have (ADR-80 rule 2).
os.environ["MIR_LOCAL_SOURCE"] = str(Path(__file__).with_name("no-local-source.json"))


@pytest.fixture(autouse=True)
def _home_and_working_directory_restored() -> Iterator[None]:
    # A test that leaves HOME on a temporary folder sends later cargo and rustup runs there:
    # the release job then downloaded whole toolchains under tests/ and the tree scans failed.
    before = (os.environ.get("HOME"), os.getcwd())
    yield
    after = (os.environ.get("HOME"), os.getcwd())
    assert after == before, "the test left HOME or the working directory changed"
