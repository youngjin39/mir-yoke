"""Frozen dispatch records and their oracle for the dispatch and resume tests."""

from __future__ import annotations

import copy
import json
import runpy
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[1]
SUPPORT = runpy.run_path(str(ROOT / "tests/fixtures/generate_executor_dispatch_stage_d.py"))
GOLDEN = json.loads(SUPPORT["OUTPUT"].read_text(encoding="ascii"))


@pytest.fixture(scope="module")
def oracle(tmp_path_factory):
    scratch = tmp_path_factory.mktemp("dispatch-oracle")
    reference = scratch / "reference"
    digest = SUPPORT["DIRECT"]["STATUS"].archive_reference(reference)
    assert digest == GOLDEN["archive_sha256"]
    database = scratch / "template.db"
    SUPPORT["DIRECT"]["STATUS"].empty_template(reference, database)
    return reference, database


# Deliberate change: review evidence names the operation that ran, not an agent role.
REVIEW_PROVIDER = (b'"provider": "codex-final-reviewer"', b'"provider": "operation.review"')
# Places where each frozen record names the reviewer: the archived evidence, the
# worktree copy while it exists, and the finalization hook event.
REVIEW_EVIDENCE_SITES = {
    "review_reject": 3,
    "fault-review-pass": 2,
    "fault-review-malformed": 3,
    "fault-review-extra-key": 3,
    "fault-review-findings": 3,
    "fault-dispatch-moved": 3,
}


def operation_review_expected(expected, sites):
    """Deliberate difference: the current executor records the operation as the provider.

    Derive every byte from the frozen Python record with this one substitution.
    The count is pinned per case, so a new or a missing place fails here.
    """
    old, new = REVIEW_PROVIDER
    expected = copy.deepcopy(expected)
    found = 0
    for record in expected["effects"]["files"].values():
        if "hex" in record:
            raw = bytes.fromhex(record["hex"])
            found += raw.count(old)
            record["hex"] = raw.replace(old, new).hex()
    assert found == sites, {"review_provider_sites": found, "pinned": sites}
    return expected


def contained_parent_swap_expected(case, *, cases=None, failure_name="artifacts-file"):
    """Owner exception: refuse at the same write boundary as artifacts-file.

    Derive every byte from frozen Python failure/state records, never native output.
    Only the error and the parent-swap input layout differ from artifacts-file.
    """
    failure = next(
        item
        for item in (GOLDEN["cases"] if cases is None else cases)
        if item["name"] == failure_name
    )
    expected = copy.deepcopy(failure["expected"])
    message = "symlink/reparse point rejected: <root>/artifact-container"
    files = expected["effects"]["files"]
    del files["artifacts"]
    for name, value in case["expected"]["effects"]["files"].items():
        if name == "artifact-container" or name.startswith("fault-"):
            if not name.startswith("fault-outside/artifacts"):
                files[name] = copy.deepcopy(value)
    old = "[Errno 20] Not a directory: '<root>/artifacts/<id>'"
    hooks = bytes.fromhex(files["hook-events"]["hex"]).decode()
    files["hook-events"]["hex"] = (
        hooks.replace(old, message)
        .replace("NotADirectoryError", "ValueError")
        .replace("<root>/artifacts", "<root>/artifact-container/artifacts")
        .encode()
        .hex()
    )
    row = files["tasks/jobs.db"]["tables"]["jobs"][0]
    row["stderr"] = message
    row["dispatch_options_json"] = row["dispatch_options_json"].replace(
        "<root>/artifacts", "<root>/artifact-container/artifacts"
    )
    expected["stderr_hex"] = f"[mir_executor] dispatch failed: {message}\n".encode().hex()
    return expected
