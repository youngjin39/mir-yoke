"""Offline account pointer tests."""

from __future__ import annotations

import os
import stat
from pathlib import Path
from types import SimpleNamespace

import pytest
from test_capability_cli import CopyGit, attest_both_runtimes, make_project, runtime_runner
from test_capability_native_artifacts import DATA, api, manifest

from mir.core.capabilities import CapabilityError, CapabilityManager
from mir.core.capabilities import manager as capability_manager

pytestmark = pytest.mark.skipif(os.name != "posix", reason="Unix account pointer")
POINTER = Path(".local/state/mir/capability-home")


@pytest.fixture
def pointer_setup(tmp_path, monkeypatch):
    account = tmp_path / "account"
    account.mkdir()
    bridge = tmp_path / "bridge"
    bridge.mkdir()
    home = (tmp_path / "external volume" / "provider's home").resolve()
    project = make_project(tmp_path)
    codex = tmp_path / "codex"
    target = "aarch64-apple-darwin"
    monkeypatch.setattr(api(), "host_target", lambda: target)
    monkeypatch.setattr(capability_manager, "host_target", lambda: target)
    monkeypatch.delenv("MIR_CAPABILITY_HOME", raising=False)
    monkeypatch.delenv("MIR_CAPABILITY_NATIVE_ARTIFACTS", raising=False)
    monkeypatch.setenv("HOME", str(bridge))
    records = {"mir": manifest("mir")["handoff-packet"]}
    records["mir"]["install_path"] = "bin/mir"

    def read_artifact(url, size):
        assert (url, size) == ("mir", len(DATA))
        return DATA

    monkeypatch.setattr(api(), "_read", read_artifact)

    def manager(project_root=project, **overrides):
        options = {
            "capability_home": home,
            "account_home": account,
            "user_home": account,
            "codex_home": codex,
            "git": CopyGit(native_artifacts=records),
            "command_runner": runtime_runner(home / "active", codex),
            "which": lambda executable: f"/fake/{executable}",
            **overrides,
        }
        if options["account_home"] is None:
            del options["account_home"]
        return CapabilityManager(project_root, **options)

    return manager, account / POINTER, home


def test_apply_publishes_account_pointer(pointer_setup):
    make_manager, pointer, home = pointer_setup
    state = pointer.parent.parent
    state.mkdir(parents=True)
    for ancestor in (state, state.parent):
        ancestor.chmod(0o755)
    manager = make_manager()
    result = manager.update(apply=True)
    assert result["applied"] is True
    assert (manager.active_path / "plugins/mir-lifecycle-hooks/bin/mir").is_file()
    assert pointer.is_file()
    assert pointer.read_bytes() == os.fsencode(home) + b"\n"
    assert stat.S_IMODE(pointer.stat().st_mode) == 0o600
    assert stat.S_IMODE(pointer.parent.stat().st_mode) == 0o700
    assert stat.S_IMODE(state.stat().st_mode) == 0o755
    assert stat.S_IMODE(state.parent.stat().st_mode) == 0o755
    assert result["account_pointer"] == {"status": "published"}
    inode = pointer.stat().st_ino
    assert manager.sync(apply=True)["account_pointer"] == {"status": "unchanged"}
    assert pointer.stat().st_ino == inode


def test_preview_status_attest_and_finalize_leave_pointer_absent(pointer_setup):
    make_manager, pointer, _ = pointer_setup
    manager = make_manager()
    manager.update(apply=True)
    pointer.unlink()

    for preview in (manager.sync, manager.update):
        result = preview()
        assert result["dry_run"] is True
        assert "account_pointer" not in result
        assert not pointer.exists()
    manager.status()
    assert not pointer.exists()
    attest_both_runtimes(manager)
    assert not pointer.exists()
    assert manager.finalize(apply=True, after_restart=True)["activation"]["status"] == "active"
    assert not pointer.exists()


@pytest.mark.parametrize("reason", ["different-user-home", "console-unavailable"])
def test_apply_needs_account_user_home_and_console(pointer_setup, tmp_path, reason):
    make_manager, pointer, _ = pointer_setup
    if reason == "different-user-home":
        manager = make_manager(user_home=tmp_path / "bridge")
    else:
        manager = make_manager(git=CopyGit())
    pointer.parent.mkdir(parents=True)
    previous = os.fsencode(tmp_path / "previous") + b"\n"
    pointer.write_bytes(previous)

    result = manager.update(apply=True)
    assert result["account_pointer"] == {"status": "skipped", "reason": reason}
    assert pointer.read_bytes() == previous


def test_apply_rejects_capability_home_with_control_byte(pointer_setup, tmp_path):
    make_manager, pointer, _ = pointer_setup
    invalid_home = (tmp_path / "capability\nhome").resolve()
    manager = make_manager()
    manager.update(apply=True)
    pointer.unlink()
    manager.capability_home = invalid_home

    result = manager._publish_account_pointer()

    assert result == {"status": "skipped", "reason": "invalid-capability-home"}
    assert not pointer.exists()
    assert not list(pointer.parent.iterdir())


def test_default_account_lookup_uses_real_uid_and_temporary_home_cannot_publish(
    pointer_setup, tmp_path, monkeypatch,
):
    import pwd

    make_manager, pointer, _ = pointer_setup
    bridge = tmp_path / "bridge"
    account_home = pointer.parents[3]
    lookups = []

    def getpwuid(uid):
        lookups.append(uid)
        return SimpleNamespace(pw_dir=str(account_home))

    monkeypatch.setattr(pwd, "getpwuid", getpwuid)
    result = make_manager(account_home=None, user_home=bridge).update(apply=True)
    assert lookups == [os.getuid()]
    assert result["account_pointer"] == {"status": "skipped", "reason": "different-user-home"}
    assert not pointer.exists()
    assert not (bridge / POINTER).exists()


def test_apply_rollback_keeps_previous_pointer(pointer_setup, tmp_path, monkeypatch):
    make_manager, pointer, _ = pointer_setup
    manager = make_manager()
    manager.update(apply=True)
    previous = os.fsencode(tmp_path / "previous") + b"\n"
    pointer.write_bytes(previous)
    state = (manager.active_receipt_path, manager.registry_path, manager.lock_path)
    before = [path.read_bytes() for path in state]
    write_json = capability_manager._atomic_write_json
    injected = False

    def fail_lock(path, payload):
        nonlocal injected
        if path == manager.lock_path:
            assert pointer.read_bytes() == previous
            injected = True
            raise OSError("forced project lock failure")
        write_json(path, payload)

    monkeypatch.setattr(capability_manager, "_atomic_write_json", fail_lock)
    with pytest.raises(CapabilityError, match="rollback was complete: forced project lock failure"):
        manager.update(apply=True)
    assert injected
    assert [path.read_bytes() for path in state] == before
    assert pointer.read_bytes() == previous


@pytest.mark.parametrize("target", ["ancestor", "parent", "record"])
def test_apply_refuses_symlinked_pointer_path(pointer_setup, tmp_path, target):
    make_manager, pointer, _ = pointer_setup
    outside = tmp_path / "outside"
    outside.mkdir()
    if target == "record":
        pointer.parent.mkdir(parents=True)
        monitored = outside / "sentinel"
        pointer.symlink_to(monitored)
    else:
        link = pointer.parent if target == "parent" else pointer.parent.parent
        link.parent.mkdir(parents=True)
        link.symlink_to(outside, target_is_directory=True)
        monitored = outside / pointer.relative_to(link)
        monitored.parent.mkdir(parents=True, exist_ok=True)
    monitored.write_bytes(b"preserve\n")

    assert make_manager().update(apply=True)["account_pointer"]["status"] == "skipped"
    assert monitored.read_bytes() == b"preserve\n"


@pytest.mark.parametrize("target", ["parent", "record"])
def test_apply_refuses_pointer_state_owned_by_another_uid(pointer_setup, monkeypatch, target):
    make_manager, pointer, _ = pointer_setup
    pointer.parent.mkdir(parents=True)
    pointer.write_bytes(b"preserve\n")
    wrong_owner = (pointer.parent if target == "parent" else pointer).stat()
    original = os.fstat

    def different_owner(fd):
        info = original(fd)
        if (info.st_dev, info.st_ino) == (wrong_owner.st_dev, wrong_owner.st_ino):
            fields = list(info)
            fields[4] = os.getuid() + 1
            return os.stat_result(fields)
        return info

    monkeypatch.setattr(os, "fstat", different_owner)
    result = make_manager().update(apply=True)
    assert result["account_pointer"]["status"] == "skipped"
    assert pointer.read_bytes() == b"preserve\n"


def test_pointer_replacement_is_atomic_and_failure_preserves_old_record(
    pointer_setup, tmp_path, monkeypatch,
):
    make_manager, pointer, home = pointer_setup
    pointer.parent.mkdir(parents=True)
    previous = os.fsencode(tmp_path / "previous") + b"\n"
    pointer.write_bytes(previous)
    real_replace = os.replace
    attempted = None

    def fail_pointer_replace(src, dst, **kwargs):
        nonlocal attempted
        if Path(dst).name != pointer.name:
            return real_replace(src, dst, **kwargs)
        attempted = Path(src).name
        assert Path(src).parent in (Path("."), pointer.parent)
        candidate = pointer.parent / attempted
        assert pointer.read_bytes() == previous
        assert candidate.read_bytes() == os.fsencode(home) + b"\n"
        assert stat.S_IMODE(candidate.stat().st_mode) == 0o600
        raise OSError("forced replacement failure")

    monkeypatch.setattr(os, "replace", fail_pointer_replace)
    result = make_manager().update(apply=True)
    assert result["applied"] is True
    assert result["account_pointer"]["status"] == "skipped"
    assert attempted is not None
    assert sorted(pointer.parent.iterdir()) == [pointer]
    assert pointer.read_bytes() == previous


@pytest.mark.parametrize("record", ["valid", "malformed"])
def test_manager_discovery_ignores_account_pointer(pointer_setup, tmp_path, record):
    make_manager, pointer, home = pointer_setup
    discovery_options = {
        "capability_home": None,
        "user_home": tmp_path / "bridge",
        "codex_home": tmp_path / "empty-codex",
    }
    expected_home = capability_manager.default_capability_home().resolve()
    assert expected_home != home
    assert make_manager(**discovery_options).capability_home == expected_home

    assert make_manager().update(apply=True)["account_pointer"] == {"status": "published"}
    assert pointer.read_bytes() == os.fsencode(home) + b"\n"
    if record == "malformed":
        pointer.write_bytes(b"relative\n")

    assert make_manager(**discovery_options).capability_home == expected_home
