"""Exercise the v1 client through an executable stand-in."""

from __future__ import annotations

import errno
import hashlib
import json
import os
import signal
import subprocess
import sys
import threading
from collections.abc import Iterator
from functools import partial
from pathlib import Path
from tempfile import TemporaryDirectory
from types import SimpleNamespace
from typing import Any

import pytest

from mir.core.capabilities import host_approval_client as client

FIXTURES = Path(__file__).resolve().parent / "fixtures" / "host-release-approval"
STAND_IN = FIXTURES / "stand-in.py"
WIRE = FIXTURES / "wire-cases.json"
WIRE_SHA256 = "11cefc74509900516293df732477c87b87fcd3f5411fe37692faec283e753504"
CASES = json.loads(WIRE.read_bytes())
RAW_ONLY = {
    "malformed JSON": "invalid JSON syntax",
    "invalid UTF-8": "literal invalid UTF-8 outside a hex path field",
    "missing final LF": "missing request terminator",
    "blank line": "empty request body",
    "trailing JSON": "two JSON values on one line",
    "duplicate key": "duplicate envelope key",
    "duplicate nested key": "duplicate plugin key after JSON unescaping",
    "unknown operation": "unknown operation name",
    "unknown request field": "extra mode argument",
    "unknown top-level field": "extra envelope key",
    "unknown nested field": "extra tree key is omitted by the tree encoder",
    "missing field": "missing operation name",
    "wrong type": "string-valued envelope version",
    "non-object": "array envelope",
    "wrong version": "alternate envelope version",
    "invalid path encoding": "encoder always produces lowercase path hex",
    "oversized line": "JSON padding and body above the public size bound",
    "exact line limit": "JSON padding around an unknown operation",
    "commit is second": "commit after another request in one child",
    "commit has trailing input": "more input after commit in one child",
    "positional envelope": "array envelope",
    "duplicate operation": "duplicate operation key",
    "commit uses saved proof": "public Commit rejects an empty proof map before transport",
}
MULTI_FRAME_COMMIT = {"commit is second", "commit has trailing input"}
MAX_LINE = 1_048_576
APPROVAL_ID = "a" * 64
pytestmark = pytest.mark.skipif(os.name != "posix", reason="POSIX verifier transport")


def _line(value: object) -> bytes:
    return json.dumps(value, separators=(",", ":")).encode() + b"\n"


def _pin(path: Path = STAND_IN) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def _verifier(scenario: Path, *, timeout: float = 10.0) -> client.HostApprovalClient:
    helper = scenario / "stand-in"
    return client.HostApprovalClient(helper, _pin(helper), timeout=timeout)


def _scenario(
    path: Path,
    request: bytes,
    reply: bytes,
    status: int = 0,
    *,
    structured: bool = False,
    **options: Any,
) -> None:
    if structured:
        request = json.dumps(json.loads(request), sort_keys=True, separators=(",", ":")).encode()
    (path / "scenario.json").write_text(
        json.dumps(
            {
                "request_digest": hashlib.sha256(request).hexdigest(),
                "reply": reply.hex(),
                "exit": status,
                "structured": structured,
                **options,
            }
        )
    )


MODE_REQUEST = _line({"version": 1, "request": {"op": "mode"}})
INPUTS: client.ApprovalInputs = {
    "export_tree": b"/",
    "lock_path": b"/lock",
    "actual_origin": "https://github.com/fixture-lab/fixture-provider.git",
    "fetched_commit": "a" * 40,
    "registration_union": ["fixture"],
    "plugin_paths": {"fixture": b"fixture"},
}
LEGACY = {
    "result": {"mode": "legacy", "account_home": None, "state_root": None, "capability_home": None}
}


@pytest.fixture
def scenario(monkeypatch: pytest.MonkeyPatch) -> Iterator[Path]:
    # The checkout's tests tree has trusted ancestors and keeps helpers outside system temp.
    with (
        TemporaryDirectory(prefix=".host-approval-", dir=FIXTURES.parent.parent) as work,
        TemporaryDirectory(prefix="ha-", dir="/tmp") as alias_dir,
        monkeypatch.context() as env,
    ):
        path = Path(work)
        helper = path / "stand-in"
        interpreter = Path(alias_dir) / "py"
        interpreter.symlink_to(Path(sys.executable).resolve())
        helper.write_bytes(os.fsencode(f"#!{interpreter} -IS\n") + STAND_IN.read_bytes())
        helper.chmod(0o700)
        env.chdir(path)
        env.setenv("MIR_HOST_APPROVAL_HELPER", os.fspath(helper))
        env.setenv("TEST_UNTRUSTED", "fixture")
        _scenario(path, MODE_REQUEST, _line(LEGACY))
        try:
            yield path
        finally:
            # A test's own monkeypatch saved this context's values as the originals: undo it
            # first, or its teardown writes the fixture's values back after this context restores.
            monkeypatch.undo()


def _assert_refusal(error: client.HostApprovalRefusal, reason: str, member: str = "helper") -> None:
    assert (error.reason, error.member) == (reason, member)
    assert str(error) == f"host-approval {reason} {member}"


def test_missing_helper_only_allows_proven_legacy() -> None:
    missing = FIXTURES / "absent-helper"
    with pytest.raises(client.HostApprovalRefusal) as error:
        client.HostApprovalClient(missing, _pin()).mode()
    _assert_refusal(error.value, "helper_missing")
    assert client.legacy_allowed_for_absent_helper(error.value, client.ProvenHostAbsence.PROVEN)
    for fact in (None, True):
        with pytest.raises(client.HostApprovalRefusal) as unproven:
            client.legacy_allowed_for_absent_helper(error.value, fact)
        assert unproven.value is error.value


def test_helper_rejects_candidate_or_bad_pin(scenario: Path) -> None:
    for path, pin, reason in (
        (Path("candidate/stand-in.py"), _pin(), "unsafe_helper_path"),
        (scenario / "stand-in", "0" * 64, "helper_digest"),
    ):
        with pytest.raises(client.HostApprovalRefusal) as error:
            client.HostApprovalClient(path, pin).mode()
        _assert_refusal(error.value, reason)
        with pytest.raises(client.HostApprovalRefusal) as rejected:
            client.legacy_allowed_for_absent_helper(error.value, client.ProvenHostAbsence.PROVEN)
        assert rejected.value is error.value
    assert not (scenario / "witness.json").exists()


def test_caller_unsupplied_override_is_ignored(scenario: Path) -> None:
    with pytest.raises(client.HostApprovalRefusal) as error:
        client.HostApprovalClient(FIXTURES / "absent-helper", _pin()).mode()
    _assert_refusal(error.value, "helper_missing")
    assert not (scenario / "witness.json").exists()


@pytest.mark.parametrize(
    "path",
    [
        "/tmp/stand-in",
        "/private/var/folders/fixture/stand-in",
        "/System/" + "Volumes/Data/PRIVATE/TMP/stand-in",
    ],
)
def test_refuses_temporary_helper_path(path: str) -> None:
    with pytest.raises(client.HostApprovalRefusal) as error:
        client.HostApprovalClient(path, _pin()).mode()
    _assert_refusal(error.value, "unsafe_helper_path")


@pytest.mark.parametrize("kind", ["symlink", "hardlink", "directory", "fifo", "parent_link"])
def test_refuses_link_or_special_helper(
    kind: str, scenario: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    # Exercise file nature independently of the temporary-prefix test.
    monkeypatch.setattr(client, "_TEMP_ROOTS", ())
    path = scenario / "unsafe-helper"
    if kind == "symlink":
        path.symlink_to(scenario / "stand-in")
    elif kind == "hardlink":
        original = scenario / "original"
        original.write_bytes(STAND_IN.read_bytes())
        os.link(original, path)
    elif kind == "directory":
        path.mkdir()
    elif kind == "fifo":
        os.mkfifo(path)
    else:
        path.symlink_to(FIXTURES, target_is_directory=True)
        path /= STAND_IN.name
    with pytest.raises(client.HostApprovalRefusal) as error:
        client.HostApprovalClient(path, _pin()).mode()
    _assert_refusal(error.value, "helper_unsafe")


def test_launch_failure(scenario: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    def fail(*args: Any, **kwargs: Any) -> subprocess.Popen[bytes]:
        raise OSError("synthetic launch failure")

    monkeypatch.setattr(client.subprocess, "Popen", fail)
    with pytest.raises(client.HostApprovalRefusal) as error:
        _verifier(scenario).mode()
    _assert_refusal(error.value, "helper_launch")


def test_refuses_replaced_ancestor_after_hash(
    scenario: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    parent = scenario / "ancestor"
    nested = parent / "nested"
    nested.mkdir(parents=True)
    helper = nested / "stand-in"
    (scenario / helper.name).rename(helper)
    verifier = client.HostApprovalClient(helper, _pin(helper))
    check = client._check_helper

    def replace_ancestor(*args: Any) -> None:
        check(*args)
        old = parent.rename(scenario / "old-ancestor")
        parent.mkdir()
        (old / nested.name).rename(nested)

    monkeypatch.setattr(client, "_check_helper", replace_ancestor)
    with pytest.raises(client.HostApprovalRefusal) as error:
        verifier.mode()
    _assert_refusal(error.value, "helper_unsafe")
    assert not (scenario / "witness.json").exists()


def test_refuses_group_writable_ancestor(scenario: Path) -> None:
    parent = scenario / "ancestor"
    parent.mkdir()
    parent.chmod(0o770)
    helper = parent / "stand-in"
    (scenario / helper.name).rename(helper)
    with pytest.raises(client.HostApprovalRefusal) as error:
        client.HostApprovalClient(helper, _pin(helper)).mode()
    _assert_refusal(error.value, "helper_unsafe")
    assert not (scenario / "witness.json").exists()


def test_unsupported_protocol(scenario: Path) -> None:
    _scenario(scenario, MODE_REQUEST, _line({"reason": "invalid_wire", "member": "version"}), 2)
    with pytest.raises(client.HostApprovalRefusal) as error:
        _verifier(scenario).mode()
    _assert_refusal(error.value, "invalid_wire", "version")


def test_child_death_mid_frame(scenario: Path) -> None:
    _scenario(scenario, MODE_REQUEST, b'{"result":', signal=True)
    with pytest.raises(client.HostApprovalRefusal) as error:
        _verifier(scenario).mode()
    _assert_refusal(error.value, "child_died")


def test_oversized_reply(scenario: Path) -> None:
    _scenario(scenario, MODE_REQUEST, _line(LEGACY), fill=MAX_LINE)
    with pytest.raises(client.HostApprovalRefusal) as error:
        _verifier(scenario).mode()
    _assert_refusal(error.value, "frame_too_large", "reply")


def _preview_request(origin: str) -> bytes:
    return _line(
        {
            "version": 1,
            "request": {
                "op": "preview",
                "inputs": {
                    **INPUTS,
                    "actual_origin": origin,
                    "export_tree": "2f",
                    "lock_path": "2f6c6f636b",
                    "plugin_paths": {"fixture": "66697874757265"},
                },
            },
        }
    )


def test_request_bound(scenario: Path) -> None:
    origin = "x" * (MAX_LINE - len(_preview_request("")) + 1)
    request = _preview_request(origin)
    assert len(request) == MAX_LINE + 1
    _scenario(scenario, request, _line({"result": {"approval_id": APPROVAL_ID}}))
    verifier = _verifier(scenario)
    assert verifier.preview({**INPUTS, "actual_origin": origin}).approval_id == APPROVAL_ID
    (scenario / "witness.json").unlink()
    assert len(_preview_request(origin + "x")) == MAX_LINE + 2
    with pytest.raises(client.HostApprovalRefusal) as error:
        verifier.preview({**INPUTS, "actual_origin": origin + "x"})
    _assert_refusal(error.value, "frame_too_large", "request")
    assert not (scenario / "witness.json").exists()


def test_refuses_valid_reply_after_incomplete_send(scenario: Path) -> None:
    _scenario(scenario, b"", _line({"result": {"approval_id": APPROVAL_ID}}), close_input=True)
    with pytest.raises(client.HostApprovalRefusal) as error:
        _verifier(scenario).preview({**INPUTS, "actual_origin": "x" * (MAX_LINE - 1024)})
    _assert_refusal(error.value, "helper_io")
    assert (scenario / "witness.json").exists()


def test_helper_argv_and_environment(scenario: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    launch = subprocess.Popen
    calls = []

    def capture(argv: list[bytes], **kwargs: Any) -> subprocess.Popen[bytes]:
        calls.append((argv, kwargs["env"]))
        return launch(argv, **kwargs)

    monkeypatch.setattr(subprocess, "Popen", capture)
    assert _verifier(scenario).mode().mode == "legacy"
    [(argv, env)] = calls
    assert isinstance(argv, list)
    assert list(map(os.fsdecode, argv)) == [os.fspath(scenario / "stand-in")]
    assert env == {}


def test_reply_at_exact_line_limit(scenario: Path) -> None:
    _scenario(scenario, MODE_REQUEST, _line(LEGACY), fill=MAX_LINE - len(_line(LEGACY)) + 1)
    assert _verifier(scenario).mode().mode == "legacy"


def test_stand_in_uses_isolated_interpreter_alias(scenario: Path) -> None:
    shebang = (scenario / "stand-in").read_bytes().splitlines()[0]
    assert shebang.startswith(b"#!")
    interpreter, flags = shebang[2:].split()
    alias = Path(os.fsdecode(interpreter))
    assert flags == b"-IS"
    assert alias.is_absolute() and alias.is_symlink()
    assert alias.readlink() == Path(sys.executable).resolve()
    assert _verifier(scenario).mode().mode == "legacy"


def test_timeout_kills_and_reaps(scenario: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    _scenario(scenario, MODE_REQUEST, b"", stall=4)
    children = []
    launch = subprocess.Popen

    def capture(*args: Any, **kwargs: Any) -> subprocess.Popen[bytes]:
        process = launch(*args, **kwargs)
        children.append(process)
        return process

    def test_deadline(_signum: int, _frame: object) -> None:
        raise AssertionError("client exceeded the test deadline")

    monkeypatch.setattr(client.subprocess, "Popen", capture)
    handler = signal.signal(signal.SIGALRM, test_deadline)
    signal.setitimer(signal.ITIMER_REAL, 2.0)
    try:
        with pytest.raises(client.HostApprovalRefusal) as error:
            _verifier(scenario, timeout=0.8).mode()
        _assert_refusal(error.value, "helper_timeout")
        witness = json.loads((scenario / "witness.json").read_bytes())
        with pytest.raises(ProcessLookupError):
            os.kill(witness["pid"], 0)
        assert not (scenario / "survived").exists()
    finally:
        signal.setitimer(signal.ITIMER_REAL, 0)
        signal.signal(signal.SIGALRM, handler)
        for process in children:
            process.kill()
            process.wait(timeout=1)
            for pipe in (process.stdin, process.stdout, process.stderr):
                pipe.close()


def test_stand_in_watchdog_covers_initial_read(scenario: Path) -> None:
    with subprocess.Popen([scenario / "stand-in"], stdin=subprocess.PIPE, env={}) as process:
        try:
            assert process.wait(timeout=4) == -signal.SIGALRM
        finally:
            process.kill()
            process.wait(timeout=1)


def test_sigint_during_wait_reaps_child(scenario: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    _scenario(scenario, MODE_REQUEST, b"", close_output=True, stall=3)
    waiting = []
    wait = subprocess.Popen.wait

    def interrupt_wait(process: subprocess.Popen[bytes], timeout: float | None = None) -> int:
        if waiting:
            return wait(process, timeout=timeout)
        waiting.append(process)
        timer = threading.Timer(0.05, os.kill, (os.getpid(), signal.SIGINT))
        timer.start()
        try:
            return wait(process, timeout=timeout)
        finally:
            timer.cancel()
            timer.join()

    monkeypatch.setattr(subprocess.Popen, "wait", interrupt_wait)
    handler = signal.signal(signal.SIGINT, signal.default_int_handler)
    try:
        with pytest.raises(KeyboardInterrupt):
            _verifier(scenario).mode()
        (process,) = waiting
        with pytest.raises(ProcessLookupError):
            os.kill(process.pid, 0)
        assert all(pipe.closed for pipe in (process.stdin, process.stdout, process.stderr))
    finally:
        signal.signal(signal.SIGINT, handler)
        for process in waiting:
            process.kill()
            wait(process, timeout=1)


def test_deadline_covers_reply_decoding(scenario: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    reply = client._reply

    def decode(*args: Any) -> client.VerifiedHostApproval:
        result = reply(*args)
        monkeypatch.setattr(client, "time", SimpleNamespace(monotonic=lambda: float("inf")))
        return result

    monkeypatch.setattr(client, "_reply", decode)
    with pytest.raises(client.HostApprovalRefusal) as error:
        _verifier(scenario).mode()
    _assert_refusal(error.value, "helper_timeout")


@pytest.mark.parametrize(
    "frame",
    [
        MODE_REQUEST + b"\n",
        MODE_REQUEST.replace(b'"version":1', b'"version":2,"version":1'),
        MODE_REQUEST.replace(b'"op":"mode"', b'"op":"preview","op":"mode"'),
        MODE_REQUEST.decode().encode("utf-16-be"),
    ],
    ids=["extra-lf", "duplicate-version", "duplicate-nested", "utf16"],
)
def test_structured_stand_in_rejects_bad_frame(
    scenario: Path, monkeypatch: pytest.MonkeyPatch, frame: bytes
) -> None:
    _scenario(scenario, MODE_REQUEST, _line(LEGACY), structured=True)
    exchange = client._exchange

    def replace_frame(
        process: subprocess.Popen[bytes], original: bytes, deadline: float
    ) -> tuple[bytes, int]:
        assert original == MODE_REQUEST
        return exchange(process, frame, deadline)

    monkeypatch.setattr(client, "_exchange", replace_frame)
    with pytest.raises(client.HostApprovalRefusal) as error:
        _verifier(scenario).mode()
    _assert_refusal(error.value, "nonzero_exit")


def test_nonzero_exit_rejects_approval(scenario: Path) -> None:
    _scenario(
        scenario,
        _preview_request(INPUTS["actual_origin"]),
        _line({"result": {"approval_id": APPROVAL_ID}}),
        7,
        structured=True,
    )
    with pytest.raises(client.HostApprovalRefusal) as error:
        _verifier(scenario).preview(INPUTS)
    _assert_refusal(error.value, "nonzero_exit")


def test_exception_unwind_kills_and_closes_pipes(
    scenario: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    seen = []

    def fault(process: subprocess.Popen[bytes], frame: bytes, deadline: float) -> None:
        seen.append(process)
        raise RuntimeError("synthetic unwind")

    monkeypatch.setattr(client, "_exchange", fault)
    with pytest.raises(RuntimeError, match="synthetic unwind"):
        _verifier(scenario).mode()
    (process,) = seen
    with pytest.raises(ProcessLookupError):
        os.kill(process.pid, 0)
    assert all(pipe.closed for pipe in (process.stdin, process.stdout, process.stderr))


@pytest.mark.parametrize("delivery", ["wait-exception", "pending-sigint"])
def test_finalizer_interrupt_reaps_and_propagates(
    scenario: Path, monkeypatch: pytest.MonkeyPatch, delivery: str
) -> None:
    wait = subprocess.Popen.wait
    children = []

    def fail_exchange(process: subprocess.Popen[bytes], frame: bytes, deadline: float) -> None:
        children.append(process)
        raise RuntimeError("enter finalizer")

    def interrupt_first_wait(process: subprocess.Popen[bytes], timeout: float | None = None) -> int:
        monkeypatch.setattr(subprocess.Popen, "wait", wait)
        blocked = signal.pthread_sigmask(signal.SIG_BLOCK, set())
        assert {signal.SIGINT, signal.SIGTERM} <= blocked
        if delivery == "wait-exception":
            raise KeyboardInterrupt
        signal.raise_signal(signal.SIGINT)
        return wait(process, timeout=timeout)

    monkeypatch.setattr(client, "_exchange", fail_exchange)
    monkeypatch.setattr(subprocess.Popen, "wait", interrupt_first_wait)
    int_handler = signal.signal(signal.SIGINT, signal.default_int_handler)
    term_handler = signal.signal(signal.SIGTERM, signal.default_int_handler)
    mask = signal.pthread_sigmask(signal.SIG_BLOCK, set())
    try:
        with pytest.raises(KeyboardInterrupt):
            _verifier(scenario).mode()
        assert signal.pthread_sigmask(signal.SIG_BLOCK, set()) == mask
        (process,) = children
        with pytest.raises(ProcessLookupError):
            os.kill(process.pid, 0)
        assert all(pipe.closed for pipe in (process.stdin, process.stdout, process.stderr))
    finally:
        signal.signal(signal.SIGTERM, term_handler)
        signal.signal(signal.SIGINT, int_handler)
        for process in children:
            process.kill()
            wait(process, timeout=1)


def test_open_helper_closes_fd_if_registration_raises(monkeypatch: pytest.MonkeyPatch) -> None:
    opened = []

    def fail_registration(stack: client.ExitStack, callback: Any, fd: int) -> None:
        opened.append(fd)
        assert signal.SIGINT in signal.pthread_sigmask(signal.SIG_BLOCK, set())
        raise KeyboardInterrupt("register helper descriptor")

    monkeypatch.setattr(client.ExitStack, "callback", fail_registration)
    before = set(os.listdir("/dev/fd"))
    try:
        with pytest.raises(KeyboardInterrupt, match="register helper descriptor"):
            client.HostApprovalClient(FIXTURES / "absent-helper", _pin()).mode()
        assert len(opened) == 1
        assert set(os.listdir("/dev/fd")) == before
    finally:
        for fd in opened:
            try:
                os.close(fd)
            except OSError as exc:
                if exc.errno != errno.EBADF:
                    raise


@pytest.mark.parametrize("wait_failure", ["io", "no-child", "two-timeouts"])
def test_finalizer_retries_or_retains_child(
    scenario: Path, monkeypatch: pytest.MonkeyPatch, wait_failure: str
) -> None:
    wait = subprocess.Popen.wait
    children = []
    waits = []

    def fail_exchange(process: subprocess.Popen[bytes], frame: bytes, deadline: float) -> None:
        children.append(process)
        raise RuntimeError("enter finalizer")

    def fail_wait(process: subprocess.Popen[bytes], timeout: float | None = None) -> int:
        waits.append(timeout)
        if wait_failure == "two-timeouts":
            raise subprocess.TimeoutExpired(process.args, timeout)
        if wait_failure == "no-child":
            wait(process, timeout=timeout)
            raise OSError(errno.ECHILD, "synthetic no child")
        if len(waits) == 1:
            raise OSError(errno.EIO, "synthetic wait failure")
        return wait(process, timeout=timeout)

    try:
        with monkeypatch.context() as fault:
            fault.setattr(client, "_exchange", fail_exchange)
            fault.setattr(subprocess.Popen, "wait", fail_wait)
            if wait_failure != "two-timeouts":
                with pytest.raises(RuntimeError, match="enter finalizer"):
                    _verifier(scenario).mode()
                assert waits == ([1, 1] if wait_failure == "io" else [1])
            else:
                with pytest.raises(client.HostApprovalRefusal) as error:
                    _verifier(scenario).mode()
                _assert_refusal(error.value, "helper_timeout")
                assert waits == [1, 1]
        (process,) = children
        assert all(pipe.closed for pipe in (process.stdin, process.stdout, process.stderr))
        if wait_failure == "two-timeouts":
            assert process in client._UNREAPED
            launch = subprocess.Popen

            def capture(*args: Any, **kwargs: Any) -> subprocess.Popen[bytes]:
                with pytest.raises(ProcessLookupError):
                    os.kill(process.pid, 0)
                return launch(*args, **kwargs)

            monkeypatch.setattr(subprocess, "Popen", capture)
            assert _verifier(scenario).mode().mode == "legacy"
            assert process not in client._UNREAPED
        with pytest.raises(ProcessLookupError):
            os.kill(process.pid, 0)
    finally:
        for process in children:
            process.kill()
            wait(process, timeout=1)
            if process in getattr(client, "_UNREAPED", ()):
                client._UNREAPED.remove(process)


@pytest.mark.parametrize(
    ("reply", "reason"),
    [
        (b'{"result":', "malformed_frame"),
        (b"\xff\n", "malformed_frame"),
        (b'{"result":{},"result":{}}\n', "malformed_frame"),
        (b'{"result":NaN}\n', "malformed_frame"),
        (b'{"result":[]}\n', "unexpected_reply"),
        (b'{"reason":"unrecognized","member":"version"}\n', "unexpected_reply"),
        (_line(LEGACY) * 2, "unexpected_reply"),
        (_line({"result": {**LEGACY["result"], "state_root": "2f"}}), "unexpected_reply"),
    ],
)
def test_refuses_bad_reply(scenario: Path, reply: bytes, reason: str) -> None:
    _scenario(scenario, MODE_REQUEST, reply)
    with pytest.raises(client.HostApprovalRefusal) as error:
        _verifier(scenario).mode()
    _assert_refusal(error.value, reason, "reply")


@pytest.mark.parametrize("member", ["fixture", "tag_transport"])
def test_rejects_unsupported_pair(scenario: Path, member: str) -> None:
    _scenario(scenario, MODE_REQUEST, _line({"reason": "unsupported", "member": member}))
    with pytest.raises(client.HostApprovalRefusal) as error:
        _verifier(scenario).mode()
    _assert_refusal(error.value, "unexpected_reply", "reply")


def test_allows_unsupported_platform(scenario: Path) -> None:
    _scenario(scenario, MODE_REQUEST, _line({"reason": "unsupported", "member": "platform"}))
    with pytest.raises(client.HostApprovalRefusal) as error:
        _verifier(scenario).mode()
    _assert_refusal(error.value, "unsupported", "platform")


@pytest.mark.parametrize("reason", ["invalid", "missing", "mismatch"])
@pytest.mark.parametrize(("member", "rendered"), [("field\nname", r"field\nname"), ("", "")])
def test_preserves_domain_refusal_member(
    scenario: Path, reason: str, member: str, rendered: str
) -> None:
    _scenario(scenario, MODE_REQUEST, _line({"reason": reason, "member": member}))
    with pytest.raises(client.HostApprovalRefusal) as error:
        _verifier(scenario).mode()
    assert (error.value.reason, error.value.member) == (reason, member)
    assert str(error.value) == f"host-approval {reason} {rendered}"


@pytest.mark.parametrize("size", [8193, 4 * MAX_LINE])
def test_refuses_stderr_overflow(scenario: Path, size: int) -> None:
    _scenario(scenario, MODE_REQUEST, _line(LEGACY), stderr=size)
    with pytest.raises(client.HostApprovalRefusal) as error:
        _verifier(scenario).mode()
    _assert_refusal(error.value, "helper_stderr")


def test_allows_stderr_at_limit(scenario: Path) -> None:
    _scenario(scenario, MODE_REQUEST, _line(LEGACY), stderr=8192)
    assert _verifier(scenario).mode().mode == "legacy"


def test_lossless_path_reply(scenario: Path) -> None:
    path = b"/fixture-\xff"
    result = {
        "mode": "converted",
        **dict.fromkeys(("account_home", "state_root", "capability_home"), path.hex()),
    }
    _scenario(scenario, MODE_REQUEST, _line({"result": result}))
    assert _verifier(scenario).mode().account_home == path


@pytest.mark.parametrize("path", [b"", b"relative", b"/fixture/\x00", b"/fixture/../home"])
@pytest.mark.parametrize("field", ["account_home", "state_root", "capability_home"])
def test_reply_paths_validate_on_access(scenario: Path, path: bytes, field: str) -> None:
    paths = dict.fromkeys(("account_home", "state_root", "capability_home"), "2f")
    paths[field] = path.hex()
    _scenario(scenario, MODE_REQUEST, _line({"result": {"mode": "converted", **paths}}))
    result = _verifier(scenario).mode()
    assert result.mode == "converted"
    with pytest.raises(client.HostApprovalRefusal) as error:
        getattr(result, field)
    _assert_refusal(error.value, "unexpected_reply", "reply")


@pytest.mark.parametrize("encoded", ["2F", "2", "2f ", "gg"])
def test_reply_rejects_noncanonical_path_hex(scenario: Path, encoded: str) -> None:
    paths = {"account_home": encoded, "state_root": "2f", "capability_home": "2f"}
    _scenario(scenario, MODE_REQUEST, _line({"result": {"mode": "converted", **paths}}))
    with pytest.raises(client.HostApprovalRefusal) as error:
        _verifier(scenario).mode()
    _assert_refusal(error.value, "unexpected_reply", "reply")


def _bound(value: Any, bindings: dict[str, Any]) -> Any:
    if isinstance(value, dict):
        return {key: _bound(child, bindings) for key, child in value.items()}
    if isinstance(value, list):
        return [_bound(child, bindings) for child in value]
    return bindings.get(value, value) if isinstance(value, str) else value


def _raw_frame(send: dict[str, Any]) -> bytes:
    if "raw" in send:
        return send["raw"].encode()
    if "hex" in send:
        return bytes.fromhex(send["hex"])
    if "pad_to" in send:
        return _line(send["value"])[:-1].ljust(send["pad_to"], b" ") + b"\n"
    return _line(send)


def _invoke(
    verifier: client.HostApprovalClient, request: dict[str, Any]
) -> client.VerifiedHostApproval:
    args = {key: value for key, value in request.items() if key != "op"}
    for key in ("inputs", "tree"):
        if key in args:
            args[key] = dict(args[key])
            for field in ("export_tree", "lock_path", "root"):
                if field in args[key]:
                    args[key][field] = bytes.fromhex(args[key][field])
            args[key]["plugin_paths"] = {
                name: bytes.fromhex(path) for name, path in args[key]["plugin_paths"].items()
            }
    if "capability_home" in args:
        args["capability_home"] = bytes.fromhex(args["capability_home"])
    op = request["op"]
    return getattr(verifier, "verify_bytes" if op == "bytes" else op)(**args)


def _assert_result(result: client.VerifiedHostApproval, expected: dict[str, Any]) -> None:
    assert isinstance(result, client.VerifiedHostApproval)
    for key in (
        "approval_id",
        "mode",
        "account_home",
        "state_root",
        "capability_home",
        "root_identity",
        "exact_tags",
    ):
        value = expected.get(key)
        if value is not None and key.endswith(("_home", "_root")):
            value = bytes.fromhex(value)
        assert getattr(result, key) == value


def test_wire_fixture_is_pinned() -> None:
    assert hashlib.sha256(WIRE.read_bytes()).hexdigest() == WIRE_SHA256


@pytest.mark.parametrize("case", CASES, ids=lambda case: case["name"])
def test_wire_case(case: dict[str, Any], scenario: Path) -> None:
    root_fd = os.open(scenario, os.O_RDONLY | os.O_DIRECTORY)
    regular_fd = os.open(WIRE, os.O_RDONLY)
    try:
        bindings = {
            "@" + name: (b"/fixture/" + name.encode()).hex()
            for name in ("home", "state", "capability", "export", "materialized", "lock", "cache")
        }
        if case.get("requires_non_utf8_filename"):
            bindings["@export"] = b"/fixture/export-\xff".hex()
        bindings.update(
            {
                "@dev": 2**64 - 1,
                "@ino": 2**63 + 1,
                "@other_ino": 2**63,
                "@id": APPROVAL_ID,
                "@fd": root_fd,
                "@regular_fd": regular_fd,
            }
        )
        sends = _bound(case["send"], bindings)
        replies = _bound(case["replies"], bindings)
        verifier = _verifier(scenario)
        if case["name"] in MULTI_FRAME_COMMIT:
            # These stream-placement cases are unreachable through the public API.
            _scenario(
                scenario,
                b"".join(map(_raw_frame, sends)),
                b"".join(map(_line, replies)),
                case["exit"],
            )
            with pytest.raises(client.HostApprovalRefusal) as error:
                verifier._call(b"".join(map(_raw_frame, sends)), "commit")
            if len(replies) == 2:
                _assert_refusal(error.value, "unexpected_reply", "reply")
            else:
                _assert_refusal(error.value, "invalid_wire", "commit")
            return
        # Independent operations use a fresh child, so replay ordered pairs separately.
        for send, reply in zip(sends, replies, strict=True):
            frame = _raw_frame(send)
            raw = case["name"] in RAW_ONLY
            _scenario(scenario, frame, _line(reply), case["exit"], structured=not raw)
            exchange = (
                partial(verifier._call, frame, send.get("request", {}).get("op", "mode"))
                if raw
                else partial(_invoke, verifier, send["request"])
            )

            if "result" in reply:
                _assert_result(exchange(), reply["result"])
            else:
                with pytest.raises(client.HostApprovalRefusal) as error:
                    exchange()
                _assert_refusal(error.value, reply["reason"], reply["member"])
            if not raw:
                witness = json.loads((scenario / "witness.json").read_bytes())
                wire_fd = send["request"].get("root_fd")
                expected_fds = [0, 1, 2, root_fd] if wire_fd == root_fd else [0, 1, 2]
                assert witness["fds"] == expected_fds
    finally:
        os.close(regular_fd)
        os.close(root_fd)


def test_commit_inherits_only_root_and_replays_admitted_proofs(
    scenario: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    launches: list[int] = []
    popen = subprocess.Popen

    def record_launch(*args: Any, **kwargs: Any) -> subprocess.Popen:
        child = popen(*args, **kwargs)
        launches.append(child.pid)
        return child

    monkeypatch.setattr(client.subprocess, "Popen", record_launch)
    root_fd = os.open(scenario, os.O_RDONLY | os.O_DIRECTORY)
    spare_fd = os.open(WIRE, os.O_RDONLY)
    try:
        os.set_inheritable(root_fd, True)
        os.set_inheritable(spare_fd, True)
        commit_case = next(c for c in CASES if c["name"] == "commit rechecks approved bytes")
        workflow = next(c for c in CASES if c["name"] == "all persistent operations")
        info = os.fstat(root_fd)
        bindings = {
            "@fd": root_fd,
            "@dev": info.st_dev,
            "@ino": info.st_ino,
            "@id": APPROVAL_ID,
            **dict.fromkeys(("@capability", "@export", "@lock", "@materialized"), "2f"),
        }
        admit_request = _bound(workflow["send"][2], bindings)
        reply = _bound(workflow["replies"][2], bindings)
        expected = reply["result"]["exact_tags"]
        expected["refs/tags/native-bbbbbbbbbbbb"].update(
            annotated=True, lightweight_target_type=None
        )
        expected["refs/tags/unused/nullable"] = {
            "tag": "unused/nullable",
            "annotated": True,
            "peeled_commit": None,
            "lightweight_target_type": None,
        }
        _scenario(scenario, _line(admit_request), _line(reply), structured=True)
        verifier = _verifier(scenario)
        admitted = _invoke(verifier, admit_request["request"])
        admit = json.loads((scenario / "witness.json").read_bytes())
        assert launches == [admit["pid"]]
        assert admit["fds"] == [0, 1, 2]
        assert admitted.exact_tags == expected

        bound = _bound(commit_case["send"][0], bindings)
        scripted = bound["request"].pop("exact_tags")
        assert scripted != expected
        expected_commit = {**bound, "request": {**bound["request"], "exact_tags": expected}}
        _scenario(
            scenario,
            _line(expected_commit),
            _line({"result": {"approval_id": APPROVAL_ID}}),
            structured=True,
        )
        request = {**bound["request"], "exact_tags": admitted.exact_tags}
        _assert_result(_invoke(verifier, request), {"approval_id": APPROVAL_ID})
        commit = json.loads((scenario / "witness.json").read_bytes())
        assert launches == [admit["pid"], commit["pid"]]
        assert commit["fds"] == [0, 1, 2, root_fd]
        assert commit["pid"] != admit["pid"]
        os.fstat(root_fd)
        assert os.get_inheritable(root_fd)
    finally:
        os.close(spare_fd)
        os.close(root_fd)


@pytest.mark.parametrize("proofs", [None, {}], ids=["lost", "empty"])
def test_commit_refuses_without_proofs_before_starting_helper(
    scenario: Path, monkeypatch: pytest.MonkeyPatch, proofs: dict[str, client.ExactTagProof] | None
) -> None:
    def unexpected_launch(*args: Any, **kwargs: Any) -> None:
        pytest.fail("Commit attempted to start a helper without saved proofs")

    monkeypatch.setattr(client.subprocess, "Popen", unexpected_launch)
    root_fd = os.open(scenario, os.O_RDONLY | os.O_DIRECTORY)
    try:
        info = os.fstat(root_fd)
        with pytest.raises(client.HostApprovalRefusal) as error:
            _verifier(scenario).commit(
                root_fd=root_fd,
                root_identity={"device": info.st_dev, "inode": info.st_ino},
                approval_id=APPROVAL_ID,
                capability_home=b"/fixture/capability",
                inputs=INPUTS,
                exact_tags=proofs,
                tree={"root": b"/fixture/published", "plugin_paths": {"fixture": b"fixture"}},
            )
        _assert_refusal(error.value, "missing", "exact_tags")
        with pytest.raises(client.HostApprovalRefusal) as fallback:
            client.legacy_allowed_for_absent_helper(error.value, client.ProvenHostAbsence.PROVEN)
        assert fallback.value is error.value
    finally:
        os.close(root_fd)


def test_refuses_helper_changed_in_place_after_hash(
    scenario: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    helper = scenario / "stand-in"
    verifier = _verifier(scenario)
    check = client._check_helper

    def append_in_place(*args: Any) -> None:
        check(*args)
        with helper.open("ab") as handle:
            handle.write(b"\n")

    monkeypatch.setattr(client, "_check_helper", append_in_place)
    with pytest.raises(client.HostApprovalRefusal) as error:
        verifier.mode()
    _assert_refusal(error.value, "helper_unsafe")
    assert not (scenario / "witness.json").exists()


@pytest.mark.parametrize("operation", ["bytes", "active", "commit"])
def test_reply_id_must_match_request(operation: str) -> None:
    with pytest.raises(client.HostApprovalRefusal) as error:
        client._reply(_line({"result": {"approval_id": "b" * 64}}), 0, operation, APPROVAL_ID)
    _assert_refusal(error.value, "unexpected_reply", "reply")


def _admit_result() -> dict[str, Any]:
    return {
        "approval_id": APPROVAL_ID,
        "capability_home": "2f",
        "root_identity": {"device": 1, "inode": 2**64 - 1},
        "exact_tags": {
            "refs/tags/fixture": {
                "tag": "fixture",
                "annotated": True,
                "peeled_commit": "a" * 40,
                "lightweight_target_type": None,
            }
        },
    }


def test_admit_identity_members_are_u64() -> None:
    result = _admit_result()
    admitted = client._reply(_line({"result": result}), 0, "admit", None)
    assert admitted.root_identity == {"device": 1, "inode": 2**64 - 1}
    result["root_identity"]["inode"] = 2**64
    with pytest.raises(client.HostApprovalRefusal) as error:
        client._reply(_line({"result": result}), 0, "admit", None)
    _assert_refusal(error.value, "unexpected_reply", "reply")


@pytest.mark.parametrize(
    ("section", "key", "value"),
    [
        ("result", "exact_tags", ...),
        ("result", "exact_tags", None),
        ("result", "exact_tags", []),
        ("result", "exact_tags", {}),
        ("result", "extra", True),
        ("proof", "extra", True),
        ("proof", "lightweight_target_type", ...),
        ("proof", "peeled_commit", ...),
        ("proof", "tag", "other"),
        ("proof", "tag", None),
        ("proof", "annotated", 1),
        ("proof", "lightweight_target_type", False),
        ("proof", "lightweight_target_type", "\ud800"),
        ("proof", "peeled_commit", "A" * 40),
        ("proof", "peeled_commit", "a" * 39),
    ],
)
def test_admit_refuses_invalid_result(section: str, key: str, value: Any) -> None:
    result = _admit_result()
    target = result if section == "result" else result["exact_tags"]["refs/tags/fixture"]
    if value is ...:
        del target[key]
    else:
        target[key] = value
    with pytest.raises(client.HostApprovalRefusal) as error:
        client._reply(_line({"result": result}), 0, "admit", None)
    _assert_refusal(error.value, "unexpected_reply", "reply")


@pytest.mark.parametrize(
    "tag",
    [
        "",
        "bad..ref",
        "bad@{ref",
        "bad.",
        "bad ref",
        "bad\x7fref",
        "bad?ref",
        "/bad",
        ".bad",
        "bad.lock",
    ],
)
def test_admit_refuses_invalid_exact_ref_spelling(tag: str) -> None:
    result = _admit_result()
    proof = result["exact_tags"].pop("refs/tags/fixture")
    result["exact_tags"][f"refs/tags/{tag}"] = {**proof, "tag": tag}
    with pytest.raises(client.HostApprovalRefusal) as error:
        client._reply(_line({"result": result}), 0, "admit", None)
    _assert_refusal(error.value, "unexpected_reply", "reply")


def test_admit_refuses_a_branch_key_with_matching_name() -> None:
    result = _admit_result()
    result["exact_tags"]["refs/heads/fixture"] = result["exact_tags"].pop("refs/tags/fixture")
    with pytest.raises(client.HostApprovalRefusal) as error:
        client._reply(_line({"result": result}), 0, "admit", None)
    _assert_refusal(error.value, "unexpected_reply", "reply")


@pytest.mark.parametrize("needle", [b'"annotated":', b'"refs/tags/fixture":'])
def test_admit_refuses_duplicate_nested_keys(needle: bytes) -> None:
    text = _line({"result": _admit_result()}).decode()
    start = text.index(needle.decode()) + len(needle)
    while text[start] == " ":
        start += 1
    end = json.JSONDecoder().raw_decode(text, start)[1]
    value = text[start:end]
    duplicate = (text[:start] + value + "," + needle.decode() + text[start:]).encode()
    assert json.loads(duplicate) == json.loads(text)
    with pytest.raises(client.HostApprovalRefusal) as error:
        client._reply(duplicate, 0, "admit", None)
    _assert_refusal(error.value, "malformed_frame", "reply")


def test_admit_accepts_a_unicode_target_type() -> None:
    result = _admit_result()
    result["exact_tags"]["refs/tags/fixture"]["lightweight_target_type"] = "commit\u00e9"
    admitted = client._result({"result": result}, "admit", None)
    assert admitted.exact_tags["refs/tags/fixture"]["lightweight_target_type"] == "commit\u00e9"


def test_admit_result_copies_the_proofs() -> None:
    result = _admit_result()
    admitted = client._result({"result": result}, "admit", None)
    key = "refs/tags/fixture"
    result["exact_tags"][key]["peeled_commit"] = "b" * 40
    result["exact_tags"].clear()
    assert admitted.exact_tags == _admit_result()["exact_tags"]


def test_domain_refusal_requires_exit_zero() -> None:
    with pytest.raises(client.HostApprovalRefusal) as error:
        client._reply(_line({"reason": "invalid", "member": "lock"}), 1, "commit", APPROVAL_ID)
    _assert_refusal(error.value, "nonzero_exit")


def test_commit_never_inherits_a_standard_descriptor(tmp_path: Path) -> None:
    directory = os.open(tmp_path, os.O_RDONLY | os.O_DIRECTORY)
    saved = os.dup(0)
    try:
        os.dup2(directory, 0)
        assert client._commit_fds(0) == ()
        assert client._commit_fds(directory) == (directory,)
    finally:
        os.dup2(saved, 0)
        os.close(saved)
        os.close(directory)
