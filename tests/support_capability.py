"""Consumer projects, runtime stand-ins and native artifacts for the capability tests."""

from __future__ import annotations

import hashlib
import json
import shutil
import subprocess
from pathlib import Path

import pytest

from mir.core.capabilities import CapabilityManager
from mir.core.capabilities.manager import _tree_digest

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
                target.write_text(
                    json.dumps(
                        {}
                        if self.native_artifacts is None
                        else {"native_artifacts": self.native_artifacts}
                    )
                )
            elif source.is_dir():
                shutil.copytree(source, target)
            else:
                shutil.copy2(source, target)


def synthetic_role_inventory(value: dict) -> None:
    """Supply explicit test roles without depending on the standard supplier."""
    roles = [
        f".claude/agents/{name}.md"
        for name in ("main-orchestrator", "synthetic-unselected", "synthetic-local")
    ]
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
            target.write_text(
                f"---\nname: {Path(relative).stem}\ndescription: Synthetic role\n"
                f"---\n# Synthetic role\n",
                encoding="utf-8",
            )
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


DATA = b"fake native bytes\x00\xff"


def api():
    from mir.core.capabilities import native

    return native


def manifest(url="artifact"):
    return {
        "handoff-packet": {
            "plugin": "mir-lifecycle-hooks",
            "install_path": "bin/handoff-packet",
            "targets": {
                "aarch64-apple-darwin": {
                    "url": url,
                    "sha256": hashlib.sha256(DATA).hexdigest(),
                    "size": len(DATA),
                }
            },
        }
    }
