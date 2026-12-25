"""ADR-60 dispatch helper for isolated delegated execution.

The helper creates an isolated dispatch worktree and runs once by default.
Additional attempts require an explicit positive attempt budget.
"""

from __future__ import annotations

import fnmatch
import hashlib
import json
import os
import pathlib
import re
import shutil
import subprocess
import tempfile
import time
import tomllib
from collections.abc import Callable, Iterator
from contextlib import contextmanager, nullcontext
from dataclasses import asdict, dataclass, replace

try:
    import fcntl as _fcntl
except ImportError:  # pragma: no cover - Windows is not a target
    _fcntl = None  # type: ignore[assignment]

from tools.mir_executor.codex_mcp_client import (
    CodexMcpClient,
    CodexMcpError,
    CodexMcpTimeoutError,
)
from tools.mir_executor.jobs import JobRegistry
from tools.mir_executor.local_hooks import (
    after_provider_call,
    emit_job_event,
    guard_python_api,
    invoke_hook,
    local_config,
    validate_timeout,
    writer_scope,
)
from tools.mir_executor.redaction import redact_secret_like_content, redact_structured_value
from tools.mir_executor.worktree import (
    DispatchWorktree,
    _is_denied_harness_path,
    cleanup_worktree,
    create_dispatch_worktree,
    dispatch_env,
    merge_result,
    write_status,
)

MAX_CODEX_ATTEMPTS = 1
OUTAGE_THRESHOLD = 3
DEFAULT_FINALIZE_LOCK_TIMEOUT = 30


@dataclass(frozen=True)
class CodexAttempt:
    """Result of one delegated execution attempt."""

    exit_code: int
    error_sig: str = ""
    stdout: str = ""
    stderr: str = ""
    lane_unavailable: bool = False
    retryable: bool = True
    blocked_reason: str | None = None
    tokens_used: tuple[tuple[str, int], ...] = ()
    model_id: str | None = None
    mcp_protocol: str | None = None
    tool_version: str | None = None


@dataclass(frozen=True)
class DispatchOutcome:
    """Terminal dispatch status plus the retained inspection worktree."""

    status: str
    attempts: int
    fell_back: bool
    blocked_reason: str | None
    worktree: DispatchWorktree | None
    tokens_used: tuple[tuple[str, int], ...] = ()
    model_id: str | None = None
    mcp_protocol: str | None = None
    stdout: str = ""
    exit_code: int | None = None
    stderr: str = ""


@dataclass(frozen=True)
class MergeGate:
    """Deterministic merge-gate decision for a completed dispatch."""

    approved: bool
    reason: str
    changed_files: list[str]


@dataclass(frozen=True)
class FinalizeResult:
    """Final action taken for a completed or blocked dispatch worktree.

    ``merged`` means allowlisted changes were checked out and staged in the
    main working tree; the control-plane main is responsible for committing them.
    """

    action: str
    reason: str
    merged_files: list[str]


@dataclass(frozen=True)
class AgentRoute:
    """Executable identity from a repository definition or local route hook."""

    target_agent: str
    execution_backend: str
    model: str | None
    reasoning_effort: str | None
    definition_path: str
    definition_sha256: str
    base_instructions: str
    sandbox: str | None = None


def agent_route_expects_changes(agent_route: AgentRoute) -> bool:
    return agent_route.sandbox != "read-only"


def _frontmatter_is_read_only(disallowed_tools: str | None) -> bool:
    if not disallowed_tools:
        return False
    tools = {item.strip().strip("[]") for item in disallowed_tools.split(",")}
    return {"Write", "Edit"}.issubset(tools)


def _agent_definition_fields(text: str) -> tuple[dict[str, str], str]:
    """Parse the flat, optionally multiline quoted frontmatter used by agents."""
    match = re.match(r"^---\s*\n(.*?)\n---\s*(?:\n|$)", text, re.DOTALL)
    if match is None:
        raise ValueError("agent definition requires leading frontmatter")
    fields: dict[str, str] = {}
    lines = iter(match.group(1).splitlines())
    for line in lines:
        field = re.match(r"^([a-zA-Z_][a-zA-Z0-9_]*):\s*(.*)$", line)
        if field is None:
            continue
        key, value = field.groups()
        value = value.strip()
        if value.startswith('"'):
            while len(value) < 2 or not value.endswith('"') or value.endswith('\\"'):
                continuation = next(lines, None)
                if continuation is None:
                    break
                value += "\n" + continuation
            if len(value) >= 2 and value.endswith('"'):
                value = value[1:-1]
        fields[key] = value
    return fields, text[match.end():].strip()


def _operation(target: str) -> str | None:
    if target == "codex-final-reviewer":
        return "operation.review"
    if not target.startswith("operation."):
        return None
    if target not in _OPERATION_INSTRUCTIONS:
        raise ValueError(f"unknown dispatch operation: {target!r}")
    return target


def _builtin_route(
    main_repo_root: pathlib.Path, target: str, operation: str, *, read_only: bool,
) -> AgentRoute:
    instructions = _OPERATION_INSTRUCTIONS[operation]
    route: dict[str, str | None] = {}
    if operation == "operation.review":
        from tools.mir_executor.policy import load_sub_agent_policy

        # Without this category in the settings the route names nothing and the default applies.
        policy = load_sub_agent_policy(main_repo_root)
        if policy.routing_for_category("final_review"):
            route = policy.resolve_category("final_review")
    return AgentRoute(
        target, "codex", route.get("model"), route.get("reasoning_effort"),
        f"builtin:{operation}",
        hashlib.sha256(instructions.encode()).hexdigest(), instructions,
        "read-only" if read_only else "workspace-write",
    )


def require_agent_definition(main_repo_root: pathlib.Path, target_agent: str) -> None:
    operation = _operation(target_agent)
    if operation is None:
        if not re.fullmatch(r"[a-z0-9]+(?:-[a-z0-9]+)*", target_agent):
            raise ValueError(f"invalid target_agent: {target_agent!r}")
        definition = main_repo_root / ".claude" / "agents" / f"{target_agent}.md"
        if not definition.is_file():
            raise ValueError(f"no definition for target agent {target_agent!r}")


def resolve_agent_route(
    main_repo_root: pathlib.Path, target_agent: str,
) -> AgentRoute | None:
    """Prefer local routes while preserving repository read-only constraints."""
    guard_python_api(main_repo_root)
    operation = _operation(target_agent)
    try:
        require_agent_definition(main_repo_root, target_agent)
    except ValueError as exc:
        # Other name errors keep their place, after the route hook.
        if str(exc).startswith("no definition for target agent "):
            raise
    read_only = operation in ("operation.review", "operation.test")
    route = invoke_hook(main_repo_root, "resolve_agent_route", main_repo_root, target_agent)
    if route is not None:
        if not isinstance(route, AgentRoute):
            raise ValueError(f"invalid route for target agent: {target_agent!r}")
    if operation == target_agent:
        return _builtin_route(
            main_repo_root, target_agent, operation,
            read_only=read_only or bool(route and route.sandbox == "read-only"),
        )
    if not re.fullmatch(r"[a-z0-9]+(?:-[a-z0-9]+)*", target_agent):
        raise ValueError(f"invalid target_agent: {target_agent!r}")
    repo_root = pathlib.Path(main_repo_root).resolve()
    definition = repo_root / ".claude" / "agents" / f"{target_agent}.md"
    if route is not None:
        fields = {}
        if not definition.is_file() and operation is None:
            raise ValueError(f"no definition for target agent {target_agent!r}")
        if definition.is_file():
            fields, _ = _agent_definition_fields(definition.read_text(encoding="utf-8"))
        if read_only or _frontmatter_is_read_only(fields.get("disallowedTools")):
            route = replace(route, sandbox="read-only")
        return route
    if not definition.is_file():
        if operation is not None:
            return _builtin_route(main_repo_root, target_agent, operation, read_only=read_only)
        raise ValueError(f"no definition for target agent {target_agent!r}")
    text = definition.read_text(encoding="utf-8")
    fields, instructions = _agent_definition_fields(text)
    backend = fields.get("execution_backend")
    if backend not in {"codex", "claude"}:
        raise ValueError(f"agent {target_agent!r} has no executable backend")
    sandbox = "read-only" if (
        read_only or _frontmatter_is_read_only(fields.get("disallowedTools"))
    ) else None
    model = fields.get("model") if backend == "claude" else None
    effort = fields.get("effort") or None
    if backend == "codex":
        codex_definition = repo_root / ".codex" / "agents" / f"{target_agent}.toml"
        if codex_definition.is_file():
            definition = codex_definition
            text = definition.read_text(encoding="utf-8")
            parsed = tomllib.loads(text)
            if isinstance(parsed.get("developer_instructions"), str):
                if parsed["developer_instructions"].strip():
                    instructions = parsed["developer_instructions"].strip()
            declared_sandbox = parsed.get("sandbox_mode")
            if declared_sandbox is not None:
                if declared_sandbox not in {"read-only", "workspace-write", "danger-full-access"}:
                    raise ValueError(f"agent {target_agent!r} has invalid sandbox_mode")
                # A generated definition may narrow; widening to full access needs the
                # repository's local opt-in (codex_sandbox_default).
                widens = declared_sandbox == "danger-full-access" and local_config(
                    repo_root
                ).get("codex_sandbox_default") != "danger-full-access"
                if sandbox != "read-only" and not widens:
                    sandbox = declared_sandbox
        if sandbox is None:
            sandbox = "workspace-write"
        from tools.mir_executor.policy import (
            _read_json_object,
            load_sub_agent_policy,
            model_routing_lock_path,
        )

        lock_path = model_routing_lock_path(repo_root)
        lock = {}
        if lock_path.is_file():
            try:
                lock = _read_json_object(lock_path)
            except (OSError, ValueError):
                pass
        criteria = lock.get("agent_criteria", {})
        if not isinstance(criteria, dict):
            raise ValueError("model-routing lock `agent_criteria` must be a JSON object")
        agent_criteria = criteria.get(target_agent, {})
        if not isinstance(agent_criteria, dict):
            raise ValueError(
                f"model-routing lock `agent_criteria[{target_agent}]` must be a JSON object"
            )
        category = agent_criteria.get("category", "implementation")
        policy_route = load_sub_agent_policy(repo_root).resolve_category(category)
        model = policy_route["model"]
        effort = effort or policy_route["reasoning_effort"]
    return AgentRoute(
        target_agent, backend, model, effort, definition.relative_to(repo_root).as_posix(),
        hashlib.sha256(text.encode("utf-8")).hexdigest(), instructions, sandbox,
    )


@dataclass(frozen=True)
class ReviewEvidence:
    passed: bool
    reason: str
    content: str
    provider: str = "operation.review"


def _secure_write(path: pathlib.Path, text: str, *, append: bool = False) -> None:
    if path.suffix == ".json":
        text = json.dumps(redact_structured_value(json.loads(text)), ensure_ascii=False) + "\n"
    elif path.suffix == ".jsonl":
        text = "".join(
            json.dumps(redact_structured_value(json.loads(line)), ensure_ascii=False) + "\n"
            for line in text.splitlines()
            if line.strip()
        )
    else:
        text = redact_secret_like_content(text)
    path.parent.mkdir(parents=True, exist_ok=True)
    flags = os.O_WRONLY | os.O_CREAT | (os.O_APPEND if append else os.O_TRUNC)
    flags |= getattr(os, "O_NOFOLLOW", 0)
    fd = os.open(path, flags, 0o600)
    with os.fdopen(fd, "a" if append else "w", encoding="utf-8") as stream:
        if hasattr(os, "fchmod"):
            os.fchmod(stream.fileno(), 0o600)
        stream.write(text)


class _VerificationCleanupError(RuntimeError):
    """Raised when an isolated verification worktree cannot be deregistered."""


def _append_event(events_path: pathlib.Path, event: dict[str, object]) -> None:
    """Append one JSONL event to the dispatch event log."""
    events_path.parent.mkdir(parents=True, exist_ok=True)
    _secure_write(events_path, json.dumps(event, ensure_ascii=False) + "\n", append=True)


def _write_dispatch_status(wt: DispatchWorktree, state: str, **evidence: object) -> None:
    write_status(wt, state, **evidence)
    emit_job_event(wt.main_repo_root, "dispatch_state", {
        "dispatch_id": wt.dispatch_id, "state": state, "evidence": evidence,
    })


def run_dispatch(
    main_repo_root: pathlib.Path,
    dispatch_id: str,
    *,
    brief_text: str = "",
    base_commit: str = "HEAD",
    codex_runner: Callable[[DispatchWorktree, int], CodexAttempt],
    dispatch_events_path: pathlib.Path | None = None,
    max_codex_attempts: int = MAX_CODEX_ATTEMPTS,
    outage_threshold: int = OUTAGE_THRESHOLD,
    prior_consecutive_codex_failures: int = 0,
    worktrees_root: pathlib.Path | None = None,
    artifacts_root: pathlib.Path | None = None,
) -> DispatchOutcome:
    """Run one isolated dispatch, honoring an explicit positive attempt budget."""
    main_repo_root = pathlib.Path(main_repo_root)
    guard_python_api(main_repo_root)
    config = local_config(main_repo_root)
    cap = config.get("max_codex_attempts_cap")
    if cap is not None and max_codex_attempts > cap:
        raise ValueError("max_codex_attempts exceeds local cap")
    invoke_hook(main_repo_root, "validate_brief", brief_text, main_repo_root)
    if max_codex_attempts < 1:
        raise ValueError("max_codex_attempts must be positive")
    with writer_scope(main_repo_root):
        wt = create_dispatch_worktree(
            main_repo_root,
            dispatch_id,
            base_commit=base_commit,
            brief_text=brief_text,
            worktrees_root=worktrees_root,
        )
        emit_job_event(main_repo_root, "dispatch_state", {
            "dispatch_id": dispatch_id, "state": "started", "evidence": {},
        })
        brief_path = wt.path / ".mir-dispatch" / "brief.md"
        if brief_path.exists():
            os.chmod(brief_path, 0o600)
        events_path = dispatch_events_path or (
            artifacts_root / dispatch_id / "dispatch-events.jsonl"
            if artifacts_root is not None
            else wt.path / ".mir-dispatch" / "dispatch-events.jsonl"
        )

        attempts = 0
        attempt_budget = max_codex_attempts
        for attempt in range(1, attempt_budget + 1):
            emit_job_event(main_repo_root, "dispatch_state", {
                "dispatch_id": dispatch_id, "state": "running", "evidence": {"attempt": attempt},
            })
            invoke_hook(main_repo_root, "before_run", wt, attempt)
            started = time.monotonic()
            result = codex_runner(wt, attempt)
            if not getattr(codex_runner, "_mir_provider_hook", False):
                result = after_provider_call(
                    main_repo_root, result, prompt=brief_text, model=result.model_id,
                    reasoning_effort=None, attempt=attempt,
                    elapsed_seconds=time.monotonic() - started,
                )
            invoke_hook(main_repo_root, "after_run", wt, attempt, result)
            attempts = attempt
            if result.exit_code == 0:
                _write_dispatch_status(wt, "codex_completed", attempt=attempt)
                _append_event(
                    events_path,
                    {"kind": "codex_success", "dispatch_id": dispatch_id, "attempt": attempt},
                )
                return DispatchOutcome(
                    "completed",
                    attempt,
                    False,
                    None,
                    wt,
                    result.tokens_used,
                    result.model_id,
                    result.mcp_protocol,
                    result.stdout,
                    result.exit_code,
                    result.stderr,
                )

            _append_event(
                events_path,
                {
                    "kind": "codex_failure",
                    "dispatch_id": dispatch_id,
                    "attempt": attempt,
                    "exit_code": result.exit_code,
                    "error_sig": result.error_sig,
                    "lane_unavailable": result.lane_unavailable,
                    "retryable": result.retryable,
                },
            )
            if result.lane_unavailable:
                _append_event(
                    events_path,
                    {"kind": "lane_unavailable", "dispatch_id": dispatch_id, "attempt": attempt},
                )
                _write_dispatch_status(wt, "blocked", reason="lane-unavailable", attempt=attempt)
                return DispatchOutcome(
                    "blocked",
                    attempt,
                    False,
                    "lane-unavailable",
                    wt,
                    result.tokens_used,
                    result.model_id,
                    result.mcp_protocol,
                    result.stdout,
                    result.exit_code,
                    result.stderr,
                )
            if not result.retryable:
                reason = result.blocked_reason or "non-retryable"
                _append_event(
                    events_path,
                    {
                        "kind": "non_retryable_blocker",
                        "dispatch_id": dispatch_id,
                        "attempt": attempt,
                        "reason": reason,
                    },
                )
                _write_dispatch_status(wt, "blocked", reason=reason, attempt=attempt)
                return DispatchOutcome(
                    "blocked",
                    attempt,
                    False,
                    reason,
                    wt,
                    result.tokens_used,
                    result.model_id,
                    result.mcp_protocol,
                    result.stdout,
                    result.exit_code,
                    result.stderr,
                )
        _write_dispatch_status(wt, "codex_failed", attempts=attempts)

        consecutive = prior_consecutive_codex_failures + 1
        if consecutive >= outage_threshold:
            _append_event(
                events_path,
                {
                    "kind": "codex_outage_halt",
                    "dispatch_id": dispatch_id,
                    "consecutive_failures": consecutive,
                    "threshold": outage_threshold,
                },
            )
            _write_dispatch_status(wt, "blocked", reason="codex-outage")
            return DispatchOutcome(
                "blocked",
                attempts,
                False,
                "codex-outage",
                wt,
                result.tokens_used,
                result.model_id,
                result.mcp_protocol,
                result.stdout,
                result.exit_code,
                result.stderr,
            )

        _append_event(
            events_path,
            {"kind": "retry_exhausted", "dispatch_id": dispatch_id, "attempts": attempts},
        )
        _write_dispatch_status(wt, "blocked", reason="retry-exhausted")
        return DispatchOutcome(
            "blocked",
            attempts,
            False,
            "retry-exhausted",
            wt,
            result.tokens_used,
            result.model_id,
            result.mcp_protocol,
            result.stdout,
            result.exit_code,
            result.stderr,
        )


def _last_json_line(path: pathlib.Path) -> dict[str, object]:
    """Read the last parseable JSON object from a JSONL file."""
    if not path.exists():
        return {}
    for line in reversed(path.read_text(encoding="utf-8").splitlines()):
        if not line.strip():
            continue
        try:
            data = json.loads(line)
        except (json.JSONDecodeError, ValueError):
            continue
        if isinstance(data, dict):
            return data
    return {}


def _error_sig_from_text(text: str) -> str:
    """Return the 12-char error signature shape used by the codex shim."""
    if not text:
        return ""
    tail = "\n".join(text.splitlines()[-20:])
    return hashlib.sha256(tail.encode("utf-8")).hexdigest()[:12]


def persist_dispatch_artifacts(
    wt: DispatchWorktree,
    main_repo_root: pathlib.Path,
    artifacts_root: pathlib.Path | None = None,
) -> pathlib.Path:
    """Copy durable per-dispatch artifacts into the main repository state."""
    artifact_dir = (
        artifacts_root or pathlib.Path(main_repo_root) / "tasks" / "dispatch"
    ) / wt.dispatch_id
    artifact_dir.mkdir(parents=True, exist_ok=True)
    dispatch_dir = wt.path / ".mir-dispatch"
    nofollow = getattr(os, "O_NOFOLLOW", 0)
    try:
        directory_fd = os.open(dispatch_dir, os.O_RDONLY | os.O_DIRECTORY | nofollow)
    except FileNotFoundError:
        return artifact_dir
    try:
        for filename in (
            "reviewer.json",
            "brief.md",
            "status.json",
            "result.json",
            "events.jsonl",
            "dispatch-events.jsonl",
        ):
            try:
                fd = os.open(filename, os.O_RDONLY | nofollow, dir_fd=directory_fd)
            except FileNotFoundError:
                continue
            with os.fdopen(fd, "r", encoding="utf-8") as stream:
                _secure_write(artifact_dir / filename, stream.read())
    finally:
        os.close(directory_fd)
    return artifact_dir


def _run_guarded(
    command: list[str],
    cwd: pathlib.Path,
    env: dict[str, str],
    timeout_seconds: int | None,
) -> subprocess.CompletedProcess[str]:
    """Run a guarded headless subprocess with closed stdin and captured output."""
    return subprocess.run(
        command,
        cwd=str(cwd),
        env=env,
        capture_output=True,
        text=True,
        timeout=timeout_seconds,
        stdin=subprocess.DEVNULL,
    )


def _provider_runner(
    main_repo_root: pathlib.Path,
    runner: Callable[[DispatchWorktree, int], CodexAttempt],
    *,
    prompt: str,
    model: str | None,
    reasoning_effort: str | None,
    read_only: bool,
    review: bool = False,
) -> Callable[[DispatchWorktree, int], CodexAttempt]:
    """Cover direct runner calls without repeating the hook in run_dispatch."""
    def wrapped(wt: DispatchWorktree, attempt: int) -> CodexAttempt:
        guard_python_api(main_repo_root)
        with nullcontext() if read_only else writer_scope(main_repo_root):
            started = time.monotonic()
            result = runner(wt, attempt)
            result = after_provider_call(
                main_repo_root, result, prompt=prompt, model=model,
                reasoning_effort=reasoning_effort, attempt=attempt,
                elapsed_seconds=time.monotonic() - started,
            )

            if review:
                if result.exit_code:
                    reason = (
                        "reviewer-timeout" if result.exit_code == 124 else "reviewer-unavailable"
                    )
                    result = replace(result, blocked_reason=reason)
                verdict = _review_evidence(result)
                if not verdict.passed:
                    return replace(result, exit_code=result.exit_code or 1, retryable=False,
                                   blocked_reason=verdict.reason)
            return result

    wrapped._mir_provider_hook = True
    return wrapped


def build_codex_mcp_runner(
    main_repo_root: pathlib.Path,
    prompt: str,
    *,
    timeout_seconds: int | None = None,
    model: str | None = None,
    reasoning_effort: str | None = None,
    stall_timeout: float | None = None,
    client_factory: Callable[..., CodexMcpClient] = CodexMcpClient,
    agent_route: AgentRoute | None = None,
) -> Callable[[DispatchWorktree, int], CodexAttempt]:
    """Build an app-server-backed Codex runner without ``codex exec`` argv."""
    validate_timeout(main_repo_root, timeout_seconds)
    validate_timeout(main_repo_root, stall_timeout)
    review = _operation(getattr(agent_route, "target_agent", "")) == "operation.review"
    sandbox = (
        agent_route.sandbox
        if agent_route and agent_route.sandbox
        else local_config(main_repo_root).get("codex_sandbox_default", "workspace-write")
    )
    instructions = agent_route.base_instructions if agent_route else _MCP_DISPATCH_BASE_INSTRUCTIONS
    if review:
        sandbox = "read-only"
        instructions = _MCP_REVIEW_BASE_INSTRUCTIONS
    if sandbox not in {"workspace-write", "read-only", "danger-full-access"}:
        raise ValueError("invalid codex_sandbox_default")
    config: dict[str, object] = {"project_doc_max_bytes": 0}
    if reasoning_effort is not None:
        config["model_reasoning_effort"] = reasoning_effort

    def _runner(wt: DispatchWorktree, attempt: int) -> CodexAttempt:
        _ = attempt
        env = dispatch_env(main_repo_root, session_id=wt.dispatch_id)
        events_file = wt.path / ".mir-dispatch" / "events.jsonl"
        events_file.parent.mkdir(parents=True, exist_ok=True)
        env["CODEX_EVENTS_FILE"] = str(events_file)
        started_at = time.monotonic()
        thread_id: str | None = None

        def append_progress(method: str, _params: object) -> None:
            _append_event(
                events_file,
                {
                    "transport": "app-server",
                    "event": "progress",
                    "duration_s": time.monotonic() - started_at,
                    "method": method,
                },
            )

        try:
            try:
                client = client_factory(env=env, call_timeout=timeout_seconds)
                client.__enter__()
            except Exception as exc:
                stderr = str(exc)
                error_sig = _error_sig_from_text(stderr)
                lane_unavailable = isinstance(exc, (FileNotFoundError, PermissionError))
                exit_code = 124 if isinstance(exc, CodexMcpTimeoutError) else 1
                _append_event(
                    events_file,
                    {
                        "exit_code": exit_code,
                        "duration_s": time.monotonic() - started_at,
                        "error_sig": error_sig,
                        "transport": "app-server",
                        "lane_unavailable": lane_unavailable,
                    },
                )
                return CodexAttempt(
                    exit_code=exit_code,
                    stderr=stderr,
                    error_sig=error_sig,
                    lane_unavailable=lane_unavailable,
                    retryable=not lane_unavailable,
                )
            try:
                call_kwargs: dict[str, object] = {
                    "prompt": prompt,
                    "cwd": str(wt.path),
                    "sandbox": sandbox,
                    "approval_policy": "never",
                    "base_instructions": instructions,
                    "config": config,
                    "timeout": timeout_seconds,
                    "progress_callback": append_progress,
                }
                if model is not None:
                    call_kwargs["model"] = model
                if stall_timeout is not None:
                    call_kwargs["stall_timeout"] = stall_timeout
                result = client.call_codex(**call_kwargs)  # type: ignore[arg-type]
            finally:
                client.__exit__(None, None, None)
            thread_id = result.thread_id
            duration_s = time.monotonic() - started_at
            _append_event(
                events_file,
                {
                    "exit_code": 0,
                    "duration_s": duration_s,
                    "error_sig": "",
                    "transport": "app-server",
                    "threadId": thread_id,
                    "lane_unavailable": False,
                },
            )
            return CodexAttempt(
                exit_code=0,
                stdout=result.content_text,
                tokens_used=_mcp_tokens({"usage": result.token_usage} if result.token_usage
                                        else result.raw_result),
                model_id=result.model_id or result.raw_result.get("model", model),
                mcp_protocol="app-server",
                tool_version=result.tool_version or result.raw_result.get("tool_version"),
            )
        except CodexMcpTimeoutError as exc:
            stderr = str(exc)
            exit_code = 124
            lane_unavailable = False
        except (CodexMcpError, FileNotFoundError, OSError) as exc:
            stderr = str(exc)
            exit_code = 1
            lane_unavailable = isinstance(exc, (FileNotFoundError, PermissionError))

        duration_s = time.monotonic() - started_at
        error_sig = _error_sig_from_text(stderr)
        _append_event(
            events_file,
            {
                "exit_code": exit_code,
                "duration_s": duration_s,
                "error_sig": error_sig,
                "transport": "app-server",
                "threadId": thread_id,
                "lane_unavailable": lane_unavailable,
            },
        )
        return CodexAttempt(
            exit_code=exit_code,
            stderr=stderr,
            error_sig=error_sig,
            lane_unavailable=lane_unavailable,
            retryable=not lane_unavailable,
        )

    return _provider_runner(
        main_repo_root, _runner, prompt=prompt, model=model,
        reasoning_effort=reasoning_effort, read_only=sandbox == "read-only", review=review,
    )


_CLAUDE_DISPATCH_PROMPT = (
    "Read the task brief at .mir-dispatch/brief.md and implement it fully "
    "in this worktree. Do not edit tasks/plan.md."
)

_MCP_DISPATCH_BASE_INSTRUCTIONS = (
    "Implement the requested change in an isolated git worktree for the Mir "
    "harness. Read .mir-dispatch/brief.md and implement the task fully. Rules: modify "
    "only files inside this worktree, never edit tasks/plan.md, follow existing code "
    "style and structure, keep changes minimal and scoped to the brief, when tests are "
    "specified make them pass. Report a concise summary of what you changed."
)


def _run_claude_adapter(
    main_repo_root: pathlib.Path,
    wt: DispatchWorktree,
    *,
    timeout_seconds: int | None,
    agent_route: AgentRoute | None = None,
    model: str | None = None,
    reasoning_effort: str | None = None,
) -> CodexAttempt:
    """Run headless ``claude -p`` in a dispatch worktree."""
    env = dispatch_env(main_repo_root, session_id=wt.dispatch_id)
    env["CLAUDE_PROJECT_DIR"] = str(wt.path)
    claude_bin = os.environ.get("CLAUDE_BIN", "claude")
    command = [claude_bin]
    if agent_route is not None:
        command.extend(("--agent", agent_route.target_agent))
    if model is not None:
        command.extend(("--model", model))
    if reasoning_effort is not None:
        command.extend(("--effort", reasoning_effort))
    command.extend(("-p", _CLAUDE_DISPATCH_PROMPT))
    try:
        completed = _run_guarded(command, wt.path, env, timeout_seconds)
    except subprocess.TimeoutExpired as exc:
        stdout = exc.stdout if isinstance(exc.stdout, str) else ""
        stderr = exc.stderr if isinstance(exc.stderr, str) else str(exc)
        return CodexAttempt(exit_code=124, stdout=stdout, stderr=stderr)

    return CodexAttempt(
        exit_code=completed.returncode,
        stdout=completed.stdout,
        stderr=completed.stderr,
    )


def build_claude_runner(
    main_repo_root: pathlib.Path,
    *,
    timeout_seconds: int | None = None,
    agent_route: AgentRoute | None = None,
    model: str | None = None,
    reasoning_effort: str | None = None,
) -> Callable[[DispatchWorktree, int], CodexAttempt]:
    """Build the primary headless ``claude -p`` dispatch runner."""
    if agent_route and _operation(agent_route.target_agent):
        raise ValueError("dispatch operation requires Codex")
    validate_timeout(main_repo_root, timeout_seconds)

    def _runner(wt: DispatchWorktree, attempt: int) -> CodexAttempt:
        _ = attempt
        return _run_claude_adapter(
            main_repo_root,
            wt,
            timeout_seconds=timeout_seconds,
            agent_route=agent_route,
            model=model,
            reasoning_effort=reasoning_effort,
        )

    return _provider_runner(
        main_repo_root, _runner, prompt=_CLAUDE_DISPATCH_PROMPT, model=model,
        reasoning_effort=reasoning_effort,
        read_only=bool(agent_route and agent_route.sandbox == "read-only"),
    )


def _git(
    repo_root: pathlib.Path,
    args: list[str],
    *,
    check: bool = True,
) -> subprocess.CompletedProcess[str]:
    """Run git with list arguments and captured text output."""
    return subprocess.run(
        ["git", "-C", str(repo_root), *args],
        check=check,
        capture_output=True,
        text=True,
    )


def _path_allowed(path: str, allowlist: list[str]) -> bool:
    """Return True when a repository path is covered by the declared allowlist."""
    for allowed in allowlist:
        prefix = allowed.rstrip("/")
        if path == allowed or path.startswith(prefix + "/") or fnmatch.fnmatchcase(path, allowed):
            return True
    return False


def _resolve_harness_self_modify(main_repo_root: pathlib.Path) -> bool:
    """Return True iff the dispatch repo declares repository_type == 'meta_harness'.

    Reads the per-repo self-identifying profile. Fail-closed: any missing/unreadable/
    malformed profile, or a non-meta type, yields False (DENY).
    """
    import tomllib

    try:
        profile_path = pathlib.Path(main_repo_root) / ".mir" / "repo-profile.toml"
        with profile_path.open("rb") as fh:
            data = tomllib.load(fh)
        return data.get("repo", {}).get("repository_type") == "meta_harness"
    except Exception:  # noqa: BLE001
        return False


@contextmanager
def _verifier_env(repo_root: pathlib.Path):
    """Optionally isolate one verifier's home, cache and inherited environment."""
    config = local_config(repo_root)
    mode = config.get("verifier_env", "inherit")
    if mode == "inherit":
        yield dispatch_env(repo_root, filter_credentials=True)
        return
    if mode != "isolated":
        raise ValueError('verifier_env must be "inherit" or "isolated"')
    keys = {"PATH", "LANG", "TMPDIR", *config.get("child_env_extra_keys", [])}
    env = {key: value for key, value in os.environ.items()
           if key in keys or key.startswith("LC_")}
    with tempfile.TemporaryDirectory(prefix="mir-verifier-") as home:
        cache = pathlib.Path(home) / "uv-cache"
        cache.mkdir()
        env["HOME"] = home
        env["UV_CACHE_DIR"] = str(cache)
        yield env


def _profile_secret_paths(repo_root: pathlib.Path) -> list[str]:
    """Return `[boundaries].secrets` from the repository profile, if declared."""
    try:
        with (repo_root / ".mir" / "repo-profile.toml").open("rb") as handle:
            patterns = tomllib.load(handle).get("boundaries", {}).get("secrets", [])
    except (OSError, tomllib.TOMLDecodeError):
        return []
    return [p for p in patterns if isinstance(p, str)] if isinstance(patterns, list) else []


def _is_secret_path(path: str, patterns: list[str]) -> bool:
    """A slash-free pattern names a file at any depth, like `.gitignore`."""
    for pattern in patterns:
        if "/" not in pattern:
            if any(fnmatch.fnmatchcase(part, pattern) for part in path.split("/")):
                return True
        elif fnmatch.fnmatchcase(path, pattern):
            return True
    return False


def evaluate_merge_gate(
    wt: DispatchWorktree,
    *,
    allowlist: list[str],
    verification_commands: list[str],
    verify_timeout: int | None = None,
    allow_harness_self_modify: bool = False,
    expect_changes: bool = True,
    source_commit: str | None = None,
) -> MergeGate:
    """Evaluate the deterministic ADR-60 P2 merge gate for one dispatch."""
    validate_timeout(wt.main_repo_root, verify_timeout)
    if source_commit is None:
        source_commit = _git(wt.path, ["rev-parse", "HEAD"]).stdout.strip()
    changed_text = _git(
        wt.path,
        ["diff", "--no-renames", "--name-only", "-z", wt.base_commit, source_commit],
    ).stdout
    changed = [path for path in changed_text.split("\0") if path]

    if expect_changes and not changed:
        return MergeGate(False, "empty-diff fail-closed", [])

    for path in changed:
        if _is_denied_harness_path(
            path,
            allow_harness_self_modify=allow_harness_self_modify,
        ):
            return MergeGate(False, f"denied-harness:{path}; changed={changed}", changed)

    secrets = _profile_secret_paths(wt.main_repo_root)
    for path in changed:
        if _is_secret_path(path, secrets):
            return MergeGate(False, f"secret-path:{path}", changed)

    for path in changed:
        if not _path_allowed(path, allowlist):
            return MergeGate(False, f"out-of-allowlist:{path}", changed)

    if not verification_commands:
        return MergeGate(False, "no-verification-commands (fail-closed)", changed)

    verifiers = local_config(wt.main_repo_root).get("verifiers", {})
    unknown = sorted(set(verification_commands) - set(verifiers))
    if unknown:
        return MergeGate(False, "unknown-verifier:" + ",".join(unknown), changed)
    for verifier_id in verification_commands:
        argv = verifiers[verifier_id]
        if (
            not isinstance(argv, list)
            or not argv
            or any(not isinstance(v, str) or not v for v in argv)
        ):
            return MergeGate(False, f"invalid-verifier:{verifier_id}", changed)
    if _dispatch_nonruntime_status(wt.path):
        return MergeGate(False, "dispatch-dirty", changed)
    try:
        with _isolated_verification_worktree(wt, source_commit) as verification_root:
            for cmd in verification_commands:
                try:
                    with _verifier_env(wt.main_repo_root) as env:
                        completed = subprocess.run(
                            verifiers[cmd],
                            cwd=str(verification_root),
                            env=env,
                            capture_output=True,
                            text=True,
                            stdin=subprocess.DEVNULL,
                            timeout=verify_timeout,
                        )
                except subprocess.TimeoutExpired:
                    return MergeGate(False, "verification-timeout", changed)
                if completed.returncode != 0:
                    return MergeGate(False, f"verification-failed:{cmd}", changed)
    except _VerificationCleanupError:
        return MergeGate(False, "verification-cleanup-failed", changed)
    if _dispatch_nonruntime_status(wt.path):
        return MergeGate(False, "dispatch-dirty", changed)

    return MergeGate(True, "approved", changed)


def _commit_worktree_if_needed(wt: DispatchWorktree) -> None:
    """Commit staged dispatch changes while excluding internal dispatch artifacts."""
    _git(wt.path, ["add", "-A"])
    _git(wt.path, ["reset", "--", ".mir-dispatch"], check=False)
    staged = _git(wt.path, ["diff", "--cached", "--quiet"], check=False)
    if staged.returncode == 1:
        _git(wt.path, ["commit", "-m", f"mir-dispatch {wt.dispatch_id}"])


def _dispatch_nonruntime_status(worktree_root: pathlib.Path) -> str:
    return _git(
        worktree_root,
        [
            "status",
            "--porcelain=v2",
            "-z",
            "--untracked-files=all",
            "--",
            ".",
            ":(exclude).mir-dispatch",
            ":(exclude).mir-dispatch/**",
        ],
    ).stdout


@contextmanager
def _isolated_verification_worktree(
    wt: DispatchWorktree,
    source_commit: str,
) -> Iterator[pathlib.Path]:
    temp_base = pathlib.Path(tempfile.mkdtemp(prefix="mir-verify-"))
    verification_root = temp_base / "worktree"
    added = False
    try:
        _git(
            wt.main_repo_root,
            ["worktree", "add", "--detach", str(verification_root), source_commit],
        )
        added = True
        profile = wt.path / ".mir" / "repo-profile.toml"
        if profile.is_file():
            target = verification_root / ".mir" / "repo-profile.toml"
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(profile, target)
        yield verification_root
    finally:
        if not added:
            shutil.rmtree(temp_base, ignore_errors=True)
        else:
            try:
                remove = _git(
                    wt.main_repo_root,
                    ["worktree", "remove", "--force", str(verification_root)],
                    check=False,
                )
            except OSError:
                remove = None
            if remove is None or remove.returncode != 0:
                try:
                    _git(wt.main_repo_root, ["worktree", "prune"], check=False)
                except OSError:
                    pass
                if not verification_root.exists():
                    shutil.rmtree(temp_base, ignore_errors=True)
                raise _VerificationCleanupError("verification-cleanup-failed")
            shutil.rmtree(temp_base, ignore_errors=True)


def _head_tracks_path(repo_root: pathlib.Path, path: str) -> bool:
    result = _git(
        repo_root,
        ["--literal-pathspecs", "ls-tree", "-z", "--name-only", "HEAD", "--", path],
    )
    return bool(result.stdout)


def _head_absent_path_collision(repo_root: pathlib.Path, path: str) -> bool:
    if _head_tracks_path(repo_root, path):
        return False

    candidate = repo_root / pathlib.PurePosixPath(path)
    if os.path.lexists(candidate):
        return True

    current = repo_root
    for part in pathlib.PurePosixPath(path).parts[:-1]:
        current /= part
        if os.path.lexists(current) and (current.is_symlink() or not current.is_dir()):
            return True
    return False


def _target_status(repo_root: pathlib.Path, paths: list[str]) -> str:
    if not paths:
        return ""
    return _git(
        repo_root,
        [
            "--literal-pathspecs",
            "status",
            "--porcelain=v2",
            "-z",
            "--untracked-files=all",
            "--ignored=matching",
            "--",
            *paths,
        ],
    ).stdout


def _targets_dirty(repo_root: pathlib.Path, paths: list[str]) -> bool:
    return any(_head_absent_path_collision(repo_root, path) for path in paths) or bool(
        _target_status(repo_root, paths)
    )


def _rollback_targets(
    repo_root: pathlib.Path,
    paths: list[str],
    tracked_at_head: set[str],
) -> list[str]:
    failures: list[str] = []
    for path in paths:
        reset = _git(
            repo_root,
            ["--literal-pathspecs", "reset", "--", path],
            check=False,
        )
        if reset.returncode != 0:
            failures.append(f"reset:{path}")
        if path in tracked_at_head:
            restored = _git(
                repo_root,
                [
                    "--literal-pathspecs",
                    "restore",
                    "--source=HEAD",
                    "--staged",
                    "--worktree",
                    "--",
                    path,
                ],
                check=False,
            )
            if restored.returncode != 0:
                failures.append(f"restore:{path}")
        else:
            cleaned = _git(
                repo_root,
                ["--literal-pathspecs", "clean", "-fdx", "--", path],
                check=False,
            )
            if cleaned.returncode != 0:
                failures.append(f"clean:{path}")
    try:
        if _targets_dirty(repo_root, paths):
            failures.append("target-residue")
    except Exception as exc:  # noqa: BLE001
        failures.append(f"status:{exc}")
    return failures


@contextmanager
def _finalize_lock(
    main_repo_root: pathlib.Path,
    timeout: int,
) -> Iterator[bool]:
    """Acquire the per-repository finalize lock within a bounded wait."""
    lock_path = pathlib.Path(main_repo_root) / ".mir" / "dispatch-finalize.lock"
    lock_path.parent.mkdir(parents=True, exist_ok=True)
    if _fcntl is None:
        yield True
        return

    acquired = False
    deadline = time.monotonic() + max(timeout, 0)
    with lock_path.open("a+") as lock_file:
        while True:
            try:
                _fcntl.flock(
                    lock_file.fileno(),
                    _fcntl.LOCK_EX | _fcntl.LOCK_NB,
                )
                acquired = True
                break
            except BlockingIOError:
                remaining = deadline - time.monotonic()
                if remaining <= 0:
                    break
                time.sleep(min(0.05, remaining))
        try:
            yield acquired
        finally:
            if acquired:
                _fcntl.flock(lock_file.fileno(), _fcntl.LOCK_UN)


def finalize_dispatch(
    wt: DispatchWorktree,
    main_repo_root: pathlib.Path,
    outcome: DispatchOutcome,
    *,
    allowlist: list[str],
    verification_commands: list[str],
    verify_timeout: int | None = None,
    finalize_lock_timeout: int = DEFAULT_FINALIZE_LOCK_TIMEOUT,
    expect_changes: bool = True,
    allow_harness_self_modify: bool = False,
    artifacts_root: pathlib.Path | None = None,
    reviewer: Callable[[DispatchWorktree, list[str]], ReviewEvidence] | None = None,
    require_review: bool | None = None,
) -> FinalizeResult:
    """Gate and finalize a dispatch fail-closed.

    A ``merged`` result means allowlisted changes were checked out and staged in
    the main working tree; the control-plane main must commit them afterward.
    """
    main_repo_root = pathlib.Path(main_repo_root)
    guard_python_api(main_repo_root)
    validate_timeout(main_repo_root, verify_timeout)
    if "timeout_seconds_range" in local_config(main_repo_root):
        validate_timeout(main_repo_root, finalize_lock_timeout)
    with writer_scope(main_repo_root):
        allow_harness = allow_harness_self_modify or _resolve_harness_self_modify(main_repo_root)
        if outcome.status != "completed":
            persist_dispatch_artifacts(wt, main_repo_root, artifacts_root)
            return FinalizeResult(
                "preserved",
                outcome.blocked_reason or "failed",
                [],
            )

        try:
            _commit_worktree_if_needed(wt)
            source_commit = _git(wt.path, ["rev-parse", "HEAD"]).stdout.strip()
            gate = evaluate_merge_gate(
                wt,
                allowlist=allowlist,
                verification_commands=verification_commands,
                verify_timeout=verify_timeout,
                allow_harness_self_modify=allow_harness,
                expect_changes=expect_changes,
                source_commit=source_commit,
            )
            if not gate.approved:
                persist_dispatch_artifacts(wt, main_repo_root, artifacts_root)
                return FinalizeResult("blocked", gate.reason, [])

            needs_review = (
                local_config(main_repo_root).get("require_review", False)
                if require_review is None
                else require_review
            )
            if needs_review and reviewer is None:
                persist_dispatch_artifacts(wt, main_repo_root, artifacts_root)
                return FinalizeResult("blocked", "reviewer-missing", [])
            if reviewer is not None:
                evidence = reviewer(wt, gate.changed_files)
                _secure_write(
                    wt.path / ".mir-dispatch" / "reviewer.json", json.dumps(asdict(evidence))
                )
                if not evidence.passed:
                    persist_dispatch_artifacts(wt, main_repo_root, artifacts_root)
                    return FinalizeResult("blocked", evidence.reason, [])
            with _finalize_lock(main_repo_root, finalize_lock_timeout) as lock_acquired:
                if not lock_acquired:
                    persist_dispatch_artifacts(wt, main_repo_root, artifacts_root)
                    return FinalizeResult("blocked", "finalize-lock-timeout", [])

                try:
                    main_head = _git(main_repo_root, ["rev-parse", "HEAD"]).stdout.strip()
                    if main_head != wt.base_commit:
                        persist_dispatch_artifacts(wt, main_repo_root, artifacts_root)
                        return FinalizeResult("blocked", "main-moved", [])

                    current_dispatch_head = _git(
                        wt.path,
                        ["rev-parse", "HEAD"],
                    ).stdout.strip()
                    if current_dispatch_head != source_commit:
                        persist_dispatch_artifacts(wt, main_repo_root, artifacts_root)
                        return FinalizeResult("blocked", "dispatch-moved", [])

                    if _dispatch_nonruntime_status(wt.path):
                        persist_dispatch_artifacts(wt, main_repo_root, artifacts_root)
                        return FinalizeResult("blocked", "dispatch-dirty", [])

                    if not gate.changed_files:
                        try:
                            persist_dispatch_artifacts(wt, main_repo_root, artifacts_root)
                            cleanup_worktree(wt)
                        except Exception as exc:  # noqa: BLE001
                            return FinalizeResult(
                                "reviewed-but-cleanup-failed", f"post-review-error:{exc}", []
                            )
                        return FinalizeResult("reviewed", "approved", [])

                    if _targets_dirty(main_repo_root, gate.changed_files):
                        persist_dispatch_artifacts(wt, main_repo_root, artifacts_root)
                        return FinalizeResult("blocked", "main-dirty", [])

                    tracked_at_head = {
                        path for path in gate.changed_files
                        if _head_tracks_path(main_repo_root, path)
                    }
                    try:
                        merge_outcome = merge_result(
                            wt,
                            source_commit=source_commit,
                            approved_files=gate.changed_files,
                            allow_harness_self_modify=allow_harness,
                        )
                    except Exception as exc:  # noqa: BLE001
                        rollback_failures = _rollback_targets(
                            main_repo_root,
                            gate.changed_files,
                            tracked_at_head,
                        )
                        try:
                            persist_dispatch_artifacts(wt, main_repo_root, artifacts_root)
                        except Exception:  # noqa: BLE001
                            pass
                        if rollback_failures:
                            return FinalizeResult(
                                "blocked",
                                f"rollback-failed:merge-error:{exc}; failures={rollback_failures}",
                                [],
                            )
                        return FinalizeResult("blocked", f"merge-error:{exc}", [])

                    try:
                        persist_dispatch_artifacts(wt, main_repo_root, artifacts_root)
                        cleanup_worktree(wt)
                    except Exception as exc:  # noqa: BLE001
                        return FinalizeResult(
                            "merged-but-cleanup-failed",
                            f"post-merge-error:{exc}",
                            merge_outcome.merged_files,
                        )
                    return FinalizeResult("merged", "approved", merge_outcome.merged_files)
                except Exception as exc:  # noqa: BLE001
                    try:
                        persist_dispatch_artifacts(wt, main_repo_root, artifacts_root)
                    except Exception:  # noqa: BLE001
                        pass
                    return FinalizeResult("blocked", f"error:{exc}", [])
        except Exception as exc:  # noqa: BLE001
            try:
                persist_dispatch_artifacts(wt, main_repo_root, artifacts_root)
            except Exception:  # noqa: BLE001
                pass
            return FinalizeResult("blocked", f"error:{exc}", [])


def count_consecutive_codex_failures(
    jobs_db_path: pathlib.Path,
    *,
    change_id_prefix: str = "",
) -> int:
    """Count newest-leading failed jobs, optionally scoped by change-id prefix."""
    registry = JobRegistry(pathlib.Path(jobs_db_path))
    try:
        jobs = registry.list_jobs()
        if change_id_prefix:
            jobs = [job for job in jobs if job.change_id.startswith(change_id_prefix)]

        count = 0
        for job in jobs:
            if job.status != "failed":
                break
            dispatch_status = _diagnostic_token(job.stderr, "dispatch_status")
            if dispatch_status == "completed":
                break
            count += 1
        return count
    finally:
        registry.close()


def _diagnostic_token(payload: str | None, key: str) -> str | None:
    prefix = f"{key}="
    for token in (payload or "").split():
        if token.startswith(prefix):
            return token.removeprefix(prefix)
    return None


def _mcp_tokens(raw_result: dict[str, object]) -> tuple[tuple[str, int], ...]:
    usage = raw_result.get("usage")
    if isinstance(usage, dict):
        usage = usage.get("last", usage.get("total", usage))
    source = usage if isinstance(usage, dict) else raw_result
    aliases = {
        "input_tokens": ("input_tokens", "inputTokens", "prompt_tokens"),
        "output_tokens": ("output_tokens", "outputTokens", "completion_tokens"),
        "total_tokens": ("total_tokens", "totalTokens"),
    }
    tokens: list[tuple[str, int]] = []
    for target, names in aliases.items():
        for name in names:
            value = source.get(name)
            if isinstance(value, int) and not isinstance(value, bool) and value >= 0:
                tokens.append((target, value))
                break
    return tuple(tokens)


_MCP_REVIEW_BASE_INSTRUCTIONS = (
    "Perform an independent review in a separate read-only Mir session. Read "
    ".mir-dispatch/brief.md and inspect the current git diff. Check correctness, scope, "
    "security, tests, and regressions. Return only strict JSON with keys verdict "
    "('pass' or 'fail'), reason (string), and findings (array of strings)."
)


_OPERATION_INSTRUCTIONS = {
    "operation.review": _MCP_REVIEW_BASE_INSTRUCTIONS,
    "operation.implement": _MCP_DISPATCH_BASE_INSTRUCTIONS,
    "operation.plan": "Read .mir-dispatch/brief.md and plan the requested work within its scope.",
    "operation.test": "Read .mir-dispatch/brief.md and report test results without editing files.",
}


def build_codex_review_runner(
    main_repo_root: pathlib.Path,
    *,
    timeout_seconds: int | None = None,
    client_factory: Callable[..., CodexMcpClient] = CodexMcpClient,
) -> Callable[[DispatchWorktree, list[str]], ReviewEvidence]:
    """Build an optional independent read-only reviewer."""
    validate_timeout(main_repo_root, timeout_seconds)

    def review(wt: DispatchWorktree, changed_files: list[str]) -> ReviewEvidence:
        guard_python_api(main_repo_root)
        env = dispatch_env(main_repo_root, session_id=f"{wt.dispatch_id}-review")
        prompt = (
            "Review the completed delegated change. Read .mir-dispatch/brief.md and run "
            "read-only inspection commands as needed. Changed files: "
            f"{json.dumps(changed_files)}"
        )
        started = time.monotonic()
        raw_result = None
        try:
            with client_factory(env=env, call_timeout=timeout_seconds) as client:
                result = client.call_codex(
                    prompt=prompt,
                    cwd=str(wt.path),
                    sandbox="read-only",
                    approval_policy="never",
                    base_instructions=_MCP_REVIEW_BASE_INSTRUCTIONS,
                    timeout=timeout_seconds,
                )
            raw_result = result
            mapped = CodexAttempt(0, stdout=result.content_text)
        except CodexMcpTimeoutError as exc:
            mapped = CodexAttempt(124, stderr=str(exc), blocked_reason="reviewer-timeout")
        except (CodexMcpError, FileNotFoundError, OSError) as exc:
            mapped = CodexAttempt(1, stderr=str(exc), blocked_reason="reviewer-unavailable")
        mapped = after_provider_call(
            main_repo_root, mapped, prompt=prompt, model=None, reasoning_effort=None,
            attempt=1, elapsed_seconds=time.monotonic() - started, raw_result=raw_result,
        )
        return _review_evidence(mapped)

    return review


def _review_evidence(mapped: CodexAttempt) -> ReviewEvidence:
    if mapped.exit_code != 0:
        return ReviewEvidence(
            False, mapped.blocked_reason or "reviewer-provider-failed",
            mapped.stdout or mapped.stderr,
        )
    try:
        payload = json.loads(mapped.stdout)
    except json.JSONDecodeError:
        return ReviewEvidence(False, "reviewer-malformed", mapped.stdout)
    if (
        not isinstance(payload, dict)
        or set(payload) != {"verdict", "reason", "findings"}
        or payload.get("verdict") not in ("pass", "fail")
        or not isinstance(payload.get("reason"), str)
        or not isinstance(payload.get("findings"), list)
        or any(not isinstance(item, str) for item in payload["findings"])
    ):
        return ReviewEvidence(False, "reviewer-malformed", mapped.stdout)
    passed = payload["verdict"] == "pass" and not payload["findings"]
    reason = payload["reason"] or ("approved" if passed else "reviewer-rejected")
    return ReviewEvidence(passed, reason, mapped.stdout)
