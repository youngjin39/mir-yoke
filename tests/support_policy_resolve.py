"""Frozen oracle of the policy resolve command."""

from __future__ import annotations

import json
import os
import re
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[1]

GOLDEN = json.loads((ROOT / "native/handoff-packet/tests/fixtures/g6/policy-cli.json").read_text())
_ORACLE = {}


def stream_expectation(data, *, platform=os.name):
    return data.replace(b"\n", b"\r\n") if platform == "nt" else data


def frozen_expectation(value, tmp, repo, *, platform=os.name):
    if platform == "nt":
        # Frozen paths below a token are POSIX-spelled; Windows prints the native form.
        value = re.sub(
            r'\$\{(?:TMP|REPO)\}[^;"\n]*', lambda match: match.group().replace("/", "\\"), value
        )
    return stream_expectation(
        value.replace("${TMP}", tmp).replace("${REPO}", repo).encode(), platform=platform
    )


@pytest.fixture(autouse=True)
def frozen_oracle(request, tmp_path, monkeypatch):
    records = GOLDEN["cases"].get(request.node.nodeid, [])
    cursor = 0
    monkeypatch.setitem(_ORACLE, "request", request)

    def expected(home, argv, environment=None, cwd=None):
        nonlocal cursor

        def normalize(value):
            value = value.replace(str(tmp_path), "${TMP}")
            for root in (_ORACLE.get("repository"), ROOT):
                value = value.replace(str(root), "${REPO}") if root else value
            if value.startswith(("${TMP}", "${REPO}")):
                value = value.replace(os.sep, "/")
            return value

        files = {}
        for path in sorted(tmp_path.rglob("*")):
            if (
                path.is_file()
                and ".mir/bin" not in path.relative_to(tmp_path).as_posix()
                and (
                    path.parent.name == "config"
                    or path.name
                    in ("empty.json", "override.toml", "overlay.json", "sub-agent-policy.json")
                )
            ):
                files[path.relative_to(tmp_path).as_posix()] = normalize(
                    path.read_text(encoding="utf-8")
                )
        inputs = {
            "argv": [normalize(arg) for arg in argv],
            "environment": {key: normalize(value) for key, value in (environment or {}).items()},
            "cwd": normalize(str(cwd or home)),
            "files": files,
        }
        assert cursor < len(records), "Missing frozen oracle for " + request.node.nodeid
        record = records[cursor]
        cursor += 1
        assert inputs == {
            key: value
            for key, value in record.items()
            if key not in ("expected", "captured", "reasoning")
        }
        output = record["expected"]

        def expand(value):
            return frozen_expectation(value, str(tmp_path), str(ROOT))

        return expand(output["stdout"]), expand(output["stderr"]), output["exit"]

    monkeypatch.setitem(_ORACLE, "expected", expected)
    failures = request.session.testsfailed
    yield
    if request.session.testsfailed == failures:
        assert cursor == len(records), "Frozen oracle calls were removed or reordered"
