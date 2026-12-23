"""App-server transport tests for the compatible CodexMcpClient interface."""

from __future__ import annotations

import json
import os
import pathlib
import threading
import time

import pytest

from tools.mir_executor.codex_mcp_client import (
    DEFAULT_CODEX_BIN,
    CodexMcpClient,
    CodexMcpProcessError,
    CodexMcpProtocolError,
    CodexMcpStallError,
    CodexMcpTimeoutError,
)
from tools.mir_executor.tests.support_executor import _write_fake_app_server

# Successful calls need scheduling headroom on loaded hosts. Timeout and stall
# regressions below retain their deliberately short budgets.
SUCCESS_TIMEOUT = 10.0


def test_default_codex_command_is_portable(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.delenv("CODEX_BIN", raising=False)
    client = CodexMcpClient()

    assert DEFAULT_CODEX_BIN == "codex"
    assert client._codex_bin == DEFAULT_CODEX_BIN
    assert "/Users" not in client._codex_bin


def _read_messages(path: pathlib.Path) -> list[dict]:
    if not path.exists():
        return []
    return [json.loads(line) for line in path.read_text(encoding="utf-8").splitlines()]


def _wait_for_messages(record_path: pathlib.Path, count: int) -> list[dict]:
    deadline = time.monotonic() + SUCCESS_TIMEOUT
    while time.monotonic() < deadline:
        messages = _read_messages(record_path)
        if len(messages) >= count:
            return messages
        time.sleep(0.01)
    return _read_messages(record_path)


def test_initialize_handshake_sends_initialized_notification(tmp_path: pathlib.Path) -> None:
    fake_bin = _write_fake_app_server(tmp_path, mode="success")
    record_path = tmp_path / "messages.jsonl"

    client = CodexMcpClient(codex_bin=str(fake_bin))
    try:
        client.start()
        result = client.call_codex(prompt="hello", cwd=tmp_path, timeout=SUCCESS_TIMEOUT)
    finally:
        client.close()

    messages = _wait_for_messages(record_path, 3)
    assert messages[0]["method"] == "initialize"
    assert messages[0]["params"]["clientInfo"]["name"] == "mir_executor"
    assert "protocolVersion" not in messages[0]["params"]
    assert "jsonrpc" not in messages[0]
    assert messages[1]["method"] == "initialized"
    assert result.content_text == "codex completed"


def test_call_codex_maps_content_and_thread_id(tmp_path: pathlib.Path) -> None:
    fake_bin = _write_fake_app_server(tmp_path, mode="success")
    record_path = tmp_path / "messages.jsonl"

    with CodexMcpClient(codex_bin=str(fake_bin)) as client:
        result = client.call_codex(prompt="implement s1", cwd=tmp_path, timeout=SUCCESS_TIMEOUT)

    assert result.content_text == "codex completed"
    assert result.thread_id == "thread-123"

    tool_call = _wait_for_messages(record_path, 3)[2]
    assert tool_call["method"] == "thread/start"
    assert tool_call["params"] == {
        "cwd": str(tmp_path),
        "sandbox": "danger-full-access",
        "approvalPolicy": "never",
    }
    turn_call = _wait_for_messages(record_path, 4)[3]
    assert turn_call["method"] == "turn/start"
    assert turn_call["params"] == {
        "threadId": "thread-123",
        "input": [{"type": "text", "text": "implement s1"}],
    }


def test_call_codex_includes_base_instructions_and_config(tmp_path: pathlib.Path) -> None:
    fake_bin = _write_fake_app_server(tmp_path, mode="success")
    record_path = tmp_path / "messages.jsonl"

    with CodexMcpClient(codex_bin=str(fake_bin)) as client:
        client.call_codex(
            prompt="implement s1",
            cwd=tmp_path,
            base_instructions="SLIM",
            config={"project_doc_max_bytes": 0},
            timeout=SUCCESS_TIMEOUT,
        )

    tool_call = _wait_for_messages(record_path, 3)[2]
    assert tool_call["params"] == {
        "cwd": str(tmp_path),
        "sandbox": "danger-full-access",
        "approvalPolicy": "never",
        "baseInstructions": "SLIM",
        "config": {"project_doc_max_bytes": 0},
    }
    assert "model" not in tool_call["params"]


def test_call_codex_includes_model_with_base_instructions_and_config(
    tmp_path: pathlib.Path,
) -> None:
    fake_bin = _write_fake_app_server(tmp_path, mode="success")
    record_path = tmp_path / "messages.jsonl"

    with CodexMcpClient(codex_bin=str(fake_bin)) as client:
        client.call_codex(
            prompt="implement routing",
            cwd=tmp_path,
            model="high",
            base_instructions="SLIM",
            config={"project_doc_max_bytes": 0},
            timeout=SUCCESS_TIMEOUT,
        )

    tool_call = _wait_for_messages(record_path, 3)[2]
    assert tool_call["params"] == {
        "cwd": str(tmp_path),
        "sandbox": "danger-full-access",
        "approvalPolicy": "never",
        "model": "high",
        "baseInstructions": "SLIM",
        "config": {"project_doc_max_bytes": 0},
    }


def test_call_codex_base_instructions_without_config_omits_config(
    tmp_path: pathlib.Path,
) -> None:
    fake_bin = _write_fake_app_server(tmp_path, mode="success")
    record_path = tmp_path / "messages.jsonl"

    with CodexMcpClient(codex_bin=str(fake_bin)) as client:
        client.call_codex(
            prompt="implement s1",
            cwd=tmp_path,
            base_instructions="SLIM",
            timeout=SUCCESS_TIMEOUT,
        )

    arguments = _wait_for_messages(record_path, 3)[2]["params"]
    assert arguments["baseInstructions"] == "SLIM"
    assert "config" not in arguments


@pytest.mark.parametrize("thread_start_delay", [0.0, 1.25])
def test_client_uses_codex_bin_environment_default(
    tmp_path: pathlib.Path,
    monkeypatch: pytest.MonkeyPatch,
    thread_start_delay: float,
) -> None:
    fake_bin = _write_fake_app_server(
        tmp_path, mode="success", thread_start_delay=thread_start_delay
    )
    monkeypatch.setenv("CODEX_BIN", str(fake_bin))

    with CodexMcpClient() as client:
        result = client.call_codex(prompt="env bin", cwd=tmp_path, timeout=SUCCESS_TIMEOUT)

    assert result.thread_id == "thread-123"


def test_call_timeout_kills_server_and_rejects_pending(tmp_path: pathlib.Path) -> None:
    fake_bin = _write_fake_app_server(tmp_path, mode="timeout")
    client = CodexMcpClient(codex_bin=str(fake_bin), kill_timeout=1.0)
    client.start()

    with pytest.raises(CodexMcpTimeoutError):
        client.call_codex(prompt="hang", cwd=tmp_path, timeout=0.05, stall_timeout=None)

    assert client.pending_count == 0
    assert client.is_running is False


def test_call_timeout_none_waits_for_completion(tmp_path: pathlib.Path) -> None:
    fake_bin = _write_fake_app_server(tmp_path, mode="delayed")

    with CodexMcpClient(codex_bin=str(fake_bin)) as client:
        result = client.call_codex(prompt="wait", cwd=tmp_path, timeout=None)

    assert result.content_text == "codex completed"


def test_call_timeout_none_passes_none_to_effective_request(
    tmp_path: pathlib.Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    client = CodexMcpClient(call_timeout=None)
    observed_timeouts: list[float | None] = []

    def fake_request(
        method: str,
        params: object,
        *,
        timeout: float | None,
        stall_timeout: float | None = None,
    ) -> object:
        _ = method, params, stall_timeout
        observed_timeouts.append(timeout)
        if method == "thread/start":
            return {"thread": {"id": "thread-test"}}
        turn = {
            "id": "turn-test",
            "status": "completed",
            "items": [{"type": "agentMessage", "id": "item-test", "text": "done"}],
        }
        client._handle_stdout_line(
            json.dumps(
                {"method": "turn/completed", "params": {"threadId": "thread-test", "turn": turn}}
            )
        )
        return {"turn": turn}

    monkeypatch.setattr(client, "_request", fake_request)

    result = client.call_codex(prompt="wait", cwd=tmp_path, timeout=None)

    assert result.content_text == "done"
    assert observed_timeouts == [None, None]


def test_stall_watchdog_kills_silent_server_and_rejects_pending(
    tmp_path: pathlib.Path,
) -> None:
    fake_bin = _write_fake_app_server(tmp_path, mode="timeout")
    client = CodexMcpClient(codex_bin=str(fake_bin), kill_timeout=1.0)
    client.start()

    with pytest.raises(CodexMcpStallError):
        client.call_codex(prompt="silent", cwd=tmp_path, timeout=5.0, stall_timeout=0.05)

    assert client.pending_count == 0
    assert client.is_running is False


def test_progress_callback_is_invoked_for_notifications(tmp_path: pathlib.Path) -> None:
    fake_bin = _write_fake_app_server(tmp_path, mode="notification")
    progress: list[tuple[str, object]] = []

    with CodexMcpClient(codex_bin=str(fake_bin)) as client:
        result = client.call_codex(
            prompt="notify",
            cwd=tmp_path,
            timeout=SUCCESS_TIMEOUT,
            progress_callback=lambda method, params: progress.append((method, params)),
        )

    assert result.content_text == "codex completed"
    assert [method for method, _ in progress] == [
        "item/agentMessage/delta",
        "item/completed",
        "turn/completed",
    ]


def test_close_during_pending_call_tears_down_reader_threads_cleanly(
    tmp_path: pathlib.Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    fake_bin = _write_fake_app_server(tmp_path, mode="pending_notification")
    # This test checks teardown; keep the normal startup budget for process scheduling.
    client = CodexMcpClient(codex_bin=str(fake_bin), kill_timeout=0.1)
    notification_seen = threading.Event()
    release_notification = threading.Event()
    reader_exceptions: list[tuple[str, str, str]] = []
    call_errors: list[BaseException] = []
    original_excepthook = threading.excepthook

    def record_reader_exception(args: threading.ExceptHookArgs) -> None:
        thread_name = args.thread.name if args.thread is not None else ""
        if thread_name.startswith("codex-mcp-"):
            reader_exceptions.append((thread_name, args.exc_type.__name__, str(args.exc_value)))
            return
        original_excepthook(args)

    def run_call() -> None:
        try:
            client.call_codex(prompt="close while pending", cwd=tmp_path, timeout=5.0)
        except BaseException as exc:
            call_errors.append(exc)

    monkeypatch.setattr(threading, "excepthook", record_reader_exception)

    try:
        client.start()
        original_handle_stdout_line = client._handle_stdout_line

        def hold_progress_notification(line: str) -> None:
            if "item/agentMessage/delta" in line:
                notification_seen.set()
                release_notification.wait(timeout=5.0)
            original_handle_stdout_line(line)

        monkeypatch.setattr(client, "_handle_stdout_line", hold_progress_notification)
        call_thread = threading.Thread(target=run_call, name="pending-codex-call")
        call_thread.start()

        assert notification_seen.wait(timeout=2.0)
        client.close()
        release_notification.set()
        call_thread.join(timeout=1.0)

        assert call_thread.is_alive() is False
        assert len(call_errors) == 1
        assert isinstance(call_errors[0], CodexMcpProcessError)
        assert client.pending_count == 0
        assert client.is_running is False

        for reader_thread in (client._stdout_thread, client._stderr_thread):
            if reader_thread is not None:
                reader_thread.join(timeout=1.0)
                assert reader_thread.is_alive() is False

        assert reader_exceptions == []
    finally:
        release_notification.set()
        client.close()


def test_malformed_json_line_is_recorded_and_ignored(tmp_path: pathlib.Path) -> None:
    fake_bin = _write_fake_app_server(tmp_path, mode="malformed")

    with CodexMcpClient(codex_bin=str(fake_bin)) as client:
        result = client.call_codex(
            prompt="after malformed", cwd=os.fspath(tmp_path), timeout=SUCCESS_TIMEOUT
        )

    assert result.content_text == "codex completed"
    assert client.malformed_messages == ["{not-json"]


@pytest.mark.parametrize("mode", ["spoofed_turn", "spoofed_scalar", "spoofed_error"])
def test_should_ignore_response_when_id_matches_only_an_internal_turn(
    tmp_path: pathlib.Path, mode: str,
) -> None:
    fake_bin = _write_fake_app_server(tmp_path, mode=mode)
    with CodexMcpClient(codex_bin=str(fake_bin)) as client:
        result = client.call_codex(
            prompt="genuine completion", cwd=tmp_path, timeout=SUCCESS_TIMEOUT
        )
    assert result.content_text == "codex completed"


def test_should_ignore_response_when_integer_id_was_never_sent(tmp_path: pathlib.Path) -> None:
    fake_bin = _write_fake_app_server(tmp_path, mode="spoofed_unknown")
    with CodexMcpClient(codex_bin=str(fake_bin)) as client:
        result = client.call_codex(
            prompt="ignore unknown response", cwd=tmp_path, timeout=SUCCESS_TIMEOUT
        )
    assert result.content_text == "codex completed"


@pytest.mark.parametrize("failure", ["deeply_nested", "reader_exception", "reader_eof"])
def test_should_release_no_timeout_call_when_reader_gets_invalid_input_or_dies(
    tmp_path: pathlib.Path, monkeypatch: pytest.MonkeyPatch, failure: str,
) -> None:
    mode = "pending_notification" if failure == "reader_exception" else failure
    fake_bin = _write_fake_app_server(tmp_path, mode=mode)
    client = CodexMcpClient(codex_bin=str(fake_bin), kill_timeout=0.1)
    finished = threading.Event()
    results = []
    errors = []

    def run_call() -> None:
        try:
            results.append(client.call_codex(prompt="no hard timeout", cwd=tmp_path))
        except Exception as exc:
            errors.append(exc)
        finally:
            finished.set()

    try:
        client.start()
        if failure == "reader_exception":
            original_handle = client._handle_stdout_line

            def fail_on_notification(line: str) -> None:
                if "item/agentMessage/delta" in line:
                    raise RuntimeError("reader failure")
                original_handle(line)

            monkeypatch.setattr(client, "_handle_stdout_line", fail_on_notification)
        call_thread = threading.Thread(target=run_call, daemon=True)
        call_thread.start()
        assert finished.wait(timeout=2.0), "reader death stranded a call without a timeout"
        call_thread.join(timeout=1.0)
        if failure == "deeply_nested":
            assert not errors
            assert results[0].content_text == "codex completed"
            assert client.malformed_messages == ["[" * 10000 + "0" + "]" * 10000]
            assert client._stdout_thread is not None and client._stdout_thread.is_alive()
        else:
            assert not results
            assert len(errors) == 1 and isinstance(errors[0], CodexMcpProcessError)
        assert client.pending_count == 0
    finally:
        client.close()
        if "call_thread" in locals():
            call_thread.join(timeout=1.0)


@pytest.mark.parametrize("kind", ["none", "list", "string"])
def test_malformed_item_notification_rejects_pending_turn(
    tmp_path: pathlib.Path, kind: str
) -> None:
    fake_bin = _write_fake_app_server(tmp_path, mode=f"malformed_notification_{kind}")

    with CodexMcpClient(codex_bin=str(fake_bin), call_timeout=None) as client:
        with pytest.raises(CodexMcpProtocolError, match="item/completed.*item"):
            client.call_codex(prompt="malformed item", cwd=tmp_path, timeout=1.0)
        assert client.pending_count == 0
        assert not client.is_running


@pytest.mark.parametrize("mode", ["malformed_completion_items", "malformed_completion_item"])
def test_malformed_completion_items_raise_protocol_error(
    tmp_path: pathlib.Path, mode: str
) -> None:
    fake_bin = _write_fake_app_server(tmp_path, mode=mode)

    with CodexMcpClient(codex_bin=str(fake_bin), call_timeout=None) as client:
        with pytest.raises(CodexMcpProtocolError, match="turn/completed.*items"):
            client.call_codex(prompt="malformed items", cwd=tmp_path, timeout=1.0)
        assert client.pending_count == 0
        assert not client.is_running


@pytest.mark.parametrize(
    "mode, method",
    [
        ("bad_item_params_list", "item/completed"),
        ("bad_item_thread_id_list", "item/completed"),
        ("bad_item_thread_id_dict", "item/completed"),
        ("bad_item_thread_id_missing", "item/completed"),
        ("bad_turn_params_list", "turn/completed"),
        ("bad_turn_thread_id_list", "turn/completed"),
        ("bad_turn_thread_id_dict", "turn/completed"),
        ("bad_turn_thread_id_missing", "turn/completed"),
    ],
)
def test_malformed_completion_notification_rejects_pending_turn(
    tmp_path: pathlib.Path, mode: str, method: str
) -> None:
    fake_bin = _write_fake_app_server(tmp_path, mode=mode)

    with CodexMcpClient(codex_bin=str(fake_bin), call_timeout=None) as client:
        with pytest.raises(CodexMcpProtocolError, match=method):
            client.call_codex(prompt="malformed notification", cwd=tmp_path, timeout=1.0)
        assert client.pending_count == 0
        assert not client.is_running


@pytest.mark.parametrize(
    "mode, method",
    [
        ("malformed_agent_id", "item/completed"),
        ("malformed_agent_text", "item/completed"),
        ("malformed_completion_agent_id", "turn/completed"),
        ("malformed_completion_agent_text", "turn/completed"),
    ],
)
def test_malformed_agent_message_fields_raise_protocol_error(
    tmp_path: pathlib.Path, mode: str, method: str
) -> None:
    fake_bin = _write_fake_app_server(tmp_path, mode=mode)

    with CodexMcpClient(codex_bin=str(fake_bin), call_timeout=None) as client:
        with pytest.raises(CodexMcpProtocolError, match=f"{method}.*agent message fields"):
            client.call_codex(prompt="malformed agent message", cwd=tmp_path, timeout=1.0)
        assert client.pending_count == 0
        assert not client.is_running


@pytest.mark.parametrize(
    "mode", ["early_completion", "completion_items", "duplicate_items", "commentary"]
)
def test_should_return_text_once_when_completion_order_varies(
    tmp_path: pathlib.Path, mode: str
) -> None:
    fake_bin = _write_fake_app_server(tmp_path, mode=mode)
    with CodexMcpClient(codex_bin=str(fake_bin)) as client:
        result = client.call_codex(prompt="hello", cwd=tmp_path, timeout=SUCCESS_TIMEOUT)
        assert client.pending_count == 0
    assert result.content_text == "codex completed"
    assert result.thread_id == "thread-123"
    assert result.raw_result["turn"]["status"] == "completed"


@pytest.mark.parametrize(
    "mode, message",
    [
        ("failed", "model unavailable"),
        ("interrupted", "interrupted"),
        ("rpc_error", "bad model"),
        ("approval", "Unsupported app-server request"),
    ],
)
def test_should_raise_protocol_error_when_turn_cannot_complete(
    tmp_path: pathlib.Path,
    mode: str,
    message: str,
) -> None:
    fake_bin = _write_fake_app_server(tmp_path, mode=mode)
    with CodexMcpClient(codex_bin=str(fake_bin)) as client:
        with pytest.raises(CodexMcpProtocolError, match=message):
            client.call_codex(prompt="fail", cwd=tmp_path, timeout=1.0)
        assert client.pending_count == 0
        assert not client.is_running


def test_should_raise_process_error_when_server_exits_during_turn(tmp_path: pathlib.Path) -> None:
    fake_bin = _write_fake_app_server(tmp_path, mode="exit")
    with CodexMcpClient(codex_bin=str(fake_bin)) as client:
        with pytest.raises(CodexMcpProcessError, match="exited with code 7"):
            client.call_codex(prompt="exit", cwd=tmp_path, timeout=1.0)
        assert client.pending_count == 0


@pytest.mark.parametrize("mode", ["thread_timeout", "stubborn_timeout"])
def test_should_kill_process_when_thread_or_turn_times_out(
    tmp_path: pathlib.Path, mode: str
) -> None:
    fake_bin = _write_fake_app_server(tmp_path, mode=mode)
    with CodexMcpClient(codex_bin=str(fake_bin), kill_timeout=0.05) as client:
        proc = client._proc
        with pytest.raises(CodexMcpTimeoutError):
            client.call_codex(prompt="timeout", cwd=tmp_path, timeout=0.05)
        assert proc is not None and proc.poll() is not None
        assert client.pending_count == 0
        assert not client.is_running


def test_should_keep_waiting_when_turn_emits_activity(tmp_path: pathlib.Path) -> None:
    fake_bin = _write_fake_app_server(tmp_path, mode="heartbeat")
    with CodexMcpClient(codex_bin=str(fake_bin)) as client:
        result = client.call_codex(prompt="wait", cwd=tmp_path, timeout=5, stall_timeout=1)
    assert result.content_text == "codex completed"


def test_should_pass_thread_settings_to_app_server(tmp_path: pathlib.Path) -> None:
    fake_bin = _write_fake_app_server(tmp_path, mode="success")
    with CodexMcpClient(codex_bin=str(fake_bin)) as client:
        client.call_codex(
            prompt="read only",
            cwd=tmp_path,
            sandbox="read-only",
            approval_policy="on-request",
            model="gpt-6-luna",
            config={"model_reasoning_effort": "low"},
            timeout=SUCCESS_TIMEOUT,
        )
    params = _read_messages(tmp_path / "messages.jsonl")[2]["params"]
    assert params == {
        "cwd": str(tmp_path),
        "sandbox": "read-only",
        "approvalPolicy": "on-request",
        "model": "gpt-6-luna",
        "config": {"model_reasoning_effort": "low"},
    }
