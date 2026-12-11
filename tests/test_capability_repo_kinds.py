"""Repository-kind delivery through capability apply."""

import json
import shutil
from pathlib import Path

import pytest
from test_capability_cli import ROOT, CopyGit, make_project, runtime_runner

from mir.core.capabilities import (
    CapabilityConfigError,
    CapabilityError,
    CapabilityManager,
    load_capability_config,
)

CONFIG = "config/capability-sources.json"
KINDS = "config/repo-kinds"


def make_manager(tmp_path: Path, *, declared: bool) -> CapabilityManager:
    project = make_project(tmp_path)
    source = tmp_path / "source"
    config = load_capability_config(project / CONFIG)
    for relative in (
        CONFIG, ".claude-plugin/marketplace.json", ".agents/plugins/marketplace.json",
        *config.agents, *config.commands,
    ):
        target = source / relative
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(ROOT / relative, target)
    for relative in (*config.plugins.values(), KINDS):
        shutil.copytree(ROOT / relative, source / relative)
    data = json.loads((source / CONFIG).read_text(encoding="utf-8"))
    if declared:
        data["repo_kinds"] = KINDS
    if declared or "repo_kinds" in data:
        if not declared:
            data.pop("repo_kinds")
        (source / CONFIG).write_text(json.dumps(data), encoding="utf-8")
        shutil.copy2(source / CONFIG, project / CONFIG)
    capability_home = tmp_path / "capability-home"
    codex_home = tmp_path / "codex-home"
    return CapabilityManager(
        project,
        capability_home=capability_home,
        user_home=tmp_path / "user",
        codex_home=codex_home,
        git=CopyGit(source=source),
        command_runner=runtime_runner(capability_home / "active", codex_home),
        which=lambda executable: f"/fake/{executable}",
    )


def test_apply_places_declared_kind_files(tmp_path: Path) -> None:
    manager = make_manager(tmp_path, declared=True)
    manager.sync("hybrid_pipeline", apply=True)
    expected = {path.name: path.read_bytes() for path in (ROOT / KINDS).glob("*.json")}
    assert len(expected) == 5
    installed = manager.active_path / KINDS
    assert {path.name: path.read_bytes() for path in installed.iterdir()} == expected


def test_apply_without_declaration_places_no_kind_folder(tmp_path: Path) -> None:
    manager = make_manager(tmp_path, declared=False)
    manager.sync("hybrid_pipeline", apply=True)
    assert not (manager.active_path / KINDS).exists()


@pytest.mark.parametrize("entry", ["symlink", "subfolder", "notes.txt"])
def test_apply_refuses_unexpected_kind_folder_entry(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, entry: str
) -> None:
    manager = make_manager(tmp_path, declared=True)
    export = manager.git.export

    def export_with_unexpected_entry(url, ref, commit, paths, destination):
        export(url, ref, commit, paths, destination)
        kinds = destination / KINDS
        if kinds.is_dir():
            if entry == "symlink":
                (kinds / "linked.json").symlink_to("app.json")
            elif entry == "subfolder":
                (kinds / "nested.json").mkdir()
            else:
                (kinds / entry).write_text("notes", encoding="utf-8")

    monkeypatch.setattr(manager.git, "export", export_with_unexpected_entry)
    with pytest.raises(CapabilityError, match="repo-kinds"):
        manager.sync("hybrid_pipeline", apply=True)
    assert not (manager.active_path / KINDS).exists()


@pytest.mark.parametrize("value", ["config/other", None])
def test_loader_refuses_other_repo_kinds_value(tmp_path: Path, value: object) -> None:
    config_path = tmp_path / "capability-sources.json"
    data = json.loads((ROOT / CONFIG).read_text(encoding="utf-8"))
    data["repo_kinds"] = value
    config_path.write_text(json.dumps(data), encoding="utf-8")
    with pytest.raises(CapabilityConfigError, match="repo_kinds"):
        load_capability_config(config_path)
