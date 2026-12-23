"""Captured profile authority and complete hook composition through the native CLI."""

from __future__ import annotations

import json
import runpy
from pathlib import Path

import pytest

HUB = runpy.run_path(str(Path(__file__).with_name("support_executor_policy.py")))
P1, DISPATCH, SUPPORT = HUB, HUB["DISPATCH"], HUB["SUPPORT"]
binary = HUB["binary"]
GOLDEN = json.loads((Path(__file__).parent / "fixtures/executor_home_profile.json").read_text())


def seed(root, bridge, case):
    launcher, environment, args = DISPATCH["seed"](root, SUPPORT)
    for path in (root / "server.py", launcher):
        if path.suffix != ".cmd":
            source = path.read_text().replace(
                "    elif method == 'turn/start':",
                "    elif method == 'turn/start':\n"
                "        (root / 'rendered-prompt').write_text("
                "request['params']['input'][0]['text'])",
            )
            path.write_text(source)
    config_path = root / "config/mir-executor.local.json"
    config = json.loads(config_path.read_text())
    if bridge:
        (root / "tools/mir_executor/local.py").write_text(GOLDEN["oracle_source"])
    else:
        config["native_policy"] = dict(
            version=1,
            brief_profile={"name": "capability_v1"},
            brief_controls={"mode": "authorized_exact"},
            verifier_aliases={"configuration_root": "initial"},
            job_identity={"name": "scope_capabilities_v1"},
        )
    config_path.write_text(json.dumps(config))
    (root / "brief.json").write_text(case["raw"])
    profile = root / ".mir/repo-profile.toml"
    profile.parent.mkdir(exist_ok=True)
    if case["profile"] is not None:
        profile.write_text(case["profile"])
    else:
        profile.unlink(missing_ok=True)
    return launcher, environment, args


@pytest.mark.parametrize("case", GOLDEN["cases"], ids=lambda case: case["name"])
@pytest.mark.parametrize("resume", [False, True])
def test_cli_matches_owner(binary, tmp_path, case, resume):
    values = []
    for bridge in (True, False):
        root = tmp_path / ("bridge" if bridge else "native")
        launcher, environment, args = seed(root, bridge, case)
        if resume:
            args = DISPATCH["resume"](root)
        result = P1["invoke"](binary, root, environment, args)
        values.append(HUB["snapshot"](root, launcher, result, True))
        values[-1]["provider_prompt_bytes"] = (
            (root / "rendered-prompt").read_bytes()
            if (root / "rendered-prompt").exists() else None
        )
        if "kind" in case:
            assert result.returncode == 1, values[-1]
            assert case["message"].encode() in result.stderr
            assert not (root / "provider-methods").exists()
        if not resume and "kind" in case:
            assert not (root / "tasks/jobs.db").exists()
        if result.returncode == 0 and "rendered" in case:
            assert case["rendered"] in values[-1]["artifacts"].values()
    assert values[0] == values[1], values
