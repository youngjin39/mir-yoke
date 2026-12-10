"""Fixture-only coverage for the read-only generation observation used by readers."""

import errno
import json
import os
import stat
from contextlib import contextmanager

import pytest
from test_capability_generation import HOME as HOME
from test_capability_generation import LEAVES as LEAVES
from test_capability_generation import generation_home as generation_home
from test_capability_generation import record as record
from test_capability_generation import write_record as write_record

from mir.core.capabilities import manager

GUARD = ".apply.lock"
WRITE_FLAGS = os.O_WRONLY | os.O_RDWR | os.O_CREAT | os.O_TRUNC | os.O_APPEND
WRITERS = ("mkdir", "replace", "rename", "unlink", "rmdir", "symlink", "link", "chmod")


def populate(home):
    home.active_path.mkdir()
    home.active_receipt_path.write_bytes(b'{"fixture": "receipt"}\n')
    home.registry_path.write_bytes(b'{"fixture": "registry"}\n')
    home.consumer_bindings_path.write_bytes(b'{"fixture": "ledger"}\n')
    home.consumer_bindings_path.chmod(0o600)


def mark(home, phase):
    value = record(phase) | {"home": dict(zip(HOME, home._capability_home_identity, strict=True))}
    if phase == "stable":
        value["pins"] = home._generation_pins()
    write_record(home._capability_home_anchor / LEAVES[0], json.dumps(value).encode())
    return value


def snapshot(home):
    root = home._capability_home_anchor
    if not os.path.lexists(root):
        return None
    entries = {}
    for path in [root, *root.rglob("*")]:
        info = path.lstat()
        body = path.read_bytes() if stat.S_ISREG(info.st_mode) else None
        entries[path.relative_to(root)] = (info.st_ino, info.st_mode, info.st_mtime_ns, body)
    return entries


@contextmanager
def forbid_writes(monkeypatch):
    attempts = []
    real_open = os.open

    def refuse(name):
        def call(*args, **kwargs):
            attempts.append(name)
            raise PermissionError(errno.EPERM, f"fixture forbids {name}")

        return call

    def open_read_only(path, flags, *args, **kwargs):
        if flags & WRITE_FLAGS:
            attempts.append("open")
            raise PermissionError(errno.EPERM, "fixture forbids a write open")
        return real_open(path, flags, *args, **kwargs)

    with monkeypatch.context() as patch:
        patch.setattr(manager, "_replace_generation", refuse("_replace_generation"))
        for name in WRITERS:
            patch.setattr(os, name, refuse(name))
        patch.setattr(os, "open", open_read_only)
        # Keep the real dir_fd support check true for the spied open.
        patch.setattr(os, "supports_dir_fd", os.supports_dir_fd | {open_read_only})
        yield attempts


def assert_spy_live(home, attempts):
    """Positive control: each forbidden write form trips the same spy."""
    root = home._capability_home_anchor
    with pytest.raises(PermissionError):
        manager._replace_generation(0, (0, 0), {}, expected=None, recheck=None)
    with pytest.raises(PermissionError):
        os.mkdir(root / GUARD)
    with pytest.raises(PermissionError):
        os.open(root / LEAVES[0], os.O_WRONLY | os.O_CREAT, 0o600)
    assert attempts == ["_replace_generation", "mkdir", "open"]
    attempts.clear()


def observe(home, monkeypatch):
    reads = []
    read_generation = manager._read_generation

    def spy(*args, **kwargs):
        reads.append(kwargs.get("owner", False))
        return read_generation(*args, **kwargs)

    before = snapshot(home)
    with forbid_writes(monkeypatch) as attempts, monkeypatch.context() as patch:
        patch.setattr(manager, "_read_generation", spy)
        result = home._generation_observe()
        assert attempts == []
        assert_spy_live(home, attempts)
    assert snapshot(home) == before
    assert True not in reads
    return result


@pytest.mark.parametrize("guard", [False, True], ids=["guard-absent", "guard-present"])
@pytest.mark.parametrize("phase", ["unmarked", "stable", "busy", "interrupted"])
def test_reader_observe_classifies_each_marker_phase_without_writing(
    generation_home, monkeypatch, phase, guard
):
    home = generation_home
    populate(home)
    pins = home._generation_pins()
    marker = None if phase == "unmarked" else mark(home, phase)
    if guard:
        (home._capability_home_anchor / GUARD).mkdir(mode=0o700)
    epoch = None if marker is None else marker["epoch"]
    readable = phase in ("unmarked", "stable")
    assert observe(home, monkeypatch) == (phase, epoch, pins if readable else None, guard)
    if not readable:
        # A writer mid-swap makes pins unreadable; the blocked marker alone decides.
        home.active_receipt_path.write_bytes(b"")
        assert observe(home, monkeypatch) == (phase, epoch, None, guard)


def test_reader_observe_unmarked_and_unsupported_are_inert(generation_home, monkeypatch):
    home = generation_home
    populate(home)
    pins = home._generation_pins()
    first = observe(home, monkeypatch)
    assert first == observe(home, monkeypatch) == ("unmarked", None, pins, False)
    assert not (home._capability_home_anchor / LEAVES[0]).exists()

    calls = []

    def unexpected(*args, **kwargs):
        calls.append(args)
        pytest.fail("unsupported observation touched the filesystem")

    with monkeypatch.context() as patch:
        patch.setattr(manager, "_generation_supported", lambda: False)
        patch.setattr(home, "_generation_home_fd", unexpected)
        patch.setattr(home, "_generation_pins", unexpected)
        patch.setattr(manager, "_read_generation", unexpected)
        for name in ("stat", "lstat", "open", "listdir", "scandir"):
            patch.setattr(os, name, unexpected)
        assert home._generation_observe() == ("unsupported", None, None, None)
    assert calls == []

    root = home._capability_home_anchor
    for path in (root, root / "nested"):
        missing = manager.CapabilityManager.__new__(manager.CapabilityManager)
        missing._capability_home_anchor = path / "missing-home"
        missing._capability_home_identity = None
        missing_root = missing._capability_home_anchor
        assert observe(missing, monkeypatch) == ("absent-home", None, None, None)
        assert not os.path.lexists(missing_root)


@pytest.mark.parametrize("guard", [False, True], ids=["guard-absent", "guard-present"])
@pytest.mark.parametrize(
    "change", ["receipt", "registry", "ledger", "receipt-removed", "active-replaced"]
)
def test_reader_observe_stable_pin_drift_is_not_stable(generation_home, monkeypatch, change, guard):
    home = generation_home
    populate(home)
    marker = mark(home, "stable")
    assert observe(home, monkeypatch) == ("stable", marker["epoch"], marker["pins"], False)
    if change == "receipt-removed":
        home.active_receipt_path.unlink()
    elif change == "active-replaced":
        home.active_path.rename(home.active_path.with_name("detached"))
        home.active_path.mkdir()
    else:
        path = {
            "receipt": home.active_receipt_path,
            "registry": home.registry_path,
            "ledger": home.consumer_bindings_path,
        }[change]
        path.write_bytes(b'{"fixture": "changed"}\n')
    if guard:
        (home._capability_home_anchor / GUARD).mkdir(mode=0o700)
    pins = home._generation_pins()
    assert pins != marker["pins"]
    assert observe(home, monkeypatch) == ("drift", marker["epoch"], pins, guard)


@pytest.mark.parametrize("kind", ["absent", "directory", "file", "dangling-symlink"])
@pytest.mark.parametrize("marked", [False, True], ids=["unmarked", "stable"])
def test_reader_observe_reports_guard_presence_without_creating_it(
    generation_home, monkeypatch, kind, marked
):
    home = generation_home
    populate(home)
    marker = mark(home, "stable") if marked else None
    guard = home._capability_home_anchor / GUARD
    if kind == "directory":
        guard.mkdir(mode=0o700)
    elif kind == "file":
        guard.write_bytes(b"")
    elif kind == "dangling-symlink":
        guard.symlink_to(home._capability_home_anchor / "missing-target")

    lookups = []
    real_stat, real_lstat = os.stat, os.lstat

    def record_lookup(real):
        def call(path, *args, **kwargs):
            if os.fspath(path) == GUARD:
                follow = kwargs.get("follow_symlinks", real is real_stat)
                lookups.append((kwargs.get("dir_fd"), follow))
            return real(path, *args, **kwargs)

        return call

    with monkeypatch.context() as patch:
        patch.setattr(os, "stat", record_lookup(real_stat))
        patch.setattr(os, "lstat", record_lookup(real_lstat))
        result = observe(home, monkeypatch)
    phase, epoch = ("stable", marker["epoch"]) if marked else ("unmarked", None)
    assert result == (phase, epoch, home._generation_pins(), kind != "absent")
    assert lookups and all(fd is not None and not follow for fd, follow in lookups)
    assert os.path.lexists(guard) == (kind != "absent")

    if kind == "absent":
        # Positive control: a real guard acquisition trips the same spy.
        with forbid_writes(monkeypatch) as attempts:
            with pytest.raises(manager.CapabilityError):
                with home._converted_apply_guard():
                    pass
        assert attempts == ["mkdir"]
        assert not os.path.lexists(guard)


FAULTS = {
    "replaced-home": None,
    "foreign-uid": None,
    "guard-stat-error": None,
    "home-appeared": None,
    "symlinked-home": None,
    "malformed-marker": False,
    "marker-mode": False,
    "empty-pin": False,
    "ledger-mode": False,
    "symlinked-active": False,
    "interrupt": None,
}


@pytest.mark.parametrize("fault", sorted(FAULTS))
def test_reader_observe_failure_falls_back_to_single_base_read(generation_home, monkeypatch, fault):
    home = generation_home
    populate(home)
    root = home._capability_home_anchor
    marker = root / LEAVES[0]
    if fault == "replaced-home":
        root.rename(root.with_name("detached"))
        root.mkdir()
    elif fault == "foreign-uid":
        uid = os.getuid() + 1
        monkeypatch.setattr(os, "getuid", lambda: uid)
    elif fault == "guard-stat-error":
        real_stat, real_lstat = os.stat, os.lstat

        def refuse_guard(real):
            def call(path, *args, **kwargs):
                if os.fspath(path) == GUARD:
                    raise PermissionError(errno.EACCES, "fixture guard lookup refusal")
                return real(path, *args, **kwargs)

            return call

        monkeypatch.setattr(os, "stat", refuse_guard(real_stat))
        monkeypatch.setattr(os, "lstat", refuse_guard(real_lstat))
    elif fault in ("home-appeared", "symlinked-home"):
        missing = manager.CapabilityManager.__new__(manager.CapabilityManager)
        missing._capability_home_anchor = root.with_name("late-home")
        missing._capability_home_identity = None
        if fault == "home-appeared":
            missing._capability_home_anchor.mkdir()
        else:
            missing._capability_home_anchor.symlink_to(root, target_is_directory=True)
        home = missing
    elif fault == "malformed-marker":
        write_record(marker, b"{")
    elif fault == "marker-mode":
        mark(home, "stable")
        marker.chmod(0o644)
    elif fault == "empty-pin":
        home.registry_path.write_bytes(b"")
    elif fault == "ledger-mode":
        home.consumer_bindings_path.chmod(0o640)
    elif fault == "symlinked-active":
        home.active_path.rename(root / "target")
        home.active_path.symlink_to(root / "target", target_is_directory=True)
    else:

        def interrupt():
            raise KeyboardInterrupt

        monkeypatch.setattr(home, "_generation_pins", interrupt)
        with pytest.raises(KeyboardInterrupt):
            observe(home, monkeypatch)
        return
    assert observe(home, monkeypatch) == ("unobservable", None, None, FAULTS[fault])
