"""Dispatch repositories and saved dispatch jobs."""

from __future__ import annotations

import hashlib
import json
import pathlib
import shlex
import subprocess

from tools.mir_executor import cli
from tools.mir_executor import policy as policy_module
from tools.mir_executor.dispatch import DispatchOutcome
from tools.mir_executor.jobs import JobRecord, JobRegistry
from tools.mir_executor.worktree import cleanup_worktree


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
    (repo / "config").mkdir()
    commands = [
        "true",
        "false",
        "sh -c 'exit 5'",
        "sleep 30",
        "sh -c 'test ! -e pkg/local.cache && touch pkg/verify.tmp'",
    ]
    (repo / "config/mir-executor.local.json").write_text(
        json.dumps({"verifiers": {cmd: shlex.split(cmd) for cmd in commands}})
    )
    _write_sub_agent_policy(repo, "user_command_priority")
    return repo


def _cleanup(outcome: DispatchOutcome) -> None:
    """Remove a retained dispatch worktree from a test outcome."""
    if outcome.worktree is not None:
        cleanup_worktree(outcome.worktree)


def _write_sub_agent_policy(
    repo: pathlib.Path,
    mode: str,
    per_project: dict[str, str] | None = None,
) -> None:
    # The account sets the mode (conftest names its file); the repository's file only routes.
    policy_module.default_global_policy_path().write_text(
        json.dumps({"mode": mode}), encoding="utf-8"
    )
    policy_path = repo / "config" / "sub-agent-policy.json"
    policy_path.parent.mkdir(parents=True, exist_ok=True)
    policy_path.write_text(
        json.dumps(
            {
                "per_project": per_project or {},
                "routing": {"default": {"model": "test-model", "reasoning_effort": "high"}},
            }
        ),
        encoding="utf-8",
    )


def make_job(root, **kwargs):
    return JobRecord(
        job_id="resume-v2",
        change_id="dispatch-synthetic",
        category="unit",
        family=None,
        repo_root=str(root),
        codex_args=["task"],
        timeout_seconds=600,
        status="failed",
        **kwargs,
    )


def prepare_resume(tmp_path, change_id=None):
    subprocess.run(["git", "init", "-q", str(tmp_path)], check=True)
    brief = tmp_path / "brief.json"
    brief.write_text('{"expanded_goal":"task"}')
    options = {
        "dispatch_brief": str(brief),
        "brief_sha256": hashlib.sha256(brief.read_bytes()).hexdigest(),
        "allow_paths": ["src/"],
        "verify_cmds": ["unit", "lint"],
        "expect_changes": False,
        "change_id": change_id,
        "category": "integration",
        "model": "saved-model",
        "reasoning_effort": "high",
        "max_codex_attempts": 1,
        "execution_backend": "claude",
        "artifacts_dir": str(tmp_path / "artifacts"),
        "finalize_lock_timeout": 17.0,
        "stall_timeout": 45.0,
    }
    registry = JobRegistry(tmp_path / "tasks/jobs.db")
    registry.insert(
        make_job(
            tmp_path,
            dispatch_brief_path=str(brief),
            dispatch_options_json=json.dumps(options),
        )
    )
    registry.close()
    args = cli._build_parser().parse_args(
        ["resume", "--repo-root", str(tmp_path), "--job-id", "resume-v2"]
    )
    return brief, options, args
