"""Captured execution hooks compose byte-for-byte through initial and resumed CLI."""

from __future__ import annotations

import json
import runpy
from pathlib import Path

import pytest

HUB = runpy.run_path(str(Path(__file__).with_name("support_executor_policy.py")))
P1, DISPATCH, SUPPORT = HUB, HUB["DISPATCH"], HUB["SUPPORT"]
binary = HUB["binary"]
GOLDEN = json.loads(
    (
        Path(__file__).parents[1]
        / "native/handoff-packet/tests/fixtures/executor_smd_binding_render.json"
    ).read_text()
)


def expand(value, root):
    # Substitute JSON string content so Windows path separators remain escaped.
    return json.loads(json.dumps(value).replace("<root>", json.dumps(str(root))[1:-1]))


def family_policy():
    return {
        "mode": "alias_map",
        "aliases": {},
        "unknown": {
            "kind": "ValueError",
            "message": "Unknown family slug: {family_repr}. {key_error}",
        },
        "unknown_key_error": "unknown family",
        "root_conflict": {
            "kind": "ValueError",
            "message": "--family {family_repr} resolves to {family_root}, not {requested_root}",
        },
    }


def seed(root, bridge, case):
    launcher, environment, args = DISPATCH["seed"](root, SUPPORT)
    for path in (root / "server.py", launcher):
        if path.suffix != ".cmd":
            path.write_text(
                path.read_text().replace(
                    "    elif method == 'turn/start':",
                    "    elif method == 'turn/start':\n"
                    "        (root / 'rendered-prompt').write_text("
                    "request['params']['input'][0]['text'], encoding='utf-8')",
                )
            )
    config_path = root / "config/mir-executor.local.json"
    config = json.loads(config_path.read_text())
    body = case["payload"]
    if bridge:
        (root / "tools/mir_executor/local.py").write_text(GOLDEN["oracle_source"])
    else:
        config["native_policy"] = dict(
            version=1,
            brief_profile={"name": "execution_v1"},
            brief_controls={"mode": "execution_subset"},
            verifier_aliases={"configuration_root": "target"},
            target_admission={"family": family_policy()},
        )
    config_path.write_text(json.dumps(config))
    brief = root / body["resume_state_ref"]
    brief.parent.mkdir(parents=True, exist_ok=True)
    raw = case["raw"]
    brief.write_text(raw)
    (root / "brief.json").write_text(raw)
    agent = root / ".claude/agents/offline-agent.md"
    agent.parent.mkdir(parents=True, exist_ok=True)
    agent.write_text(
        "---\nexecution_backend: codex\nmodel: offline-fixture\neffort: medium\n"
        "---\nOffline profile.\n"
    )
    if case["name"] in ("missing_agent", "multiple_binding_errors"):
        agent.unlink()
    supplied = expand(case["args"], root)
    args[args.index("--dispatch-brief") + 1] = supplied["dispatch_brief"]
    for flag, key in (("--allow-path", "allow_paths"), ("--verify-cmd", "verify_cmds")):
        index = args.index(flag)
        del args[index : index + 2]
        for value in supplied.get(key, []):
            args += [flag, value]
    if supplied.get("change_id"):
        args += ["--change-id", supplied["change_id"], "--category", "unit"]
    if supplied.get("codex_args"):
        args += ["--codex-args", supplied["codex_args"]]
    if supplied.get("codex_args_file"):
        (root / "instruction.txt").write_text("  file café 漢字 😀\nstep  ", encoding="utf-8")
        args += ["--codex-args-file", supplied["codex_args_file"]]
    if case["name"] == "missing_file":
        brief.unlink()
    return launcher, environment, args, brief


CLI_CASES = [case for case in GOLDEN["cases"] if case["name"] != "plain"]


@pytest.mark.parametrize("case", CLI_CASES, ids=lambda case: case["name"])
def test_cli_matches_owner(binary, tmp_path, case):
    values = []
    for bridge in (True, False):
        root = tmp_path / ("bridge" if bridge else "native")
        launcher, environment, args, _ = seed(root, bridge, case)
        result = P1["invoke"](binary, root, environment, args)
        value = HUB["snapshot"](root, launcher, result, True)
        prompt = root / "rendered-prompt"
        value["provider_prompt_bytes"] = prompt.read_bytes() if prompt.exists() else None
        value["brief_artifact_bytes"] = [
            path.read_bytes() for path in sorted((root / "artifacts").rglob("brief.md"))
        ]
        values.append(value)
        if case["name"] == "conflicting_instruction":
            # The existing native argv parser declines this combination before hooks.
            assert result.returncode == 64, value
        elif "kind" in case:
            assert result.returncode == 1, value
            assert expand(case["message"], root).encode() in result.stderr
            assert not (root / "provider-methods").exists()
        if prompt.exists() and "rendered" in case:
            assert case["rendered"].encode() in value["brief_artifact_bytes"]
        if case["name"] in ("default", "initial_instruction", "file_instruction"):
            assert result.returncode == 0, value
        if case["name"] == "subset":
            # Binding accepts the normalized prefix; the existing literal merge gate refuses it.
            assert result.returncode == 1, value
            assert prompt.exists()
    assert values[0] == values[1], values
