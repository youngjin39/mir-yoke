"""Replay one test scenario supplied by the test working directory."""

# ruff: noqa: E402
import sys

assert sys.flags.no_site and sys.flags.isolated

import hashlib
import json
import os
import signal
import time
from pathlib import Path


def visible_fds():
    descriptors = []
    for name in os.listdir("/dev/fd"):
        fd = int(name)
        try:
            os.fstat(fd)
        except OSError:
            continue
        descriptors.append(fd)
    return sorted(descriptors)


def unique_object(pairs):
    obj = dict(pairs)
    if len(obj) != len(pairs):
        raise ValueError("duplicate JSON member")
    return obj


def canonical(body):
    request = json.loads(body.decode("utf-8"), object_pairs_hook=unique_object)
    return json.dumps(request, sort_keys=True, separators=(",", ":")).encode()


def main():
    signal.alarm(3)
    case = json.loads(Path("scenario.json").read_bytes())
    if case.get("close_input"):
        os.close(sys.stdin.fileno())
        request = b""
    else:
        request = sys.stdin.buffer.read()
    if {"HOME", "PYTHONPATH", "MIR_HOST_APPROVAL_HELPER", "TEST_UNTRUSTED"} & os.environ.keys():
        return 91
    if "operations" in case:
        try:
            case = case["operations"][json.loads(request)["request"]["op"]]
        except (ValueError, KeyError):
            return 92
    if case["structured"]:
        if not request.endswith(b"\n") or request.count(b"\n") != 1:
            return 92
        try:
            request = canonical(request[:-1])
        except ValueError:
            return 92
    if hashlib.sha256(request).hexdigest() != case["request_digest"]:
        return 92
    if case.get("witness", True):
        Path("witness.json").write_text(json.dumps({"pid": os.getpid(), "fds": visible_fds()}))
    if case.get("stderr"):
        sys.stderr.buffer.write(b"e" * case["stderr"])
    if case.get("fill"):
        sys.stdout.buffer.write(b" " * case["fill"])
    sys.stdout.buffer.write(bytes.fromhex(case["reply"]))
    sys.stdout.buffer.flush()
    if case.get("signal"):
        os.kill(os.getpid(), signal.SIGKILL)
    if case.get("close_output"):
        os.close(sys.stdout.fileno())
        os.close(sys.stderr.fileno())
    if case.get("stall"):
        time.sleep(case["stall"])
        Path("survived").touch()
    return case["exit"]


if __name__ == "__main__":
    sys.exit(main())
