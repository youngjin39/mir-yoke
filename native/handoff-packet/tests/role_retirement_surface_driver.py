"""Production-interface checks for the Rust role retirement surface target."""

import json
import sys
import tempfile
from pathlib import Path
from types import SimpleNamespace


def main():
    ROOT = Path(__file__).resolve().parents[3]
    sys.path[:0] = [str(ROOT), str(ROOT / "src")]
    from mir.core.capabilities.config import CapabilityConfigError, load_capability_config
    from mir.core.capabilities.manager import CapabilityManager
    from tools.mir_executor import policy
    from tools.mir_executor.dispatch import agent_route_expects_changes, resolve_agent_route

    # A route reads the settings; these checks stay off the account file of the machine.
    policy.default_global_policy_path = lambda: ROOT / "absent-account-policy.json"

    name = sys.argv[1]
    case = json.loads(
        (Path(__file__).parent / "fixtures/role-retirement-surface" / (name + ".json")).read_bytes()
    )
    assert all(case.get(key) for key in ("check", "input", "expected", "expected_durable_bytes"))
    source = ROOT / "config/capability-sources.json"
    raw = json.loads(source.read_bytes())
    roles = {
        "codex-final-reviewer",
        "cwe-auditor",
        "dep-auditor",
        "executor-agent",
        "fleet-doc-steward",
        "main-orchestrator",
        "ontology-validator",
        "pipeline-validator",
        "quality-agent",
        "runtime-contract-reviewer",
        "template-sync-validator",
        "ui-reviewer",
    }
    commands = {
        "analyze-design": "mir-core:design",
        "audit-design-fit": "mir-core:design",
        "develop-from-design": "mir-core:design",
        "review-code": "mir-code:code-review",
        "verify-against-spec": "mir-core:verify",
    }
    if name == "four-empty-packs":
        assert set(raw["profiles"]["packs"]) == {
            "code_app",
            "hybrid_pipeline",
            "infra_runtime",
            "content_workspace",
        }
        for pack in raw["profiles"]["packs"].values():
            assert pack["agents"] == []
        assert all(not pack.agents for pack in load_capability_config(source).packs.values())
    elif name == "zero-role-supplier":
        assert {p.name for p in (ROOT / ".claude/agents").glob("*.md")} == {"README.md"}
        catalog = json.loads((ROOT / "config/repo-agent-management.json").read_bytes())
        assert catalog["catalog"]["agents"] == {}
        for template in catalog["templates"].values():
            assert not any(role in json.dumps(template["default_agent_pack"]) for role in roles)
    elif name == "commands-retained":
        expected = {f".claude/commands/{key}.md": value for key, value in commands.items()}
        assert raw["commands"]["allowlist"] == expected
        for pack in raw["profiles"]["packs"].values():
            # A pack has the commands of the plugins that it selects.
            assert set(pack["commands"]) == {
                path for path, skill in expected.items() if skill.split(":")[0] in pack["plugins"]
            }
        for path in expected:
            assert (ROOT / path).is_file()
    elif name == "provider-local-removed":
        assert raw["agents"] == {"allowlist": [], "provider_local": []}
        for path in ("config/adopter-boundary.json", "config/template-assets.json"):
            text = (ROOT / path).read_text()
            assert all(f"agents/{role}." not in text for role in roles)
    else:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            role = root / ".claude/agents/quality-agent.md"
            if name == "legacy-selection":
                raw["profiles"]["packs"][case["input"]["profile"]]["agents"] = [
                    case["input"]["agent"]
                ]
                text = json.dumps(raw)
                try:
                    load_capability_config(source, text=text)
                except CapabilityConfigError as exc:
                    assert "agent" in str(exc)
                else:
                    raise AssertionError("stale selection was admitted")
                assert not list(root.iterdir())
            elif name == "dispatch-review-alias":
                for target in case["input"]["targets"]:
                    route = resolve_agent_route(root, target)
                    assert route.definition_path == case["expected"]["definition_path"]
                    assert route.sandbox == "read-only" and not agent_route_expects_changes(route)
                assert not list(root.iterdir())
            else:
                role.parent.mkdir(parents=True)
                body = case["input"]["definition"].encode()
                role.write_bytes(body)
                if name == "local-same-name":
                    route = resolve_agent_route(root, "quality-agent")
                    assert route.sandbox == "read-only"
                    assert "Project-owned review." in route.base_instructions
                elif name == "no-lock-kept":
                    manager = object.__new__(CapabilityManager)
                    manager.config = SimpleNamespace(agents=(), commands=())
                    assert manager._retired_files(None, {}, {}) == {}
                    assert not (root / ".mir/capability-lock.json").exists()
                assert (
                    role.read_bytes()
                    == case["expected_durable_bytes"][".claude/agents/quality-agent.md"].encode()
                )
    print(name + ": PASS")


if __name__ == "__main__":
    main()
