"""Regression tests for the repository-owned compact lifecycle."""

from __future__ import annotations

import io
import json
import os
import runpy
import subprocess
import sys
from pathlib import Path

import pytest
from e02a_binary import binary

ROOT = Path(__file__).resolve().parents[1]
# The stock Kit starts these scripts.
HOOKS = ROOT / "templates" / "common-harness" / ".claude" / "hooks"
EVIDENCE = Path(".mir/runtime/hook-invocations.jsonl")


def _run_hook(
    name: str,
    project_dir: Path,
    payload: dict[str, object],
) -> subprocess.CompletedProcess[str]:
    env = os.environ.copy()
    env["CLAUDE_PROJECT_DIR"] = str(project_dir)
    env["MIR_COMPACT_PYTHON_LAUNCHER"] = sys.executable
    return subprocess.run(
        ["/bin/bash", str(HOOKS / name)],
        cwd=ROOT,
        env=env,
        input=json.dumps(payload),
        capture_output=True,
        text=True,
        check=False,
    )


def _events(project_dir: Path) -> list[dict[str, object]]:
    path = project_dir / EVIDENCE
    return [json.loads(line) for line in path.read_text(encoding="utf-8").splitlines()]


@pytest.mark.skipif(sys.platform == "win32", reason="POSIX shell entrypoint")
@pytest.mark.parametrize("trigger", ["manual", "auto"])
def test_should_checkpoint_curated_handoff_once_when_precompact_runs(
    tmp_path: Path, trigger: str
) -> None:
    project = tmp_path / "project with spaces"
    handoff = project / "tasks" / "handoffs" / "session-handoff-LATEST.md"
    handoff.parent.mkdir(parents=True)
    curated = (
        "# Session Handoff — Current\n\n"
        "## Decisions\n\n- Preserve this exact curated decision.\n"
    )
    handoff.write_text(curated, encoding="utf-8")

    first = _run_hook("pre-compact.sh", project, {"trigger": trigger})
    second = _run_hook("pre-compact.sh", project, {"trigger": trigger})

    assert first.returncode == 0, first.stderr
    assert second.returncode == 0, second.stderr
    body = handoff.read_text(encoding="utf-8")
    assert curated in body
    assert body.count("<!-- mir:runtime-snapshot:begin -->") == 1
    assert body.count("<!-- mir:runtime-snapshot:end -->") == 1
    assert [event["name"] for event in _events(project)] == [
        "pre-compact",
        "pre-compact",
    ]


@pytest.mark.skipif(sys.platform == "win32", reason="POSIX shell entrypoint")
def test_should_include_ordered_incomplete_plan_cursors_in_precompact_snapshot(
    tmp_path: Path,
) -> None:
    project = tmp_path / "project"
    handoff = project / "tasks" / "handoffs" / "session-handoff-LATEST.md"
    handoff.parent.mkdir(parents=True)
    (project / "tasks" / "plan.md").write_text(
        "# Plan\n\n"
        "- [ ] Preserve the markdown task order.\n"
        "Step 2: pending | validate the portable hook contract\n"
        "Step 3: blocked | wait for the dependency\n"
        "Step 4: complete | omit this completed step\n",
        encoding="utf-8",
    )

    completed = _run_hook("pre-compact.sh", project, {"trigger": "auto"})

    assert completed.returncode == 0, completed.stderr
    snapshot = handoff.read_text(encoding="utf-8")
    active_items = snapshot.split("### Active Plan Items\n", 1)[1].split(
        "\n### Working Tree", 1
    )[0]
    assert active_items.splitlines() == [
        "- Preserve the markdown task order.",
        "- Step 2: pending | validate the portable hook contract",
        "- Step 3: blocked | wait for the dependency",
    ]
    assert "Step 4: complete" not in snapshot
    assert "- No open plan items." not in snapshot


@pytest.mark.skipif(sys.platform == "win32", reason="POSIX shell entrypoint")
def test_should_record_no_state_of_the_working_tree(tmp_path: Path) -> None:
    project = tmp_path / "project"
    project.mkdir()
    subprocess.run(["git", "init", "-q", str(project)], check=True)

    completed = _run_hook("pre-compact.sh", project, {"trigger": "auto"})

    assert completed.returncode == 0, completed.stderr
    snapshot = (project / "tasks/handoffs/session-handoff-LATEST.md").read_text(encoding="utf-8")
    line = snapshot.split("### Working Tree\n", 1)[1].splitlines()[0]
    assert line == (
        "- Not recorded here, because the next command changes it: "
        "`git status --short`, `git log -3 --oneline`."
    )


@pytest.mark.skipif(sys.platform == "win32", reason="POSIX shell entrypoint")
def test_should_warn_and_keep_bounded_snapshot_when_dispatch_json_is_invalid(
    tmp_path: Path,
) -> None:
    project = tmp_path / "project"
    runner_dir = project / "tasks" / "runner"
    dispatch_dir = project / "tasks" / "dispatch"
    runner_dir.mkdir(parents=True)
    dispatch_dir.mkdir(parents=True)
    (runner_dir / "current.md").write_text("- status: active\n", encoding="utf-8")
    (dispatch_dir / "current.json").write_text(
        '{"private": "sensitive-marker",', encoding="utf-8"
    )

    completed = _run_hook("pre-compact.sh", project, {"trigger": "auto"})

    assert completed.returncode == 0
    assert "[PreCompact] WARNING: Dispatch brief unavailable" in completed.stderr
    assert "Traceback" not in completed.stderr
    assert "sensitive-marker" not in completed.stderr + completed.stdout
    snapshot = (project / "tasks/handoffs/session-handoff-LATEST.md").read_text()
    assert "- Dispatch brief unavailable" in snapshot
    assert "<!-- mir:runtime-snapshot:end -->" in snapshot
    assert "sensitive-marker" not in snapshot

    (dispatch_dir / "current.json").write_text(
        json.dumps(
            {
                "task_id": "task-7",
                "slice_id": "slice-2",
                "target_agent": "worker",
                "resume_state_ref": "tasks/runner/current.md",
            }
        ),
        encoding="utf-8",
    )
    recovered = _run_hook("pre-compact.sh", project, {"trigger": "auto"})
    assert recovered.returncode == 0
    snapshot = (project / "tasks/handoffs/session-handoff-LATEST.md").read_text()
    assert "- task_id: `task-7`" in snapshot
    assert "- slice_id: `slice-2`" in snapshot
    assert "- target_agent: `worker`" in snapshot
    assert "- resume_state_ref: `tasks/runner/current.md`" in snapshot
    assert "Dispatch brief unavailable" not in snapshot


@pytest.mark.skipif(sys.platform == "win32", reason="POSIX shell entrypoint")
@pytest.mark.parametrize("trigger", ["manual", "auto"])
def test_should_validate_checkpoint_without_blocking_when_postcompact_runs(
    tmp_path: Path, trigger: str
) -> None:
    project = tmp_path / "project with spaces"
    handoff = project / "tasks" / "handoffs" / "session-handoff-LATEST.md"
    handoff.parent.mkdir(parents=True)
    handoff.write_text(
        "# Session Handoff\n\n"
        "<!-- mir:runtime-snapshot:begin -->\n"
        "## Runtime Snapshot (Generated)\n"
        "<!-- mir:runtime-snapshot:end -->\n",
        encoding="utf-8",
    )

    completed = _run_hook("post-compact.sh", project, {"trigger": trigger})

    assert completed.returncode == 0, completed.stderr
    assert completed.stdout == ""
    assert _events(project)[-1]["name"] == "post-compact"


@pytest.mark.skipif(sys.platform == "win32", reason="POSIX shell entrypoint")
def test_should_emit_structured_fail_open_warning_when_postcompact_is_degraded(
    tmp_path: Path,
) -> None:
    project = tmp_path / "project with spaces"
    project.mkdir()

    completed = _run_hook("post-compact.sh", project, {"trigger": "auto"})

    assert completed.returncode == 0, completed.stderr
    warning = json.loads(completed.stdout)
    assert warning["continue"] is True
    assert "PostCompact degraded" in warning["systemMessage"]
    assert _events(project)[-1]["name"] == "post-compact"


@pytest.mark.skipif(sys.platform == "win32", reason="POSIX shell entrypoint")
def test_should_inject_bounded_utf8_handoff_only_for_compact_session_start(
    tmp_path: Path,
) -> None:
    project = tmp_path / "project with spaces"
    handoff = project / "tasks" / "handoffs" / "session-handoff-LATEST.md"
    handoff.parent.mkdir(parents=True)
    handoff.write_text("Résumé context 🚀\n" + "é" * 20_000, encoding="utf-8")

    completed = _run_hook(
        "compact-resume.sh",
        project,
        {"hook_event_name": "SessionStart", "source": "compact"},
    )

    assert completed.returncode == 0, completed.stderr
    payload = completed.stdout.encode("utf-8")
    assert len(payload) <= 8192
    assert "=== MIR COMPACTION RECOVERY CONTEXT ===" in completed.stdout
    assert "Résumé context 🚀" in completed.stdout
    assert "truncated at 8192 bytes" in completed.stdout
    assert _events(project)[-1]["name"] == "compact-resume"

    for source in ("startup", "resume", "clear"):
        skipped = _run_hook(
            "compact-resume.sh",
            project,
            {"hook_event_name": "SessionStart", "source": source},
        )
        assert skipped.returncode == 0, skipped.stderr
        assert skipped.stdout == ""

    assert [event["name"] for event in _events(project)] == ["compact-resume"]


def _kit_with_closeout() -> dict:
    # The stock Kit covers compact events only. Exercise per-runtime limits alongside it.
    kit = ROOT / "templates/common-harness/harness/project-hooks.json"
    definition = json.loads(kit.read_text(encoding="utf-8"))
    definition["events"]["SessionEnd"] = [{
        "runtimes": ["claude", "codex"],
        "hooks": [{
            "script": ".claude/hooks/session-end.sh",
            "timeout": 60,
            "timeout_overrides": {"codex": 3},
            "statusMessage": "Harness canonical closeout",
        }],
    }]
    return definition


def _expected_hooks(runtime: str) -> dict:
    def group(script: str, timeout: int, status: str) -> dict:
        command = (
            f'bash "${{CLAUDE_PROJECT_DIR}}/.claude/hooks/{script}.sh"'
            if runtime == "claude" else
            'project_root="$(git rev-parse --show-toplevel)" && '
            f'CLAUDE_PROJECT_DIR="$project_root" bash "$project_root/.claude/hooks/{script}.sh"'
        )
        windows = {} if runtime == "claude" else {"commandWindows": (
            r'''"%ProgramFiles%\Git\bin\bash.exe" -c "r=$(git rev-parse --show-toplevel); '''
            f'export CLAUDE_PROJECT_DIR=$r; IFS=; set -f; exec bash $r/.claude/hooks/{script}.sh"'
        )}
        return {"hooks": [{
            "type": "command", "command": command, **windows,
            "timeout": timeout, "statusMessage": status,
        }]}

    payload = {"hooks": {
        "PreCompact": [group("pre-compact", 60, "Project PreCompact checkpoint")],
        "PostCompact": [group("post-compact", 60, "Project PostCompact validation")],
        "SessionStart": [{
            "matcher": "^compact$",
            **group("compact-resume", 30, "Project compact resume context"),
        }],
        "SessionEnd": [
            group("session-end", 3 if runtime == "codex" else 60, "Harness canonical closeout")
        ],
    }}
    if runtime == "codex":
        payload["description"] = (
            "GENERATED FILE: edit harness/project-hooks.json and run the declared "
            "hook_render command."
        )
    return payload


def test_should_render_exact_claude_and_codex_hooks_from_one_definition(
    tmp_path: Path,
) -> None:
    renderer = ROOT / "templates" / "common-harness" / "scripts" / "render-hook-configs.py"
    definition = tmp_path / "project-hooks.json"
    definition.write_text(json.dumps(_kit_with_closeout()), encoding="utf-8")
    completed = subprocess.run(
        [
            sys.executable,
            str(renderer),
            "--definition",
            str(definition),
            "--output-root",
            str(tmp_path),
        ],
        cwd=ROOT,
        capture_output=True,
        text=True,
        check=False,
    )

    assert completed.returncode == 0, completed.stderr
    claude = json.loads((tmp_path / ".claude" / "settings.json").read_text())
    codex = json.loads((tmp_path / ".codex" / "hooks.json").read_text())
    assert claude == _expected_hooks("claude")
    assert codex == _expected_hooks("codex")
    for groups in codex["hooks"].values():
        assert list(groups[0]["hooks"][0])[1:3] == ["command", "commandWindows"]
    assert set(codex) <= {"description", "hooks"}
    assert isinstance(codex.get("description"), str)
    for runtime in (claude, codex):
        assert "PreCompact" in runtime["hooks"]
        assert "PostCompact" in runtime["hooks"]
        compact_groups = [
            group
            for group in runtime["hooks"]["SessionStart"]
            if group.get("matcher") == "^compact$"
        ]
        assert len(compact_groups) == 1
        assert ".claude/hooks/compact-resume.sh" in compact_groups[0]["hooks"][0][
            "command"
        ]
    assert claude["hooks"]["SessionEnd"][0]["hooks"][0]["timeout"] == 60
    assert codex["hooks"]["SessionEnd"][0]["hooks"][0]["timeout"] == 3


def test_rendered_files_end_their_lines_with_lf_on_windows(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Python on Windows writes CR LF for each newline of a text file that names no line end."""
    renderer = ROOT / "templates" / "common-harness" / "scripts" / "render-hook-configs.py"
    opened = io.open

    def windows(file, mode="r", buffering=-1, encoding=None, errors=None, newline=None, **more):
        if "b" not in mode and "r" not in mode and newline is None:
            newline = "\r\n"
        return opened(file, mode, buffering, encoding, errors, newline, **more)

    monkeypatch.setattr(io, "open", windows)
    (tmp_path / "probe").write_text("\n", encoding="utf-8")
    assert (tmp_path / "probe").read_bytes() == b"\r\n"
    definition = ROOT / "templates/common-harness/harness/project-hooks.json"
    main = runpy.run_path(str(renderer))["main"]
    assert main(["--definition", str(definition), "--output-root", str(tmp_path)]) == 0
    stock = ROOT / "native/handoff-packet/tests/fixtures/kit-stock"
    for path in (".claude/settings.json", ".codex/hooks.json"):
        assert (tmp_path / path).read_bytes() == (stock / path).read_bytes(), path


def test_should_reject_boolean_hook_timeouts(tmp_path: Path) -> None:
    renderer = ROOT / "templates" / "common-harness" / "scripts" / "render-hook-configs.py"
    base = _kit_with_closeout()

    for field, value in (("timeout", True), ("timeout_overrides", {"codex": False})):
        definition = json.loads(json.dumps(base))
        definition["events"]["SessionEnd"][0]["hooks"][0][field] = value
        definition_path = tmp_path / f"{field}.json"
        definition_path.write_text(json.dumps(definition), encoding="utf-8")
        completed = subprocess.run(
            [
                sys.executable,
                str(renderer),
                "--definition",
                str(definition_path),
                "--output-root",
                str(tmp_path / field),
            ],
            cwd=ROOT,
            capture_output=True,
            text=True,
            check=False,
        )

        assert completed.returncode == 1
        assert "positive integer" in completed.stdout


@pytest.mark.skipif(sys.platform == "win32", reason="POSIX shell entrypoint")
def test_should_complete_session_end_within_codex_timeout(tmp_path: Path) -> None:
    project = tmp_path / "project with spaces"
    handoff = project / "tasks" / "handoffs" / "session-handoff-LATEST.md"
    handoff.parent.mkdir(parents=True)
    handoff.write_text("# Session Handoff\n", encoding="utf-8")
    subprocess.run(["git", "init", "-q"], cwd=project, check=True)

    completed = subprocess.run(
        [binary("project-hooks", "W5_PROJECT_HOOKS_BINARY"), "session-end"],
        cwd=project,
        env={**os.environ, "CLAUDE_PROJECT_DIR": str(project)},
        input=json.dumps({"reason": "other"}),
        capture_output=True,
        text=True,
        timeout=3,
        check=False,
    )

    assert completed.returncode == 0, completed.stderr
    assert completed.stdout
    assert "<!-- mir:runtime-snapshot:begin -->" in handoff.read_text(encoding="utf-8")


@pytest.mark.skipif(sys.platform == "win32", reason="POSIX shell entrypoint")
def test_should_execute_rendered_compact_commands_from_nested_git_directory(
    tmp_path: Path,
) -> None:
    project = tmp_path / "project with spaces"
    nested = project / "src" / "nested"
    hook = project / ".claude" / "hooks" / "pre-compact.sh"
    nested.mkdir(parents=True)
    hook.parent.mkdir(parents=True)
    hook.write_text(
        "#!/bin/bash\n"
        "printf '%s\\n' \"${CLAUDE_PROJECT_DIR:-missing}\" >> \"$MIR_TEST_LOG\"\n",
        encoding="utf-8",
    )
    hook.chmod(0o755)
    subprocess.run(["git", "init", "-q"], cwd=project, check=True)

    renderer = ROOT / "templates" / "common-harness" / "scripts" / "render-hook-configs.py"
    subprocess.run(
        [
            sys.executable,
            str(renderer),
            "--definition",
            str(ROOT / "templates/common-harness/harness/project-hooks.json"),
            "--output-root",
            str(project),
        ],
        cwd=ROOT,
        check=True,
    )
    claude = json.loads((project / ".claude/settings.json").read_text())
    codex = json.loads((project / ".codex/hooks.json").read_text())
    own = codex["hooks"]["PreCompact"][0]["hooks"][0]
    # What the Bash of Git on Windows gets, run by the Bash of this system. Nothing here runs cmd.
    program, windows = own["commandWindows"].split(" -c ")
    assert program == r'"%ProgramFiles%\Git\bin\bash.exe"'
    assert (windows[0], windows[-1]) == ('"', '"')
    commands = (
        claude["hooks"]["PreCompact"][0]["hooks"][0]["command"],
        own["command"],
        windows[1:-1],
    )
    log = project / "hook-invocations.txt"

    for runtime, command in zip(("claude", "codex", "codex"), commands, strict=True):
        env = {**os.environ, "MIR_TEST_LOG": str(log)}
        if runtime == "claude":
            env["CLAUDE_PROJECT_DIR"] = str(project)
        else:
            env.pop("CLAUDE_PROJECT_DIR", None)
        completed = subprocess.run(
            ["/bin/bash", "-c", command],
            cwd=nested,
            env=env,
            capture_output=True,
            text=True,
            check=False,
        )
        assert completed.returncode == 0, (command, completed.stdout, completed.stderr)

    assert log.read_text(encoding="utf-8").splitlines() == [str(project)] * 3


@pytest.mark.skipif(sys.platform == "win32", reason="POSIX shell entrypoint")
def test_windows_text_takes_the_root_for_no_pattern(tmp_path: Path) -> None:
    """`a b [x]` is a pattern that also names its neighbour `a b x`."""
    codex = json.loads(
        (ROOT / "native/handoff-packet/tests/fixtures/kit-stock/.codex/hooks.json").read_text()
    )
    text = codex["hooks"]["PreCompact"][0]["hooks"][0]["commandWindows"].split(" -c ")[1][1:-1]
    for name in ("a b [x]", "a b x"):
        hook = tmp_path / name / ".claude/hooks/pre-compact.sh"
        hook.parent.mkdir(parents=True)
        hook.write_text(f"echo 'script of {name}'\n", encoding="utf-8")
        subprocess.run(["git", "init", "-q"], cwd=tmp_path / name, check=True)
    nested = tmp_path / "a b [x]" / "src"
    nested.mkdir()
    completed = subprocess.run(
        ["/bin/bash", "-c", text], cwd=nested, capture_output=True, text=True, check=False
    )
    assert (completed.returncode, completed.stdout) == (0, "script of a b [x]\n")
