"""A committed apply survives cleanup of a busy previous capability tree."""

from __future__ import annotations

import os
import shutil
import stat
import subprocess
import sys
from datetime import datetime
from pathlib import Path

import pytest
from test_capability_cli import CopyGit, make_project, runtime_runner

from mir.core.capabilities import CapabilityError, CapabilityManager
from mir.core.capabilities import manager as capability_manager


@pytest.fixture
def manager(tmp_path, monkeypatch):
    # Keep receipt timestamps identical for byte-for-byte control comparisons.
    class FixedDatetime(datetime):
        @classmethod
        def now(cls, tz=None):
            return cls(2026, 11, 30, tzinfo=tz)

    monkeypatch.setattr(capability_manager, "datetime", FixedDatetime)
    home = tmp_path / "capability-home"
    codex_home = tmp_path / "codex-home"
    project = make_project(tmp_path)
    # The fake runner handles derivatives too; avoid requiring Bash on Windows.
    (project / "scripts" / "generate_codex_derivatives.py").write_text(
        "# Synthetic derivative entrypoint; handled by runtime_runner.\n", encoding="utf-8"
    )
    return CapabilityManager(
        project,
        capability_home=home,
        user_home=tmp_path / "user",
        codex_home=codex_home,
        git=CopyGit(),
        command_runner=runtime_runner(home / "active", codex_home),
        which=lambda executable: f"/fake/{executable}",
    )


def stale_directories(manager):
    return [
        path
        for path in manager.capability_home.glob(".active.stale-*")
        if stat.S_ISDIR(path.lstat().st_mode)
    ]


def snapshot(manager):
    paths = [
        manager.active_receipt_path,
        manager.registry_path,
        manager.consumer_bindings_path,
        manager.lock_path,
        *(path for path in manager.active_path.rglob("*") if path.is_file()),
    ]
    return {path: path.read_bytes() for path in paths}


def fail_backup_removal(manager, monkeypatch):
    original = capability_manager._rmtree
    backup = manager.capability_home / ".active.previous"

    def remove(path):
        if path == backup:
            # Model rmtree deleting part of the previous tree before hitting a busy image.
            (path / "config" / "capability-sources.json").unlink()
            raise PermissionError("busy previous image")
        return original(path)

    monkeypatch.setattr(capability_manager, "_rmtree", remove)


def assert_applied(result, cleanup=None):
    assert result["applied"] is True
    assert result["registration_status"] == "restart-required"
    if cleanup is None:
        assert "previous_capability_cleanup" not in result
    else:
        assert result["previous_capability_cleanup"] == cleanup


def deferred_apply(manager, monkeypatch):
    manager.sync("code_app", apply=True)
    (manager.active_path / "busy.exe").write_bytes(b"undeleted image")
    with monkeypatch.context() as patch:
        fail_backup_removal(manager, patch)
        result = manager.sync("code_app", apply=True)
    assert_applied(result, "deferred")
    return result


def test_backup_cleanup_failure_preserves_committed_state(manager, monkeypatch):
    manager.sync("code_app", apply=True)
    control = manager.sync("code_app", apply=True)
    committed = snapshot(manager)
    (manager.active_path / "busy.exe").write_bytes(b"undeleted image")
    with monkeypatch.context() as patch:
        fail_backup_removal(manager, patch)
        result = manager.sync("code_app", apply=True)
    assert_applied(result, "deferred")
    assert {k: v for k, v in result.items() if k != "previous_capability_cleanup"} == control
    assert snapshot(manager) == committed
    assert not (manager.capability_home / ".active.previous").exists()
    (stale,) = stale_directories(manager)
    assert (stale / "busy.exe").read_bytes() == b"undeleted image"
    assert not (stale / "config" / "capability-sources.json").exists()


def test_next_apply_sweeps_deferred_backup(manager, monkeypatch):
    deferred_apply(manager, monkeypatch)
    assert_applied(manager.sync("code_app", apply=True))
    assert not list(manager.capability_home.glob(".active.stale-*"))
    assert not (manager.capability_home / ".active.previous").exists()


def test_stale_sweep_is_best_effort(manager, monkeypatch):
    deferred_apply(manager, monkeypatch)
    (stale,) = stale_directories(manager)
    original = capability_manager._rmtree

    def remove(path):
        if path == stale:
            raise PermissionError("still busy")
        return original(path)

    monkeypatch.setattr(capability_manager, "_rmtree", remove)
    assert_applied(manager.sync("code_app", apply=True))
    assert (stale / "busy.exe").read_bytes() == b"undeleted image"


@pytest.mark.parametrize("symlink", [False, True], ids=["file", "symlink"])
def test_stale_sweep_skips_non_directories(manager, tmp_path, symlink):
    manager.sync("code_app", apply=True)
    entry = manager.capability_home / ".active.stale-x"
    target = tmp_path / "outside"
    target.mkdir()
    marker = target / "marker"
    marker.write_bytes(b"untouched")
    if symlink:
        try:
            entry.symlink_to(target, target_is_directory=True)
        except OSError as exc:
            pytest.skip(f"platform cannot create directory symlink: {exc}")
    else:
        entry.write_bytes(b"untouched file")
    assert_applied(manager.sync("code_app", apply=True))
    assert marker.read_bytes() == b"untouched"
    assert entry.is_symlink() if symlink else entry.read_bytes() == b"untouched file"


@pytest.mark.skipif(sys.platform == "win32", reason="POSIX directory permissions")
def test_stale_sweep_never_changes_a_nested_link_target(manager, tmp_path):
    manager.sync("code_app", apply=True)
    target = tmp_path / "outside-file"
    target.write_bytes(b"outside target")
    target.chmod(0o400)
    stale = manager.capability_home / ".active.stale-readonly"
    stale.mkdir()
    (stale / "outside-link").symlink_to(target)
    # Without write permission on the directory, unlinking the link fails and the retry runs.
    stale.chmod(0o500)
    try:
        assert_applied(manager.sync("code_app", apply=True))
        # The leftover stays as it was, so the next apply meets it again and still succeeds.
        assert stat.S_IMODE(stale.stat().st_mode) == 0o500
        assert_applied(manager.sync("code_app", apply=True))
        assert stat.S_IMODE(target.stat().st_mode) == 0o400
    finally:
        target.chmod(0o600)
        stale.chmod(0o700)
    assert target.read_bytes() == b"outside target"
    assert (stale / "outside-link").is_symlink()


@pytest.mark.skipif(sys.platform != "win32", reason="Windows directory junctions")
def test_windows_stale_junction_is_left_alone(manager, tmp_path):
    import _winapi

    manager.sync("code_app", apply=True)
    target = tmp_path / "outside"
    target.mkdir()
    marker = target / "marker"
    marker.write_bytes(b"untouched")
    entry = manager.capability_home / ".active.stale-junction"
    _winapi.CreateJunction(str(target), str(entry))
    try:
        assert os.path.isjunction(entry)
        assert_applied(manager.sync("code_app", apply=True))
        assert os.path.isjunction(entry)
        assert marker.read_bytes() == b"untouched"
    finally:
        os.rmdir(entry)


def test_backup_cleanup_and_rename_failure_reports_blocked(manager, monkeypatch):
    manager.sync("code_app", apply=True)
    original = os.replace
    backup = manager.capability_home / ".active.previous"

    def replace(source, target):
        if source == backup and Path(target).name.startswith(".active.stale-"):
            raise PermissionError("rename blocked")
        return original(source, target)

    with monkeypatch.context() as patch:
        fail_backup_removal(manager, patch)
        patch.setattr(capability_manager.os, "replace", replace)
        assert_applied(manager.sync("code_app", apply=True), "blocked")
    assert backup.is_dir()
    with pytest.raises(
        CapabilityError, match="^a prior capability backup exists; inspect it before applying$"
    ):
        manager.sync("code_app", apply=True)


def test_normal_cleanup_keeps_result_and_files_identical(manager):
    assert_applied(manager.sync("code_app", apply=True))
    control = manager.sync("code_app", apply=True)
    committed = snapshot(manager)
    assert_applied(control)
    assert manager.sync("code_app", apply=True) == control
    assert snapshot(manager) == committed
    assert not list(manager.capability_home.glob(".active.*"))


@pytest.mark.skipif(sys.platform != "win32", reason="Windows running-image deletion semantics")
def test_windows_running_previous_image_defers_cleanup(manager):
    manager.sync("code_app", apply=True)
    image = manager.active_path / "busy.exe"
    shutil.copy2(os.environ["ComSpec"], image)
    process = subprocess.Popen(
        [str(image), "/d", "/k"],
        stdin=subprocess.PIPE,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    try:
        assert process.poll() is None, "busy-image fixture exited"
        with pytest.raises(PermissionError):
            os.remove(image)
        assert_applied(manager.sync("code_app", apply=True), "deferred")
        (stale,) = stale_directories(manager)
        assert (stale / "busy.exe").is_file()
        assert not (manager.capability_home / ".active.previous").exists()
    finally:
        process.terminate()
        process.wait(timeout=10)
        if process.stdin is not None:
            process.stdin.close()
    assert_applied(manager.sync("code_app", apply=True))
    assert not list(manager.capability_home.glob(".active.stale-*"))
