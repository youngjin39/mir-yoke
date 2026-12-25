"""`scripts/codex-shim.sh` records every Codex call and refuses a raw `codex exec`."""
from __future__ import annotations

import json
import os
import subprocess
import sys
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[1]
SHIM = ROOT / "scripts/codex-shim.sh"
pytestmark = pytest.mark.skipif(sys.platform == "win32", reason="the shim is a shell script")


@pytest.fixture
def run(tmp_path):
    """Call the shim; answers with its result, the arguments that reached Codex and the events."""
    events = tmp_path / "no folder yet/events.jsonl"
    received = tmp_path / "arguments"

    def call(*args, code=0, stderr="", real=True):
        codex = tmp_path / "codex"
        codex.write_text(
            f'#!/bin/sh\nprintf "%s\\n" "$@" > "{received}"\n'
            f'printf "%s" "{stderr}" >&2\nexit {code}\n')
        codex.chmod(0o755)
        environment = {"PATH": os.environ["PATH"], "HOME": str(tmp_path),
                       "CODEX_EVENTS_FILE": str(events)}
        if real:
            environment["CODEX_REAL_BIN"] = str(codex)
        result = subprocess.run([str(SHIM), *args], env=environment, capture_output=True,
                                text=True, timeout=30, check=False)
        return (result, received.read_text().splitlines() if received.exists() else None,
                [json.loads(line) for line in events.read_text().splitlines()])

    return call


def test_every_call_adds_one_event_with_the_exit_code(run):
    result, arguments, events = run("app-server", code=7, stderr="stub-error-output")
    assert (result.returncode, arguments) == (7, ["app-server"])
    assert [event["exit_code"] for event in events] == [7]
    assert len(events[0]["error_sig"]) == 12
    _, _, events = run("app-server")
    assert [(event["exit_code"], event["error_sig"] != "") for event in events] == [
        (7, True), (0, False)]


def test_without_the_real_program_the_shim_does_not_call_itself(run):
    result, arguments, events = run("app-server", real=False)
    assert (result.returncode, arguments) == (1, None)
    assert "CODEX_REAL_BIN is not set" in result.stderr
    assert [event["exit_code"] for event in events] == [1]
    assert len(events[0]["error_sig"]) == 12


@pytest.mark.parametrize("real", [True, False])
@pytest.mark.parametrize("args", [
    ["exec"], ["e"], ["--model", "gpt-5", "exec"], ["--model=gpt-5", "e"],
    ["--profile", "exec", "app-server"], ["--profile", "e", "app-server"]])
def test_a_raw_exec_is_refused_before_codex_starts(run, args, real):
    result, arguments, events = run(*args, real=real)
    assert (result.returncode, arguments) == (2, None)
    assert result.stderr == (
        "[codex-shim] raw 'codex exec' and 'codex e' are prohibited; "
        "use app-server-backed dispatch.\n")
    assert [event["exit_code"] for event in events] == [2]
    assert len(events[0]["error_sig"]) == 12


@pytest.mark.parametrize("value", ["exec", "e"])
def test_an_option_that_holds_the_word_is_passed_on(run, value):
    args = [f"--profile={value}", "app-server"]
    result, arguments, events = run(*args)
    assert (result.returncode, arguments) == (0, args)
    assert [event["exit_code"] for event in events] == [0]


def test_the_shim_is_executable_in_the_folder_and_in_the_index():
    assert os.access(SHIM, os.X_OK)
    row = subprocess.run(["git", "ls-files", "-s", "--", "scripts/codex-shim.sh"], cwd=ROOT,
                         check=True, capture_output=True, text=True).stdout
    assert row.split()[0] == "100755"
