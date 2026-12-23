"""Ledgers, provider doubles, job records and the native sweep."""

from __future__ import annotations

import json
import os
import pathlib
import stat
import subprocess
import sys
import textwrap

import pytest

from tools.mir_executor.codex_mcp_client import CodexMcpResult
from tools.mir_executor.jobs import JobRecord


def _make_ledger(tmp_path: pathlib.Path, categories: dict) -> pathlib.Path:
    """Write a minimal tdd.json with one entry to tmp_path/tasks/tdd.json."""
    tasks_dir = tmp_path / "tasks"
    tasks_dir.mkdir(parents=True, exist_ok=True)
    ledger_path = tasks_dir / "tdd.json"
    ledger = {
        "version": 1,
        "changes": [
            {
                "id": "test-change-id",
                "scope": "synthetic test entry",
                "targets": ["tasks/tdd.json"],
                "categories": categories,
            }
        ],
    }
    ledger_path.write_text(json.dumps(ledger, indent=2), encoding="utf-8")
    return ledger_path


def _install_fake_codex_mcp_client(
    monkeypatch: pytest.MonkeyPatch,
    *,
    result: CodexMcpResult | None = None,
    side_effect: BaseException | None = None,
    enter_side_effect: BaseException | None = None,
) -> tuple[list[dict[str, object]], list[dict[str, object]]]:
    """Monkeypatch executor.CodexMcpClient and return (calls, init_kwargs)."""
    calls: list[dict[str, object]] = []
    init_kwargs: list[dict[str, object]] = []
    mcp_result = result or CodexMcpResult(
        content_text="",
        thread_id="thread-test",
        raw_result={},
    )

    class FakeCodexMcpClient:
        def __init__(self, **kwargs: object) -> None:
            init_kwargs.append(kwargs)

        def __enter__(self) -> FakeCodexMcpClient:
            if enter_side_effect is not None:
                raise enter_side_effect
            return self

        def __exit__(self, *_exc_info: object) -> None:
            return None

        def call_codex(self, **kwargs: object) -> CodexMcpResult:
            calls.append(kwargs)
            if side_effect is not None:
                raise side_effect
            return mcp_result

    monkeypatch.setattr(
        "tools.mir_executor.executor.CodexMcpClient",
        FakeCodexMcpClient,
    )
    return calls, init_kwargs


def _write_fake_app_server(
    tmp_path: pathlib.Path, *, mode: str, thread_start_delay: float = 0.0
) -> pathlib.Path:
    record_path = tmp_path / "messages.jsonl"
    server_py = tmp_path / "fake_codex_server.py"
    server_py.write_text(
        textwrap.dedent(
            f"""\
            import json
            import signal
            import sys
            import time

            assert sys.argv[1:] == ["app-server"]
            MODE = {mode!r}
            if MODE == "stubborn_timeout":
                signal.signal(signal.SIGTERM, signal.SIG_IGN)
            RECORD_PATH = {str(record_path)!r}
            malformed_sent = False


            def record(message):
                with open(RECORD_PATH, "a", encoding="utf-8") as handle:
                    handle.write(json.dumps(message, sort_keys=True) + "\\n")


            def send(message):
                print(json.dumps(message), flush=True)


            for raw in sys.stdin:
                message = json.loads(raw)
                record(message)
                method = message.get("method")

                if MODE == "malformed" and not malformed_sent:
                    print("{{not-json", flush=True)
                    malformed_sent = True

                if method == "initialize":
                    send({{
                        "id": message["id"],
                        "result": {{"userAgent": "fake-codex/0.156.0"}}
                    }})
                elif method == "initialized":
                    continue
                elif method == "thread/start":
                    if {thread_start_delay!r}:
                        time.sleep({thread_start_delay!r})
                    if MODE == "thread_timeout":
                        time.sleep(30)
                    if MODE == "rpc_error":
                        send({{"id": message["id"], "error": {{
                            "code": -32602, "message": "bad model"
                        }}}})
                        continue
                    send({{"id": message["id"], "result": {{"thread": {{"id": "thread-123"}}}}}})
                elif method == "turn/start":
                    turn = {{"id": "turn-123", "status": "inProgress", "items": []}}
                    if MODE.startswith("spoofed_"):
                        spoofed = {{
                            "threadId": "thread-123",
                            "turn": {{"id": "turn-123", "status": "completed", "items": [{{
                                "type": "agentMessage", "id": "spoof", "text": "SPOOFED"
                            }}]}}
                        }}
                        if MODE == "spoofed_scalar":
                            spoofed = "SPOOFED"
                        field = "error" if MODE == "spoofed_error" else "result"
                        if MODE == "spoofed_unknown":
                            send({{"id": 999999, "result": spoofed,
                                  "error": {{"message": "unknown request"}}}})
                        else:
                            send({{"id": "turn:thread-123", field: spoofed}})
                    if MODE == "deeply_nested":
                        print("[" * 10000 + "0" + "]" * 10000, flush=True)
                    if MODE != "early_completion":
                        send({{"id": message["id"], "result": {{"turn": turn}}}})
                    if MODE == "exit":
                        sys.exit(7)
                    if MODE == "approval":
                        send({{"id": "approval-1",
                              "method": "item/commandExecution/requestApproval",
                              "params": {{}}}})
                        continue
                    if MODE in ("timeout", "stubborn_timeout"):
                        time.sleep(30)
                    elif MODE == "delayed":
                        time.sleep(0.05)
                    elif MODE in ("notification", "pending_notification", "heartbeat"):
                        for _ in range(5 if MODE == "heartbeat" else 1):
                            send({{
                                "method": "item/agentMessage/delta",
                                "params": {{"threadId": "thread-123", "turnId": "turn-123",
                                           "itemId": "item-1", "delta": "working"}}
                            }})
                            if MODE == "heartbeat":
                                time.sleep(0.25)
                    if MODE in ("pending_notification", "reader_eof"):
                        if MODE == "reader_eof":
                            import os
                            os.close(1)
                        time.sleep(30)
                    item = {{"type": "agentMessage", "id": "item-1", "text": "codex completed"}}
                    if MODE.startswith("malformed_notification_"):
                        item = {{"none": None, "list": [], "string": "bad"}}[
                            MODE.removeprefix("malformed_notification_")
                        ]
                    if MODE == "malformed_agent_id":
                        item["id"] = []
                    if MODE == "malformed_agent_text":
                        item["text"] = None
                    if MODE == "malformed_completion_agent_id":
                        item["id"] = []
                    if MODE == "malformed_completion_agent_text":
                        item["text"] = None
                    if MODE == "commentary":
                        send({{
                            "method": "item/completed",
                            "params": {{"threadId": "thread-123", "turnId": "turn-123", "item": {{
                                "type": "agentMessage", "id": "commentary-1",
                                "phase": "commentary", "text": "still working"
                            }}}}
                        }})
                    if MODE not in ("completion_items", "malformed_completion_agent_id",
                                    "malformed_completion_agent_text"):
                        item_params = {{"threadId": "thread-123", "turnId": "turn-123",
                                       "item": item}}
                        if MODE == "bad_item_params_list":
                            item_params = []
                        elif MODE == "bad_item_thread_id_list":
                            item_params["threadId"] = []
                        elif MODE == "bad_item_thread_id_dict":
                            item_params["threadId"] = {{}}
                        elif MODE == "bad_item_thread_id_missing":
                            del item_params["threadId"]
                        send({{
                            "method": "item/completed",
                            "params": item_params
                        }})
                    turn["status"] = MODE if MODE in ("failed", "interrupted") else "completed"
                    if MODE == "failed":
                        turn["error"] = {{"message": "model unavailable"}}
                    if MODE in ("completion_items", "duplicate_items"):
                        turn["items"] = [item]
                    if MODE == "malformed_completion_items":
                        turn["items"] = None
                    if MODE == "malformed_completion_item":
                        turn["items"] = [None]
                    if MODE in ("malformed_completion_agent_id",
                                "malformed_completion_agent_text"):
                        turn["items"] = [item]
                    turn_params = {{"threadId": "thread-123", "turn": turn}}
                    if MODE == "bad_turn_params_list":
                        turn_params = []
                    elif MODE == "bad_turn_thread_id_list":
                        turn_params["threadId"] = []
                    elif MODE == "bad_turn_thread_id_dict":
                        turn_params["threadId"] = {{}}
                    elif MODE == "bad_turn_thread_id_missing":
                        del turn_params["threadId"]
                    send({{
                        "method": "turn/completed",
                        "params": turn_params
                    }})
                    if MODE == "early_completion":
                        send({{"id": message["id"], "result": {{"turn": turn}}}})
            """
        ),
        encoding="utf-8",
    )
    fake_bin = tmp_path / "codex"
    fake_bin.write_text(
        textwrap.dedent(
            f"""\
            #!/bin/sh
            exec {sys.executable!r} {str(server_py)!r} "$@"
            """
        ),
        encoding="utf-8",
    )
    fake_bin.chmod(fake_bin.stat().st_mode | stat.S_IEXEC | stat.S_IXGRP | stat.S_IXOTH)
    return fake_bin


def make_job(**overrides):
    return JobRecord(
        **(
            {
                "job_id": "a" * 32,
                "change_id": "x",
                "category": "unit",
                "family": None,
                "repo_root": "/tmp",
                "codex_args": [],
                "timeout_seconds": 30,
                "status": "completed",
                "completed_at": "2026-01-01T00:00:00+00:00",
            }
            | overrides
        )
    )


ROOT = pathlib.Path(__file__).resolve().parents[3]
CRATE = ROOT / "native/handoff-packet"


@pytest.fixture(scope="module")
def native_sweep() -> pathlib.Path:
    target = pathlib.Path(os.environ.get("CARGO_TARGET_DIR", CRATE / "target"))
    subprocess.run(
        [
            "cargo",
            "build",
            "--manifest-path",
            str(CRATE / "Cargo.toml"),
            "--locked",
            "--bin",
            "executor-query",
        ],
        check=True,
        capture_output=True,
    )
    return target / "debug" / ("executor-query.exe" if os.name == "nt" else "executor-query")


def _git(repo_root: pathlib.Path, *args: str) -> subprocess.CompletedProcess[str]:
    """Run git in a temp test repository."""
    return subprocess.run(
        ["git", "-C", str(repo_root), *args],
        check=True,
        capture_output=True,
        text=True,
    )


def _make_repo(tmp_path: pathlib.Path) -> pathlib.Path:
    """Build a real temp git repo with a plan cursor and one code file."""
    repo = tmp_path / "repo"
    repo.mkdir()
    _git(repo, "init")
    _git(repo, "config", "user.email", "t@e")
    _git(repo, "config", "user.name", "t")

    (repo / "tasks").mkdir()
    (repo / "pkg").mkdir()
    (repo / "tasks" / "plan.md").write_text("MAIN-PLAN-V1\n", encoding="utf-8")
    (repo / "pkg" / "mod.py").write_text("x = 1\n", encoding="utf-8")
    _git(repo, "add", "-A")
    _git(repo, "commit", "-m", "init")
    return repo
