"""Generation records and the converted apply for the capability tests."""

import json
import os

import pytest
from support_host_approval import apply_public_transaction

from mir.core.capabilities import manager

EPOCH = "a" * 32
HOME = {"device": 7, "inode": 11}
GUARD = {"device": 7, "inode": 12}
HOLDER = {"pid": 13, "instance_id": EPOCH}
LEAVES = (".capability-generation.json", "owner.json")


def record(kind):
    value = {"schema_version": 1, "home": HOME.copy()}
    if kind == "owner":
        return value | {"guard": GUARD, "owner": HOLDER, "stable_confirmed": False}
    value.update(phase=kind, epoch=EPOCH)
    if kind == "stable":
        return value | {
            "pins": {
                "active": {"device": 7, "inode": 14},
                "receipt_sha256": "b" * 64,
                "registry_sha256": None,
                "ledger_sha256": "c" * 64,
            }
        }
    return value | {"prior_epoch": "d" * 32, "guard": GUARD, "owner": HOLDER}


def write_record(leaf, payload):
    leaf.write_bytes(payload)
    leaf.chmod(0o600)


@pytest.fixture
def generation_home(tmp_path):
    if os.name != "posix":
        pytest.skip("checked POSIX directory descriptors")
    home = manager.CapabilityManager.__new__(manager.CapabilityManager)
    path = tmp_path.resolve() / "fixture-home"
    path.mkdir()
    info = path.stat()
    home._capability_home_anchor = path
    home._capability_home_identity = (info.st_dev, info.st_ino)
    home.active_path = path / "active"
    home.active_receipt_path = path / "active.json"
    home.registry_path = path / "consumers.json"
    home.consumer_bindings_path = path / "consumer-bindings.json"
    return home


def install_stable(held, *, epoch=EPOCH):
    home, _, _, lock = held
    stable = record("stable") | {
        "home": dict(zip(HOME, home._capability_home_identity, strict=True)),
        "pins": home._generation_pins(),
        "epoch": epoch,
    }
    write_record(lock.parent / LEAVES[0], json.dumps(stable).encode())
    return stable


def guard_stable(home):
    with home._generation_home_fd() as (parent, _):
        return install_stable((home, parent, None, home.capability_home / ".apply.lock"))


def home_bytes(home):
    return {
        path.relative_to(home): path.read_bytes() if path.is_file() else None
        for path in home.rglob("*")
    }


def edge_marker(home):
    return home.capability_home / LEAVES[0]


@pytest.fixture
def legacy_apply(tmp_path, monkeypatch):
    from mir.core.capabilities import config

    if not manager._generation_supported():
        pytest.skip("checked POSIX directory descriptors")

    class FixedDatetime(manager.datetime):
        @classmethod
        def now(cls, tz=None):
            return cls(2026, 11, 30, tzinfo=tz)

    monkeypatch.setattr(manager, "datetime", FixedDatetime)
    for names in manager._SESSION_ENV.values():
        for name in names:
            monkeypatch.delenv(name, raising=False)

    project = tmp_path / "project"
    provider = tmp_path / "provider"
    checkout = tmp_path / "checkout"
    provider.mkdir()
    source = "config/capability-sources.json"
    plugin = "plugins/mir-core"
    command = ".claude/commands/fixture.md"
    profiles = ("code_app", "hybrid_pipeline", "infra_runtime", "content_workspace")
    agents = [f".claude/agents/fixture-{index}.md" for index in range(len(profiles))]
    document = {
        "schema_version": 3,
        "source": {"url": "https://example.invalid/fixture.git", "ref": "main"},
        "plugins": {"mir-core": {"path": plugin, "package_kind": "skills", "skills": ["fixture"]}},
        "profiles": {
            "packs": {
                profile: {"plugins": ["mir-core"], "agents": [agent], "commands": [command]}
                for profile, agent in zip(profiles, agents, strict=True)
            }
        },
        "agents": {"allowlist": agents},
        "commands": {
            "delivery": config._COMMAND_DELIVERY,
            "allowlist": {command: "mir-core:fixture"},
        },
        "plugin_component_policy": config._SKILLS_ONLY_COMPONENT_POLICY,
        "project_integrations": config._PROJECT_INTEGRATIONS,
        "required_project_paths": [
            "config/project-hooks.json",
            ".claude/settings.json",
            ".codex/hooks.json",
            ".codex/config.toml",
        ],
        "runtime_support": {
            "supported": ["claude-code", "codex-cli", "codex-desktop"],
            "unsupported": {"codex-ide-extension": "fixture"},
        },
        "policy": {"activation_required_runtimes": ["claude-code", "codex-cli-desktop"]},
    }
    manager._atomic_write_json(project / source, document)
    manager._atomic_write_json(checkout / source, document)
    manifest = {"name": "mir-core", "version": "1.0.0"}
    manager._atomic_write_json(checkout / plugin / ".claude-plugin/plugin.json", manifest)
    manager._atomic_write_json(
        checkout / plugin / ".codex-plugin/plugin.json", dict(manifest, skills="./skills/")
    )
    claude = dict(manifest, source=f"./{plugin}")
    codex = {
        "name": "mir-core",
        "source": {"source": "local", "path": f"./{plugin}"},
        "policy": {"installation": "AVAILABLE", "authentication": "ON_INSTALL"},
    }
    for directory, entry in ((".claude-plugin", claude), (".agents/plugins", codex)):
        manager._atomic_write_json(
            checkout / directory / "marketplace.json", {"name": "mir-yoke", "plugins": [entry]}
        )
    for path in (f"{plugin}/skills/fixture/SKILL.md", agents[0], command):
        manager._atomic_write_bytes(checkout / path, b"# Fixture\n")

    home = manager.CapabilityManager(
        project,
        capability_home=provider,
        user_home=tmp_path / "user",
        account_home=tmp_path / "account",
        codex_home=tmp_path / "codex",
        which=lambda _: None,
    )
    monkeypatch.setattr(home, "_install_and_verify", lambda *_: {"status": "restart-required"})
    monkeypatch.setattr(home, "_regenerate_agent_derivatives", lambda **_: True)

    def apply():
        return home._apply(
            checkout=checkout,
            native_artifacts={},
            commit="a" * 40,
            profile=profiles[0],
            selected_plugins=["mir-core"],
            selected_agents=[agents[0]],
            selected_commands=[command],
            plugin_hashes={"mir-core": manager._tree_digest(checkout / plugin)},
            marketplace_hashes=manager._validate_marketplaces(checkout, home.config),
            agent_hashes={agents[0]: manager._file_digest(checkout / agents[0])},
            command_hashes={command: manager._file_digest(checkout / command)},
        )

    return home, apply


def legacy_apply_documents(home):
    return home.active_receipt_path, home.registry_path, home.consumer_bindings_path, home.lock_path


def converted_generation(home):
    return json.loads(edge_marker(home).read_bytes())


def converted_payload(home):
    return (
        home_bytes(home.active_path),
        tuple(path.read_bytes() for path in legacy_apply_documents(home)),
    )


def run_converted(home):
    result = apply_public_transaction(home, "update")
    assert result["account_pointer"] == {"status": "unchanged"}
    return result
