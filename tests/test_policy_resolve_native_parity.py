"""The policy command prints what the released program resolves."""
from __future__ import annotations

import hashlib
import json
import os
import shutil
import subprocess
import sys
import types
from pathlib import Path

import pytest
from support_executor_query import binary as binary
from support_executor_query import install_pin

ROOT = Path(__file__).resolve().parents[1]
REFUSAL = ("[mir policy] pinned native policy resolver unavailable or incompatible; "
           "no routing result\n")


def _provider(root: Path) -> Path:
    """A repository that holds only the console, without any executor in Python."""
    shutil.copytree(ROOT / "src/mir", root / "src/mir",
                    ignore=shutil.ignore_patterns("__pycache__"))
    return root


def _command(home: Path) -> subprocess.CompletedProcess[bytes]:
    environment = {key: value for key, value in os.environ.items() if not key.startswith("MIR_")}
    environment.update(PYTHONUTF8="1", MIR_SUB_AGENT_POLICY="named.json",
                       PYTHONPATH=str(home / "src"))
    return subprocess.run(
        [sys.executable, "-m", "mir", "policy", "resolve", "--category", "unit"],
        cwd=home, env=environment, capture_output=True, timeout=30, check=False)


def test_the_policy_command_reaches_the_pinned_program(binary, tmp_path):
    home = _provider(tmp_path / "provider home")
    install_pin(binary, home)
    # A named file stands above the account file, so the account of this host stays out of it.
    (home / "named.json").write_text('{"routing": {"default": {"model": "named-model"}}}')
    result = _command(home)
    assert (result.stdout.splitlines(), result.stderr, result.returncode) == (
        [b'{"model": "named-model", "reasoning_effort": null}'], b"", 0)


def _program(root: Path, body: str) -> Path:
    executable = root / ".mir/bin/executor-query"
    executable.parent.mkdir(parents=True)
    executable.write_text("#!/bin/sh\n" + body)
    executable.chmod(0o755)
    pin = root / ".mir/bin/executor-query.json"
    pin.write_text(json.dumps({"path": ".mir/bin/executor-query",
                               "sha256": hashlib.sha256(executable.read_bytes()).hexdigest()}))
    return pin


@pytest.mark.skipif(sys.platform == "win32", reason="the stand-in program is a shell script")
def test_bytes_and_exit_status_of_the_program_are_passed_on(tmp_path):
    home = _provider(tmp_path)
    _program(home, "printf '\\377\\376'; printf '\\375' >&2; exit 7\n")
    result = _command(home)
    assert (result.stdout, result.stderr, result.returncode) == (b"\xff\xfe", b"\xfd", 7)


@pytest.mark.skipif(sys.platform == "win32", reason="the stand-in program is a shell script")
@pytest.mark.parametrize("guard", [
    "missing", "invalid", "changed", "linked", "decline", "encoding", "disabled"])
def test_policy_unavailable_never_returns_empty_success(tmp_path, monkeypatch, capsys, guard):
    from mir.cli import policy

    pin = _program(tmp_path, "echo must-not-leak; exit 64\n" if guard == "decline"
                   else "echo must-not-leak\n")
    monkeypatch.setattr(policy, "HOME_ROOT", tmp_path)
    monkeypatch.delenv("MIR_NATIVE_HOOKS", raising=False)
    if guard == "missing":
        pin.unlink()
    elif guard == "invalid":
        pin.write_text("{}")
    elif guard == "changed":
        with pin.with_name("executor-query").open("a") as program:
            program.write("# changed after the pin\n")
    elif guard == "linked":
        pin.rename(tmp_path / "elsewhere.json")
        pin.symlink_to(tmp_path / "elsewhere.json")
    elif guard == "encoding":
        # A legacy code page of Windows cannot carry the program's bytes.
        monkeypatch.setattr(sys, "stdout", types.SimpleNamespace(encoding="cp1252"))
    elif guard == "disabled":
        monkeypatch.setenv("MIR_NATIVE_HOOKS", "0")
    assert policy.main(["resolve", "--category", "unit"]) == 2
    assert capsys.readouterr() == ("", REFUSAL)
