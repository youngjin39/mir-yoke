"""Capability provider lifecycle and CLI contract tests."""

from __future__ import annotations

import hashlib
import json
import shutil
import stat
import subprocess
import sys
import tomllib
from concurrent.futures import ThreadPoolExecutor
from dataclasses import replace
from pathlib import Path

import pytest

from mir.cli import capability as capability_cli
from mir.core.capabilities import (
    CapabilityConfigError,
    CapabilityError,
    CapabilityManager,
    load_capability_config,
)
from mir.core.capabilities.manager import _consumer_key, _file_digest, _installed_path, _tree_digest

ROOT = Path(__file__).resolve().parents[1]
SHA_A = "a" * 40


class CopyGit:
    def __init__(self, source: Path = ROOT, commit: str = SHA_A, *, native_artifacts=None) -> None:
        self.source = source
        self.commit = commit
        self.native_artifacts = native_artifacts

    def resolve(self, url: str, ref: str) -> str:
        return self.commit

    def export(
        self,
        url: str,
        ref: str,
        commit: str,
        paths: list[str],
        destination: Path,
    ) -> None:
        destination.mkdir(parents=True)
        for relative in paths:
            source = self.source / relative
            target = destination / relative
            target.parent.mkdir(parents=True, exist_ok=True)
            if relative == ".mir/capability-lock.json":
                # Offline providers explicitly supply native pins; never fetch release assets.
                target.write_text(json.dumps({} if self.native_artifacts is None else
                                             {"native_artifacts": self.native_artifacts}))
            elif source.is_dir():
                shutil.copytree(source, target)
            else:
                shutil.copy2(source, target)


def synthetic_role_inventory(value: dict) -> None:
    """Supply explicit test roles without depending on the standard supplier."""
    roles = [f".claude/agents/{name}.md" for name in
             ("main-orchestrator", "synthetic-unselected", "synthetic-local")]
    value["agents"] = {"allowlist": roles, "provider_local": roles[2:]}
    for index, pack in enumerate(value["profiles"]["packs"].values()):
        pack["agents"] = roles[:2] if index == 2 else roles[:1]


class SyntheticRoleGit(CopyGit):
    def __init__(self, project: Path, **kwargs) -> None:
        super().__init__(**kwargs)
        config = project / "config/capability-sources.json"
        value = json.loads(config.read_text())
        synthetic_role_inventory(value)
        config.write_text(json.dumps(value), encoding="utf-8")
        self.config_bytes = config.read_bytes()
        self.roles = value["agents"]["allowlist"]

    def export(self, url, ref, commit, paths, destination) -> None:
        super().export(url, ref, commit, [p for p in paths if p not in self.roles], destination)
        for relative in self.roles:
            target = destination / relative
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_text(f"---\nname: {Path(relative).stem}\ndescription: Synthetic role\n"
                              f"---\n# Synthetic role\n", encoding="utf-8")
        config = destination / "config/capability-sources.json"
        if config.exists():
            config.write_bytes(self.config_bytes)


ACKNOWLEDGEMENTS = Path("config/capability-acknowledgements.local.json")


def write_acknowledgements(project: Path, acknowledgements: dict[str, str]) -> Path:
    """Record a consumer's host-local package review; tracked configuration never counts."""
    path = project / ACKNOWLEDGEMENTS
    current = (
        json.loads(path.read_text(encoding="utf-8"))["active_package_digest_acknowledgements"]
        if path.exists()
        else {}
    )
    path.write_text(
        json.dumps({"active_package_digest_acknowledgements": {**current, **acknowledgements}}),
        encoding="utf-8",
    )
    return path


def make_project(tmp_path: Path, name: str = "project", *, real_derivatives: bool = False) -> Path:
    project = tmp_path / name
    (project / "config").mkdir(parents=True)
    shutil.copy2(
        ROOT / "config" / "capability-sources.json",
        project / "config" / "capability-sources.json",
    )
    write_acknowledgements(
        project, {"mir-lifecycle-hooks": _tree_digest(ROOT / "plugins" / "mir-lifecycle-hooks")}
    )
    for filename in ("CLAUDE.md", "AGENTS.md"):
        (project / filename).write_text(f"# {filename}\n", encoding="utf-8")
    for directory in (".ai-harness", "tasks", ".claude/agents"):
        (project / directory).mkdir(parents=True, exist_ok=True)
    (project / "config" / "project-hooks.json").write_text("{}\n", encoding="utf-8")
    (project / ".claude" / "settings.json").write_text("{}\n", encoding="utf-8")
    (project / ".codex").mkdir(parents=True, exist_ok=True)
    (project / ".codex" / "hooks.json").write_text("{}\n", encoding="utf-8")
    (project / ".codex" / "config.toml").write_text("", encoding="utf-8")
    derivative = project / "scripts" / "generate_codex_derivatives.sh"
    derivative.parent.mkdir(parents=True)
    if real_derivatives:
        shutil.copy2(ROOT / "scripts" / "generate_codex_derivatives.sh", derivative)
        shutil.copy2(
            ROOT / "scripts" / "generate_codex_derivatives.py", derivative.with_suffix(".py")
        )
        (project / ".claude" / "hooks" / "lib").mkdir(parents=True)
    else:
        derivative.write_text("#!/usr/bin/env bash\nexit 0\n", encoding="utf-8")
    return project


def use_schema2_capability_source(project: Path) -> None:
    path = project / "config" / "capability-sources.json"
    payload = json.loads(path.read_text(encoding="utf-8"))
    payload["schema_version"] = 2
    payload["plugins"].pop("mir-lifecycle-hooks")
    payload["plugins"].pop("mir-mcp", None)
    payload.pop("active_package_digest_acknowledgements")
    payload.pop("commands")
    payload.pop("project_integrations")
    payload["agents"].pop("provider_local")
    for pack in payload["profiles"]["packs"].values():
        pack.pop("commands")
        pack["plugins"].remove("mir-lifecycle-hooks")
    path.write_text(json.dumps(payload), encoding="utf-8")


def runtime_runner(active: Path, codex_home: Path):
    installed = {"claude": set(), "codex": set()}

    def write_codex_state() -> None:
        codex_home.mkdir(parents=True, exist_ok=True)
        lines = [
            "[marketplaces.mir-yoke]",
            'source_type = "local"',
            f"source = {json.dumps(str(active), ensure_ascii=False)}",
            "",
        ]
        for plugin in sorted(installed["codex"]):
            lines.extend(
                [
                    f'[plugins."{plugin}@mir-yoke"]',
                    "enabled = true",
                    "",
                ]
            )
        (codex_home / "config.toml").write_text("\n".join(lines), encoding="utf-8")

    def run(args: list[str], **kwargs: object) -> subprocess.CompletedProcess[str]:
        executable = Path(args[0]).name
        if executable == "codex" and args[1:4] == ["plugin", "marketplace", "add"]:
            write_codex_state()
            return subprocess.CompletedProcess(args, 0, "{}", "")
        if executable == "claude" and args[1:3] == ["plugin", "install"]:
            installed["claude"].add(args[3].split("@", 1)[0])
            return subprocess.CompletedProcess(args, 0, "{}", "")
        if executable == "claude" and args[1:3] == ["plugin", "uninstall"]:
            installed["claude"].discard(args[3].split("@", 1)[0])
            return subprocess.CompletedProcess(args, 0, "{}", "")
        if executable == "claude" and args[1:4] == ["plugin", "marketplace", "remove"]:
            installed["claude"].clear()
            return subprocess.CompletedProcess(args, 0, "{}", "")
        if executable == "codex" and args[1:3] == ["plugin", "add"]:
            plugin = args[3].split("@", 1)[0]
            manifest = json.loads(
                (active / "plugins" / plugin / ".codex-plugin" / "plugin.json").read_text()
            )
            cache = codex_home / "plugins" / "cache" / "mir-yoke" / plugin / manifest["version"]
            cache.parent.mkdir(parents=True, exist_ok=True)
            if cache.exists():
                shutil.rmtree(cache)
            shutil.copytree(active / "plugins" / plugin, cache)
            installed["codex"].add(plugin)
            write_codex_state()
            return subprocess.CompletedProcess(
                args,
                0,
                json.dumps({"installedPath": str(cache), "pluginId": args[3]}),
                "",
            )
        if executable == "codex" and args[1:3] == ["plugin", "remove"]:
            installed["codex"].discard(args[3].split("@", 1)[0])
            write_codex_state()
            return subprocess.CompletedProcess(args, 0, "{}", "")
        if executable == "codex" and args[1:4] == ["plugin", "marketplace", "remove"]:
            installed["codex"].clear()
            write_codex_state()
            return subprocess.CompletedProcess(args, 0, "{}", "")
        if executable not in installed:
            return subprocess.CompletedProcess(args, 0, "", "")

        entries = [
            {
                "name": plugin.name,
                "enabled": True,
                "installedPath": str(plugin),
                "version": json.loads((plugin / ".codex-plugin" / "plugin.json").read_text())[
                    "version"
                ],
            }
            for plugin in sorted((active / "plugins").iterdir())
            if plugin.name in installed[executable]
        ]
        if executable == "claude":
            for entry in entries:
                entry["scope"] = "user"
        payload: object = entries if executable == "claude" else {"installed": entries}
        return subprocess.CompletedProcess(args, 0, json.dumps(payload), "")

    return run


def sticky_runtime_runner(active: Path, codex_home: Path, claude_home: Path):
    """Model native add/install commands that retain an existing cached package."""
    installed = {"claude": set(), "codex": set()}
    commands: list[list[str]] = []

    def cache_path(executable: str, plugin: str) -> Path:
        if executable == "claude":
            return claude_home / "plugins" / "cache" / "mir-yoke" / plugin
        manifest = json.loads(
            (active / "plugins" / plugin / ".codex-plugin" / "plugin.json").read_text()
        )
        return codex_home / "plugins" / "cache" / "mir-yoke" / plugin / manifest["version"]

    def write_codex_state() -> None:
        codex_home.mkdir(parents=True, exist_ok=True)
        lines = [
            "[marketplaces.mir-yoke]",
            'source_type = "local"',
            f"source = {json.dumps(str(active), ensure_ascii=False)}",
            "",
        ]
        for plugin in sorted(installed["codex"]):
            lines.extend([f'[plugins."{plugin}@mir-yoke"]', "enabled = true", ""])
        (codex_home / "config.toml").write_text("\n".join(lines), encoding="utf-8")

    def copy_if_absent(executable: str, plugin: str) -> Path:
        cache = cache_path(executable, plugin)
        if plugin not in installed[executable]:
            if cache.exists():
                shutil.rmtree(cache)
            cache.parent.mkdir(parents=True, exist_ok=True)
            shutil.copytree(active / "plugins" / plugin, cache)
            installed[executable].add(plugin)
        return cache

    def run(args: list[str], **kwargs: object) -> subprocess.CompletedProcess[str]:
        commands.append(args)
        executable = Path(args[0]).name
        if executable == "codex" and args[1:4] == ["plugin", "marketplace", "add"]:
            write_codex_state()
            return subprocess.CompletedProcess(args, 0, "{}", "")
        if executable == "claude" and args[1:4] == ["plugin", "marketplace", "add"]:
            return subprocess.CompletedProcess(args, 0, "{}", "")
        if executable in installed and args[1:3] in (["plugin", "install"], ["plugin", "add"]):
            plugin = args[3].split("@", 1)[0]
            cache = copy_if_absent(executable, plugin)
            if executable == "codex":
                write_codex_state()
            return subprocess.CompletedProcess(
                args,
                0,
                json.dumps({"installedPath": str(cache), "pluginId": args[3]}),
                "",
            )
        if executable in installed and args[1:3] in (["plugin", "uninstall"], ["plugin", "remove"]):
            plugin = args[3].split("@", 1)[0]
            installed[executable].discard(plugin)
            shutil.rmtree(cache_path(executable, plugin), ignore_errors=True)
            if executable == "codex":
                write_codex_state()
            return subprocess.CompletedProcess(args, 0, "{}", "")
        if executable not in installed:
            return subprocess.CompletedProcess(args, 0, "", "")
        entries = []
        for plugin in sorted(installed[executable]):
            entry = {
                "name": plugin,
                "enabled": True,
                "installedPath": str(cache_path(executable, plugin)),
                "version": json.loads(
                    (active / "plugins" / plugin / ".codex-plugin" / "plugin.json").read_text()
                )["version"],
            }
            if executable == "claude":
                entry["scope"] = "user"
            entries.append(entry)
        payload: object = entries if executable == "claude" else {"installed": entries}
        return subprocess.CompletedProcess(args, 0, json.dumps(payload), "")

    return run, commands, cache_path


def runtime_with_real_derivatives(active: Path, codex_home: Path):
    fake_runtime = runtime_runner(active, codex_home)

    def run(args: list[str], **kwargs: object) -> subprocess.CompletedProcess[str]:
        if len(args) > 1 and Path(args[1]).name == "generate_codex_derivatives.py":
            return subprocess.run(args, **kwargs)
        if Path(args[0]).stem == "bash":
            actual_args = [shutil.which("bash") or "/bin/bash", *args[1:]]
            return subprocess.run(actual_args, **kwargs)  # type: ignore[arg-type]
        return fake_runtime(args, **kwargs)

    return run


@pytest.mark.parametrize("sticky", [False, True])
def test_fake_runtime_round_trips_windows_marketplace_path(tmp_path: Path, sticky: bool):
    active = Path(r"C:\Users\owner\Mir Yoke\active")
    codex_home = tmp_path / "codex"
    runner = (
        sticky_runtime_runner(active, codex_home, tmp_path / "claude")[0]
        if sticky
        else runtime_runner(active, codex_home)
    )

    result = runner(["codex", "plugin", "marketplace", "add", str(active)])

    assert result.returncode == 0
    config = tomllib.loads((codex_home / "config.toml").read_text(encoding="utf-8"))
    assert config["marketplaces"]["mir-yoke"]["source"] == str(active)


def observed_skills(manager: CapabilityManager) -> list[str]:
    lock = json.loads(manager.lock_path.read_text(encoding="utf-8"))
    return sorted(
        f"{plugin}:{skill}"
        for plugin in lock["plugins"]
        for skill in manager.config.plugin_skills.get(plugin, ())
    )


def observed_hooks(manager: CapabilityManager) -> list[str]:
    lock = json.loads(manager.lock_path.read_text(encoding="utf-8"))
    return sorted(
        f"{plugin}:{hook}"
        for plugin in lock["plugins"]
        for hook in manager.config.plugin_hooks.get(plugin, ())
    )


def attest_both_runtimes(manager: CapabilityManager) -> None:
    skills = observed_skills(manager)
    hooks = observed_hooks(manager)
    with pytest.MonkeyPatch.context() as monkeypatch:
        monkeypatch.setenv("CLAUDE_SESSION_ID", "claude-new-session")
        monkeypatch.setenv("CODEX_THREAD_ID", "codex-new-session")
        manager.attest("claude-code", skills, hooks, apply=True)
        manager.attest("codex-cli-desktop", skills, hooks, apply=True)


def attest_codex_runtime(manager: CapabilityManager) -> None:
    skills = observed_skills(manager)
    hooks = observed_hooks(manager)
    with pytest.MonkeyPatch.context() as monkeypatch:
        monkeypatch.setenv("CODEX_THREAD_ID", "codex-new-session")
        manager.attest("codex-cli-desktop", skills, hooks, apply=True)


def test_profiles_are_canonical_and_have_distinct_inventories() -> None:
    config = load_capability_config(ROOT / "config" / "capability-sources.json")
    assert config.required_runtimes == ("claude-code", "codex-cli-desktop")
    assert set(config.packs) == {
        "code_app",
        "hybrid_pipeline",
        "infra_runtime",
        "content_workspace",
    }
    inventories = {(pack.plugins, pack.agents, pack.commands) for pack in config.packs.values()}
    assert len(inventories) == 3
    assert all(pack.agents == () for pack in config.packs.values())
    assert set(config.commands) == {
        ".claude/commands/analyze-design.md",
        ".claude/commands/audit-design-fit.md",
        ".claude/commands/develop-from-design.md",
        ".claude/commands/review-code.md",
        ".claude/commands/verify-against-spec.md",
    }
    for pack in config.packs.values():
        assert pack.commands == tuple(config.commands)
        selected_skills = {
            f"{plugin}:{skill}" for plugin in pack.plugins for skill in config.plugin_skills[plugin]
        }
        assert {config.commands[path] for path in pack.commands} <= selected_skills
    assert config.resolve_profile("hybrid")[0] == "hybrid_pipeline"
    assert config.resolve_profile("infra")[0] == "infra_runtime"
    assert {
        "config/project-hooks.json",
        ".claude/settings.json",
        ".codex/hooks.json",
        ".codex/config.toml",
    } <= set(config.required_project_paths)


@pytest.mark.parametrize(
    "transient",
    [
        "skills/__pycache__/module.cpython-312.pyc",
        "skills/module.pyc",
        "skills/module.pyo",
        "skills/.pytest_cache/v/cache/nodeids",
        "skills/.ruff_cache/0.14/checks",
    ],
)
def test_should_preserve_tree_digest_when_runtime_caches_are_created(
    tmp_path: Path, transient: str
) -> None:
    plugin = tmp_path / "plugin"
    skill = plugin / "skills" / "SKILL.md"
    skill.parent.mkdir(parents=True)
    skill.write_text("# Skill\n", encoding="utf-8")
    clean_digest = _tree_digest(plugin)

    cache = plugin / transient
    cache.parent.mkdir(parents=True, exist_ok=True)
    cache.write_bytes(b"transient cache")

    assert _tree_digest(plugin) == clean_digest
    skill.write_text("# Changed skill\n", encoding="utf-8")
    assert _tree_digest(plugin) != clean_digest

    if sys.platform != "win32":
        cache.chmod(0o755)
        with pytest.raises(CapabilityError, match="executable content"):
            _tree_digest(plugin)

    cache.unlink()
    cache.symlink_to(skill)
    with pytest.raises(CapabilityError, match="symlink"):
        _tree_digest(plugin)


# @spec QR-003
def test_repository_lock_is_portable_and_matches_managed_trees() -> None:
    from mir.core.capabilities.native import validate_artifacts

    lock = json.loads((ROOT / ".mir" / "capability-lock.json").read_text(encoding="utf-8"))
    validate_artifacts(lock.get("native_artifacts", {}), load_capability_config(
        ROOT / "config/capability-sources.json").plugins, portable=True)
    commit = lock["source"]["commit"]
    ancestry = subprocess.run(
        ["git", "merge-base", "--is-ancestor", commit, "HEAD"],
        cwd=ROOT,
        check=False,
    )
    assert ancestry.returncode == 0
    assert str(ROOT) not in json.dumps(lock)
    assert "materialized_root" not in lock
    for metadata in lock["plugins"].values():
        assert _tree_digest(ROOT / metadata["path"]) == metadata["sha256"]
    for path, metadata in lock["agents"].items():
        source_bytes = subprocess.check_output(
            ["git", "show", f"{commit}:{path}"],
            cwd=ROOT,
        )
        assert hashlib.sha256(source_bytes).hexdigest() == metadata["sha256"]
        assert _file_digest(ROOT / path) == metadata["sha256"]


def test_manager_recovers_verified_external_provider_from_codex_config(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.delenv("MIR_CAPABILITY_HOME", raising=False)
    project = make_project(tmp_path)
    bridge_home = tmp_path / "bridge-home"
    codex_home = bridge_home / ".codex"
    provider_home = tmp_path / "external" / "mir" / "capabilities"
    active = provider_home / "active"
    active.mkdir(parents=True)
    source_url = load_capability_config(project / "config" / "capability-sources.json").source_url
    (provider_home / "active.json").write_text(
        json.dumps(
            {
                "source_url": source_url,
                "materialized_root": str(active),
            }
        ),
        encoding="utf-8",
    )
    codex_home.mkdir(parents=True)
    (codex_home / "config.toml").write_text(
        "\n".join(
            [
                "[marketplaces.mir-yoke]",
                'source_type = "local"',
                f"source = {json.dumps(str(active), ensure_ascii=False)}",
            ]
        ),
        encoding="utf-8",
    )

    manager = CapabilityManager(
        project,
        user_home=bridge_home,
        codex_home=codex_home,
    )

    assert manager.capability_home == provider_home.resolve()


def test_sync_materializes_exact_lock_and_requires_restart(tmp_path: Path) -> None:
    project = make_project(tmp_path)
    capability_home = tmp_path / "capability-home"
    codex_home = tmp_path / "codex-home"
    manager = CapabilityManager(
        project,
        capability_home=capability_home,
        user_home=tmp_path / "user",
        codex_home=codex_home,
        git=CopyGit(),
        command_runner=runtime_runner(capability_home / "active", codex_home),
        which=lambda executable: f"/fake/{executable}",
    )

    dry_run = manager.sync("code_app")
    assert dry_run["dry_run"] is True
    assert not (project / ".mir" / "capability-lock.json").exists()
    assert not capability_home.exists()

    applied = manager.sync("code_app", apply=True)
    assert applied["registration_status"] == "restart-required"
    lock = json.loads((project / ".mir" / "capability-lock.json").read_text())
    assert lock["schema_version"] == 2
    assert lock["source"]["commit"] == SHA_A
    assert set(lock["plugins"]) == {"mir-core", "mir-code", "mir-lifecycle-hooks"}
    assert {metadata["package_kind"] for metadata in lock["plugins"].values()} == {
        "skills",
        "skills-hooks",
    }
    assert set(lock["agents"]) == set(manager.config.packs["code_app"].agents)
    assert set(lock["commands"]) == set(manager.config.packs["code_app"].commands)
    assert lock["registration"] == {"status": "restart-required"}
    assert set(lock["marketplaces"]) == {
        ".claude-plugin/marketplace.json",
        ".agents/plugins/marketplace.json",
    }
    receipt = json.loads((capability_home / "active.json").read_text())
    assert receipt["schema_version"] == 2
    assert receipt["marketplaces"] == lock["marketplaces"]
    assert set(receipt["plugins"]) == {"mir-core", "mir-code", "mir-lifecycle-hooks"}
    assert set(receipt["materialized_plugins"]) == set(manager.config.plugins)
    registry = json.loads((capability_home / "consumers.json").read_text())
    assert registry["schema_version"] == 3
    assert registry["active_plugins"] == receipt["plugins"]
    hook_plugin = capability_home / "active/plugins/mir-lifecycle-hooks"
    assert json.loads((hook_plugin / "hooks/hooks.json").read_text()) == json.loads(
        (ROOT / "plugins/mir-lifecycle-hooks/hooks/hooks.json").read_text()
    )
    assert _tree_digest(hook_plugin) == lock["plugins"]["mir-lifecycle-hooks"]["sha256"]
    assert registry["active_plugins"]["mir-lifecycle-hooks"] == (
        lock["plugins"]["mir-lifecycle-hooks"]["sha256"]
    )
    assert "materialized_root" not in lock
    assert all((project / path).is_file() for path in lock["agents"])
    assert all((project / path).is_file() for path in lock["commands"])
    assert (capability_home / "active" / "plugins" / "mir-core").is_dir()

    status = manager.status()
    assert status["ready"] is False
    assert status["activation"]["status"] == "restart-required"
    assert set(status["managed_surfaces"]) == {
        "agents",
        "skills",
        "commands",
        "hooks",
        "mcp_servers",
    }
    hook_surfaces = status["managed_surfaces"]["hooks"]
    assert hook_surfaces["delivery"] == "host-plugin-and-target-local-generated"
    assert hook_surfaces["global_plugins"] == {
        "mir-lifecycle-hooks": ["SessionStart", "UserPromptSubmit", "PreToolUse", "Stop"]
    }
    assert hook_surfaces["repository_coupled"]["delivery"] == ("target-local-generated")
    assert status["managed_surfaces"]["mcp_servers"]["plugin_package_kind"] == "reserved"

    marketplace = capability_home / "active" / ".agents" / "plugins" / "marketplace.json"
    marketplace_payload = json.loads(marketplace.read_text(encoding="utf-8"))
    marketplace_payload["interface"]["displayName"] = "Tampered but structurally valid"
    marketplace.write_text(json.dumps(marketplace_payload), encoding="utf-8")
    assert manager.status()["active_integrity"] is False


def test_review_code_uses_its_declared_skill() -> None:
    config = load_capability_config(ROOT / "config" / "capability-sources.json")
    path = ".claude/commands/review-code.md"
    skill = config.commands[path]
    command = (ROOT / path).read_text(encoding="utf-8")
    assert f"using {skill}." in command
    assert f"Use `{skill}`" in command


def test_should_report_and_lock_commands_when_sync_applies(tmp_path: Path) -> None:
    project = make_project(tmp_path)
    capability_home = tmp_path / "capability-home"
    codex_home = tmp_path / "codex-home"
    manager = CapabilityManager(
        project,
        capability_home=capability_home,
        user_home=tmp_path / "user",
        codex_home=codex_home,
        git=CopyGit(),
        command_runner=runtime_runner(capability_home / "active", codex_home),
        which=lambda executable: f"/fake/{executable}",
    )

    dry_run = manager.sync("hybrid_pipeline")
    assert set(dry_run["command_changes"]) == set(manager.config.commands)
    assert set(dry_run["command_skill_map"].values()) == {
        "mir-core:design",
        "mir-core:verify",
    }

    manager.sync("hybrid_pipeline", apply=True)
    lock = json.loads(manager.lock_path.read_text(encoding="utf-8"))
    for source_path, skill in manager.config.commands.items():
        assert lock["commands"][source_path]["codex_skill"] == skill
        assert _file_digest(project / source_path) == lock["commands"][source_path]["sha256"]
    assert set(manager.status()["command_status"].values()) == {"unchanged"}

    command = next(iter(lock["commands"]))
    lock["commands"][command]["codex_skill"] = "mir-core:commit"
    manager.lock_path.write_text(json.dumps(lock), encoding="utf-8")
    assert manager.status()["command_status"][command] == "mapping-mismatch"
    with pytest.raises(CapabilityError, match="skill mapping diverged"):
        manager.update("hybrid_pipeline", apply=True)


@pytest.mark.parametrize("operation", ["sync", "update"])
@pytest.mark.parametrize("state", ["unchanged", "edited", "missing", "symlink"])
def test_retired_project_files(tmp_path, monkeypatch, capsys, operation, state):
    project = make_project(tmp_path)
    home, codex = tmp_path / "provider", tmp_path / "codex"
    runner = runtime_runner(home / "active", codex)
    config = "config/capability-sources.json"
    retired = {
        "commands": ".claude/commands/role-split-pipeline.md",
        "agents": ".claude/agents/retired.md",
    }
    prior = json.loads((project / config).read_bytes())
    prior["commands"]["allowlist"][retired["commands"]] = "mir-core:design"
    prior["agents"]["allowlist"].append(retired["agents"])
    for kind, path in retired.items():
        prior["profiles"]["packs"]["hybrid_pipeline"][kind].append(path)
    (project / config).write_text(json.dumps(prior))
    delivered = b"previous delivery\n"

    class PreviousGit(CopyGit):
        def export(self, url, ref, commit, paths, destination):
            current = [p for p in paths if p not in retired.values()]
            super().export(url, ref, commit, current, destination)
            shutil.copyfile(project / config, destination / config)
            for path in retired.values():
                (destination / path).parent.mkdir(parents=True, exist_ok=True)
                (destination / path).write_bytes(delivered)

    git = PreviousGit()

    def manager(root, **kwargs):
        return CapabilityManager(
            root,
            **kwargs,
            user_home=tmp_path / "user",
            codex_home=codex,
            git=git,
            command_runner=runner,
            which=lambda name: f"/fake/{name}",
        )

    monkeypatch.setattr(capability_cli, "CapabilityManager", manager)

    def run(command, apply=False, expected=0):
        args = [
            command, "--project-root", str(project), "--capability-home", str(home),
            "--profile", "hybrid_pipeline", "--json",
        ]
        code = capability_cli.main(args + (["--apply"] if apply else []))
        output = capsys.readouterr()
        assert code == expected, output.err
        return output.err if code else json.loads(output.out)

    run("sync", apply=True)
    lock = project / ".mir/capability-lock.json"
    before = lock.read_bytes()
    outside = tmp_path / "outside"
    outside.write_bytes(delivered)
    edited = b"local edit\r\n\xff"
    for kind, path in retired.items():
        target = project / path
        assert target.read_bytes() == delivered
        assert json.loads(before)[kind][path]["sha256"] == _file_digest(target)
        if state == "edited":
            target.write_bytes(edited)
        elif state in {"missing", "symlink"}:
            target.unlink()
            if state == "symlink":
                target.symlink_to(outside)

    if operation == "sync":
        shutil.copyfile(ROOT / config, project / config)
    git = CopyGit(commit=SHA_A if operation == "sync" else "b" * 40)
    snapshot = capability_cli.snapshot_project(project)
    preview = run(operation)
    assert preview["changed_paths"] == []
    assert capability_cli.snapshot_project(project) == snapshot
    assert lock.read_bytes() == before
    refused = state == "symlink"
    result = run(operation, apply=True, expected=int(refused))
    assert preview["ready_to_apply"] == (not refused)
    if refused:
        assert retired["agents"] in result
        if operation == "update":
            git = PreviousGit()
        assert run("sync", apply=True, expected=1)
        assert capability_cli.snapshot_project(project) == snapshot
        assert lock.read_bytes() == before
        assert outside.read_bytes() == delivered
        for kind, path in retired.items():
            assert preview[kind[:-1] + "_changes"][path] == "diverged"
            assert (project / path).readlink() == outside
        return

    after = json.loads(lock.read_bytes())
    applied = capability_cli.snapshot_project(project)
    for kind, path in retired.items():
        key = kind[:-1] + "_changes"
        target = project / path
        assert target.parent.is_dir() and not target.is_symlink()
        if state == "edited":
            assert target.is_file(), f"deleted locally changed file: {path}"
            assert target.read_bytes() == edited
        else:
            assert not target.exists()
        assert (path in result["changed_paths"]) == (state == "unchanged")
        for report in (preview, result):
            if state == "missing":
                assert path not in json.dumps(report)
            elif state == "edited":
                assert json.dumps(report).count(path) == 1
                assert report[key][path] == "kept-locally-changed"
            else:
                assert report[key][path] == "remove"

    again = run("sync", apply=True)
    final = json.loads(lock.read_bytes())
    for kind, path in retired.items():
        assert path not in final[kind], f"still locked on second sync: {path}"
        assert path not in after[kind]
        assert path not in json.dumps(again)
        assert final[kind] == after[kind]
    assert set(capability_cli.changed_paths(applied, capability_cli.snapshot_project(project))) <= {
        ".mir/capability-lock.json"
    }


@pytest.fixture
def retired_command(tmp_path):
    project = make_project(tmp_path)
    home, codex = tmp_path / "provider", tmp_path / "codex"
    manager = CapabilityManager(
        project,
        capability_home=home,
        user_home=tmp_path / "user",
        codex_home=codex,
        git=CopyGit(),
        command_runner=runtime_runner(home / "active", codex),
        which=lambda name: f"/fake/{name}",
    )
    manager.sync("hybrid_pipeline", apply=True)
    relative = ".claude/commands/retired.md"
    target = project / relative
    target.write_bytes(b"previous delivery\r\n\xff")
    lock = json.loads(manager.lock_path.read_bytes())
    lock["commands"][relative] = {
        "project_path": relative,
        "sha256": _file_digest(target),
        "codex_skill": "mir-core:design",
    }
    manager.lock_path.write_text(json.dumps(lock))
    return manager, target


@pytest.mark.parametrize(
    "key, project_path",
    [
        pytest.param("notes.md", None, id="elsewhere"),
        pytest.param(".claude/commands/sub/old.md", None, id="nested"),
        pytest.param("../outside.md", None, id="traversal"),
        pytest.param(".claude/agents/old.md", None, id="other-kind"),
        pytest.param(".claude/commands/old.txt", None, id="non-markdown"),
        pytest.param(".claude/commands/old.md", "notes.md", id="outside-project-path"),
        pytest.param(".claude/commands/old.md", ".claude/commands/retired.md", id="mismatch"),
        pytest.param(".claude/commands/Review-code.md", None, id="current-alias"),
    ],
)
def test_forged_retired_command_refused(retired_command, key, project_path):
    manager, target = retired_command
    project = manager.project_root
    lock = json.loads(manager.lock_path.read_bytes())
    entry = lock["commands"].pop(target.relative_to(project).as_posix())
    named = project / key
    named.parent.mkdir(parents=True, exist_ok=True)
    if not named.exists():
        named.write_bytes(target.read_bytes())
    body = named.read_bytes()
    if project_path:
        (project / project_path).write_bytes(body)
    entry.update(project_path=project_path or key, sha256=_file_digest(named))
    lock["commands"][key] = entry
    manager.lock_path.write_text(json.dumps(lock))
    before = manager.lock_path.read_bytes()
    snapshot = capability_cli.snapshot_project(project)

    for apply in (False, True):
        with pytest.raises(CapabilityError, match="invalid retired commands path or lock entry"):
            manager.update("hybrid_pipeline", apply=apply)
        assert named.read_bytes() == body
        assert manager.lock_path.read_bytes() == before
        assert capability_cli.snapshot_project(project) == snapshot


def test_retired_command_with_symlink_parent_refused(retired_command, tmp_path):
    manager, target = retired_command
    outside = tmp_path / "commands"
    target.parent.rename(outside)
    target.parent.symlink_to(outside, target_is_directory=True)
    before = manager.lock_path.read_bytes()
    body = target.read_bytes()
    snapshot = capability_cli.snapshot_project(manager.project_root)
    for apply in (False, True):
        with pytest.raises(CapabilityError, match="project target parent is a symlink"):
            manager.update("hybrid_pipeline", apply=apply)
        assert target.parent.readlink() == outside
        assert (outside / target.name).read_bytes() == body
        assert manager.lock_path.read_bytes() == before
        assert capability_cli.snapshot_project(manager.project_root) == snapshot


@pytest.mark.parametrize("change", ["edit", "symlink"])
def test_retired_command_changed_before_apply(retired_command, monkeypatch, tmp_path, change):
    manager, target = retired_command
    before = manager.lock_path.read_bytes()
    lock_inode = manager.lock_path.stat().st_ino
    outside = tmp_path / "outside"
    delivered = target.read_bytes()
    outside.write_bytes(delivered)
    edited = b"local edit\r\n\xff"
    apply = manager._apply

    def change_after_plan(**kwargs):
        relative = target.relative_to(manager.project_root).as_posix()
        assert kwargs["retired"][relative] == _file_digest(target)
        if change == "edit":
            target.write_bytes(edited)
        else:
            target.unlink()
            target.symlink_to(outside)
        return apply(**kwargs)

    monkeypatch.setattr(manager, "_apply", change_after_plan)
    with pytest.raises(CapabilityError) as refusal:
        manager.update("hybrid_pipeline", apply=True)
    assert manager.lock_path.read_bytes() == before
    if change == "edit":
        assert target.read_bytes() == edited
    else:
        assert target.readlink() == outside
        assert outside.read_bytes() == delivered
    # A late refusal followed by rollback would rewrite even a byte-identical lock.
    assert manager.lock_path.stat().st_ino == lock_inode, "lock replaced before refusal"
    assert "retired file plan changed before apply" in str(refusal.value)


def test_retired_command_restored_after_registration_failure(retired_command, monkeypatch):
    manager, target = retired_command
    target.chmod(0o640)
    mode = stat.S_IMODE(target.stat().st_mode)
    body = target.read_bytes()
    before = manager.lock_path.read_bytes()
    install = manager._install_and_verify

    def fail(*args, **kwargs):
        monkeypatch.setattr(manager, "_install_and_verify", install)
        assert not target.exists()
        raise CapabilityError("injected registration failure")

    monkeypatch.setattr(manager, "_install_and_verify", fail)
    with pytest.raises(CapabilityError, match="injected registration failure"):
        manager.update("hybrid_pipeline", apply=True)
    assert manager.lock_path.read_bytes() == before
    assert target.is_file(), "removed command missing after rollback"
    assert target.read_bytes() == body
    assert stat.S_IMODE(target.stat().st_mode) == mode


def test_provider_update_refreshes_selected_native_plugin_caches(tmp_path: Path) -> None:
    project = make_project(tmp_path)
    capability_home = tmp_path / "capability-home"
    codex_home = tmp_path / "codex-home"
    runner, commands, cache_path = sticky_runtime_runner(
        capability_home / "active", codex_home, tmp_path / "claude-home"
    )
    git = CopyGit()
    manager = CapabilityManager(
        project,
        capability_home=capability_home,
        user_home=tmp_path / "user",
        codex_home=codex_home,
        git=git,
        command_runner=runner,
        which=lambda executable: f"/fake/{executable}",
    )
    manager.sync("code_app", apply=True)
    selected = manager.config.packs["code_app"].plugins
    for executable in ("claude", "codex"):
        for plugin in selected:
            (cache_path(executable, plugin) / "stale-digest.txt").write_text(
                "old", encoding="utf-8"
            )

    commands.clear()
    git.commit = "b" * 40
    assert manager.update("code_app", apply=True)["registration_status"] == "restart-required"

    for executable in ("claude", "codex"):
        for plugin in selected:
            assert not (cache_path(executable, plugin) / "stale-digest.txt").exists()
            if executable == "claude":
                remove = ["plugin", "uninstall", f"{plugin}@mir-yoke", "--scope", "user"]
                add = ["plugin", "install", f"{plugin}@mir-yoke", "--scope", "user"]
            else:
                remove = ["plugin", "remove", f"{plugin}@mir-yoke", "--json"]
                add = ["plugin", "add", f"{plugin}@mir-yoke", "--json"]
            remove_index = next(
                index for index, command in enumerate(commands) if command[1:] == remove
            )
            add_index = next(index for index, command in enumerate(commands) if command[1:] == add)
            assert remove_index < add_index


def test_rollback_removes_candidate_only_plugin_and_refreshes_previous_caches(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    project = make_project(tmp_path)
    capability_home = tmp_path / "capability-home"
    codex_home = tmp_path / "codex-home"
    runner, commands, cache_path = sticky_runtime_runner(
        capability_home / "active", codex_home, tmp_path / "claude-home"
    )
    manager = CapabilityManager(
        project,
        capability_home=capability_home,
        user_home=tmp_path / "user",
        codex_home=codex_home,
        git=CopyGit(),
        command_runner=runner,
        which=lambda executable: f"/fake/{executable}",
    )
    manager.sync("code_app", apply=True)
    previous_selected = manager.config.packs["code_app"].plugins
    candidate_only = "mir-content"
    for executable, command in (
        ("claude", ["plugin", "install", f"{candidate_only}@mir-yoke", "--scope", "user"]),
        ("codex", ["plugin", "add", f"{candidate_only}@mir-yoke", "--json"]),
    ):
        assert runner([f"/fake/{executable}", *command]).returncode == 0
    for executable in ("claude", "codex"):
        for plugin in previous_selected:
            (cache_path(executable, plugin) / "stale-previous.txt").write_text(
                "old", encoding="utf-8"
            )

    old_plugin_names = set(manager.config.plugins) - {candidate_only}
    manager.config = replace(
        manager.config,
        plugins={
            name: path for name, path in manager.config.plugins.items() if name in old_plugin_names
        },
        plugin_kinds={
            name: kind
            for name, kind in manager.config.plugin_kinds.items()
            if name in old_plugin_names
        },
        plugin_skills={
            name: skills
            for name, skills in manager.config.plugin_skills.items()
            if name in old_plugin_names
        },
        plugin_hooks={
            name: hooks
            for name, hooks in manager.config.plugin_hooks.items()
            if name in old_plugin_names
        },
    )
    previous_receipt = json.loads((capability_home / "active.json").read_text(encoding="utf-8"))
    previous_receipt["materialized_plugins"] = {
        plugin: _tree_digest(capability_home / "active" / "plugins" / plugin)
        for plugin in old_plugin_names
    }
    previous_receipt["marketplaces"] = {}
    from mir.core.capabilities import manager as capability_manager

    monkeypatch.setattr(capability_manager, "_validate_marketplaces", lambda *_args: {})

    commands.clear()
    assert manager._rollback_runtime_registration(
        [*previous_selected, candidate_only], previous_receipt
    )
    for executable in ("claude", "codex"):
        assert not cache_path(executable, candidate_only).exists()
        for plugin in previous_selected:
            assert not (cache_path(executable, plugin) / "stale-previous.txt").exists()
        if executable == "claude":
            remove = ["plugin", "uninstall", f"{candidate_only}@mir-yoke", "--scope", "user"]
        else:
            remove = ["plugin", "remove", f"{candidate_only}@mir-yoke", "--json"]
        assert any(command[1:] == remove for command in commands)


def test_profile_materializes_only_its_selected_agent_pack(tmp_path: Path) -> None:
    project = make_project(tmp_path, real_derivatives=True)
    standard = load_capability_config(ROOT / "config/capability-sources.json")
    assert all(not pack.agents for pack in standard.packs.values())
    git = SyntheticRoleGit(project)
    for source_path in git.roles:
        target = project / source_path
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(f"---\nname: {Path(source_path).stem}\n"
                          "description: Synthetic role\n---\n# Synthetic role\n",
                          encoding="utf-8")
    stale_codex_agent = project / ".codex" / "agents" / "stale-agent.toml"
    stale_codex_agent.parent.mkdir(parents=True)
    stale_codex_agent.write_text('name = "stale-agent"\n', encoding="utf-8")
    capability_home = tmp_path / "capability-home"
    codex_home = tmp_path / "codex-home"
    manager = CapabilityManager(
        project,
        capability_home=capability_home,
        user_home=tmp_path / "user",
        codex_home=codex_home,
        git=git,
        command_runner=runtime_with_real_derivatives(capability_home / "active", codex_home),
        which=lambda executable: f"/fake/{executable}",
    )

    manager.sync("content_workspace", apply=True)

    selected = set(manager.config.packs["content_workspace"].agents)
    assert selected and selected < set(manager.config.agents)
    preserved = set(manager.config.provider_local_agents)
    for source_path in manager.config.agents:
        assert (project / source_path).exists() is (
            source_path in selected or source_path in preserved
        )
    # No prior delivery proof or cleanup grant: keep the unrelated orphan (Q3).
    assert {path.stem for path in (project / ".codex" / "agents").glob("*.toml")} == {
        Path(source_path).stem for source_path in selected | preserved
    } | {"stale-agent"}


def test_should_keep_global_plugin_union_for_two_consumers(tmp_path: Path) -> None:
    capability_home = tmp_path / "capability-home"
    codex_home = tmp_path / "codex-home"
    runner = runtime_runner(capability_home / "active", codex_home)
    first = CapabilityManager(
        make_project(tmp_path, "first"),
        capability_home=capability_home,
        user_home=tmp_path / "user",
        codex_home=codex_home,
        git=CopyGit(),
        command_runner=runner,
        which=lambda executable: f"/fake/{executable}",
    )
    second = CapabilityManager(
        make_project(tmp_path, "second"),
        capability_home=capability_home,
        user_home=tmp_path / "user",
        codex_home=codex_home,
        git=CopyGit(),
        command_runner=runner,
        which=lambda executable: f"/fake/{executable}",
    )

    first.sync("hybrid_pipeline", apply=True)
    second.sync("code_app", apply=True)

    expected = {"mir-core", "mir-code", "mir-content", "mir-lifecycle-hooks"}
    registry = json.loads(first.registry_path.read_text(encoding="utf-8"))
    receipt = json.loads(first.active_receipt_path.read_text(encoding="utf-8"))
    codex = tomllib.loads((codex_home / "config.toml").read_text(encoding="utf-8"))
    assert set(registry["active_plugins"]) == expected
    assert set(receipt["plugins"]) == expected
    assert {key.split("@", 1)[0] for key in codex["plugins"]} == expected
    assert first.status()["active_integrity"] is True
    assert second.status()["active_integrity"] is True


def test_should_report_healthy_provider_for_global_only_consumer_without_local_config(
    tmp_path: Path,
) -> None:
    capability_home = tmp_path / "capability-home"
    codex_home = tmp_path / "codex-home"
    runner = runtime_runner(capability_home / "active", codex_home)
    enrolled = CapabilityManager(
        make_project(tmp_path, "enrolled"),
        capability_home=capability_home,
        user_home=tmp_path / "user",
        codex_home=codex_home,
        git=CopyGit(),
        command_runner=runner,
        which=lambda executable: f"/fake/{executable}",
    )
    enrolled.sync("hybrid_pipeline", apply=True)

    global_only = tmp_path / "global-only"
    global_only.mkdir()
    manager = CapabilityManager(
        global_only,
        capability_home=capability_home,
        user_home=tmp_path / "user",
        codex_home=codex_home,
        command_runner=runner,
        which=lambda executable: f"/fake/{executable}",
    )

    result = manager.status()

    assert result["scope"] == "provider"
    assert result["provider_ready"] is True
    assert result["consumer"]["status"] == "not-enrolled"
    assert result["collisions"] == []


def test_should_mark_global_only_provider_unhealthy_when_active_config_digest_drifts(
    tmp_path: Path,
) -> None:
    capability_home = tmp_path / "capability-home"
    codex_home = tmp_path / "codex-home"
    runner = runtime_runner(capability_home / "active", codex_home)
    enrolled = CapabilityManager(
        make_project(tmp_path, "enrolled"),
        capability_home=capability_home,
        user_home=tmp_path / "user",
        codex_home=codex_home,
        git=CopyGit(),
        command_runner=runner,
        which=lambda executable: f"/fake/{executable}",
    )
    enrolled.sync("hybrid_pipeline", apply=True)
    active_config = capability_home / "active" / "config" / "capability-sources.json"
    payload = json.loads(active_config.read_text(encoding="utf-8"))
    payload["source"]["ref"] = "tampered"
    active_config.write_text(json.dumps(payload), encoding="utf-8")
    assert enrolled.status()["provider_ready"] is False

    global_only = tmp_path / "global-only"
    global_only.mkdir()
    result = CapabilityManager(
        global_only,
        capability_home=capability_home,
        user_home=tmp_path / "user",
        codex_home=codex_home,
        command_runner=runner,
        which=lambda executable: f"/fake/{executable}",
    ).status()

    assert result["provider_ready"] is False
    assert result["config_status"] == "missing-or-tampered"


def test_global_only_status_reports_common_skill_collision_without_tree_snapshot(
    tmp_path: Path,
) -> None:
    capability_home = tmp_path / "capability-home"
    codex_home = tmp_path / "codex-home"
    runner = runtime_runner(capability_home / "active", codex_home)
    CapabilityManager(
        make_project(tmp_path, "enrolled"),
        capability_home=capability_home,
        user_home=tmp_path / "user",
        codex_home=codex_home,
        git=CopyGit(),
        command_runner=runner,
        which=lambda executable: f"/fake/{executable}",
    ).sync("hybrid_pipeline", apply=True)
    global_only = tmp_path / "global-only"
    raw_skill = global_only / ".claude" / "skills" / "design"
    raw_skill.mkdir(parents=True)
    (raw_skill / "SKILL.md").write_text("local\n", encoding="utf-8")

    result = CapabilityManager(
        global_only,
        capability_home=capability_home,
        user_home=tmp_path / "user",
        codex_home=codex_home,
        command_runner=runner,
        which=lambda executable: f"/fake/{executable}",
    ).status()

    assert result["provider_ready"] is True
    assert str(raw_skill) in result["collisions"]


def test_should_mark_global_only_provider_unhealthy_when_receipt_source_drifts(
    tmp_path: Path,
) -> None:
    capability_home = tmp_path / "capability-home"
    codex_home = tmp_path / "codex-home"
    runner = runtime_runner(capability_home / "active", codex_home)
    enrolled = CapabilityManager(
        make_project(tmp_path, "enrolled"),
        capability_home=capability_home,
        user_home=tmp_path / "user",
        codex_home=codex_home,
        git=CopyGit(),
        command_runner=runner,
        which=lambda executable: f"/fake/{executable}",
    )
    enrolled.sync("hybrid_pipeline", apply=True)
    receipt_path = capability_home / "active.json"
    receipt = json.loads(receipt_path.read_text(encoding="utf-8"))
    receipt["source_url"] = "https://example.invalid/mir-yoke.git"
    receipt_path.write_text(json.dumps(receipt), encoding="utf-8")

    global_only = tmp_path / "global-only"
    global_only.mkdir()
    result = CapabilityManager(
        global_only,
        capability_home=capability_home,
        user_home=tmp_path / "user",
        codex_home=codex_home,
        command_runner=runner,
        which=lambda executable: f"/fake/{executable}",
    ).status()

    assert result["provider_ready"] is False


def test_global_only_status_rejects_missing_or_symlinked_bound_active_config(
    tmp_path: Path,
) -> None:
    capability_home = tmp_path / "capability-home"
    codex_home = tmp_path / "codex-home"
    runner = runtime_runner(capability_home / "active", codex_home)
    enrolled = CapabilityManager(
        make_project(tmp_path, "enrolled"),
        capability_home=capability_home,
        user_home=tmp_path / "user",
        codex_home=codex_home,
        git=CopyGit(),
        command_runner=runner,
        which=lambda executable: f"/fake/{executable}",
    )
    enrolled.sync("hybrid_pipeline", apply=True)
    config_dir = capability_home / "active" / "config"
    outside = tmp_path / "outside-config"
    shutil.move(str(config_dir), outside)
    config_dir.symlink_to(tmp_path / "missing-config", target_is_directory=True)

    global_only = tmp_path / "global-only"
    global_only.mkdir()
    result = CapabilityManager(
        global_only,
        capability_home=capability_home,
        user_home=tmp_path / "user",
        codex_home=codex_home,
        command_runner=runner,
        which=lambda executable: f"/fake/{executable}",
    ).status()

    assert result["provider_ready"] is False
    assert result["config_status"] == "missing-or-tampered"


def test_enrolled_status_accepts_genuine_legacy_active_config_fallback(tmp_path: Path) -> None:
    capability_home = tmp_path / "capability-home"
    codex_home = tmp_path / "codex-home"
    runner = runtime_runner(capability_home / "active", codex_home)
    enrolled = CapabilityManager(
        make_project(tmp_path, "enrolled"),
        capability_home=capability_home,
        user_home=tmp_path / "user",
        codex_home=codex_home,
        git=CopyGit(),
        command_runner=runner,
        which=lambda executable: f"/fake/{executable}",
    )
    enrolled.sync("hybrid_pipeline", apply=True)
    shutil.rmtree(capability_home / "active" / "config")
    receipt_path = capability_home / "active.json"
    receipt = json.loads(receipt_path.read_text(encoding="utf-8"))
    receipt.pop("config_sha256")
    receipt_path.write_text(json.dumps(receipt), encoding="utf-8")

    assert enrolled.status()["provider_ready"] is True


def test_global_only_status_requires_host_runtime_activation(tmp_path: Path) -> None:
    capability_home = tmp_path / "capability-home"
    codex_home = tmp_path / "codex-home"
    runner = runtime_runner(capability_home / "active", codex_home)
    CapabilityManager(
        make_project(tmp_path, "enrolled"),
        capability_home=capability_home,
        user_home=tmp_path / "user",
        codex_home=codex_home,
        git=CopyGit(),
        command_runner=runner,
        which=lambda executable: f"/fake/{executable}",
    ).sync("hybrid_pipeline", apply=True)

    def disabled_runner(args: list[str], **kwargs: object) -> subprocess.CompletedProcess[str]:
        if args[1:3] == ["plugin", "list"]:
            return subprocess.CompletedProcess(args, 0, "[]", "")
        return runner(args, **kwargs)

    global_only = tmp_path / "global-only"
    global_only.mkdir()
    status = CapabilityManager(
        global_only,
        capability_home=capability_home,
        user_home=tmp_path / "user",
        codex_home=codex_home,
        command_runner=disabled_runner,
        which=lambda executable: f"/fake/{executable}",
    ).status()

    assert status["provider_ready"] is False
    assert status["activation"]["status"] == "cli-evidence-missing"


def test_should_find_global_only_provider_from_codex_marketplace_without_home_argument(
    tmp_path: Path,
) -> None:
    capability_home = tmp_path / "external-capability-home"
    codex_home = tmp_path / "codex-home"
    runner = runtime_runner(capability_home / "active", codex_home)
    enrolled = CapabilityManager(
        make_project(tmp_path, "enrolled"),
        capability_home=capability_home,
        user_home=tmp_path / "user",
        codex_home=codex_home,
        git=CopyGit(),
        command_runner=runner,
        which=lambda executable: f"/fake/{executable}",
    )
    enrolled.sync("hybrid_pipeline", apply=True)

    global_only = tmp_path / "global-only"
    global_only.mkdir()
    manager = CapabilityManager(
        global_only,
        user_home=tmp_path / "user",
        codex_home=codex_home,
        command_runner=runner,
        which=lambda executable: f"/fake/{executable}",
    )

    assert manager.capability_home == capability_home
    assert manager.status()["provider_ready"] is True


def test_explicit_malformed_config_should_not_fall_back_to_provider_status(tmp_path: Path) -> None:
    malformed = tmp_path / "malformed.json"
    malformed.write_text("{not-json", encoding="utf-8")

    with pytest.raises(CapabilityConfigError, match="invalid capability source JSON"):
        CapabilityManager(
            tmp_path,
            config_path=malformed,
            user_home=tmp_path / "user",
            account_home=tmp_path / "account",
            codex_home=tmp_path / "codex",
        )


def test_local_config_without_enrollment_reports_not_enrolled(tmp_path: Path) -> None:
    project = make_project(tmp_path)
    status = CapabilityManager(
        project,
        capability_home=tmp_path / "capability-home",
        user_home=tmp_path / "user",
    ).status()

    assert status["scope"] == "consumer"
    assert status["consumer"] == {"status": "not-enrolled"}


def test_should_serialize_concurrent_sync_before_preserving_both_consumers(
    tmp_path: Path,
) -> None:
    capability_home = tmp_path / "capability-home"
    codex_home = tmp_path / "codex-home"
    runner = runtime_runner(capability_home / "active", codex_home)
    managers = (
        CapabilityManager(
            make_project(tmp_path, "first"),
            capability_home=capability_home,
            user_home=tmp_path / "user",
            codex_home=codex_home,
            git=CopyGit(),
            command_runner=runner,
            which=lambda executable: f"/fake/{executable}",
        ),
        CapabilityManager(
            make_project(tmp_path, "second"),
            capability_home=capability_home,
            user_home=tmp_path / "user",
            codex_home=codex_home,
            git=CopyGit(),
            command_runner=runner,
            which=lambda executable: f"/fake/{executable}",
        ),
    )

    with ThreadPoolExecutor(max_workers=2) as executor:
        futures = (
            executor.submit(managers[0].sync, "hybrid_pipeline", apply=True),
            executor.submit(managers[1].sync, "code_app", apply=True),
        )
        completed: list[int] = []
        rejected: list[int] = []
        for index, future in enumerate(futures):
            try:
                result = future.result()
            except CapabilityError as exc:
                assert "another capability apply is active" in str(exc)
                rejected.append(index)
            else:
                assert result["registration_status"] == "restart-required"
                completed.append(index)

    assert completed
    for index in rejected:
        retry_profile = "hybrid_pipeline" if index == 0 else "code_app"
        assert (
            managers[index].sync(retry_profile, apply=True)["registration_status"]
            == "restart-required"
        )

    registry = json.loads(managers[0].registry_path.read_text(encoding="utf-8"))
    assert len(registry["consumers"]) == 2
    assert set(registry["active_plugins"]) == {
        "mir-core",
        "mir-code",
        "mir-content",
        "mir-lifecycle-hooks",
    }


def test_should_restore_exact_plugin_set_when_profile_update_rolls_back(
    tmp_path: Path,
) -> None:
    project = make_project(tmp_path)
    capability_home = tmp_path / "capability-home"
    codex_home = tmp_path / "codex-home"
    base_runner = runtime_runner(capability_home / "active", codex_home)
    fail_derivative_once = False

    def runner(args: list[str], **kwargs: object) -> subprocess.CompletedProcess[str]:
        nonlocal fail_derivative_once
        if Path(args[0]).stem == "bash" and fail_derivative_once:
            fail_derivative_once = False
            return subprocess.CompletedProcess(args, 1, "", "forced derivative failure")
        return base_runner(args, **kwargs)

    manager = CapabilityManager(
        project,
        capability_home=capability_home,
        user_home=tmp_path / "user",
        codex_home=codex_home,
        git=CopyGit(),
        command_runner=runner,
        which=lambda executable: f"/fake/{executable}",
    )
    manager.sync("code_app", apply=True)
    fail_derivative_once = True

    with pytest.raises(CapabilityError, match="local rollback was complete"):
        manager.sync("content_workspace", apply=True)

    codex = tomllib.loads((codex_home / "config.toml").read_text(encoding="utf-8"))
    assert {key.split("@", 1)[0] for key in codex["plugins"]} == {
        "mir-core",
        "mir-code",
        "mir-lifecycle-hooks",
    }


def test_rollback_rejects_inflated_schema2_prior_consumer_union_before_commands(
    tmp_path: Path,
) -> None:
    project = make_project(tmp_path)
    capability_home = tmp_path / "capability-home"
    codex_home = tmp_path / "codex-home"
    base_runner = runtime_runner(capability_home / "active", codex_home)
    fail_derivative_once = False
    commands: list[list[str]] = []

    def runner(args: list[str], **kwargs: object) -> subprocess.CompletedProcess[str]:
        nonlocal fail_derivative_once
        commands.append(args)
        if Path(args[0]).stem == "bash" and fail_derivative_once:
            fail_derivative_once = False
            return subprocess.CompletedProcess(args, 1, "", "forced derivative failure")
        return base_runner(args, **kwargs)

    manager = CapabilityManager(
        project,
        capability_home=capability_home,
        user_home=tmp_path / "user",
        codex_home=codex_home,
        git=CopyGit(),
        command_runner=runner,
        which=lambda executable: f"/fake/{executable}",
    )
    manager.sync("code_app", apply=True)
    receipt = json.loads(manager.active_receipt_path.read_text(encoding="utf-8"))
    registry = json.loads(manager.registry_path.read_text(encoding="utf-8"))
    inflated_digest = receipt["materialized_plugins"]["mir-content"]
    receipt["plugins"]["mir-content"] = inflated_digest
    registry["active_plugins"]["mir-content"] = inflated_digest
    manager.active_receipt_path.write_text(json.dumps(receipt), encoding="utf-8")
    manager.registry_path.write_text(json.dumps(registry), encoding="utf-8")
    commands.clear()
    fail_derivative_once = True

    with pytest.raises(CapabilityError, match="local rollback was incomplete"):
        manager.sync("code_app", apply=True)

    assert not any(
        args[1:3] in (["plugin", "install"], ["plugin", "add"]) and "mir-content@mir-yoke" in args
        for args in commands
    )


def test_apply_rejects_symlinked_codex_before_derivative_generation(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    project = make_project(tmp_path)
    capability_home = tmp_path / "capability-home"
    codex_home = tmp_path / "codex-home"
    manager = CapabilityManager(
        project,
        capability_home=capability_home,
        user_home=tmp_path / "user",
        codex_home=codex_home,
        git=CopyGit(),
        command_runner=runtime_runner(capability_home / "active", codex_home),
        which=lambda executable: f"/fake/{executable}",
    )
    original_install = manager._install_and_verify
    outside = tmp_path / "outside-codex"

    def install_then_redirect(*args: object, **kwargs: object) -> dict[str, object]:
        result = original_install(*args, **kwargs)
        shutil.move(str(project / ".codex"), outside)
        (project / ".codex").symlink_to(outside, target_is_directory=True)
        return result

    monkeypatch.setattr(manager, "_install_and_verify", install_then_redirect)

    with pytest.raises(CapabilityError, match="local rollback was incomplete"):
        manager.sync("code_app", apply=True)

    assert ".codex/hooks.json" in manager._missing_project_paths()
    assert not (outside / "agents").exists()
    assert not (outside / "README.md").exists()


def test_apply_rejects_symlinked_codex_hooks_before_derivative_generation(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    project = make_project(tmp_path)
    capability_home = tmp_path / "capability-home"
    codex_home = tmp_path / "codex-home"
    manager = CapabilityManager(
        project,
        capability_home=capability_home,
        user_home=tmp_path / "user",
        codex_home=codex_home,
        git=CopyGit(),
        command_runner=runtime_runner(capability_home / "active", codex_home),
        which=lambda executable: f"/fake/{executable}",
    )
    original_install = manager._install_and_verify
    outside = tmp_path / "outside-hooks"
    (project / ".codex" / "hooks").mkdir()

    def install_then_redirect(*args: object, **kwargs: object) -> dict[str, object]:
        result = original_install(*args, **kwargs)
        shutil.move(str(project / ".codex" / "hooks"), outside)
        (outside / "marker").write_text("preserve\n", encoding="utf-8")
        (project / ".codex" / "hooks").symlink_to(outside, target_is_directory=True)
        return result

    monkeypatch.setattr(manager, "_install_and_verify", install_then_redirect)

    with pytest.raises(CapabilityError, match="local rollback was incomplete"):
        manager.sync("code_app", apply=True)

    assert (outside / "marker").read_text(encoding="utf-8") == "preserve\n"
    assert not (outside / "lib").exists()


def test_apply_rejects_replaced_project_root_before_generator_execution(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    project = make_project(tmp_path)
    capability_home = tmp_path / "capability-home"
    codex_home = tmp_path / "codex-home"
    commands: list[list[str]] = []
    base_runner = runtime_runner(capability_home / "active", codex_home)

    def runner(args: list[str], **kwargs: object) -> subprocess.CompletedProcess[str]:
        commands.append(args)
        return base_runner(args, **kwargs)

    manager = CapabilityManager(
        project,
        capability_home=capability_home,
        user_home=tmp_path / "user",
        codex_home=codex_home,
        git=CopyGit(),
        command_runner=runner,
        which=lambda executable: f"/fake/{executable}",
    )
    original_install = manager._install_and_verify
    replacement_lock = project / ".mir" / "capability-lock.json"

    def install_then_replace_root(*args: object, **kwargs: object) -> dict[str, object]:
        result = original_install(*args, **kwargs)
        project.rename(tmp_path / "original-project")
        project.mkdir()
        replacement_lock.parent.mkdir()
        replacement_lock.write_text("replacement sentinel\n", encoding="utf-8")
        return result

    monkeypatch.setattr(manager, "_install_and_verify", install_then_replace_root)

    with pytest.raises(CapabilityError, match="local rollback was incomplete"):
        manager.sync("code_app", apply=True)

    assert not any(Path(args[0]).stem == "bash" for args in commands)
    assert replacement_lock.read_text(encoding="utf-8") == "replacement sentinel\n"


def test_should_restore_local_state_when_apply_is_interrupted(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    project = make_project(tmp_path)
    capability_home = tmp_path / "capability-home"
    codex_home = tmp_path / "codex-home"
    manager = CapabilityManager(
        project,
        capability_home=capability_home,
        user_home=tmp_path / "user",
        codex_home=codex_home,
        git=CopyGit(),
        command_runner=runtime_runner(capability_home / "active", codex_home),
        which=lambda executable: f"/fake/{executable}",
    )
    interrupted = False

    def interrupt_once(*, raise_on_error: bool = True) -> bool:
        nonlocal interrupted
        if not interrupted:
            interrupted = True
            raise KeyboardInterrupt
        return True

    monkeypatch.setattr(manager, "_regenerate_agent_derivatives", interrupt_once)

    with pytest.raises(KeyboardInterrupt):
        manager.sync("code_app", apply=True)

    assert not manager.active_path.exists()
    assert not manager.lock_path.exists()
    assert not manager.active_receipt_path.exists()
    assert not any((project / path).exists() for path in manager.config.commands)


# @spec CR-004 FR-005
def test_check_is_read_only_for_project_and_capability_home(tmp_path: Path) -> None:
    project = make_project(tmp_path)
    capability_home = tmp_path / "capability-home"
    manager = CapabilityManager(
        project,
        capability_home=capability_home,
        user_home=tmp_path / "user",
        git=CopyGit(),
    )
    result = manager.check("hybrid_pipeline")
    assert result["dry_run"] is True
    assert result["ready_to_apply"] is True
    assert not (project / ".mir" / "capability-lock.json").exists()
    assert not capability_home.exists()


def test_finalize_requires_runtime_path_hash_evidence(tmp_path: Path) -> None:
    project = make_project(tmp_path)
    capability_home = tmp_path / "capability-home"
    codex_home = tmp_path / "codex-home"
    runner = runtime_runner(capability_home / "active", codex_home)
    base = CapabilityManager(
        project,
        capability_home=capability_home,
        user_home=tmp_path / "user",
        codex_home=codex_home,
        git=CopyGit(),
        command_runner=runner,
        which=lambda executable: f"/fake/{executable}",
    )
    base.sync("content_workspace", apply=True)

    manager = CapabilityManager(
        project,
        capability_home=capability_home,
        user_home=tmp_path / "user",
        codex_home=codex_home,
        git=CopyGit(),
        command_runner=runner,
        which=lambda executable: f"/fake/{executable}",
    )
    assert manager.finalize()["ready_to_finalize"] is False
    with pytest.raises(CapabilityError, match="runtime skill discovery"):
        manager.finalize(apply=True, after_restart=True)
    attest_codex_runtime(manager)
    assert manager.finalize()["ready_to_finalize"] is False
    discovery = manager.finalize()["discovery"]
    assert discovery["required_runtimes"] == ["claude-code", "codex-cli-desktop"]
    assert discovery["runtimes"]["claude-code"]["status"] == "missing"
    with pytest.MonkeyPatch.context() as monkeypatch:
        monkeypatch.setenv("CLAUDE_SESSION_ID", "claude-new-session")
        manager.attest(
            "claude-code",
            observed_skills(manager),
            observed_hooks(manager),
            apply=True,
        )
    assert manager.finalize()["ready_to_finalize"] is True
    finalized = manager.finalize(apply=True, after_restart=True)
    assert finalized["activation"]["status"] == "active"
    assert manager.status()["ready"] is True


def test_finalize_requires_fresh_observation_of_selected_plugin_hooks(
    tmp_path: Path,
) -> None:
    project = make_project(tmp_path)
    capability_home = tmp_path / "capability-home"
    codex_home = tmp_path / "codex-home"
    manager = CapabilityManager(
        project,
        capability_home=capability_home,
        user_home=tmp_path / "user",
        codex_home=codex_home,
        git=CopyGit(),
        command_runner=runtime_runner(capability_home / "active", codex_home),
        which=lambda executable: f"/fake/{executable}",
    )
    manager.sync("content_workspace", apply=True)

    # Runtime installation/listing only proves registration, not hook execution.
    assert manager.finalize()["ready_to_finalize"] is False
    skills = observed_skills(manager)
    hooks = observed_hooks(manager)
    with pytest.MonkeyPatch.context() as monkeypatch:
        monkeypatch.setenv("CODEX_THREAD_ID", "codex-new-session")
        with pytest.raises(CapabilityError, match="missing expected hooks"):
            manager.attest("codex-cli-desktop", skills, apply=True)
        codex_receipt = manager.attest("codex-cli-desktop", skills, hooks, apply=True)
        monkeypatch.setenv("CLAUDE_SESSION_ID", "claude-new-session")
        claude_receipt = manager.attest("claude-code", skills, hooks, apply=True)

    assert codex_receipt["attestation_kind"] == "operator-observed-runtime-catalog-and-hooks"
    assert claude_receipt["attestation_kind"] == "operator-observed-runtime-catalog-and-hooks"
    assert codex_receipt["missing_hooks"] == []
    receipt = json.loads(manager.active_receipt_path.read_text(encoding="utf-8"))
    discovery = receipt["discovery"][_consumer_key(project)]
    assert discovery["codex-cli-desktop"]["observed_hooks"] == hooks
    assert discovery["claude-code"]["observed_hooks"] == hooks
    assert manager.finalize()["ready_to_finalize"] is True


def test_skills_only_legacy_attestation_does_not_require_hook_observations(
    tmp_path: Path,
) -> None:
    project = make_project(tmp_path)
    use_schema2_capability_source(project)
    capability_home = tmp_path / "capability-home"
    codex_home = tmp_path / "codex-home"
    manager = CapabilityManager(
        project,
        capability_home=capability_home,
        user_home=tmp_path / "user",
        codex_home=codex_home,
        git=CopyGit(),
        command_runner=runtime_runner(capability_home / "active", codex_home),
        which=lambda executable: f"/fake/{executable}",
    )
    manager.sync("content_workspace", apply=True)
    skills = observed_skills(manager)
    assert observed_hooks(manager) == []

    with pytest.MonkeyPatch.context() as monkeypatch:
        monkeypatch.setenv("CODEX_THREAD_ID", "codex-new-session")
        manager.attest("codex-cli-desktop", skills, apply=True)
        monkeypatch.setenv("CLAUDE_SESSION_ID", "claude-new-session")
        manager.attest("claude-code", skills, apply=True)

    assert manager.finalize()["ready_to_finalize"] is True


def test_claude_plugin_id_is_normalized_for_runtime_evidence(tmp_path: Path) -> None:
    project = make_project(tmp_path)
    capability_home = tmp_path / "capability-home"
    codex_home = tmp_path / "codex-home"
    base_runner = runtime_runner(capability_home / "active", codex_home)

    def claude_id_runner(args: list[str], **kwargs: object) -> subprocess.CompletedProcess[str]:
        if Path(args[0]).name != "claude" or args[1:3] != ["plugin", "list"]:
            return base_runner(args, **kwargs)
        listed = base_runner(args, **kwargs)
        entries = json.loads(listed.stdout)
        for entry in entries:
            entry["id"] = f"{entry.pop('name')}@mir-yoke"
            entry["installPath"] = entry.pop("installedPath")
        return subprocess.CompletedProcess(args, 0, json.dumps(entries), "")

    manager = CapabilityManager(
        project,
        capability_home=capability_home,
        user_home=tmp_path / "user",
        codex_home=codex_home,
        git=CopyGit(),
        command_runner=claude_id_runner,
        which=lambda executable: f"/fake/{executable}",
    )
    manager.sync("content_workspace", apply=True)

    attest_both_runtimes(manager)
    assert manager.finalize()["ready_to_finalize"] is True


def test_claude_project_scoped_plugin_cannot_satisfy_central_activation(
    tmp_path: Path,
) -> None:
    project = make_project(tmp_path)
    capability_home = tmp_path / "capability-home"
    codex_home = tmp_path / "codex-home"
    base_runner = runtime_runner(capability_home / "active", codex_home)
    listed_scope = {"value": "user"}

    def scoped_runner(args: list[str], **kwargs: object) -> subprocess.CompletedProcess[str]:
        listed = base_runner(args, **kwargs)
        if Path(args[0]).name != "claude" or args[1:3] != ["plugin", "list"]:
            return listed
        entries = json.loads(listed.stdout)
        for entry in entries:
            entry["scope"] = listed_scope["value"]
        return subprocess.CompletedProcess(args, 0, json.dumps(entries), "")

    manager = CapabilityManager(
        project,
        capability_home=capability_home,
        user_home=tmp_path / "user",
        codex_home=codex_home,
        git=CopyGit(),
        command_runner=scoped_runner,
        which=lambda executable: f"/fake/{executable}",
    )
    manager.sync("content_workspace", apply=True)

    listed_scope["value"] = "project"
    activation = manager.finalize()["activation"]

    assert activation["status"] == "cli-evidence-missing"
    assert activation["runtimes"]["claude-code"]["verified"] is False
    assert {
        evidence["status"] for evidence in activation["runtimes"]["claude-code"]["plugins"].values()
    } == {"scope-mismatch"}


def test_project_switch_is_not_install_record(tmp_path: Path) -> None:
    """ADR-89 2.2, amendment of 2026-12-12: a repository's plugin switch is no install record.

    Both CLIs report one account row per plugin whose `enabled` value is the effective value of
    the folder the list command runs in. The verifier therefore lists from the account homes,
    where a consumer repository's switch is not read.
    """
    project = make_project(tmp_path)
    capability_home = tmp_path / "capability-home"
    codex_home = tmp_path / "codex-home"
    user_home = tmp_path / "user"
    user_home.mkdir()
    base_runner = runtime_runner(capability_home / "active", codex_home)
    listed_from: dict[str, set[Path]] = {"claude": set(), "codex": set()}

    def switched_runner(args: list[str], **kwargs: object) -> subprocess.CompletedProcess[str]:
        listed = base_runner(args, **kwargs)
        executable = Path(args[0]).name
        if executable not in listed_from or args[1:3] != ["plugin", "list"]:
            return listed
        cwd = Path(str(kwargs["cwd"]))
        listed_from[executable].add(cwd)
        if cwd != project:
            return listed
        payload = json.loads(listed.stdout)
        for entry in payload if executable == "claude" else payload["installed"]:
            entry["enabled"] = False  # As listed inside a repository that switched it off.
        return subprocess.CompletedProcess(args, 0, json.dumps(payload), "")

    manager = CapabilityManager(
        project,
        capability_home=capability_home,
        user_home=user_home,
        codex_home=codex_home,
        git=CopyGit(),
        command_runner=switched_runner,
        which=lambda executable: f"/fake/{executable}",
    )
    manager.sync("content_workspace", apply=True)

    activation = manager.finalize()["activation"]

    assert listed_from == {"claude": {user_home}, "codex": {codex_home}}
    assert activation["runtimes"]["claude-code"]["verified"] is True
    assert activation["runtimes"]["codex-cli-desktop"]["verified"] is True


def _claude_rows_manager(tmp_path: Path, rewrite) -> CapabilityManager:
    """A manager whose Claude plugin list passes through `rewrite` once `armed` is set."""
    project = make_project(tmp_path)
    capability_home = tmp_path / "capability-home"
    codex_home = tmp_path / "codex-home"
    base_runner = runtime_runner(capability_home / "active", codex_home)

    def rows_runner(args: list[str], **kwargs: object) -> subprocess.CompletedProcess[str]:
        listed = base_runner(args, **kwargs)
        if Path(args[0]).name != "claude" or args[1:3] != ["plugin", "list"]:
            return listed
        entries = rewrite(json.loads(listed.stdout))
        return subprocess.CompletedProcess(args, 0, json.dumps(entries), "")

    return CapabilityManager(
        project,
        capability_home=capability_home,
        user_home=tmp_path / "user",
        codex_home=codex_home,
        git=CopyGit(),
        command_runner=rows_runner,
        which=lambda executable: f"/fake/{executable}",
    )


def _project_rows(entries: list[dict[str, object]], count: int) -> list[dict[str, object]]:
    return [
        {**entry, "scope": "project", "projectPath": f"/repositories/consumer-{index}"}
        for entry in entries
        for index in range(count)
    ]


def test_claude_project_rows_beside_the_account_row_keep_the_install_verified(
    tmp_path: Path,
) -> None:
    """ADR-89 2.2: a repository that switches a plugin on adds its own project-scope row.

    Claude lists those rows from the account home too, one per repository, with the account
    row's install path. They are switches, not install records: an install and its way back
    must still verify, with the account row as the one install record.
    """
    manager = _claude_rows_manager(
        tmp_path, lambda entries: [*_project_rows(entries, 3), *entries]
    )

    manager.sync("content_workspace", apply=True)  # Raised "registration failed" before.

    activation = manager.finalize()["activation"]
    assert activation["runtimes"]["claude-code"]["verified"] is True
    assert {
        evidence["status"] for evidence in activation["runtimes"]["claude-code"]["plugins"].values()
    } == {"enabled"}


def _moving_rows_manager(tmp_path: Path, rows, *, rollback=False, list_failure=None):
    manager = _claude_rows_manager(tmp_path, lambda entries: entries)
    manager.sync("code_app", apply=True)
    base = manager.command_runner
    account = str(manager.active_path / "plugins" / "mir-core")
    moves, codex = [], []

    def runner(args: list[str], **kwargs: object) -> subprocess.CompletedProcess[str]:
        nonlocal account, rollback, list_failure
        if args[0] == "/fake/codex":
            codex.append(args[1:])
            if rollback and args[1:3] == ["plugin", "list"]:
                rollback = False
                account = str(tmp_path / "old")
                return subprocess.CompletedProcess(args, 1, "", "forced probe failure")
        if args[:3] == ["/fake/claude", "plugin", "update"]:
            assert args[3:] == ["mir-core@mir-yoke", "--scope", "project", "--json"]
            project = kwargs["cwd"]
            assert project in rows
            rows[project] = account
            moves.append((project, account))
            return subprocess.CompletedProcess(args, 0, "{}", "")
        result = base(args, **kwargs)
        if args == ["/fake/claude", "plugin", "list", "--json"]:
            if list_failure is not None:
                code, output = list_failure
                list_failure = None
                return subprocess.CompletedProcess(args, code, output, "")
            entries = json.loads(result.stdout)
            user = next(entry for entry in entries if entry["name"] == "mir-core")
            user["installedPath"] = account
            entries.extend(
                {**user, "scope": "project", "projectPath": str(path), "installedPath": value}
                for path, value in rows.items()
            )
            return subprocess.CompletedProcess(args, 0, json.dumps(entries), "")
        return result

    manager.command_runner = runner
    return manager, moves, codex, account


def _register_rows(manager):
    plugins = json.loads(manager.lock_path.read_text(encoding="utf-8"))["plugins"]
    return manager._install_and_verify(manager._registration_plan(list(plugins)), plugins)


def test_claude_project_rows_move_only_stale_paths(tmp_path: Path) -> None:
    rows = {}
    manager, moves, codex, account = _moving_rows_manager(tmp_path, rows)
    first, second = tmp_path / "one", tmp_path / "two"
    first.mkdir()
    second.mkdir()
    rows.update({first: "old", second: "old", tmp_path: account})

    result = _register_rows(manager)

    assert moves == [(first, account), (second, account)]
    assert result["status"] == "restart-required"
    commands = result["install_attempts"]["claude-code"]["commands"]
    assert commands[len(result["claude_code"]) :] == [
        {
            "argv": [
                "claude", "plugin", "update", "mir-core@mir-yoke", "--scope", "project", "--json"
            ],
            "project_path": str(path),
            "exit_code": 0,
            "status": "ok",
        }
        for path in (first, second)
    ]
    planned = [cmd[1:] for cmd in result["codex_cli_desktop"]]
    assert codex == [*planned, ["plugin", "list", "--json"]]


def test_claude_project_rows_unreachable_fail_registration(tmp_path: Path) -> None:
    missing = tmp_path / "missing"
    manager, moves, _, _ = _moving_rows_manager(tmp_path, {missing: "old"})

    result = _register_rows(manager)

    assert moves == []
    assert result["install_attempts"]["claude-code"]["commands"][-1] == {
        "status": "project-row-unreachable", "plugin": "mir-core", "project_path": str(missing)
    }
    assert result["status"] == "registration-failed"
    assert result["evidence"]["claude-code"]["plugins"]["mir-core"]["status"] == (
        "project-row-path-mismatch"
    )


@pytest.mark.parametrize("failure", [(1, "[]"), (0, "invalid")])
def test_claude_project_rows_list_failure_defers_to_probe(tmp_path: Path, failure) -> None:
    manager, moves, _, _ = _moving_rows_manager(tmp_path, {}, list_failure=failure)

    result = _register_rows(manager)

    assert moves == []
    assert result["install_attempts"]["claude-code"]["commands"][-1] == {
        "status": "project-row-list-failed"
    }
    assert result["status"] == "restart-required"


def test_claude_project_rows_return_to_old_path_on_rollback(tmp_path: Path) -> None:
    old = tmp_path / "old"
    rows = {tmp_path: str(old)}
    manager, moves, _, account = _moving_rows_manager(tmp_path, rows, rollback=True)
    shutil.copytree(account, old)

    with pytest.raises(CapabilityError, match="local rollback was complete"):
        manager.update("code_app", apply=True)

    assert moves == [(tmp_path, account), (tmp_path, str(old))]
    assert rows == {tmp_path: str(old)}


@pytest.mark.parametrize(
    ("rewrite", "status"),
    [
        # No account row: project rows alone are no install record.
        (lambda entries: _project_rows(entries, 2), "missing-or-duplicate"),
        # Two account rows stay ambiguous.
        (lambda entries: [*entries, *entries], "missing-or-duplicate"),
        # A project row served from other bytes than the account row is not this install.
        (
            lambda entries: [
                *entries,
                *(
                    {**row, "installedPath": f"{row['installedPath']}-other"}
                    for row in _project_rows(entries, 1)
                ),
            ],
            "project-row-path-mismatch",
        ),
    ],
)
def test_claude_project_rows_never_stand_in_for_the_account_row(
    tmp_path: Path, rewrite, status: str
) -> None:
    armed = {"value": False}
    manager = _claude_rows_manager(
        tmp_path, lambda entries: rewrite(entries) if armed["value"] else entries
    )
    manager.sync("content_workspace", apply=True)

    armed["value"] = True
    activation = manager.finalize()["activation"]

    assert activation["runtimes"]["claude-code"]["verified"] is False
    assert {
        evidence["status"] for evidence in activation["runtimes"]["claude-code"]["plugins"].values()
    } == {status}


def test_codex_source_path_without_persistent_install_is_rejected(tmp_path: Path) -> None:
    project = make_project(tmp_path)
    capability_home = tmp_path / "capability-home"

    def source_only_runner(args: list[str], **kwargs: object) -> subprocess.CompletedProcess[str]:
        if args[1:3] != ["plugin", "list"]:
            return subprocess.CompletedProcess(args, 0, "{}", "")
        entries = [
            {
                "name": plugin.name,
                "enabled": True,
                "installed": True,
                "installPath": str(plugin),
                "source": {"source": "local", "path": str(plugin)},
                "version": "0.8.0",
            }
            for plugin in sorted((capability_home / "active" / "plugins").iterdir())
        ]
        payload: object = entries if Path(args[0]).name == "claude" else {"installed": entries}
        return subprocess.CompletedProcess(args, 0, json.dumps(payload), "")

    manager = CapabilityManager(
        project,
        capability_home=capability_home,
        user_home=tmp_path / "user",
        codex_home=tmp_path / "codex-home",
        git=CopyGit(),
        command_runner=source_only_runner,
        which=lambda executable: f"/fake/{executable}",
    )

    with pytest.raises(CapabilityError, match="runtime plugin registration failed"):
        manager.sync("content_workspace", apply=True)
    assert not manager.lock_path.exists()


def test_codex_hidden_cli_entry_cannot_bypass_persistent_enabled_set(tmp_path: Path) -> None:
    project = make_project(tmp_path)
    capability_home = tmp_path / "capability-home"
    codex_home = tmp_path / "codex-home"
    manager = CapabilityManager(
        project,
        capability_home=capability_home,
        user_home=tmp_path / "user",
        codex_home=codex_home,
        git=CopyGit(),
        command_runner=runtime_runner(capability_home / "active", codex_home),
        which=lambda executable: f"/fake/{executable}",
    )
    manager.sync("content_workspace", apply=True)
    config_path = codex_home / "config.toml"
    config_path.write_text(
        config_path.read_text(encoding="utf-8")
        + '[plugins."mir-code@mir-yoke"]\n'
        + "enabled = true\n",
        encoding="utf-8",
    )

    status = manager.status()

    codex_evidence = status["activation"]["runtimes"]["codex-cli-desktop"]
    assert codex_evidence["verified"] is False
    assert codex_evidence["plugins"]["persistent-config"]["status"] == "enabled-set-mismatch"
    assert status["ready"] is False


def test_codex_probe_rejects_symlinked_cache_component(tmp_path: Path) -> None:
    project = make_project(tmp_path)
    capability_home = tmp_path / "capability-home"
    codex_home = tmp_path / "codex-home"
    manager = CapabilityManager(
        project,
        capability_home=capability_home,
        user_home=tmp_path / "user",
        codex_home=codex_home,
        git=CopyGit(),
        command_runner=runtime_runner(capability_home / "active", codex_home),
        which=lambda executable: f"/fake/{executable}",
    )
    manager.sync("code_app", apply=True)
    cache_root = codex_home / "plugins" / "cache" / "mir-yoke"
    outside = tmp_path / "outside-cache"
    shutil.move(str(cache_root), outside)
    cache_root.symlink_to(outside, target_is_directory=True)
    lock = json.loads(manager.lock_path.read_text(encoding="utf-8"))

    evidence = manager._probe_runtime("codex", ["plugin", "list", "--json"], lock["plugins"])

    assert evidence["verified"] is False
    assert evidence["plugins"]["mir-core"]["status"] == "codex-plugin-cache-path-unsafe"


def test_codex_probe_rejects_parent_swapped_after_home_anchor(tmp_path: Path) -> None:
    project = make_project(tmp_path)
    capability_home = tmp_path / "capability-home"
    codex_parent = tmp_path / "codex-parent"
    codex_home = codex_parent / "home"
    manager = CapabilityManager(
        project,
        capability_home=capability_home,
        user_home=tmp_path / "user",
        codex_home=codex_home,
        git=CopyGit(),
        command_runner=runtime_runner(capability_home / "active", codex_home),
        which=lambda executable: f"/fake/{executable}",
    )
    manager.sync("code_app", apply=True)
    outside = tmp_path / "outside-codex-parent"
    shutil.move(str(codex_parent), outside)
    codex_parent.symlink_to(outside, target_is_directory=True)
    lock = json.loads(manager.lock_path.read_text(encoding="utf-8"))

    evidence = manager._probe_runtime("codex", ["plugin", "list", "--json"], lock["plugins"])

    assert evidence == {"verified": False, "reason": "codex-home-unsafe"}


def test_codex_probe_and_install_reject_replaced_home_identity(tmp_path: Path) -> None:
    project = make_project(tmp_path)
    capability_home = tmp_path / "capability-home"
    codex_home = tmp_path / "codex-home"
    manager = CapabilityManager(
        project,
        capability_home=capability_home,
        user_home=tmp_path / "user",
        codex_home=codex_home,
        git=CopyGit(),
        command_runner=runtime_runner(capability_home / "active", codex_home),
        which=lambda executable: f"/fake/{executable}",
    )
    manager.sync("code_app", apply=True)
    lock = json.loads(manager.lock_path.read_text(encoding="utf-8"))
    codex_home.rename(tmp_path / "original-codex-home")
    codex_home.mkdir()

    probe = manager._probe_runtime("codex", ["plugin", "list", "--json"], lock["plugins"])
    install = manager._install_and_verify(
        manager._registration_plan(["mir-core", "mir-code"]),
        lock["plugins"],
    )

    assert probe == {"verified": False, "reason": "codex-home-unsafe"}
    assert install["install_attempts"]["codex-cli-desktop"]["status"] == "codex-home-unsafe"


def test_source_path_is_not_an_installed_path_fallback() -> None:
    assert _installed_path({"source": {"path": "/provider/source"}}) is None


def test_registration_plan_names_hook_trust_and_observation(tmp_path: Path) -> None:
    project = make_project(tmp_path)
    manager = CapabilityManager(
        project,
        capability_home=tmp_path / "capability-home",
        user_home=tmp_path / "user",
        codex_home=tmp_path / "codex-home",
        git=CopyGit(),
        command_runner=lambda _command: subprocess.CompletedProcess([], 0, "", ""),
        which=lambda executable: f"/fake/{executable}",
    )

    next_step = manager._registration_plan(["mir-lifecycle-hooks"])["next_step"]

    assert "trust the exact installed hook digest" in next_step
    assert "observed hook" in next_step


def test_attest_requires_expected_skills_and_new_session(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    project = make_project(tmp_path)
    capability_home = tmp_path / "capability-home"
    codex_home = tmp_path / "codex-home"
    monkeypatch.setenv("CODEX_THREAD_ID", "install-session")
    manager = CapabilityManager(
        project,
        capability_home=capability_home,
        user_home=tmp_path / "user",
        codex_home=codex_home,
        git=CopyGit(),
        command_runner=runtime_runner(capability_home / "active", codex_home),
        which=lambda executable: f"/fake/{executable}",
    )
    manager.sync("content_workspace", apply=True)
    skills = observed_skills(manager)

    with pytest.raises(CapabilityError, match="missing expected skills"):
        manager.attest(
            "codex-cli-desktop",
            skills[:-1],
            observed_hooks(manager),
            apply=True,
        )
    with pytest.raises(CapabilityError, match="new runtime session"):
        manager.attest(
            "codex-cli-desktop",
            skills,
            observed_hooks(manager),
            apply=True,
        )

    monkeypatch.setenv("CODEX_THREAD_ID", "new-session")
    receipt = manager.attest("codex-cli-desktop", skills, observed_hooks(manager), apply=True)
    assert receipt["status"] == "attested"
    assert receipt["attestation_kind"] == "operator-observed-runtime-catalog-and-hooks"
    assert manager.finalize()["discovery"]["status"] == "incomplete"


@pytest.mark.parametrize("operation", ["attest", "finalize"])
def test_apply_attestation_and_finalization_revalidate_state_inside_apply_guard(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path, operation: str
) -> None:
    project = make_project(tmp_path)
    capability_home = tmp_path / "capability-home"
    codex_home = tmp_path / "codex-home"
    manager = CapabilityManager(
        project,
        capability_home=capability_home,
        user_home=tmp_path / "user",
        codex_home=codex_home,
        git=CopyGit(),
        command_runner=runtime_runner(capability_home / "active", codex_home),
        which=lambda executable: f"/fake/{executable}",
    )
    manager.sync("content_workspace", apply=True)
    monkeypatch.setenv("CODEX_THREAD_ID", "new-session")
    if operation == "finalize":
        manager.attest(
            "codex-cli-desktop",
            observed_skills(manager),
            observed_hooks(manager),
            apply=True,
        )

    original_safety_check = manager._assert_project_lock_path_safe

    def corrupt_state_after_guard_is_acquired() -> None:
        original_safety_check()
        assert (capability_home / ".apply.lock").is_dir()
        receipt = json.loads(manager.active_receipt_path.read_text(encoding="utf-8"))
        receipt["commit"] = "b" * 40
        manager.active_receipt_path.write_text(json.dumps(receipt), encoding="utf-8")

    monkeypatch.setattr(
        manager,
        "_assert_project_lock_path_safe",
        corrupt_state_after_guard_is_acquired,
    )

    if operation == "attest":
        with pytest.raises(CapabilityError, match="failed current validation"):
            manager.attest(
                "codex-cli-desktop",
                observed_skills(manager),
                observed_hooks(manager),
                apply=True,
            )
    else:
        with pytest.raises(CapabilityError, match="failed current validation"):
            manager.finalize(apply=True, after_restart=True)


def test_missing_claude_cli_prevents_successful_registration(tmp_path: Path) -> None:
    project = make_project(tmp_path)
    capability_home = tmp_path / "capability-home"
    codex_home = tmp_path / "codex-home"
    manager = CapabilityManager(
        project,
        capability_home=capability_home,
        user_home=tmp_path / "user",
        codex_home=codex_home,
        git=CopyGit(),
        command_runner=runtime_runner(capability_home / "active", codex_home),
        which=lambda executable: None if executable == "claude" else f"/fake/{executable}",
    )

    with pytest.raises(CapabilityError, match="runtime plugin registration failed"):
        manager.sync("content_workspace", apply=True)


def test_sync_apply_fails_when_required_codex_cli_is_missing(tmp_path: Path) -> None:
    project = make_project(tmp_path)
    capability_home = tmp_path / "capability-home"
    codex_home = tmp_path / "codex-home"
    manager = CapabilityManager(
        project,
        capability_home=capability_home,
        user_home=tmp_path / "user",
        codex_home=codex_home,
        git=CopyGit(),
        command_runner=runtime_runner(capability_home / "active", codex_home),
        which=lambda executable: None if executable == "codex" else f"/fake/{executable}",
    )

    with pytest.raises(CapabilityError, match="registration failed"):
        manager.sync("content_workspace", apply=True)


def test_sync_apply_fails_ready_when_supported_clis_are_missing(tmp_path: Path) -> None:
    project = make_project(tmp_path)
    manager = CapabilityManager(
        project,
        capability_home=tmp_path / "home",
        user_home=tmp_path / "user",
        git=CopyGit(),
        which=lambda executable: None,
    )
    with pytest.raises(CapabilityError, match="registration failed"):
        manager.sync("code_app", apply=True)
    assert not (project / ".mir" / "capability-lock.json").exists()
    assert not (tmp_path / "home" / "active").exists()
    assert manager.status()["ready"] is False


def test_failed_reregistration_restores_provider_agents_and_state(tmp_path: Path) -> None:
    project = make_project(tmp_path)
    git = SyntheticRoleGit(project)
    capability_home = tmp_path / "capability-home"
    codex_home = tmp_path / "codex-home"
    fail = False
    failed_commands: list[list[str]] = []
    base_runner = runtime_runner(capability_home / "active", codex_home)

    def toggled_runner(args: list[str], **kwargs: object) -> subprocess.CompletedProcess[str]:
        if fail:
            failed_commands.append(args)
            return subprocess.CompletedProcess(args, 1, "", "forced failure")
        return base_runner(args, **kwargs)

    manager = CapabilityManager(
        project,
        capability_home=capability_home,
        user_home=tmp_path / "user",
        codex_home=codex_home,
        git=git,
        command_runner=toggled_runner,
        which=lambda executable: f"/fake/{executable}",
    )
    manager.sync("code_app", apply=True)
    receipt_path = capability_home / "active.json"
    receipt = json.loads(receipt_path.read_text(encoding="utf-8"))
    receipt["schema_version"] = 1
    receipt["plugins"]["mir-content"] = receipt["materialized_plugins"]["mir-content"]
    receipt_path.write_text(json.dumps(receipt), encoding="utf-8")
    assert manager.status()["active_integrity"] is False
    marker = capability_home / "active" / "previous-provider-marker"
    marker.write_text("preserve\n", encoding="utf-8")
    tracked = [
        project / ".claude/agents/main-orchestrator.md",
        project / ".mir" / "capability-lock.json",
        capability_home / "consumers.json",
        capability_home / "active.json",
        project / ".claude" / "commands" / "analyze-design.md",
    ]
    before = {path: path.read_bytes() for path in tracked}

    fail = True
    with pytest.raises(CapabilityError, match="local rollback was incomplete"):
        manager.sync("code_app", apply=True)

    assert marker.read_text(encoding="utf-8") == "preserve\n"
    assert {path: path.read_bytes() for path in tracked} == before
    assert not (capability_home / ".active.previous").exists()
    assert not any(
        args[1:3] in (["plugin", "install"], ["plugin", "add"]) and "mir-content@mir-yoke" in args
        for args in failed_commands
    )


def test_rollback_rejects_tampered_previous_marketplace_before_commands(
    tmp_path: Path,
) -> None:
    project = make_project(tmp_path)
    capability_home = tmp_path / "capability-home"
    codex_home = tmp_path / "codex-home"
    fail = False
    failed_commands: list[list[str]] = []
    base_runner = runtime_runner(capability_home / "active", codex_home)

    def toggled_runner(args: list[str], **kwargs: object) -> subprocess.CompletedProcess[str]:
        if fail:
            failed_commands.append(args)
            return subprocess.CompletedProcess(args, 1, "", "forced failure")
        return base_runner(args, **kwargs)

    manager = CapabilityManager(
        project,
        capability_home=capability_home,
        user_home=tmp_path / "user",
        codex_home=codex_home,
        git=CopyGit(),
        command_runner=toggled_runner,
        which=lambda executable: f"/fake/{executable}",
    )
    manager.sync("code_app", apply=True)
    marketplace = capability_home / "active" / ".agents" / "plugins" / "marketplace.json"
    payload = json.loads(marketplace.read_text(encoding="utf-8"))
    payload["plugins"][0]["source"] = {
        "source": "git",
        "url": "https://example.invalid/plugin.git",
    }
    marketplace.write_text(json.dumps(payload), encoding="utf-8")

    fail = True
    with pytest.raises(CapabilityError, match="local rollback was incomplete"):
        manager.sync("code_app", apply=True)

    marketplace_adds = [
        args
        for args in failed_commands
        if "plugin" in args and "marketplace" in args and "add" in args
    ]
    assert len(marketplace_adds) == 2


def test_cli_accepts_bootstrap_argument_order(monkeypatch, tmp_path: Path, capsys) -> None:
    calls: list[tuple[str | None, bool]] = []

    class FakeManager:
        def __init__(self, *args: object, **kwargs: object) -> None:
            pass

        def sync(self, profile: str | None, *, apply: bool) -> dict[str, object]:
            calls.append((profile, apply))
            return {"operation": "sync", "dry_run": not apply}

    monkeypatch.setattr(capability_cli, "CapabilityManager", FakeManager)
    exit_code = capability_cli.main(
        [
            "sync",
            "--profile",
            "hybrid_pipeline",
            "--project-root",
            str(tmp_path),
            "--apply",
            "--json",
        ]
    )
    assert exit_code == 0
    assert calls == [("hybrid_pipeline", True)]
    assert json.loads(capsys.readouterr().out)["dry_run"] is False


def test_status_should_not_snapshot_project_tree(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    class FakeManager:
        def __init__(self, *args: object, **kwargs: object) -> None:
            pass

        def status(self, profile: str | None) -> dict[str, object]:
            return {"operation": "status", "dry_run": True, "scope": "provider"}

    monkeypatch.setattr(capability_cli, "CapabilityManager", FakeManager)
    monkeypatch.setattr(
        capability_cli,
        "snapshot_project",
        lambda root: (_ for _ in ()).throw(AssertionError("status must not snapshot project")),
    )

    exit_code = capability_cli.main(["status", "--project-root", str(tmp_path), "--json"])

    assert exit_code == 0
    payload = json.loads(capsys.readouterr().out)
    assert "changed_paths" not in payload
    assert payload["change_evidence"] == {
        "status": "not-applicable",
        "reason": "read-only-operation",
    }


def test_cli_accepts_runtime_skill_and_hook_attestation(
    monkeypatch, tmp_path: Path, capsys
) -> None:
    calls: list[tuple[str, tuple[str, ...], tuple[str, ...], bool]] = []

    class FakeManager:
        def __init__(self, *args: object, **kwargs: object) -> None:
            pass

        def attest(
            self,
            runtime: str,
            observed_skills: list[str],
            observed_hooks: list[str],
            *,
            apply: bool,
        ) -> dict[str, object]:
            calls.append((runtime, tuple(observed_skills), tuple(observed_hooks), apply))
            return {"operation": "attest", "dry_run": not apply}

    monkeypatch.setattr(capability_cli, "CapabilityManager", FakeManager)
    exit_code = capability_cli.main(
        [
            "attest",
            "--project-root",
            str(tmp_path),
            "--runtime",
            "codex-cli-desktop",
            "--observed-skill",
            "mir-core:design",
            "--observed-skill",
            "mir-core:verify",
            "--observed-hook",
            "mir-lifecycle-hooks:SessionStart",
            "--apply",
            "--json",
        ]
    )
    assert exit_code == 0
    assert calls == [
        (
            "codex-cli-desktop",
            ("mir-core:design", "mir-core:verify"),
            ("mir-lifecycle-hooks:SessionStart",),
            True,
        )
    ]
    assert json.loads(capsys.readouterr().out)["dry_run"] is False


def test_cli_rejects_operator_supplied_session_id() -> None:
    with pytest.raises(SystemExit) as exc:
        capability_cli.main(
            [
                "attest",
                "--runtime",
                "codex-cli-desktop",
                "--session-id",
                "forged-session",
            ]
        )
    assert exc.value.code == 2
