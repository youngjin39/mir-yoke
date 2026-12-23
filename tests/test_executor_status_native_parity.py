"""Frozen status parity through the fresh binary and the pinned module facade."""
from __future__ import annotations

import os
import runpy
import sys
from pathlib import Path

import pytest
from support_executor_status import GOLDEN, filesystem_reference, install_package, readable
from support_executor_status import binary as binary
from support_executor_status import database as database

ROOT = Path(__file__).resolve().parents[1]
SUPPORT = runpy.run_path(str(ROOT / "tests/fixtures/generate_executor_status.py"))


def test_status_reference_provenance():
    assert GOLDEN["reference"] == SUPPORT["PIN"]
    assert GOLDEN["entrypoint"] == "tools.mir_executor.cli.main (direct console call)"
    assert GOLDEN["archive_sha256"] == (
        "21cdfe9b8d08e2671b9b4311713bc834dd837bb06d26768953a7d516d29b68ca")
    assert [case["name"] for case in GOLDEN["cases"]] == [
        case["name"] for case in SUPPORT["CASES"]]


@pytest.mark.parametrize("route", ["binary", "module"])
@pytest.mark.parametrize("case", GOLDEN["cases"], ids=lambda case: case["name"])
def test_status_frozen_parity(binary, database, tmp_path, route, case):
    if case.get("platform", sys.platform) != sys.platform:
        pytest.skip("frozen platform-specific filesystem refusal")
    if os.name == "nt" and "nonutf8" in case["name"]:
        pytest.skip("POSIX surrogateescape argv")
    compatibility = bool(case.get("compatibility") or case.get("legacy_hook"))
    if route == "binary" and compatibility:
        pytest.skip("compatibility decline is implemented by the Python facade")
    home = (tmp_path / "synthetic home").resolve()
    SUPPORT["seed"](home, case, database)
    if route == "module" or case.get("legacy_hook"):
        install_package(home, binary, compatibility=compatibility)
        SUPPORT["install_local_hook"](home, case)
    if route == "module":
        command = [sys.executable, "-m", "tools.mir_executor"]
    else:
        command = [str(binary), "--home-root", str(home)]
    actual = SUPPORT["capture"](home, case, command)
    expected = case.get("expected_by_route", {}).get(route, case["expected"])
    if case["name"] == "nonutf8-db-path":
        expected = filesystem_reference(tmp_path, case, database, SUPPORT, GOLDEN)
    assert actual == expected, {
        "case": case["name"], "route": route,
        "actual": readable(actual), "expected": readable(expected),
    }
