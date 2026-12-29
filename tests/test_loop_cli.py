import os
import subprocess
import sys
from pathlib import Path

import pytest

from mir.cli.loop import LoopError, mark_step, next_step

ROOT = Path(__file__).resolve().parents[1]


def test_failed_step_returns_control_without_attempt_block(tmp_path: Path) -> None:
    plan = tmp_path / "plan.md"
    plan.write_text(
        "# Plan\n\n"
        "## Active Loop Cursor\n"
        "Step 1: FAILED | attempts=99 | brief=tasks/dispatch/one.md | tdd=one#unit\n",
        encoding="utf-8",
    )

    result = next_step(plan)

    assert result.status == "FAILED"
    assert result.reason == "operator_decision_required"


@pytest.mark.parametrize(
    ("fields", "reason"),
    [
        (" | reason=wait for the key", "wait for the key"),
        ("", "circuit breaker state=open"),
        (" | reason=", "circuit breaker state=open"),
    ],
)
def test_blocked_step_gives_its_own_reason(tmp_path: Path, fields: str, reason: str) -> None:
    plan = tmp_path / "plan.md"
    plan.write_text(f"# Plan\n\n## Active\nStep 1: BLOCKED{fields}\n", encoding="utf-8")

    result = next_step(plan)

    assert (result.status, result.reason) == ("BLOCKED", reason)


def test_explicitly_complete_prose_section_returns_complete(tmp_path: Path) -> None:
    plan = tmp_path / "plan.md"
    plan.write_text(
        "# Plan\n\n"
        "## Current audit — COMPLETE\n"
        "- All prose-only acceptance checks are complete.\n",
        encoding="utf-8",
    )

    result = next_step(plan)

    assert result.status == "COMPLETE"
    assert result.reason is None


def test_active_prose_section_remains_blocked(tmp_path: Path) -> None:
    plan = tmp_path / "plan.md"
    plan.write_text(
        "# Plan\n\n"
        "## Current audit — IN_PROGRESS\n"
        "- Acceptance checks are still active.\n",
        encoding="utf-8",
    )

    result = next_step(plan)

    assert result.status == "BLOCKED"
    assert result.reason == "no_machine_steps"


@pytest.mark.skipif(sys.platform == "win32", reason="flock and the mode are POSIX")
def test_marks_at_the_same_time_lose_nothing(tmp_path: Path) -> None:
    plan = tmp_path / "tasks/plan.md"
    plan.parent.mkdir()
    steps = "".join(f"Step {number}: TODO\n" for number in range(1, 9))
    plan.write_text(f"# Plan\n\n## Active\n{steps}", encoding="utf-8")
    plan.chmod(0o644)
    code = "import sys; from mir.cli.loop import main; sys.exit(main(sys.argv[1:]))"
    runs = [
        subprocess.Popen(
            [sys.executable, "-c", code, "mark", "--step", str(number), "--status", "DONE"],
            cwd=tmp_path,
            env={**os.environ, "PYTHONPATH": str(ROOT / "src")},
            stdout=subprocess.DEVNULL,
        )
        for number in range(1, 9)
    ]
    assert [run.wait() for run in runs] == [0] * 8
    assert plan.read_text(encoding="utf-8").count(": DONE") == 8
    assert plan.stat().st_mode & 0o777 == 0o644


@pytest.mark.parametrize("reason", ["a\n## New", "a\rb", "a\u2028b", "a | brief=evil", "a |"])
def test_a_reason_of_more_than_one_field_is_refused(tmp_path: Path, reason: str) -> None:
    plan = tmp_path / "plan.md"
    plan.write_text("# Plan\n\n## Active\nStep 1: TODO\n", encoding="utf-8")
    with pytest.raises(LoopError, match="a reason is one line without"):
        mark_step(1, "FAILED", reason, plan)
    assert plan.read_text(encoding="utf-8").endswith("Step 1: TODO\n")
