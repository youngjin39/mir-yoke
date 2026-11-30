"""The stock hook fixtures preserve the current Kit renderer's exact bytes."""

from __future__ import annotations

import hashlib
import re
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
TEMPLATE = ROOT / "templates/common-harness"
NATIVE = ROOT / "native/handoff-packet"
FIXTURES = NATIVE / "tests/fixtures/kit-stock"
PATHS = (".claude/settings.json", ".codex/hooks.json")


def test_stock_fixtures_match_renderer_and_digest_index() -> None:
    rows = (NATIVE / "data/kit-renderings.tsv").read_text(encoding="utf-8").splitlines()
    assert rows
    for row in rows:
        assert re.fullmatch(r"[^\s]+\t[0-9a-f]{64}", row), row
        assert row.split("\t")[0] in PATHS

    with tempfile.TemporaryDirectory() as directory:
        subprocess.run(
            [
                sys.executable,
                str(TEMPLATE / "scripts/render-hook-configs.py"),
                "--definition",
                str(TEMPLATE / "harness/project-hooks.json"),
                "--output-root",
                directory,
            ],
            check=True,
        )
        for path in PATHS:
            fixture = (FIXTURES / path).read_bytes()
            assert fixture == (Path(directory) / path).read_bytes()
            assert f"{path}\t{hashlib.sha256(fixture).hexdigest()}" in rows
