"""Synchronous client for the independently provisioned host approval verifier."""

from __future__ import annotations

import errno
import hashlib
import json
import math
import os
import re
import selectors
import signal
import stat
import subprocess
import threading
import time
from collections.abc import Iterator, Mapping
from contextlib import ExitStack, contextmanager
from dataclasses import dataclass
from enum import Enum
from typing import Literal, TypedDict

_MAX_LINE = 1_048_576
_MAX_STDERR = 8192
_CHUNK = 65536
_TEMP_ROOTS = (
    b"/tmp",
    b"/private/tmp",
    b"/var/tmp",
    b"/private/var/tmp",
    b"/var/folders",
    b"/private/var/folders",
    b"/dev/shm",
)
_WIRE_REASONS = ("invalid", "missing", "mismatch")
_WIRE_ERRORS = ("frame", "request", "version", "commit")
# Keep children that exhaust both bounded waits so a later call can reap them first.
_UNREAPED: list[subprocess.Popen[bytes]] = []

type PosixPath = str | bytes | os.PathLike[str] | os.PathLike[bytes]
type CopyKind = Literal["staged", "published", "cache"]
type HostMode = Literal["legacy", "converted"]


class ApprovalInputs(TypedDict):
    export_tree: PosixPath
    lock_path: PosixPath
    actual_origin: str
    fetched_commit: str
    registration_union: list[str]
    plugin_paths: Mapping[str, PosixPath]


class ApprovalTree(TypedDict):
    root: PosixPath
    plugin_paths: Mapping[str, PosixPath]


class ApprovalReceipt(TypedDict):
    provider: str
    export_commit: str
    source_commit: str
    release_kind: str
    release_tag: str


class ExactTagProof(TypedDict):
    tag: str
    annotated: bool
    peeled_commit: str | None
    lightweight_target_type: str | None


class RootIdentity(TypedDict):
    device: int
    inode: int


@dataclass(frozen=True)
class VerifiedHostApproval:
    """The v1 verdict fields. Path fields contain original POSIX bytes."""

    approval_id: str | None = None
    mode: HostMode | None = None
    _account_home: bytes | None = None
    _state_root: bytes | None = None
    _capability_home: bytes | None = None
    root_identity: RootIdentity | None = None
    exact_tags: dict[str, ExactTagProof] | None = None

    @property
    def account_home(self) -> bytes | None:
        return _usable_path(self._account_home)

    @property
    def state_root(self) -> bytes | None:
        return _usable_path(self._state_root)

    @property
    def capability_home(self) -> bytes | None:
        return _usable_path(self._capability_home)


class HostApprovalRefusal(Exception):
    """Render 'host-approval <reason> <member>' with nonprintable member characters escaped."""

    def __init__(self, reason: str, member: str) -> None:
        self.reason = reason
        self.member = member
        rendered = "".join(
            char if char.isprintable() else char.encode("unicode_escape").decode("ascii")
            for char in member
        )
        super().__init__(f"host-approval {reason} {rendered}")


class ProvenHostAbsence(Enum):
    """The caller has independently established the host absence proof."""

    PROVEN = "proven"


def legacy_allowed_for_absent_helper(
    refusal: HostApprovalRefusal, absence: ProvenHostAbsence | None = None
) -> Literal[True]:
    """Allow the missing-helper fallback only with the caller's explicit proof."""
    if (refusal.reason, refusal.member) == ("helper_missing", "helper") and (
        absence is ProvenHostAbsence.PROVEN
    ):
        return True
    raise refusal


def _path_hex(path: PosixPath) -> str:
    return os.fsencode(path).hex()


def _decode_path(value: object) -> bytes:
    if not isinstance(value, str) or re.fullmatch(r"(?:[0-9a-f]{2})*", value) is None:
        raise HostApprovalRefusal("unexpected_reply", "reply")
    return bytes.fromhex(value)


def _usable_path(path: bytes | None) -> bytes | None:
    if path is not None and (
        b"\x00" in path or not path.startswith(b"/") or b".." in path.split(b"/")
    ):
        raise HostApprovalRefusal("unexpected_reply", "reply")
    return path


def _plugins(paths: Mapping[str, PosixPath]) -> dict[str, str]:
    return {name: _path_hex(path) for name, path in paths.items()}


def _inputs(inputs: ApprovalInputs) -> dict[str, object]:
    return {
        **inputs,
        "export_tree": _path_hex(inputs["export_tree"]),
        "lock_path": _path_hex(inputs["lock_path"]),
        "plugin_paths": _plugins(inputs["plugin_paths"]),
    }


def _tree(tree: ApprovalTree) -> dict[str, object]:
    return {"root": _path_hex(tree["root"]), "plugin_paths": _plugins(tree["plugin_paths"])}


def _commit_fds(root_fd: int) -> tuple[int, ...]:
    if type(root_fd) is int and root_fd >= 3:
        try:
            if stat.S_ISDIR(os.fstat(root_fd).st_mode):
                return (root_fd,)
        except (OSError, OverflowError):
            pass
    return ()


def _remaining(deadline: float) -> float:
    remaining = deadline - time.monotonic()
    if remaining <= 0:
        raise HostApprovalRefusal("helper_timeout", "helper")
    return remaining


@contextmanager
def _defer_signals() -> Iterator[bool]:
    # Python runs its signal handlers in the main thread. Workers keep normal exception behavior.
    if threading.current_thread() is not threading.main_thread():
        yield False
        return
    blocked = {signal.SIGINT}
    if callable(signal.getsignal(signal.SIGTERM)):
        blocked.add(signal.SIGTERM)
    previous = signal.pthread_sigmask(signal.SIG_BLOCK, blocked)
    try:
        yield True
    finally:
        signal.pthread_sigmask(signal.SIG_SETMASK, previous)


@contextmanager
def _open_helper(
    path: bytes, *, recheck: bool = False
) -> Iterator[tuple[int, list[os.stat_result]]]:
    """Open the explicitly supplied path without following any path component."""
    parts = path.split(b"/")[1:]
    # APFS may fold case and exposes the data volume by a second absolute path.
    temp_path = path.lower().removeprefix(b"/system/volumes/data")
    if (
        not path.startswith(b"/")
        or any(part in (b"", b".", b"..") for part in parts)
        or any(temp_path == root or temp_path.startswith(root + b"/") for root in _TEMP_ROOTS)
    ):
        raise HostApprovalRefusal("unsafe_helper_path", "helper")
    with ExitStack() as opened:
        chain = []
        uid = os.getuid()
        parent = None
        try:
            for index, part in enumerate([b"/", *parts]):
                flags = os.O_NONBLOCK if index == len(parts) else os.O_DIRECTORY
                with _defer_signals():
                    parent = os.open(part, os.O_RDONLY | os.O_NOFOLLOW | flags, dir_fd=parent)
                    try:
                        opened.callback(os.close, parent)
                    except BaseException:
                        os.close(parent)
                        raise
                info = os.fstat(parent)
                if info.st_uid not in (0, uid) or info.st_mode & (stat.S_IWGRP | stat.S_IWOTH):
                    raise HostApprovalRefusal("helper_unsafe", "helper")
                chain.append(info)
        except FileNotFoundError as exc:
            reason = "helper_unsafe" if recheck else "helper_missing"
            raise HostApprovalRefusal(reason, "helper") from exc
        except (OSError, ValueError) as exc:
            raise HostApprovalRefusal("helper_unsafe", "helper") from exc
        yield parent, chain


def _file_identity(info: os.stat_result) -> tuple[int, ...]:
    return (
        info.st_dev,
        info.st_ino,
        info.st_mode,
        info.st_nlink,
        info.st_size,
        info.st_mtime_ns,
        info.st_ctime_ns,
    )


def _check_helper(fd: int, info: os.stat_result, pin: str, deadline: float) -> None:
    try:
        if not stat.S_ISREG(info.st_mode) or info.st_nlink != 1:
            raise HostApprovalRefusal("helper_unsafe", "helper")
        digest = hashlib.sha256()
        while chunk := os.read(fd, _CHUNK):
            _remaining(deadline)
            digest.update(chunk)
        if digest.hexdigest() != pin:
            raise HostApprovalRefusal("helper_digest", "helper")
    except OSError as exc:
        raise HostApprovalRefusal("helper_unsafe", "helper") from exc


def _recheck_helper(path: bytes, checked: list[os.stat_result]) -> None:
    with _open_helper(path, recheck=True) as (_, current):
        if any(
            (before.st_dev, before.st_ino) != (after.st_dev, after.st_ino)
            for before, after in zip(checked, current, strict=True)
        ) or _file_identity(checked[-1]) != _file_identity(current[-1]):
            raise HostApprovalRefusal("helper_unsafe", "helper")


def _stop_process(process: subprocess.Popen[bytes]) -> None:
    with _defer_signals() as deferred, ExitStack() as pipes:
        for pipe in (process.stdin, process.stdout, process.stderr):
            if pipe is not None:
                pipes.callback(pipe.close)
        interrupted = None
        failure = None
        for _ in range(2):
            try:
                try:
                    if process.returncode is None:
                        process.kill()
                except OSError:
                    # A failed kill does not establish whether the child has been reaped.
                    pass
                process.wait(timeout=1)
            except KeyboardInterrupt as exc:
                if not deferred:
                    raise
                interrupted = exc
            except OSError as exc:
                if exc.errno == errno.ECHILD:
                    break
                failure = exc
            except subprocess.TimeoutExpired as exc:
                failure = exc
            else:
                break
        else:
            _UNREAPED.append(process)
            if interrupted is None:
                reason = (
                    "helper_timeout"
                    if isinstance(failure, subprocess.TimeoutExpired)
                    else "helper_io"
                )
                raise HostApprovalRefusal(reason, "helper") from failure
        if interrupted is not None:
            raise interrupted


def _reap_pending_processes() -> None:
    with _defer_signals():
        while True:
            try:
                process = _UNREAPED.pop()
            except IndexError:
                return
            _stop_process(process)


def _exchange(process: subprocess.Popen[bytes], frame: bytes, deadline: float) -> tuple[bytes, int]:
    assert process.stdin is not None and process.stdout is not None and process.stderr is not None
    stdout = bytearray()
    stderr_size = 0
    terminated = False
    sent = 0
    with selectors.DefaultSelector() as selector:
        for pipe, event in (
            (process.stdin, selectors.EVENT_WRITE),
            (process.stdout, selectors.EVENT_READ),
            (process.stderr, selectors.EVENT_READ),
        ):
            os.set_blocking(pipe.fileno(), False)
            selector.register(pipe, event)
        while selector.get_map():
            for key, event in selector.select(_remaining(deadline)):
                pipe = key.fileobj
                try:
                    if event == selectors.EVENT_WRITE:
                        sent += os.write(key.fd, memoryview(frame)[sent : sent + _CHUNK])
                        if sent < len(frame):
                            continue
                    else:
                        chunk = os.read(key.fd, _CHUNK)
                        if chunk:
                            if pipe is process.stdout:
                                end = chunk.find(b"\n")
                                body_size = len(stdout) + (len(chunk) if end == -1 else end)
                                if terminated or 0 <= end < len(chunk) - 1:
                                    raise HostApprovalRefusal("unexpected_reply", "reply")
                                if body_size > _MAX_LINE:
                                    raise HostApprovalRefusal("frame_too_large", "reply")
                                stdout.extend(chunk)
                                terminated = end != -1
                            else:
                                stderr_size += len(chunk)
                                if stderr_size > _MAX_STDERR:
                                    raise HostApprovalRefusal("helper_stderr", "helper")
                            continue
                except BlockingIOError:
                    continue
                except BrokenPipeError:
                    # Read the terminal refusal or exit status even if stdin closed early.
                    pass
                selector.unregister(pipe)
                pipe.close()
    status = process.wait(timeout=_remaining(deadline))
    if sent != len(frame) and status == 0:
        raise HostApprovalRefusal("helper_io", "helper")
    return bytes(stdout), status


def _unique_object(pairs: list[tuple[str, object]]) -> dict[str, object]:
    obj = dict(pairs)
    if len(obj) != len(pairs):
        raise ValueError("duplicate JSON member")
    return obj


def _reject_constant(value: str) -> None:
    raise ValueError(f"invalid JSON constant {value}")


def _decode_exact_tags(value: object) -> dict[str, ExactTagProof]:
    invalid = HostApprovalRefusal("unexpected_reply", "reply")
    if not isinstance(value, dict) or not value:
        raise invalid
    tags = {}
    for ref, proof in value.items():
        if not isinstance(proof, dict) or set(proof) != ExactTagProof.__required_keys__:
            raise invalid
        tag = proof["tag"]
        commit = proof["peeled_commit"]
        target = proof["lightweight_target_type"]
        if (
            not isinstance(tag, str)
            or ref != f"refs/tags/{tag}"
            or ".." in tag
            or "@{" in tag
            or tag.endswith(".")
            or re.search(r"[\x00-\x20\x7f~^:?*\[\\\ud800-\udfff]", tag)
            or any(
                not part or part.startswith(".") or part.endswith(".lock")
                for part in tag.split("/")
            )
            or type(proof["annotated"]) is not bool
            or (
                commit is not None
                and (not isinstance(commit, str) or re.fullmatch(r"[0-9a-f]{40}", commit) is None)
            )
            or (
                target is not None
                and (not isinstance(target, str) or re.search(r"[\ud800-\udfff]", target))
            )
        ):
            raise invalid
        tags[ref] = proof.copy()
    return tags


def _result(reply: object, operation: str, expected_id: str | None) -> VerifiedHostApproval:
    invalid = HostApprovalRefusal("unexpected_reply", "reply")
    if not isinstance(reply, dict) or set(reply) != {"result"}:
        raise invalid
    body = reply["result"]
    if not isinstance(body, dict):
        raise invalid
    if operation == "mode":
        if set(body) != {"mode", "account_home", "state_root", "capability_home"}:
            raise invalid
        mode = body["mode"]
        paths = (body["account_home"], body["state_root"], body["capability_home"])
        if mode == "legacy" and paths == (None, None, None):
            return VerifiedHostApproval(mode="legacy")
        if mode != "converted":
            raise invalid
        home, state, capability = map(_decode_path, paths)
        return VerifiedHostApproval(
            mode="converted", _account_home=home, _state_root=state, _capability_home=capability
        )
    keys = (
        {"approval_id", "capability_home", "root_identity", "exact_tags"}
        if operation == "admit"
        else {"approval_id"}
    )
    if set(body) != keys:
        raise invalid
    approval_id = body["approval_id"]
    if not isinstance(approval_id, str) or re.fullmatch(r"[0-9a-f]{64}", approval_id) is None:
        raise invalid
    if expected_id is not None and approval_id != expected_id:
        raise invalid
    if operation == "admit":
        identity = body["root_identity"]
        if (
            not isinstance(identity, dict)
            or set(identity) != {"device", "inode"}
            or not all(type(value) is int and 0 <= value < 2**64 for value in identity.values())
        ):
            raise invalid
        return VerifiedHostApproval(
            approval_id=approval_id,
            _capability_home=_decode_path(body["capability_home"]),
            root_identity=RootIdentity(device=identity["device"], inode=identity["inode"]),
            exact_tags=_decode_exact_tags(body["exact_tags"]),
        )
    return VerifiedHostApproval(approval_id=approval_id)


def _reply(
    frame: bytes, status: int, operation: str, expected_id: str | None
) -> VerifiedHostApproval:
    if status < 0:
        raise HostApprovalRefusal("child_died", "helper")
    try:
        if not frame.endswith(b"\n"):
            raise ValueError("missing line terminator")
        reply = json.loads(
            frame[:-1].decode("utf-8"),
            object_pairs_hook=_unique_object,
            parse_constant=_reject_constant,
        )
    except (ValueError, RecursionError) as exc:
        if status:
            raise HostApprovalRefusal("nonzero_exit", "helper") from exc
        raise HostApprovalRefusal("malformed_frame", "reply") from exc

    if isinstance(reply, dict) and set(reply) == {"reason", "member"}:
        reason, member = reply["reason"], reply["member"]
        if isinstance(member, str):
            if status == 2 and reason == "invalid_wire" and member in _WIRE_ERRORS:
                raise HostApprovalRefusal(reason, member)
            if status == 0 and (
                reason in _WIRE_REASONS
                or reason == "unsupported"
                and (
                    member == "platform"
                    or member == "tag_transport"
                    and operation in ("preview", "admit")
                )
            ):
                raise HostApprovalRefusal(reason, member)
    if status != 0:
        raise HostApprovalRefusal("nonzero_exit", "helper")
    return _result(reply, operation, expected_id)


class HostApprovalClient:
    """Start the explicit, pinned POSIX verifier for each v1 operation.

    The provisioner keeps the executable path and its ancestors stable while
    launching. POSIX pathname exec is separate from hashing the open file.
    """

    def __init__(self, helper_path: PosixPath, sha256: str, *, timeout: float = 10.0) -> None:
        if not math.isfinite(timeout) or timeout <= 0:
            raise ValueError("timeout must be finite and positive")
        self._helper_path = os.fsencode(helper_path)
        self._sha256 = sha256
        self._timeout = timeout

    def mode(self) -> VerifiedHostApproval:
        return self._request("mode")

    def preview(self, inputs: ApprovalInputs) -> VerifiedHostApproval:
        return self._request("preview", inputs=_inputs(inputs))

    def admit(self, inputs: ApprovalInputs) -> VerifiedHostApproval:
        return self._request("admit", inputs=_inputs(inputs))

    def verify_bytes(
        self, approval_id: str, copy: CopyKind, tree: ApprovalTree
    ) -> VerifiedHostApproval:
        return self._request("bytes", approval_id=approval_id, copy=copy, tree=_tree(tree))

    def active(
        self, approval_id: str, receipt: ApprovalReceipt, tree: ApprovalTree
    ) -> VerifiedHostApproval:
        return self._request("active", approval_id=approval_id, receipt=receipt, tree=_tree(tree))

    def commit(
        self,
        *,
        root_fd: int,
        root_identity: RootIdentity,
        approval_id: str,
        capability_home: PosixPath,
        inputs: ApprovalInputs,
        exact_tags: Mapping[str, ExactTagProof] | None,
        tree: ApprovalTree,
    ) -> VerifiedHostApproval:
        """Pass the caller's locked directory descriptor through one fresh child."""
        if not exact_tags:
            raise HostApprovalRefusal("missing", "exact_tags")
        return self._request(
            "commit",
            root_fd=root_fd,
            pass_fds=_commit_fds(root_fd),
            root_identity=root_identity,
            approval_id=approval_id,
            capability_home=_path_hex(capability_home),
            inputs=_inputs(inputs),
            exact_tags=dict(exact_tags),
            tree=_tree(tree),
        )

    def _request(
        self,
        operation: str,
        *,
        pass_fds: tuple[int, ...] = (),
        approval_id: str | None = None,
        **fields: object,
    ) -> VerifiedHostApproval:
        request = {"op": operation, **fields}
        if approval_id is not None:
            request["approval_id"] = approval_id
        try:
            frame = json.dumps(
                {"version": 1, "request": request}, separators=(",", ":"), allow_nan=False
            ).encode("ascii")
        except (TypeError, ValueError, RecursionError) as exc:
            raise HostApprovalRefusal("invalid_wire", "request") from exc
        if len(frame) > _MAX_LINE:
            raise HostApprovalRefusal("frame_too_large", "request")
        return self._call(frame + b"\n", operation, pass_fds=pass_fds, expected_id=approval_id)

    def _call(
        self,
        frame: bytes,
        operation: str,
        *,
        pass_fds: tuple[int, ...] = (),
        expected_id: str | None = None,
    ) -> VerifiedHostApproval:
        if os.name != "posix":
            raise HostApprovalRefusal("unsupported", "platform")
        _reap_pending_processes()
        # The deadline starts after encoding and cannot preempt blocking filesystem or spawn calls.
        deadline = time.monotonic() + self._timeout
        with _open_helper(self._helper_path) as (fd, checked):
            _check_helper(fd, checked[-1], self._sha256, deadline)
            _remaining(deadline)
            process = None
            try:
                _recheck_helper(self._helper_path, checked)
                # The installer protects the path from this rewalk until kernel path resolution.
                try:
                    # An interrupt inside Popen precedes ownership of the child handle.
                    process = subprocess.Popen(
                        [self._helper_path],
                        env={},
                        close_fds=True,
                        pass_fds=pass_fds,
                        stdin=subprocess.PIPE,
                        stdout=subprocess.PIPE,
                        stderr=subprocess.PIPE,
                    )
                except (OSError, ValueError) as exc:
                    raise HostApprovalRefusal("helper_launch", "helper") from exc
                output, status = _exchange(process, frame, deadline)
                result = _reply(output, status, operation, expected_id)
            except subprocess.TimeoutExpired as exc:
                raise HostApprovalRefusal("helper_timeout", "helper") from exc
            except OSError as exc:
                raise HostApprovalRefusal("helper_io", "helper") from exc
            finally:
                if process is not None:
                    _stop_process(process)
        _remaining(deadline)
        return result
