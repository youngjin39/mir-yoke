"""Suite-wide checks that run around every test under tests/."""

from __future__ import annotations

import os
from collections.abc import Iterator

import pytest


@pytest.fixture(autouse=True)
def _home_and_working_directory_restored() -> Iterator[None]:
    # A test that leaves HOME on a temporary folder sends later cargo and rustup runs there:
    # the release job then downloaded whole toolchains under tests/ and the tree scans failed.
    before = (os.environ.get("HOME"), os.getcwd())
    yield
    after = (os.environ.get("HOME"), os.getcwd())
    assert after == before, "the test left HOME or the working directory changed"
