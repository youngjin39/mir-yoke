"""Capture the unchanged Python policy and backend selection oracle."""

from __future__ import annotations

import contextlib
import dataclasses
import io
import json
import pathlib
import sys

ROOT = pathlib.Path(__file__).resolve().parents[4]
sys.path.insert(0, str(ROOT))
from tools.mir_executor import cli, policy  # noqa: E402

cases = []
for mode in (
    "select",
    "force_codex",
    "force_claude",
    "obey_user",
    "user_command_priority",
    "unrestricted",
    "per_project",
    "unknown",
    "",
    None,
):
    for project in ({}, {"demo": "claude"}, [], None):
        for central in (False, True):
            data = {
                "mode": mode,
                "per_project": project,
                "routing": {
                    "default": {"model": "gpt-fixture", "reasoning_effort": "medium"},
                    "by_category": {
                        "unit": {
                            "model": "ignored",
                            "prefer": [None, {"model": " opus ", "reasoning_effort": " high "}],
                        }
                    },
                },
            }
            if central:
                data["delegation"] = {"mode": "obey_user", "default_backend": "claude"}
            warning = io.StringIO()
            with contextlib.redirect_stderr(warning):
                resolved = policy._resolve_policy(data)
            expected = dataclasses.asdict(resolved)
            expected["warning"] = warning.getvalue()
            expected["route"] = resolved.resolve_category("unit")
            expected["fallback"] = resolved.resolve_category("missing")
            expected["backend"] = cli._resolve_dispatch_backend(
                resolved, requested_backend="codex", repo_slug="demo"
            )
            cases.append({"data": data, "expected": expected})
for routing in (
    None,
    [],
    {},
    {"default_model": " x ", "default_reasoning_effort": " low "},
    {"default": [], "by_category": {"unit": {"prefer": [{}, {"model": "x"}]}}},
    {"by_category": {"unit": {"prefer": [{"reasoning_effort": "high"}]}}},
):
    data = {"mode": "select", "routing": routing}
    resolved = policy._resolve_policy(data)
    expected = dataclasses.asdict(resolved)
    expected.update(
        warning="",
        route=resolved.resolve_category("unit"),
        fallback=resolved.resolve_category("missing"),
        backend="codex",
    )
    cases.append({"data": data, "expected": expected})
pathlib.Path(__file__).with_name("executor_policy.json").write_text(
    json.dumps(cases, ensure_ascii=True, indent=2) + "\n"
)
print(f"captured {len(cases)} policy cases")

# File-loading precedence and diagnostic cases are independent of host policy.
import os  # noqa: E402
from unittest.mock import patch  # noqa: E402

scratch = pathlib.Path(os.environ["E2B_SCRATCH"]) / "load-oracle"
account_file = scratch / "account/.mir/model-routing/sub-agent-policy.json"
(scratch / "config").mkdir(parents=True, exist_ok=True)
account_file.parent.mkdir(parents=True, exist_ok=True)
(scratch / "harness").mkdir(parents=True, exist_ok=True)
stale = '{"policy":{"delegation":{"mode":"force_codex"}}}'
select = '{"delegation":{"mode":"select"}}'
local_routes = '{"routing":{"default":{"model":"local-model"}},"monitoring":{"a":1}}'
lock_routes = (
    '{"policy":{"routing":{"by_category":{"unit":{"model":"lock-model"}}},"monitoring":{"b":2}}}'
)
loading = []
for local, lock, overlay, *project in (
    (None, None, None),
    ('{"mode":"force_codex"}', None, '{"mode":"force_claude"}'),
    ('{"mode":"force_claude"}', '{"policy":{"mode":"force_codex"}}', "bad"),
    ('{"mode":"unknown"}', None, None),
    ('{"delegation":{"mode":"obey_user"}}', None, None),
    ("[]", None, None),
    ("{", None, None),
    ('{"mode":', None, None),
    ('{"mode": invalid}', None, None),
    ("{}", '{"policy":null}', None),
    ("{}", "[]", None),
    ("{}", None, "[]"),
    ('{"monitoring":{"a":1}}', '{"policy":{"monitoring":{"b":2}}}', None),
    # The account file sets the mode whatever the lock says.
    *(
        (None, stale, account)
        for account in (
            select,
            '{"mode":"force_claude","delegation":{"default_backend":"codex"}}',
            '{"delegation":{"mode":"obey_user"}}',
            '{"delegation":{"mode":"typo"}}',
            '{"delegation":{"mode":null}}',
            '{"delegation":[]}',
            '{"delegation":{"mode":"select","mode":"select"}}',
            '{"monitoring":{"a":1,"a":2},"mode":"select"}',
            '{"mode":"select","routing":NaN}',
            '{"mode":"select"} {}',
        )
    ),
    ('{"per_project":[]}', None, None),
    # A valid account file supplies every shared value: the lock's copy fills no gap of it. Below
    # it lies the project's local file. Without a valid one the lock's copy counts.
    *(
        (local_routes, lock_routes, account)
        for account in (
            None,
            "{}",
            '{"routing":{"default":{"model":"account-model"}},"monitoring":{"b":3}}',
            '{"routing":{"by_category":{"edge":{"model":"account-model"}}}}',
            '{"routing":{},"routing":{}}',
            "{",
        )
    ),
    ("{}", "[]", '{"routing":{"default":{"model":"account-model"}}}'),
    ("{}", '{"policy":null}', "[]"),
    # The project's own family comes first; an invalid one leaves the account's mode.
    *(
        (None, stale, select, project)
        for project in (
            '{"schema_version":1,"delegation":{"mode":"force_claude"}}',
            '{"schema_version":1,"delegation":{}}',
            '{"schema_version":1,"later":{"x":1,"x":2},"delegation":{"mode":"per_project"}}',
            '{"schema_version":1,"delegation":{"mode":"obey_user"}}',
            '{"schema_version":1,"delegation":{"mode":["select"]}}',
            '{"schema_version":1,"delegation":{"mode":"force_claude","mode":"force_claude"}}',
            '{"schema_version":1,"delegation":{"claude_sub_agent_codex_launch":"allowed"}}',
            '{"schema_version":1.0,"delegation":{"mode":"force_claude"}}',
            '{"schema_version":1,"later":[],"delegation":{"mode":"force_claude"}}',
            '{"schema_version":1,"schema_version":1,"delegation":{"mode":"force_claude"}}',
            '{"delegation":{"mode":"force_claude"}}',
            '{"schema_version":1,"delegation":{"mode":"force_claude"}',
            "[]",
        )
    ),
):
    for relative, text in (
        ("config/sub-agent-policy.json", local),
        ("config/model-routing.lock.json", lock),
        ("account/.mir/model-routing/sub-agent-policy.json", overlay),
        ("harness/project-policy.json", project[0] if project else None),
    ):
        path = scratch / relative
        if text is None:
            path.unlink(missing_ok=True)
        else:
            path.write_text(text)
    warning = io.StringIO()
    with (
        patch.dict(os.environ, {"MIR_SUB_AGENT_POLICY": ""}),
        patch.object(
            policy,
            "default_global_policy_path",
            return_value=account_file,
        ),
        contextlib.redirect_stderr(warning),
    ):
        resolved = policy.load_sub_agent_policy(scratch)
    expected = dataclasses.asdict(resolved)
    expected["warning"] = warning.getvalue().replace(str(account_file), "${ACCOUNT_FILE}")
    case = {"local": local, "lock": lock, "overlay": overlay}
    if project:
        case["project"] = project[0]
    loading.append({**case, "expected": expected})
pathlib.Path(__file__).with_name("executor_policy_load.json").write_text(
    json.dumps(loading, ensure_ascii=True, indent=2) + "\n"
)
print(f"captured {len(loading)} policy loading cases")
