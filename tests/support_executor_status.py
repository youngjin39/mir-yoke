"""Release executor, job database and package copy for the job command parity tests."""

from __future__ import annotations

import hashlib
import json
import shutil
from pathlib import Path

import pytest
from e02a_binary import build_binary, link_program
from support_archived_executor import PACKAGE

ROOT = Path(__file__).resolve().parents[1]

GOLDEN = json.loads((ROOT / "tests/fixtures/executor_status.json").read_text(encoding="ascii"))


@pytest.fixture(scope="module")
def binary():
    if shutil.which("cargo") is None:
        pytest.skip("cargo unavailable")
    return build_binary("executor-query", release=True)


@pytest.fixture(scope="module")
def database(tmp_path_factory):
    # Fixture setup uses the frozen schema/rows, never today's Python handler.
    import sqlite3

    root = tmp_path_factory.mktemp("status-template").resolve()
    path = root / "template.db"
    ordinary = next(case for case in GOLDEN["cases"] if case["name"] == "ordinary")
    tables = ordinary["expected"]["storage"]["tasks/jobs.db"]["tables"]
    with sqlite3.connect(path) as connection:
        for name, table in tables.items():
            columns = []
            for _, column, kind, required, default, primary in table["columns"]:
                ddl = f'"{column}" {kind}'
                if primary:
                    ddl += " PRIMARY KEY"
                if required:
                    ddl += " NOT NULL"
                if default is not None:
                    ddl += " DEFAULT " + default
                columns.append(ddl)
            connection.execute(f'CREATE TABLE "{name}" (' + ", ".join(columns) + ")")
            for row in table["rows"]:
                values = [
                    bytes.fromhex(item["bytes"]) if isinstance(item, dict) else item for item in row
                ]
                connection.execute(
                    f'INSERT INTO "{name}" VALUES (' + ",".join("?" for _ in values) + ")", values
                )
        connection.execute("CREATE INDEX idx_jobs_status ON jobs(status)")
    return path


def install_package(home, executable):
    package = home / "tools/mir_executor"
    shutil.copytree(
        PACKAGE,
        package,
        ignore=shutil.ignore_patterns("__pycache__", "local.py"),
        dirs_exist_ok=True,
    )
    # A successful former-decline test must never import the retired handler.
    (package / "cli.py").write_text(
        'raise AssertionError("PYTHON_STATUS_FALLBACK")\n', encoding="ascii"
    )
    destination = home / ".mir/bin" / executable.name
    destination.parent.mkdir(parents=True)
    link_program(executable, destination)
    (destination.parent / "executor-query.json").write_text(
        json.dumps(
            {
                "path": destination.relative_to(home).as_posix(),
                "sha256": hashlib.sha256(destination.read_bytes()).hexdigest(),
            }
        ),
        encoding="ascii",
    )
