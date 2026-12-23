"""The Python caller and the released program together; each half has its own tables."""
from __future__ import annotations

import os
import shutil
import subprocess
import sys
from pathlib import Path

import pytest
from support_executor_query import binary as binary
from support_executor_query import install_pin

ROOT = Path(__file__).resolve().parents[1]
pytestmark = pytest.mark.skipif(shutil.which("cargo") is None, reason="cargo unavailable")


def test_the_pinned_program_answers_through_the_caller(binary, tmp_path):
    home = tmp_path / "home with spaces"
    package = home / "tools/mir_executor"
    package.mkdir(parents=True)
    # Without cli.py there is no Python executor to fall back to.
    for name in ("__init__.py", "__main__.py", "entrypoint.py", "local_bridge.py"):
        shutil.copy2(ROOT / "tools/mir_executor" / name, package / name)
    install_pin(binary, home)
    environment = {key: value for key, value in os.environ.items() if not key.startswith("MIR_")}
    environment.update(HOME=str(home), USERPROFILE=str(home), PYTHONUTF8="1",
                       PYTHONPATH=os.pathsep.join((str(home), str(ROOT / "src"))))

    def run(route, *argv):
        result = subprocess.run([sys.executable, "-m", *route, *argv], cwd=home, env=environment,
                                capture_output=True, timeout=30, check=False)
        return (result.stdout.decode().splitlines(), result.stderr.decode().splitlines(),
                result.returncode)

    module, console = ["tools.mir_executor"], ["mir.cli", "executor"]
    for route in (module, console):
        assert run(route, "list-jobs") == (["[LIST] no jobs found"], [], 0)
    for command in ("status", "result", "cancel"):
        assert run(module, command, "--job-id", "absent") == (
            [], ["[mir_executor] job_id not found: 'absent'"], 1)
    assert (home / "tasks/jobs.db").is_file()
    # Usage names the module that was called, not the program behind it.
    printed, errors, code = run(module, "resume", "--job-id")
    assert (printed, code) == ([], 2)
    assert errors[0] == "usage: __main__.py [--job-id JOB_ID]"
    assert errors[-1] == "__main__.py: error: argument --job-id: expected one argument"
