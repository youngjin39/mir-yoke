"""Delegation gate program and isolated runs of the shell guards."""

import hashlib
import json
import os
import shlex
import shutil
import subprocess
import sys
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[1]
CRATE = ROOT / "native/handoff-packet"


@pytest.fixture(scope="module")
def gate():
    if shutil.which("cargo") is None:
        pytest.skip("cargo unavailable")
    command = ["cargo", "build", "--locked", "--bin", "delegation-gate"]
    if os.environ.get("MIR_HANDOFF_CARGO_OFFLINE") == "1":
        command.append("--offline")
    subprocess.run(command, cwd=CRATE, check=True)
    target = Path(os.environ.get("CARGO_TARGET_DIR", CRATE / "target"))
    if not target.is_absolute():
        target = CRATE / target
    return target / "debug" / ("delegation-gate.exe" if os.name == "nt" else "delegation-gate")


def _run_pre_tool_use(
    command: str,
    project_dir: Path,
    *,
    payload: dict[str, object] | None = None,
    script: Path | None = None,
    extra_env: dict[str, str] | None = None,
) -> subprocess.CompletedProcess[str]:
    script = script or ROOT / ".claude" / "hooks" / "pre-tool-use.sh"
    manifest = project_dir / "config/bootstrap-adoption.json"
    evidence = project_dir / "spec/bootstrap-evidence.yaml"
    manifest.parent.mkdir(parents=True, exist_ok=True)
    evidence.parent.mkdir(parents=True, exist_ok=True)
    evidence.write_text("verified: true\n", encoding="utf-8")
    manifest.write_text(
        json.dumps(
            {
                "mir_yoke_source_commit": "a" * 40,
                "surfaces": {
                    "bootstrap_start_gate": {"evidence_paths": ["spec/bootstrap-evidence.yaml"]}
                },
            }
        )
        + "\n",
        encoding="utf-8",
    )
    (project_dir / ".mir").mkdir(parents=True, exist_ok=True)
    (project_dir / ".mir" / "bootstrap-receipt.json").write_text(
        json.dumps(
            {
                "status": "ready",
                "source": {"mir_yoke_commit": "a" * 40},
                "manifest": {"sha256": hashlib.sha256(manifest.read_bytes()).hexdigest()},
                "evidence": [
                    {
                        "path": "spec/bootstrap-evidence.yaml",
                        "sha256": hashlib.sha256(evidence.read_bytes()).hexdigest(),
                    }
                ],
            }
        )
        + "\n",
        encoding="utf-8",
    )
    env = os.environ.copy()
    env["CLAUDE_PROJECT_DIR"] = str(project_dir)
    env.update(extra_env or {})
    return subprocess.run(
        ["/bin/bash", str(script)],
        input=json.dumps(payload or {"tool_name": "Bash", "tool_input": {"command": command}}),
        text=True,
        capture_output=True,
        check=False,
        cwd=ROOT,
        env=env,
    )


def _isolated_guard(tmp_path: Path, *, failure: str = "") -> Path:
    """Use real bootstrap checks and an isolated, controllable Python launcher."""
    hooks = tmp_path / "guard"
    helpers = hooks / "_lib"
    helpers.mkdir(parents=True)
    shutil.copy(ROOT / ".claude/hooks/pre-tool-use.sh", hooks)
    shutil.copy(ROOT / ".claude/hooks/_lib/bootstrap-gate.sh", helpers)
    launcher = helpers / "run-python.sh"
    launcher_code = (
        "import os, sys\n"
        "args = sys.argv[1:]\n"
        "source = (sys.stdin.read() if args[0] == '-' "
        "else (args[1] if args[0] == '-c' else args[0]))\n"
        f"if {failure!r} and {failure!r} in source: sys.exit(1)\n"
        "if args[0] == '-': args = ['-c', source, *args[1:]]\n"
        "os.execv(sys.executable, [sys.executable, *args])\n"
    )
    launcher.write_text(
        f'#!/bin/bash\nexec {shlex.quote(sys.executable)} -c {shlex.quote(launcher_code)} "$@"\n',
        encoding="utf-8",
    )
    launcher.chmod(0o755)
    return hooks / "pre-tool-use.sh"
