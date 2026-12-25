"""A review without a role file takes the category `final_review` of the settings.

The native reader proves the same cases in `native/handoff-packet/tests/review_route.rs`.
"""

import json
import pathlib
import subprocess

import pytest

from tools.mir_executor import cli, dispatch, policy
from tools.mir_executor.jobs import JobRegistry

FIXTURE = json.loads(
    (
        pathlib.Path(__file__).resolve().parents[3]
        / "native/handoff-packet/tests/fixtures/review-route.json"
    ).read_text(encoding="utf-8")
)
HOOK = (
    "from tools.mir_executor.dispatch import AgentRoute\n"
    "def resolve_agent_route(root, name):\n"
    "    return AgentRoute(name, 'codex', 'gpt-hook', 'low', 'local', 'sha', 'Project route.')\n"
)


@pytest.fixture(params=FIXTURE["cases"], ids=lambda case: case["name"])
def case(request, tmp_path, monkeypatch):
    root = tmp_path / "project"
    account = tmp_path / "account.json"
    monkeypatch.setattr(policy, "default_global_policy_path", lambda: account)
    files = dict(request.param.get("files", FIXTURE["files"]))
    if request.param.get("hook"):
        files["tools/mir_executor/local.py"] = HOOK
    files["tasks/tdd.json"] = {
        "changes": [{"id": "sample", "categories": {"unit": {"status": "planned"}}}]
    }
    files["brief.json"] = {
        "expanded_goal": "Review the change.", "target_agent": request.param["target"],
    }
    for name, content in files.items():
        path = account if name == "account" else root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(
            content if isinstance(content, str) else json.dumps(content), encoding="utf-8"
        )
    return root, request.param


def test_the_route_names_model_and_effort_of_the_review(case):
    root, expected = case
    route = dispatch.resolve_agent_route(root, expected["target"])
    assert [route.model, route.reasoning_effort] == expected["route"]


def test_a_dispatch_records_what_the_caller_and_the_route_name(case, monkeypatch, capsys):
    root, expected = case
    subprocess.run(["git", "init", "-q", str(root)], check=True)

    def stop(*_args, **_kwargs):
        raise RuntimeError("no provider in this test")

    monkeypatch.setattr(dispatch, "run_dispatch", stop)
    with pytest.raises(SystemExit) as result:
        cli.main([
            "execute", "--dispatch", "--repo-root", str(root),
            "--dispatch-brief", str(root / "brief.json"), *expected.get("arguments", []),
        ])
    stderr = capsys.readouterr().err
    assert result.value.code == 1 and "no provider in this test" in stderr, stderr
    registry = JobRegistry(root / "tasks/jobs.db")
    [job] = registry.list_jobs()
    registry.close()
    assert [job.resolved_model, job.resolved_reasoning_effort] == expected["job"]
    assert ("[mir policy]" in stderr) is expected.get("invalid_file", False), stderr
