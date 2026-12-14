"""On-demand Memory Keeper MCP stdio client; Python 3.11+, standard library only."""

from __future__ import annotations

import argparse
import json
import math
import os
import queue
import signal
import subprocess
import sys
import threading
from pathlib import Path

try:
    import pwd
except ImportError:
    pwd = None

MAX_MESSAGE = 4 * 1024 * 1024
# The server gets only what it needs to start; secrets and tokens never cross over.
CHILD_ENV = ("PATH", "HOME", "USER", "LOGNAME", "LANG", "LC_ALL", "LC_CTYPE", "TMPDIR")
FEDERATION_NAMESPACES = ("ns:core", "ns:shared-ops", "ns:fleet-ops", "ns:skills")


class Unavailable(Exception):
    """A bounded, non-sensitive reason local work can report and continue past."""


def config_path():
    explicit = os.environ.get("MIR_KNOWLEDGE_SUPPLY_CONFIG")
    if explicit:
        return Path(explicit).expanduser().resolve()
    # Launchers may give each agent its own HOME; fall back to the account home.
    candidates = [Path.home()]
    if pwd is not None:
        candidates.append(Path(pwd.getpwuid(os.getuid()).pw_dir))
    paths = [(home / ".mir/knowledge-supply.json").resolve() for home in candidates]
    return next((path for path in paths if path.is_file()), paths[0])


def load_config(repo):
    path = config_path()
    if repo == path or repo in path.parents:
        raise Unavailable("configuration must be host-local, outside the repository")
    if any(part.startswith(".env") or part == "secrets" for part in path.parts):
        raise Unavailable("configuration cannot be a secrets file")
    try:
        config = json.loads(path.read_text(encoding="utf-8"))
    except FileNotFoundError:
        raise Unavailable("host-local configuration is missing") from None
    except (OSError, ValueError, UnicodeError):
        raise Unavailable("host-local configuration cannot be read") from None
    if not isinstance(config, dict) or set(config) != {"memory_keeper"}:
        raise Unavailable("invalid host-local configuration")
    binding = config["memory_keeper"]
    if not isinstance(binding, dict) or set(binding) - {"command", "cwd", "timeout_sec"}:
        raise Unavailable("invalid memory_keeper configuration; do not include secrets")
    command = binding.get("command")
    cwd = binding.get("cwd")
    timeout = binding.get("timeout_sec", 30)
    if (
        not isinstance(command, list)
        or not command
        or any(not isinstance(arg, str) or not arg.strip() for arg in command)
    ):
        raise Unavailable("command must be a non-empty argument list")
    if not isinstance(cwd, str) or not Path(cwd).is_absolute():
        raise Unavailable("cwd must be an absolute host-local directory")
    if (
        isinstance(timeout, bool)
        or not isinstance(timeout, (float, int))
        or not math.isfinite(timeout)
        or timeout <= 0
    ):
        raise Unavailable("timeout_sec must be finite and positive")
    return command, cwd, timeout


def exchange(child, tool, arguments, client_name):
    """Run in a worker so the caller's deadline also bounds pipe writes and startup."""

    def send(message):
        child.stdin.write((json.dumps({"jsonrpc": "2.0", **message}) + "\n").encode("utf-8"))
        child.stdin.flush()

    def request(request_id, method, params):
        send({"id": request_id, "method": method, "params": params})
        while True:
            line = child.stdout.readline(MAX_MESSAGE + 1)
            if not line:
                raise Unavailable("MCP server closed stdout")
            if len(line) > MAX_MESSAGE:
                raise Unavailable("MCP response exceeds the client message budget")
            message = json.loads(line)
            if not isinstance(message, dict) or message.get("jsonrpc") != "2.0":
                raise Unavailable("invalid MCP response")
            if message.get("id") != request_id:
                continue  # Notifications do not complete a request.
            if "error" in message:
                raise Unavailable("MCP request returned an error")
            result = message.get("result")
            if not isinstance(result, dict):
                raise Unavailable("invalid MCP result")
            return result

    initialized = request(
        1,
        "initialize",
        {
            "protocolVersion": "2024-11-05",
            "capabilities": {},
            "clientInfo": {"name": client_name, "version": "1.0"},
        },
    )
    if initialized.get("protocolVersion") not in ("2024-11-05", "2025-03-26", "2025-06-18"):
        raise Unavailable("unsupported MCP protocol version")
    send({"method": "notifications/initialized"})
    result = request(2, "tools/call", {"name": tool, "arguments": arguments})
    if result.get("isError"):
        raise Unavailable("MCP tool returned an error")
    if isinstance(result.get("structuredContent"), dict):
        return result["structuredContent"]
    if result.get("content") == []:
        return {}
    for item in result.get("content", []):
        if isinstance(item, dict) and item.get("type") == "text":
            value = json.loads(item.get("text", ""))
            if isinstance(value, dict):
                return value
    raise Unavailable("MCP tool returned no JSON object")


def call(command, cwd, timeout, tool, arguments, client_name):
    try:
        child = subprocess.Popen(
            command,
            cwd=cwd,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            env={name: os.environ[name] for name in CHILD_ENV if name in os.environ},
            start_new_session=(os.name == "posix"),
        )
    except (OSError, ValueError):
        raise Unavailable("MCP command could not be started") from None
    results = queue.Queue(maxsize=1)

    def work():
        try:
            results.put((exchange(child, tool, arguments, client_name), None))
        except (OSError, ValueError, TypeError, Unavailable):
            results.put((None, "MCP exchange failed"))

    worker = threading.Thread(target=work, daemon=True)
    worker.start()
    timed_out = False
    try:
        try:
            result, error = results.get(timeout=timeout)
        except queue.Empty:
            timed_out = True
            raise Unavailable("MCP request timed out") from None
        if error:
            raise Unavailable(error)
        return result
    finally:
        # A launcher can have descendants. Kill the owned process group on POSIX,
        # including when its leader already exited; always wait for the direct child.
        if os.name == "posix":
            try:
                os.killpg(child.pid, signal.SIGKILL if timed_out else signal.SIGTERM)
            except (ProcessLookupError, PermissionError):
                # A sandbox may answer EPERM instead of ESRCH once the group is gone.
                pass
        elif child.poll() is None:
            child.kill()
        try:
            child.wait(timeout=0.2)
        except subprocess.TimeoutExpired:
            child.kill()
            child.wait()
        if os.name == "posix":
            try:
                os.killpg(child.pid, signal.SIGKILL)
            except (ProcessLookupError, PermissionError):
                pass
        worker.join(timeout=0.2)
        child.stdin.close()
        child.stdout.close()


def fence_namespaces(pack, namespaces):
    """Keep only explicitly scoped evidence; never echo excluded content or refs."""
    allowed = namespaces or FEDERATION_NAMESPACES
    dropped = False
    for field in ("nodes", "citations"):
        if field not in pack:
            continue
        entries = pack[field]
        kept = [
            entry
            for entry in entries
            if isinstance(entry, dict) and entry.get("namespace") in allowed
        ]
        dropped = dropped or len(kept) != len(entries)
        pack[field] = kept
    if dropped:
        pack.setdefault("degradation", []).append(
            {"scope": "client", "reasons": ["namespace_filtered"]}
        )
    return dropped


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repo", type=Path, default=Path.cwd())
    parser.add_argument("--client-name", help="telemetry label only; never authentication")
    parser.add_argument(
        "--soft", action="store_true", help="exit 0 when external knowledge is unavailable"
    )
    commands = parser.add_subparsers(dest="command", required=True)
    query = commands.add_parser("query", help="retrieve a ContextPack")
    query.add_argument("query")
    query.add_argument("--namespaces", nargs="+")
    query.add_argument("--k", type=int, choices=range(1, 101), metavar="1..100")
    feedback = commands.add_parser(
        "feedback", help="record explicit feedback for a received node ref"
    )
    feedback.add_argument("node_ref")
    feedback.add_argument("verdict", choices=("used", "confirmed", "contradicted", "acted_on"))
    args = parser.parse_args(argv)
    try:
        repo = args.repo.resolve()
        command, cwd, timeout = load_config(repo)
        if args.command == "query":
            if not args.query.strip() or len(args.query) > 8192:
                raise Unavailable("query must contain 1..8192 nonblank characters")
            tool = "federation_serve"
            arguments = {"query": args.query}
            if args.namespaces is not None:
                arguments["namespaces"] = args.namespaces
            if args.k is not None:
                arguments["k"] = args.k
        else:
            tool = "feedback"
            arguments = {"node_ref": args.node_ref, "verdict": args.verdict}
        result = call(
            command, cwd, timeout, tool, arguments, args.client_name or repo.name + "-agent"
        )
        if args.command == "query":
            if result.get("status") == "unavailable":
                raise Unavailable("Memory Keeper reported unavailable")
            filtered = fence_namespaces(result, args.namespaces)
            if result.get("status") != "refused" and (not result or result.get("nodes") == []):
                empty = {"status": "empty", "reason": "ContextPack contains no nodes"}
                if filtered:
                    empty["degradation"] = result["degradation"]
                print(json.dumps(empty))
                return 0 if args.soft else 2
        print(json.dumps(result, ensure_ascii=False))
        return 0
    except (Unavailable, OSError, RuntimeError) as exc:
        reason = (
            str(exc) if isinstance(exc, Unavailable) else "host-local configuration unavailable"
        )
        print(json.dumps({"status": "unavailable", "reason": reason}))
        return 0 if args.soft else 2


if __name__ == "__main__":
    if sys.version_info < (3, 11):  # noqa: UP036 - bare python3 must warn and run on 3.9.
        print(
            "mir: Python 3.11+ is required; running on "
            + ".".join(map(str, sys.version_info[:3])) + " (upgrade python3)",
            file=sys.stderr,
        )
    sys.exit(main())
