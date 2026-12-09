"""Fixture-only coverage for the closed generation v1 records."""

import errno
import hashlib
import json
import os
from contextlib import contextmanager
from pathlib import Path

import pytest
from test_capability_host_approval import (
    apply_public_transaction,
    competing_root_lock,
    public_transaction_manager,
    standalone_stage,
)
from test_capability_host_approval import commit_checkpoint as commit_checkpoint
from test_capability_host_approval import converted_guard as converted_guard
from test_capability_host_approval import converted_plan as converted_plan
from test_capability_host_approval import guarded_prior as guarded_prior
from test_capability_host_approval import prepared_candidate as prepared_candidate
from test_capability_host_approval import prior_checkpoint as prior_checkpoint
from test_capability_host_approval import private_transaction as private_transaction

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


def member(owner):
    return "generation-owner" if owner else "generation"


def malformed(payload, fault):
    if fault == "duplicate":
        return payload.replace(b'"device": 7', b'"device": 8, "device": 7', 1)
    if fault in {"NaN", "Infinity", "-Infinity"}:
        return payload.replace(b'"device": 7', b'"device": ' + fault.encode(), 1)
    if fault == "non-utf8":
        return payload + b"\xff"
    if fault == "too-large":
        return payload.ljust(4097)
    if fault == "array":
        return b"[" + payload + b"]"
    if fault == "deep":
        return b"[" * 2000 + b"0" + b"]" * 2000
    return b"{"


@pytest.mark.parametrize(
    ("kind", "fields"),
    [
        (kind, fields)
        for kind in ("stable", "owner")
        for fields in (
            {"schema_version": True},
            {"schema_version": 1.0},
            {"schema_version": 2},
            {"home": {"device": True, "inode": 11}},
            {"home": {"device": 7, "inode": "11"}},
            {"home": {"device": 7}},
            {"home": {"device": 7, "inode": 11, "extra": 0}},
            {"extra": 0},
        )
    ]
    + [
        ("stable", {"phase": "unknown"}),
        ("stable", {"phase": []}),
        ("stable", {"epoch": "A" * 32}),
        ("stable", {"epoch": "a" * 31}),
        ("stable", {"guard": GUARD}),
        ("stable", {"pins": []}),
        ("stable", {"pins": {"active": None}}),
        ("stable", {"pins": record("stable")["pins"] | {"extra": None}}),
        ("stable", {"pins": record("stable")["pins"] | {"active": {"device": 7, "inode": False}}}),
        ("stable", {"pins": record("stable")["pins"] | {"receipt_sha256": "B" * 64}}),
        ("stable", {"pins": record("stable")["pins"] | {"registry_sha256": "a" * 63}}),
        ("stable", {"pins": record("stable")["pins"] | {"ledger_sha256": 0}}),
        ("busy", {"phase": "stable"}),
        ("busy", {"prior_epoch": "g" * 32}),
        ("busy", {"pins": record("stable")["pins"]}),
        ("interrupted", {"phase": None}),
        ("owner", {"stable_confirmed": 1}),
        ("owner", {"phase": "busy"}),
    ]
    + [
        (kind, fields)
        for kind in ("busy", "interrupted", "owner")
        for fields in (
            {"guard": {"device": 7, "inode": True}},
            {"guard": None},
            {"owner": {"pid": True, "instance_id": EPOCH}},
            {"owner": {"pid": 0, "instance_id": EPOCH}},
            {"owner": {"pid": -1, "instance_id": EPOCH}},
            {"owner": {"pid": 1.0, "instance_id": EPOCH}},
            {"owner": {"pid": 13, "instance_id": None}},
            {"owner": {"pid": 13}},
            {"owner": HOLDER | {"extra": 0}},
        )
    ]
    + [
        (kind, fault)
        for kind in ("stable", "owner")
        for fault in (
            "duplicate",
            "NaN",
            "Infinity",
            "-Infinity",
            "non-utf8",
            "too-large",
            "array",
            "syntax",
            "deep",
        )
    ],
)
def test_generation_v1_rejects_invalid_phase_fields_and_duplicate_keys(kind, fields):
    value = record(kind)
    if isinstance(fields, dict):
        payload = json.dumps(value | fields).encode()
    else:
        payload = malformed(json.dumps(value).encode(), fields)
    with pytest.raises(ValueError):
        manager._decode_generation_record(payload, owner=kind == "owner")


@pytest.mark.parametrize("kind", ["stable", "busy", "interrupted", "owner"])
def test_generation_v1_rejects_missing_members(kind):
    value = record(kind)
    for key in value:
        payload = json.dumps({name: item for name, item in value.items() if name != key}).encode()
        with pytest.raises(ValueError):
            manager._decode_generation_record(payload, owner=kind == "owner")


@pytest.mark.parametrize(
    ("kind", "fields"),
    [
        ("stable", {}),
        ("stable", {"pins": dict.fromkeys(record("stable")["pins"])}),
        ("busy", {}),
        ("interrupted", {}),
        ("owner", {}),
        ("owner", {"stable_confirmed": True}),
    ],
)
def test_generation_v1_accepts_each_valid_phase(kind, fields):
    value = record(kind) | fields
    payload = json.dumps(value).encode().ljust(4096)
    assert manager._decode_generation_record(payload, owner=kind == "owner") == value


@pytest.fixture(params=[False, True], ids=["marker", "owner"])
def anchored_record(tmp_path, request):
    if os.name != "posix":
        pytest.skip("checked POSIX directory descriptors")
    owner = request.param
    home = tmp_path / "home"
    home.mkdir()
    stat = home.stat()
    identity = (stat.st_dev, stat.st_ino)
    parent = home / ".apply.lock" if owner else home
    parent.mkdir(exist_ok=True)
    directory = os.open(parent, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        value = record("owner" if owner else "stable")
        value["home"] = dict(zip(HOME, identity, strict=True))
        if owner:
            guard = os.fstat(directory)
            value["guard"] = {"device": guard.st_dev, "inode": guard.st_ino}
        yield owner, identity, directory, parent / LEAVES[owner], value
    finally:
        os.close(directory)


def write_record(leaf, payload):
    leaf.write_bytes(payload)
    leaf.chmod(0o600)


@pytest.mark.parametrize(
    "state",
    [
        "absent",
        "valid",
        "symlink",
        "directory",
        "fifo",
        "alias",
        "mode",
        "owner",
        "oversized",
        "home-mismatch",
        "open-error",
        "deep",
        "non-utf8",
    ],
)
def test_generation_read_distinguishes_leaf_absence_from_unsafe_state(
    anchored_record, monkeypatch, state
):
    owner, identity, directory, leaf, value = anchored_record
    payload = json.dumps(value).encode()
    if state == "symlink":
        target = leaf.with_name("target")
        write_record(target, payload)
        leaf.symlink_to(target)
    elif state == "directory":
        leaf.mkdir(mode=0o600)
    elif state == "fifo":
        os.mkfifo(leaf, mode=0o600)
    elif state == "open-error":
        open_file = os.open

        def fail_leaf(path, *args, **kwargs):
            if path == leaf.name and kwargs.get("dir_fd") == directory:
                raise PermissionError(errno.EACCES, "fixture open error")
            return open_file(path, *args, **kwargs)

        monkeypatch.setattr(os, "open", fail_leaf)
    elif state != "absent":
        if state == "home-mismatch":
            payload = json.dumps(value | {"home": {"device": identity[0], "inode": -1}}).encode()
        if state in {"deep", "non-utf8"}:
            payload = malformed(payload, state)
        if state == "oversized":
            payload = payload.ljust(4097)
        write_record(leaf, payload)
        if state == "alias":
            os.link(leaf, leaf.with_name("alias"))
        if state == "mode":
            leaf.chmod(0o640)
        if state == "owner":
            monkeypatch.setattr(os, "getuid", lambda: leaf.stat().st_uid + 1)

    if state in {"absent", "valid"}:
        assert manager._read_generation(directory, identity, owner=owner) == (
            None if state == "absent" else value
        )
    else:
        with pytest.raises(manager.CapabilityError) as caught:
            manager._read_generation(directory, identity, owner=owner)
        assert (caught.value.reason, caught.value.member) == ("invalid", member(owner))


@pytest.mark.parametrize("change", ["replace", "unlink", "chmod"])
def test_generation_read_rejects_leaf_replacement(anchored_record, monkeypatch, change):
    owner, identity, directory, leaf, value = anchored_record
    payload = json.dumps(value).encode()
    write_record(leaf, payload)
    replacement = leaf.with_name("replacement")
    write_record(replacement, payload)
    read = os.read
    leaf_inode = leaf.stat().st_ino

    def read_and_swap(fd, size):
        body = read(fd, size)
        if os.fstat(fd).st_ino == leaf_inode:
            if change == "replace":
                replacement.replace(leaf)
            elif change == "unlink":
                leaf.unlink()
            else:
                leaf.chmod(0o640)
        return body

    monkeypatch.setattr(os, "read", read_and_swap)
    with pytest.raises(manager.CapabilityError) as caught:
        manager._read_generation(directory, identity, owner=owner)
    assert (caught.value.reason, caught.value.member) == ("invalid", member(owner))


def test_generation_read_rejects_short_read(anchored_record, monkeypatch):
    owner, identity, directory, leaf, value = anchored_record
    write_record(leaf, json.dumps(value).encode() + b" ")
    read = os.read

    def short(fd, size):
        return read(fd, size).rstrip(b" ")

    monkeypatch.setattr(os, "read", short)
    with pytest.raises(manager.CapabilityError) as caught:
        manager._read_generation(directory, identity, owner=owner)
    assert (caught.value.reason, caught.value.member) == ("invalid", member(owner))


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


def test_generation_pins_raw_bytes_and_verified_absence(generation_home, monkeypatch):
    home = generation_home
    files = {
        "receipt_sha256": (home.active_receipt_path, b' { "fixture": 1 }\r\n'),
        "registry_sha256": (home.registry_path, b'{\n  "fixture": 2\n}'),
        "ledger_sha256": (home.consumer_bindings_path, b'{"fixture": 3}\n'),
    }
    absent = dict.fromkeys(("active", *files))
    assert home._generation_pins() == absent
    home.active_path.mkdir()
    active = home.active_path.stat()
    for path, payload in files.values():
        path.write_bytes(payload)
        path.chmod(0o600 if path == home.consumer_bindings_path else 0o644)
    assert home._generation_pins() == {
        **{key: hashlib.sha256(payload).hexdigest() for key, (_, payload) in files.items()},
        "active": {"device": active.st_dev, "inode": active.st_ino},
    }

    home.active_path.rmdir()
    target = home.active_path.with_name("target")
    target.mkdir()
    home.active_path.symlink_to(target, target_is_directory=True)
    with pytest.raises(manager.CapabilityError) as caught:
        home._generation_pins()
    assert (caught.value.reason, caught.value.member) == ("invalid", "generation")
    home.active_path.unlink()

    with monkeypatch.context() as patch:
        open_file = os.open

        def fail_registry(name, *args, **kwargs):
            if os.fspath(name) == home.registry_path.name:
                raise PermissionError(errno.EACCES, "fixture refusal")
            return open_file(name, *args, **kwargs)

        patch.setattr(os, "open", fail_registry)
        with pytest.raises(manager.CapabilityError) as caught:
            home._generation_pins()
        assert (caught.value.reason, caught.value.member) == ("invalid", "generation")

    for path, _ in files.values():
        path.write_bytes(b"")
        with pytest.raises(manager.CapabilityError) as caught:
            home._generation_pins()
        assert (caught.value.reason, caught.value.member) == ("invalid", "generation")
        path.unlink()
    os.mkfifo(home.registry_path)
    with pytest.raises(manager.CapabilityError):
        home._generation_pins()
    home.registry_path.unlink()
    home.consumer_bindings_path.write_bytes(files["ledger_sha256"][1])
    home.consumer_bindings_path.chmod(0o640)
    with pytest.raises(manager.CapabilityError) as caught:
        home._generation_pins()
    assert (caught.value.reason, caught.value.member) == ("invalid", "generation")


@pytest.mark.parametrize(
    ("path_attr", "fault"),
    [
        ("active_receipt_path", "symlink"),
        ("registry_path", "symlink"),
        ("consumer_bindings_path", "symlink"),
        ("registry_path", "unlink"),
        ("registry_path", "io"),
    ],
)
def test_generation_pin_refuses_leaf_changed_or_unreadable(
    generation_home, monkeypatch, path_attr, fault
):
    home = generation_home
    path = getattr(home, path_attr)
    path.write_bytes(b"fixture")
    path.chmod(0o600)
    before = path.stat()
    fdopen, fstat = os.fdopen, os.fstat

    @contextmanager
    def stream_for(fd, mode, **kwargs):
        with fdopen(fd, mode, **kwargs) as stream, monkeypatch.context() as patch:
            if os.path.samestat(before, fstat(fd)):
                read = stream.read

                def read_with_fault(*args):
                    if fault == "io":
                        raise OSError(errno.EIO, "fixture read fault")
                    body = read(*args)
                    if fault == "symlink":
                        detached = path.with_name("detached")
                        path.rename(detached)
                        path.symlink_to(detached)
                        # Isolate the named check from rename-induced descriptor metadata.
                        patch.setattr(
                            os, "fstat", lambda other: before if other == fd else fstat(other)
                        )
                    else:
                        path.unlink()
                    return body

                stream.read = read_with_fault
            yield stream

    monkeypatch.setattr(os, "fdopen", stream_for)
    with pytest.raises(manager.CapabilityError) as caught:
        home._generation_pins()
    assert (caught.value.reason, caught.value.member) == ("invalid", "generation")
    if fault == "io":
        assert caught.value.__cause__.errno == errno.EIO


def test_generation_pin_refuses_renamed_active(generation_home, monkeypatch):
    home = generation_home
    active = home.active_path
    active.mkdir()
    before = active.stat()
    fstat = os.fstat

    def stat_and_rename(fd):
        info = fstat(fd)
        if os.path.samestat(before, info):
            active.rename(active.with_name("detached"))
        return info

    monkeypatch.setattr(os, "fstat", stat_and_rename)
    with pytest.raises(manager.CapabilityError) as caught:
        home._generation_pins()
    assert (caught.value.reason, caught.value.member) == ("invalid", "generation")


def test_generation_pins_recheck_home_after_absent_lookup(generation_home, monkeypatch):
    home = generation_home
    path = home._capability_home_anchor
    open_file = os.open

    def open_and_swap(name, *args, **kwargs):
        if os.fspath(name) == home.consumer_bindings_path.name:
            path.rename(path.with_name("detached"))
            path.mkdir()
        return open_file(name, *args, **kwargs)

    monkeypatch.setattr(os, "open", open_and_swap)
    with pytest.raises(manager.CapabilityError) as caught:
        home._generation_pins()
    assert (caught.value.reason, caught.value.member) == ("invalid", "generation-home")


def test_generation_home_checks_named_entry_after_walk(generation_home, monkeypatch):
    home = generation_home
    path = home._capability_home_anchor
    file_parent = manager._converted_file_parent

    @contextmanager
    def walk_and_swap(*args, **kwargs):
        with file_parent(*args, **kwargs) as fd:
            path.rename(path.with_name("detached"))
            path.mkdir()
            yield fd

    monkeypatch.setattr(manager, "_converted_file_parent", walk_and_swap)
    with (
        pytest.raises(manager.CapabilityError) as caught,
        home._generation_home_fd(),
    ):
        pytest.fail("opened home was detached during the canonical walk")
    assert (caught.value.reason, caught.value.member) == ("invalid", "generation-home")


@pytest.mark.parametrize("change", ["already-replaced", "symlink", "foreign", "during-write"])
def test_generation_refuses_replaced_home_before_replace(generation_home, monkeypatch, change):
    home = generation_home
    path = home._capability_home_anchor
    detached = path.with_name("detached")
    leaf = path / LEAVES[False]
    original = record("stable") | {
        "home": dict(zip(HOME, home._capability_home_identity, strict=True))
    }
    write_record(leaf, json.dumps(original).encode())
    replacement = original | {"epoch": "b" * 32}

    def swap():
        path.rename(detached)
        if change == "symlink":
            path.symlink_to(detached, target_is_directory=True)
        else:
            path.mkdir()

    fsync = os.fsync

    def swap_during_write(fd):
        fsync(fd)
        swap()

    def unexpected_replace(*args, **kwargs):
        pytest.fail("replace attempted after home identity changed")

    monkeypatch.setattr(os, "replace", unexpected_replace)
    if change == "foreign":
        uid = path.stat().st_uid
        monkeypatch.setattr(os, "getuid", lambda: uid + 1)
    elif change == "during-write":
        monkeypatch.setattr(os, "fsync", swap_during_write)
    else:
        swap()

    with pytest.raises(manager.CapabilityError) as caught:
        with home._generation_home_fd() as (parent, recheck):
            manager._replace_generation(
                parent,
                home._capability_home_identity,
                replacement,
                expected=original,
                recheck=recheck,
            )
    assert (caught.value.reason, caught.value.member) == ("invalid", "generation-home")
    if change == "during-write":
        assert caught.value.publication == "not-attempted"
        assert list(detached.iterdir()) == [detached / leaf.name]
    old_leaf = detached / leaf.name if detached.exists() else leaf
    assert json.loads(old_leaf.read_bytes()) == original


def test_generation_absence_under_replaced_home_is_refused(generation_home, monkeypatch):
    home = generation_home
    path = home._capability_home_anchor
    detached = path.with_name("detached")
    identity = home._capability_home_identity
    new = record("stable") | {"home": dict(zip(HOME, identity, strict=True))}
    read = manager._read_generation

    def read_and_replace(*args, **kwargs):
        assert read(*args, **kwargs) is None
        path.rename(detached)
        path.mkdir()
        return None

    def unexpected_replace(*args, **kwargs):
        pytest.fail("accepted absence in a detached home")

    monkeypatch.setattr(manager, "_read_generation", read_and_replace)
    monkeypatch.setattr(os, "replace", unexpected_replace)
    with home._generation_home_fd() as (parent, recheck):
        with pytest.raises(manager.CapabilityError) as caught:
            manager._replace_generation(parent, identity, new, expected=None, recheck=recheck)
    assert (caught.value.reason, caught.value.member, caught.value.publication) == (
        "invalid",
        "generation-home",
        "not-attempted",
    )
    assert list(path.iterdir()) == list(detached.iterdir()) == []


def test_generation_replace_is_private_and_durable(anchored_record, monkeypatch):
    owner, identity, parent, leaf, value = anchored_record
    named = leaf.parent.stat()
    events = []
    fsync = os.fsync
    replace = os.replace
    read = manager._read_generation

    def recheck():
        assert os.path.samestat(named, leaf.parent.stat())
        assert os.path.samestat(named, os.fstat(parent))
        events.append("recheck")

    def flush(fd):
        info = os.fstat(fd)
        if fd != parent:
            assert info.st_mode & 0o777 == 0o600
            assert not leaf.exists()
        events.append("directory flush" if fd == parent else "file flush")
        fsync(fd)

    def publish(source, destination, **options):
        assert options == {"src_dir_fd": parent, "dst_dir_fd": parent}
        events.append("replace")
        replace(source, destination, **options)

    def readback(*args, **kwargs):
        result = read(*args, **kwargs)
        events.append("readback" if result is not None else "predecessor")
        return result

    monkeypatch.setattr(os, "fsync", flush)
    monkeypatch.setattr(os, "replace", publish)
    monkeypatch.setattr(manager, "_read_generation", readback)
    assert (
        manager._replace_generation(
            parent, identity, value, expected=None, recheck=recheck, owner=owner
        )
        == "landed"
    )
    assert events == [
        "file flush",
        "predecessor",
        "recheck",
        "replace",
        "directory flush",
        "readback",
        "recheck",
    ]
    assert leaf.stat().st_mode & 0o777 == 0o600
    assert list(leaf.parent.iterdir()) == [leaf]
    assert json.loads(leaf.read_bytes()) == value
    assert leaf.read_bytes() == json.dumps(value, sort_keys=True, separators=(",", ":")).encode()


@pytest.mark.parametrize(
    "fault",
    [
        "temp-name",
        "temp-identity",
        "temp-identity-unreadable",
        "file-fsync",
        "replace",
        "after-replace",
        "directory-fsync",
        "readback",
        "wrong-readback",
        "mismatch",
        "foreign-temp",
        "temp-swap",
    ],
)
def test_generation_replace_reports_pre_and_post_replace_faults(
    anchored_record, monkeypatch, fault
):
    owner, identity, parent, leaf, old = anchored_record
    field, updated = ("stable_confirmed", True) if owner else ("epoch", "b" * 32)
    new = old | {field: updated}
    write_record(leaf, json.dumps(old).encode())
    fsync = os.fsync
    fstat = os.fstat
    replace = os.replace
    read = manager._read_generation
    attempts = []
    probe_failures = []
    foreign = None
    if fault == "foreign-temp":
        monkeypatch.setattr(manager.secrets, "token_hex", lambda _: "a" * 32)
        foreign = leaf.with_name(f"{leaf.name}.{'a' * 32}.tmp")
        foreign.write_bytes(b"foreign")
    elif fault == "temp-name":

        def name_fault(_):
            raise OSError(errno.EIO, "fixture name fault")

        monkeypatch.setattr(manager.secrets, "token_hex", name_fault)

    def stat_temp(fd):
        if fd != parent and (not probe_failures or fault == "temp-identity-unreadable"):
            error = OSError(errno.EIO, "fixture temp identity fault")
            probe_failures.append(error)
            raise error
        return fstat(fd)

    def flush(fd):
        nonlocal foreign
        if (fd == parent and fault == "directory-fsync") or (
            fd != parent and fault == "file-fsync"
        ):
            raise OSError(errno.EIO, "fixture fsync fault")
        fsync(fd)
        if fd != parent and fault == "mismatch":
            leaf.unlink()
        if fd != parent and fault == "temp-swap":
            (foreign,) = (path for path in leaf.parent.iterdir() if path != leaf)
            foreign.unlink()
            foreign.write_bytes(b"foreign")

    def publish(*args, **kwargs):
        attempts.append(True)
        if fault == "replace":
            raise OSError(errno.EIO, "fixture immediate replace fault")
        replace(*args, **kwargs)
        if fault == "after-replace":
            raise OSError(errno.EIO, "fixture ambiguous replace fault")

    def check_read(*args, **kwargs):
        if attempts and fault == "readback":
            raise manager.CapabilityError(
                "fixture readback fault", reason="invalid", member=member(owner)
            )
        if attempts and fault == "wrong-readback":
            return old
        return read(*args, **kwargs)

    monkeypatch.setattr(os, "fsync", flush)
    monkeypatch.setattr(os, "replace", publish)
    monkeypatch.setattr(manager, "_read_generation", check_read)
    with monkeypatch.context() as patch:
        if fault in {"temp-identity", "temp-identity-unreadable"}:
            patch.setattr(os, "fstat", stat_temp)
        with pytest.raises(manager.CapabilityError) as caught:
            manager._replace_generation(
                parent, identity, new, expected=old, recheck=lambda: None, owner=owner
            )
    uncertain = fault in {
        "replace",
        "after-replace",
        "directory-fsync",
        "readback",
        "wrong-readback",
    }
    assert bool(attempts) is uncertain
    assert caught.value.publication == ("uncertain" if uncertain else "not-attempted")
    assert (caught.value.reason, caught.value.member) == (
        "mismatch" if fault == "mismatch" else "invalid",
        member(owner),
    )
    if fault == "mismatch":
        assert read(parent, identity, owner=owner) is None
    else:
        landed = uncertain and fault != "replace"
        assert read(parent, identity, owner=owner) == (new if landed else old)
    leftovers = set(leaf.parent.iterdir()) - {leaf}
    if fault == "temp-identity-unreadable":
        assert len(leftovers) == 1
        assert len(probe_failures) == 2
        assert caught.value.__cause__ is probe_failures[0]
        assert any("temporary may remain" in note for note in caught.value.__notes__)
        return
    assert leftovers == ({foreign} if foreign is not None else set())
    if foreign is not None:
        assert foreign.read_bytes() == b"foreign"


@pytest.mark.parametrize("error_type", [KeyboardInterrupt, SystemExit, GeneratorExit])
@pytest.mark.parametrize("after_replace", [False, True])
def test_generation_replace_preserves_control_flow(
    anchored_record, monkeypatch, error_type, after_replace
):
    owner, identity, parent, leaf, old = anchored_record
    field, updated = ("stable_confirmed", True) if owner else ("epoch", "b" * 32)
    new = old | {field: updated}
    write_record(leaf, json.dumps(old).encode())
    replace = os.replace
    error = error_type("fixture interruption")

    def interrupt(*args, **kwargs):
        if args:
            assert after_replace
            replace(*args, **kwargs)
        raise error

    if after_replace:
        monkeypatch.setattr(os, "replace", interrupt)

    with pytest.raises(error_type) as caught:
        manager._replace_generation(
            parent,
            identity,
            new,
            expected=old,
            recheck=lambda: None if after_replace else interrupt(),
            owner=owner,
        )
    assert caught.value is error
    assert error.publication == ("uncertain" if after_replace else "not-attempted")
    assert manager._read_generation(parent, identity, owner=owner) == (
        new if after_replace else old
    )
    assert list(leaf.parent.iterdir()) == [leaf]


@pytest.fixture
def generation_guard(generation_home):
    home = generation_home
    lock = home._capability_home_anchor / ".apply.lock"
    lock.mkdir(mode=0o700)
    with home._generation_home_fd() as (parent, _):
        guard = os.open(lock.name, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW, dir_fd=parent)
        try:
            yield home, parent, guard, lock
        finally:
            os.close(guard)


def enter_transition(held, *, expect_marker=True):
    home, parent, guard, lock = held
    info = os.fstat(guard)

    def check():
        named = lock.lstat()
        if (
            not os.path.samestat(info, named)
            or not os.path.samestat(info, os.fstat(guard))
            or not os.path.samestat(lock.parent.lstat(), os.fstat(parent))
        ):
            raise manager.CapabilityError("fixture guard changed", reason="mismatch")

    return home._generation_enter(
        parent, guard, (info.st_dev, info.st_ino), check=check, expect_marker=expect_marker
    )


def install_stable(held, *, epoch=EPOCH):
    home, _, _, lock = held
    stable = record("stable") | {
        "home": dict(zip(HOME, home._capability_home_identity, strict=True)),
        "pins": home._generation_pins(),
        "epoch": epoch,
    }
    write_record(lock.parent / LEAVES[0], json.dumps(stable).encode())
    return stable


def read_transition(held, *, owner=False):
    home, parent, guard, _ = held
    return manager._read_generation(
        guard if owner else parent, home._capability_home_identity, owner=owner
    )


def test_generation_unmarked_transition_creates_nothing(generation_guard, monkeypatch):
    home, _, _, lock = generation_guard
    monkeypatch.setattr(manager, "_replace_generation", lambda *a, **kw: pytest.fail("write"))
    transition = enter_transition(generation_guard, expect_marker=False)
    home.active_receipt_path.write_bytes(b"fixture")
    transition._generation_begin()
    transition._generation_begin()
    transition._generation_finish(verified=True)
    transition._generation_finish(verified=False)
    assert transition._generation_leave() == "release"
    assert not list(lock.iterdir())
    assert not (lock.parent / LEAVES[0]).exists()


@pytest.mark.parametrize(
    ("fault", "reason"),
    [
        ("missing", "interrupted"),
        ("busy", "interrupted"),
        ("interrupted", "interrupted"),
        ("invalid", "invalid"),
        ("pin-drift", "mismatch"),
    ],
)
def test_generation_enter_refuses_expected_missing_busy_interrupted_and_pin_drift(
    generation_guard, monkeypatch, fault, reason
):
    home, _, _, lock = generation_guard
    marker = lock.parent / LEAVES[0]
    if fault in {"busy", "interrupted"}:
        value = record(fault) | {
            "home": dict(zip(HOME, home._capability_home_identity, strict=True)),
        }
        write_record(marker, json.dumps(value).encode())
    elif fault == "invalid":
        write_record(marker, b"{}")
    elif fault == "pin-drift":
        install_stable(generation_guard)
        home.active_receipt_path.write_bytes(b"drift")
    before = None if fault == "missing" else marker.read_bytes()
    monkeypatch.setattr(manager, "_replace_generation", lambda *a, **kw: pytest.fail("write"))

    with pytest.raises(manager.CapabilityError) as caught:
        enter_transition(generation_guard)
    assert (caught.value.reason, caught.value.member) == (reason, "generation")
    assert not list(lock.iterdir())
    assert (marker.read_bytes() if marker.exists() else None) == before


def test_generation_enter_preserves_existing_owner(generation_guard):
    _, _, _, lock = generation_guard
    stable = install_stable(generation_guard)
    info = lock.stat()
    owner = record("owner") | {
        "home": stable["home"],
        "guard": {"device": info.st_dev, "inode": info.st_ino},
    }
    path = lock / LEAVES[1]
    before = json.dumps(owner).encode()
    write_record(path, before)
    assert read_transition(generation_guard, owner=True) == owner

    with pytest.raises(manager.CapabilityError, match="predecessor changed") as caught:
        enter_transition(generation_guard)
    assert (caught.value.reason, caught.value.member) == ("mismatch", "generation-owner")
    assert caught.value.publication == "not-attempted"
    assert path.read_bytes() == before
    assert read_transition(generation_guard) == stable


@pytest.mark.parametrize("drift", ["epoch", "owner", "guard", "busy-epoch", "busy-owner"])
def test_generation_transition_checks_prior_epoch_and_live_owner(generation_guard, drift):
    home, _, _, lock = generation_guard
    prior = install_stable(generation_guard)
    transition = enter_transition(generation_guard)
    owner = read_transition(generation_guard, owner=True)
    info = lock.stat()
    assert owner == {
        "schema_version": 1,
        "home": prior["home"],
        "guard": {"device": info.st_dev, "inode": info.st_ino},
        "owner": {"pid": os.getpid(), "instance_id": owner["owner"]["instance_id"]},
        "stable_confirmed": False,
    }
    assert (lock / LEAVES[1]).stat().st_mode & 0o777 == 0o600
    assert len(owner["owner"]["instance_id"]) == 32
    if drift == "guard":
        lock.rename(lock.with_name("previous-guard"))
        lock.mkdir()
    elif drift == "owner":
        changed = owner | {"owner": {"pid": os.getpid(), "instance_id": "e" * 32}}
        write_record(lock / LEAVES[1], json.dumps(changed).encode())
    elif drift == "epoch":
        install_stable(generation_guard, epoch="f" * 32)
    else:
        transition._generation_begin()
        busy = read_transition(generation_guard)
        change = {"epoch": "f" * 32} if drift == "busy-epoch" else {"owner": HOLDER}
        write_record(lock.parent / LEAVES[0], json.dumps(busy | change).encode())

    before = read_transition(generation_guard)
    with pytest.raises(manager.CapabilityError) as caught:
        if drift.startswith("busy-"):
            transition._generation_finish(verified=True)
        else:
            transition._generation_begin()
    assert caught.value.reason == "mismatch"
    assert transition._generation_leave(caught.value) == "keep"
    assert caught.value.__notes__
    assert read_transition(generation_guard) == before
    assert home._generation_pins() == prior["pins"]
    assert read_transition(generation_guard, owner=True) is not None


@pytest.mark.parametrize("after_replace", [False, True])
def test_generation_stable_replace_failure_keeps_home_blocked(
    generation_guard, monkeypatch, after_replace
):
    _, parent, _, _ = generation_guard
    install_stable(generation_guard)
    transition = enter_transition(generation_guard)
    transition._generation_begin()
    fsync = os.fsync
    replace = os.replace

    def fail_before(fd):
        if fd != parent:
            raise OSError(errno.EIO, "fixture pre-replace fault")
        fsync(fd)

    def fail_after(source, destination, **options):
        replace(source, destination, **options)
        if destination == LEAVES[0]:
            raise OSError(errno.EIO, "fixture post-replace fault")

    with monkeypatch.context() as patch:
        if after_replace:
            patch.setattr(os, "replace", fail_after)
        else:
            patch.setattr(os, "fsync", fail_before)
        with pytest.raises(manager.CapabilityError) as caught:
            transition._generation_finish(verified=True)
    assert caught.value.publication == ("uncertain" if after_replace else "not-attempted")
    assert read_transition(generation_guard)["phase"] == ("stable" if after_replace else "busy")
    assert transition._generation_leave(caught.value) == "keep"
    assert caught.value.__notes__
    assert read_transition(generation_guard, owner=True)["stable_confirmed"] is False


@pytest.mark.parametrize("fault", ["readback", "uncertain-return", "confirmation"])
def test_generation_ambiguous_stable_replace_retains_unconfirmed_guard(
    generation_guard, monkeypatch, fault
):
    _, _, _, lock = generation_guard
    install_stable(generation_guard)
    transition = enter_transition(generation_guard)
    transition._generation_begin()
    read = manager._read_generation
    replace = manager._replace_generation
    confirmation_error = manager.CapabilityError("fixture owner confirmation fault")

    def fail_readback(*args, **kwargs):
        value = read(*args, **kwargs)
        if not kwargs.get("owner") and value["phase"] == "stable":
            assert read_transition(generation_guard, owner=True)["stable_confirmed"] is False
            raise OSError(errno.EIO, "fixture readback fault")
        return value

    def fail_publication(parent, home, value, **options):
        if fault == "confirmation" and options.get("owner"):
            raise confirmation_error
        result = replace(parent, home, value, **options)
        if fault == "uncertain-return" and value.get("phase") == "stable":
            return "uncertain"
        return result

    with monkeypatch.context() as patch:
        if fault == "readback":
            patch.setattr(manager, "_read_generation", fail_readback)
        else:
            patch.setattr(manager, "_replace_generation", fail_publication)
        with pytest.raises(manager.CapabilityError) as caught:
            transition._generation_finish(verified=True)
    if fault == "confirmation":
        assert caught.value is confirmation_error
    if fault == "uncertain-return":
        assert caught.value.publication == "uncertain"
    assert transition._generation_leave(caught.value) == "keep"
    assert read_transition(generation_guard)["phase"] == "stable"
    assert read_transition(generation_guard, owner=True)["stable_confirmed"] is False
    assert list(lock.iterdir()) == [lock / LEAVES[1]]


def test_generation_verified_identical_rollback_advances_epoch(generation_guard, monkeypatch):
    home, _, _, lock = generation_guard
    prior = install_stable(generation_guard)
    transition = enter_transition(generation_guard)
    owner = read_transition(generation_guard, owner=True)
    accepted_epoch = "b" * 32
    draws = iter((prior["epoch"], accepted_epoch))
    token_hex = manager.secrets.token_hex

    def draw_epoch(size):
        draw = next(draws, None)
        return token_hex(size) if draw is None else draw

    monkeypatch.setattr(manager.secrets, "token_hex", draw_epoch)
    transition._generation_begin()
    busy = read_transition(generation_guard)
    assert busy == {
        "schema_version": 1,
        "home": prior["home"],
        "guard": owner["guard"],
        "owner": owner["owner"],
        "phase": "busy",
        "epoch": accepted_epoch,
        "prior_epoch": prior["epoch"],
    }
    assert busy["epoch"] != prior["epoch"]
    with pytest.raises(manager.CapabilityError):
        transition._generation_begin()
    assert read_transition(generation_guard) == busy
    home.active_receipt_path.write_bytes(b"temporary effect")
    home.active_receipt_path.unlink()
    read = manager._read_generation
    observed = []

    def watch_readback(*args, **kwargs):
        value = read(*args, **kwargs)
        if not kwargs.get("owner") and value["phase"] == "stable":
            observed.append(read_transition(generation_guard, owner=True)["stable_confirmed"])
        return value

    with monkeypatch.context() as patch:
        patch.setattr(manager, "_read_generation", watch_readback)
        transition._generation_finish(verified=True)
    assert observed and observed[0] is False
    stable = read_transition(generation_guard)
    assert stable["epoch"] != prior["epoch"]
    assert stable == prior | {"epoch": busy["epoch"]}
    assert read_transition(generation_guard, owner=True) == owner | {"stable_confirmed": True}
    assert transition._generation_leave() == "release"
    assert not list(lock.iterdir())


def test_generation_verified_finish_keeps_changed_receipt_and_pins(generation_guard):
    home, _, _, _ = generation_guard
    prior = install_stable(generation_guard)
    transition = enter_transition(generation_guard)
    transition._generation_begin()
    receipt = b"fixture forward effect"
    home.active_receipt_path.write_bytes(receipt)
    new_pins = home._generation_pins()

    transition._generation_finish(verified=True)

    stable = read_transition(generation_guard)
    assert stable["phase"] == "stable"
    assert stable["pins"] == new_pins
    assert stable["pins"] != prior["pins"]
    assert home.active_receipt_path.read_bytes() == receipt
    assert transition._generation_leave() == "release"


def test_generation_finish_before_begin_refuses_and_preserves_ready_records(generation_guard):
    _, _, _, lock = generation_guard
    stable = install_stable(generation_guard)
    transition = enter_transition(generation_guard)
    marker = lock.parent / LEAVES[0]
    before = marker.read_bytes()
    owner = read_transition(generation_guard, owner=True)

    with pytest.raises(manager.CapabilityError) as caught:
        transition._generation_finish(verified=True)

    assert (caught.value.reason, caught.value.member) == ("interrupted", "generation")
    assert marker.read_bytes() == before
    assert read_transition(generation_guard) == stable
    assert read_transition(generation_guard, owner=True) == owner
    assert owner["stable_confirmed"] is False


def test_generation_leave_blocks_unannounced_mutation(generation_guard):
    home, _, _, _ = generation_guard
    prior = install_stable(generation_guard)
    transition = enter_transition(generation_guard)
    owner = read_transition(generation_guard, owner=True)
    home.active_receipt_path.write_bytes(b"unannounced")

    assert transition._generation_leave() == "keep"
    blocked = read_transition(generation_guard)
    assert blocked == {
        "schema_version": 1,
        "home": prior["home"],
        "guard": owner["guard"],
        "owner": owner["owner"],
        "phase": "interrupted",
        "epoch": blocked["epoch"],
        "prior_epoch": prior["epoch"],
    }
    assert blocked["epoch"] != prior["epoch"]
    assert read_transition(generation_guard, owner=True) == owner


@pytest.mark.parametrize("finish", [False, True])
def test_generation_leave_without_finish_is_interrupted(generation_guard, finish):
    install_stable(generation_guard)
    transition = enter_transition(generation_guard)
    transition._generation_begin()
    busy = read_transition(generation_guard)
    owner = read_transition(generation_guard, owner=True)
    if finish:
        transition._generation_finish(verified=False)
    assert transition._generation_leave() == "keep"
    assert read_transition(generation_guard) == busy | {"phase": "interrupted"}
    assert read_transition(generation_guard, owner=True) == owner


@pytest.mark.parametrize("cleanup_fault", [None, "unlink", "owner-replaced"])
def test_generation_unchanged_teardown_releases_only_after_owner_cleanup(
    generation_guard, monkeypatch, cleanup_fault
):
    _, _, _, lock = generation_guard
    stable = install_stable(generation_guard)
    transition = enter_transition(generation_guard)
    primary = RuntimeError("fixture primary")

    def fail_unlink(*args, **kwargs):
        raise OSError(errno.EIO, "fixture owner unlink fault")

    if cleanup_fault == "unlink":
        monkeypatch.setattr(os, "unlink", fail_unlink)
    elif cleanup_fault == "owner-replaced":
        replacement = read_transition(generation_guard, owner=True) | {"owner": HOLDER}
        write_record(lock / LEAVES[1], json.dumps(replacement).encode())

    assert transition._generation_leave(primary) == ("keep" if cleanup_fault else "release")
    assert read_transition(generation_guard) == stable
    assert (lock / LEAVES[1]).exists() == bool(cleanup_fault)
    assert bool(getattr(primary, "__notes__", ())) == bool(cleanup_fault)


def test_generation_leave_preserves_primary_when_teardown_diagnostic_fails(
    generation_guard, monkeypatch
):
    class UnprintableTeardownError(OSError):
        def __str__(self):
            raise RuntimeError("fixture formatting fault")

    stable = install_stable(generation_guard)
    transition = enter_transition(generation_guard)
    failure = UnprintableTeardownError()
    primary = RuntimeError("fixture primary")

    def fail_unlink(*args, **kwargs):
        raise failure

    with monkeypatch.context() as patch:
        patch.setattr(os, "unlink", fail_unlink)
        with pytest.raises(RuntimeError) as caught:
            try:
                raise primary
            finally:
                disposition = transition._generation_leave(primary)

    assert caught.value is primary
    assert disposition == "keep"
    assert transition.failure is failure
    assert primary.__notes__ == ["generation guard retained"]
    assert read_transition(generation_guard) == stable
    assert read_transition(generation_guard, owner=True)["stable_confirmed"] is False


@pytest.fixture
def guard_manager(generation_home, tmp_path):
    home = generation_home
    home.capability_home = home._capability_home_anchor
    home.project_root = tmp_path.resolve()
    home._legacy_mode_resolver = None
    return home


def apply_guard(home, kind, *, pending=None):
    if kind == "legacy":
        return home._capability_apply_guard()
    return home._converted_apply_guard(pending=pending)


def guard_stable(home):
    with home._generation_home_fd() as (parent, _):
        return install_stable((home, parent, None, home.capability_home / ".apply.lock"))


def home_bytes(home):
    return {
        path.relative_to(home): path.read_bytes() if path.is_file() else None
        for path in home.rglob("*")
    }


@pytest.mark.parametrize("kind", ["legacy", "converted"])
def test_generation_unmarked_guards_preserve_existing_behavior(guard_manager, monkeypatch, kind):
    home = guard_manager
    home.active_path.mkdir()
    (home.active_path / "fixture.txt").write_bytes(b"fixture tree")
    home.active_receipt_path.write_bytes(b"before")
    before = home_bytes(home.capability_home)
    real_open = os.open

    def reject_write(*args, **kwargs):
        pytest.fail("unmarked guard attempted a generation write")

    def open_read_only(path, flags, *args, **kwargs):
        name = os.path.basename(os.fsdecode(path))
        record = name in LEAVES or any(
            name.startswith(f"{leaf}.") and name.endswith(".tmp") for leaf in LEAVES
        )
        if record and flags & (os.O_WRONLY | os.O_RDWR | os.O_CREAT):
            reject_write()
        return real_open(path, flags, *args, **kwargs)

    if hasattr(manager, "_generation_supported"):
        monkeypatch.setattr(manager, "_generation_supported", lambda: True)
    monkeypatch.setattr(manager, "_replace_generation", reject_write)
    monkeypatch.setattr(os, "open", open_read_only)
    with apply_guard(home, kind):
        pass
    assert home_bytes(home.capability_home) == before
    with apply_guard(home, kind):
        home.active_receipt_path.write_bytes(b"after")
    before[home.active_receipt_path.relative_to(home.capability_home)] = b"after"
    assert home_bytes(home.capability_home) == before


@pytest.mark.parametrize("kind", ["legacy", "converted"])
def test_generation_platform_without_dir_fd_is_inert(guard_manager, monkeypatch, kind):
    home = guard_manager
    lock = home.capability_home / ".apply.lock"
    real_lstat = type(lock).lstat

    def unexpected(*args, **kwargs):
        pytest.fail("unsupported guard probed generation")

    def lstat(path, *args, **kwargs):
        if path == lock:
            unexpected()
        return real_lstat(path, *args, **kwargs)

    monkeypatch.setattr(manager, "_generation_supported", lambda: False, raising=False)
    monkeypatch.setattr(home, "_generation_home_fd", unexpected)
    monkeypatch.setattr(home, "_generation_enter", unexpected)
    monkeypatch.setattr(manager, "_read_generation", unexpected)
    monkeypatch.setattr(type(lock), "lstat", lstat)
    with apply_guard(home, kind):
        assert getattr(home, "_generation_transition", None) is None
    assert not lock.exists()
    assert home_bytes(home.capability_home) == {}


def validation_admission(home, monkeypatch, *, lease=None):
    from types import SimpleNamespace

    root_id = dict(zip(HOME, home._capability_home_identity, strict=True))
    home._host_state_identity = home._capability_home_identity
    plan = SimpleNamespace(registration_union=("fixture-plugin",))
    candidate = SimpleNamespace(plugins={})
    verdict = SimpleNamespace(
        capability_home=os.fsencode(home.capability_home),
        root_identity=root_id,
        approval_id="fixture-approval",
        exact_tags={"fixture-ref": {"commit": "a" * 40}},
    )
    monkeypatch.setattr(home, "_converted_registration_plan", lambda *a, **kw: plan)
    options = dict(
        client=SimpleNamespace(admit=lambda inputs: verdict),
        capture=lambda: {},
        export_tree=home.project_root / "fixture-export",
        export_lock=home.project_root / "fixture-export-lock",
        export_proof=("https://example.invalid/fixture.git", "a" * 40),
    )
    args = candidate, "fixture-profile", [], {}
    if lease is None:
        return home._converted_guarded_admission(*args, **options)
    return home._converted_guarded_admission_with_lease(*args, lease=lease, **options)


def test_generation_validation_lease_has_no_transition(guard_manager, monkeypatch):
    home = guard_manager
    guard_stable(home)
    before = home_bytes(home.capability_home)
    home._generation_expected = True

    def unexpected(*args, **kwargs):
        pytest.fail("validation-only lease entered generation")

    monkeypatch.setattr(home, "_generation_enter", unexpected)
    result = validation_admission(home, monkeypatch)
    assert result.approval_id == "fixture-approval"
    assert getattr(home, "_generation_transition", None) is None
    assert home_bytes(home.capability_home) == before


def test_generation_borrowed_admission_keeps_copy_transition(guard_manager, monkeypatch):
    home = guard_manager
    guard_stable(home)
    operation = manager.copy(home)
    with operation._converted_apply_guard() as lease:
        edge = operation._generation_transition
        assert edge is not None and lease.owner is operation
        assert home._generation_transition is None
        assert validation_admission(operation, monkeypatch, lease=lease).approval_id
        assert operation._generation_transition is edge
    assert operation._generation_transition is None


@pytest.mark.parametrize("kind", ["legacy", "converted"])
def test_generation_guard_creation_gap_blocks_later_writer(guard_manager, monkeypatch, kind):
    home = guard_manager
    stable = guard_stable(home)
    lock = home.capability_home / ".apply.lock"
    marker = home.capability_home / LEAVES[0]
    replace = os.replace
    checked = []

    def attempt_later_writer(source, target, **kwargs):
        if target == LEAVES[1]:
            assert lock.is_dir()
            assert not (lock / LEAVES[1]).exists()
            assert json.loads(marker.read_bytes()) == stable
            with pytest.raises(manager.CapabilityError, match="another capability apply is active"):
                with apply_guard(home, kind):
                    pytest.fail("another writer entered before the owner record landed")
            checked.append(True)
        return replace(source, target, **kwargs)

    monkeypatch.setattr(os, "replace", attempt_later_writer)
    with apply_guard(home, kind):
        assert checked == [True]
        assert (lock / LEAVES[1]).is_file()
    assert not lock.exists()
    assert json.loads(marker.read_bytes()) == stable


@pytest.mark.parametrize("case", ["legacy-acquire", "legacy-leave", "converted-leave"])
def test_generation_foreign_guard_cannot_advance_or_be_removed(guard_manager, monkeypatch, case):
    home = guard_manager
    kind, step = case.split("-")
    guard_stable(home)
    marker = home.capability_home / LEAVES[0]
    lock = home.capability_home / ".apply.lock"
    moved = lock.with_name(".fixture-moved")
    probe = home._generation_home_fd
    swapped = False

    def replace_guard():
        lock.rename(moved)
        lock.mkdir()

    def swap_before_open():
        nonlocal swapped
        if not swapped:
            replace_guard()
            swapped = True
        return probe()

    if step == "acquire":
        write_record(marker, b"fixture malformed marker")
        monkeypatch.setattr(home, "_generation_home_fd", swap_before_open)
    marker_bytes = marker.read_bytes()
    with pytest.raises(manager.CapabilityError) as caught:
        with apply_guard(home, kind):
            assert step == "leave", "guard identity changed before the writer entered"
            replace_guard()
            home.active_receipt_path.write_bytes(b"fixture change")
    assert moved.is_dir()
    if step == "acquire":
        assert str(caught.value) == "guard changed"
        assert (caught.value.reason, caught.value.member) == ("mismatch", "generation")
    assert lock.is_dir() and not list(lock.iterdir())
    assert (moved / LEAVES[1]).exists() == (step == "leave")
    assert marker.read_bytes() == marker_bytes


@pytest.mark.parametrize("kind", ["legacy", "converted"])
@pytest.mark.parametrize("case", ["primary", "cause", "control-flow"])
def test_generation_teardown_preserves_primary_error(guard_manager, monkeypatch, kind, case):
    home = guard_manager
    stable = guard_stable(home)
    lock = home.capability_home / ".apply.lock"
    pending = {}
    primary = RuntimeError("fixture writer error")
    failure = (
        KeyboardInterrupt("fixture teardown")
        if case == "control-flow"
        else OSError(errno.EIO, "fixture owner unlink failure")
    )
    unlink = os.unlink

    def fail_owner(path, *args, **kwargs):
        if path == LEAVES[1]:
            raise failure
        return unlink(path, *args, **kwargs)

    error_type = {
        "primary": type(primary),
        "cause": manager.CapabilityError,
        "control-flow": type(failure),
    }[case]
    with monkeypatch.context() as patch, pytest.raises(error_type) as caught:
        patch.setattr(os, "unlink", fail_owner)
        with apply_guard(home, kind, pending=pending):
            if case == "primary":
                raise primary

    if case == "primary":
        assert caught.value is primary
        assert primary.__notes__ == [f"generation guard retained: {failure}"]
    elif case == "cause":
        assert str(caught.value) == "generation guard retained"
        assert caught.value.__cause__ is failure
    else:
        assert caught.value is failure
    assert home._generation_transition is None
    assert (lock / LEAVES[1]).is_file()
    info = lock.stat()
    assert pending == ({lock: (info.st_dev, info.st_ino)} if kind == "converted" else {})
    assert json.loads((home.capability_home / LEAVES[0]).read_bytes()) == stable


@pytest.mark.parametrize("kind", ["legacy", "converted"])
def test_generation_marked_home_blocks_writer_without_edge(guard_manager, kind):
    home = guard_manager
    stable = guard_stable(home)
    marker = home.capability_home / LEAVES[0]
    lock = home.capability_home / ".apply.lock"
    pending = {}
    with pytest.raises(manager.CapabilityError, match="generation guard retained") as caught:
        with apply_guard(home, kind, pending=pending):
            home.active_receipt_path.write_bytes(b"fixture change")
    assert (caught.value.reason, caught.value.member) == ("interrupted", "generation")
    assert caught.value.__cause__ is None
    assert home._generation_transition is None
    blocked = json.loads(marker.read_bytes())
    assert blocked["phase"] == "interrupted"
    assert blocked["prior_epoch"] == stable["epoch"]
    assert blocked["epoch"] != stable["epoch"]
    assert (lock / LEAVES[1]).is_file()
    info = lock.stat()
    assert pending == ({lock: (info.st_dev, info.st_ino)} if kind == "converted" else {})
    with pytest.raises(manager.CapabilityError, match="another capability apply is active"):
        with apply_guard(home, kind):
            pytest.fail("a retained guard allowed another writer")
    # Remove only fixture guard evidence to test the independent marker refusal.
    (lock / LEAVES[1]).unlink()
    lock.rmdir()
    with pytest.raises(manager.CapabilityError, match="blocked marker") as refused:
        with apply_guard(home, kind):
            pytest.fail("an interrupted marker allowed another writer")
    assert (refused.value.reason, refused.value.member) == ("interrupted", "generation")
    assert not lock.exists()
    assert json.loads(marker.read_bytes()) == blocked


@pytest.mark.parametrize("kind", ["legacy", "converted"])
@pytest.mark.parametrize("publication", ["uncertain", "not-attempted"])
def test_generation_enter_uncertain_owner_publication_retains_guard(
    guard_manager, monkeypatch, kind, publication
):
    home = guard_manager
    stable = guard_stable(home)
    lock = home.capability_home / ".apply.lock"
    marker = home.capability_home / LEAVES[0]
    pending = {}
    failure = OSError(errno.EIO, "fixture owner publication failure")
    op = "replace" if publication == "uncertain" else "write"

    def fail_publish(*args, **kwargs):
        raise failure

    with monkeypatch.context() as patch, pytest.raises(manager.CapabilityError) as caught:
        patch.setattr(os, op, fail_publish)
        with apply_guard(home, kind, pending=pending):
            pytest.fail("writer entered after the owner publication failed")

    error = caught.value
    assert error.__cause__ is failure
    assert error.publication == publication
    assert home._generation_transition is None
    if kind == "converted":
        assert any("last known name" in note for note in error.__notes__)
    retained = publication == "uncertain"
    assert ("generation guard retained" in getattr(error, "__notes__", ())) is retained
    assert lock.exists() is retained
    assert json.loads(marker.read_bytes()) == stable
    if retained:
        assert not list(lock.iterdir())
        info = lock.stat()
        assert pending == ({lock: (info.st_dev, info.st_ino)} if kind == "converted" else {})
    else:
        assert pending == {}


@pytest.mark.parametrize("kind", ["legacy", "converted"])
def test_generation_platform_without_dir_fd_expected_marker_refuses(
    guard_manager, monkeypatch, kind
):
    home = guard_manager
    home._generation_expected = True
    monkeypatch.setattr(manager, "_generation_supported", lambda: False, raising=False)

    def unexpected(*args, **kwargs):
        pytest.fail("unsupported guard probed generation")

    monkeypatch.setattr(home, "_generation_enter", unexpected)
    with pytest.raises(manager.CapabilityError) as caught:
        with apply_guard(home, kind):
            pytest.fail("unsupported guard accepted a marker expectation")
    assert (caught.value.reason, caught.value.member) == ("interrupted", "generation")
    assert home_bytes(home.capability_home) == {}


@pytest.mark.parametrize("kind", ["legacy", "converted"])
def test_generation_expected_missing_marker_is_refused(guard_manager, kind):
    home = guard_manager
    home._generation_expected = True
    with pytest.raises(manager.CapabilityError, match="blocked marker") as caught:
        with apply_guard(home, kind):
            pytest.fail("writer entered with a missing expected marker")
    assert (caught.value.reason, caught.value.member) == ("interrupted", "generation")
    assert home_bytes(home.capability_home) == {}


def test_generation_unmarked_probe_failure_is_typed_refusal(guard_manager, monkeypatch):
    home = guard_manager
    failure = OSError(errno.EIO, "fixture checked home probe failed")

    def fail_probe():
        raise failure

    monkeypatch.setattr(home, "_generation_home_fd", fail_probe)
    with pytest.raises(manager.CapabilityError) as caught:
        with apply_guard(home, "legacy"):
            pytest.fail("writer entered after the checked home probe failed")
    assert caught.value.__cause__ is failure
    assert (caught.value.reason, caught.value.member) == ("invalid", "generation-home")
    assert home_bytes(home.capability_home) == {}


def test_generation_converted_check_does_not_borrow_lease(guard_manager, monkeypatch):
    home = guard_manager
    stable = guard_stable(home)
    lock = home.capability_home / ".apply.lock"
    pending = {}
    failure = RuntimeError("fixture apply lock removal failed")
    rmdir = os.rmdir

    def refuse(path, *args, **kwargs):
        if path == lock.name:
            raise failure
        return rmdir(path, *args, **kwargs)

    with monkeypatch.context() as patch, pytest.raises(RuntimeError) as caught:
        patch.setattr(os, "rmdir", refuse)
        with apply_guard(home, "converted", pending=pending):
            pass

    assert caught.value is failure
    assert any("cleanup pending" in note for note in failure.__notes__)
    assert list(lock.iterdir()) == []
    assert lock in pending
    assert json.loads((home.capability_home / LEAVES[0]).read_bytes()) == stable


@pytest.mark.parametrize("kind", ["legacy", "converted"])
@pytest.mark.parametrize("case", ["primary", "uncertain", "control-flow", "release"])
def test_generation_descriptor_close_preserves_propagating_error(
    guard_manager, monkeypatch, kind, case
):
    home = guard_manager
    stable = guard_stable(home)
    lock = home.capability_home / ".apply.lock"
    primary = RuntimeError("fixture writer error")
    interrupt = KeyboardInterrupt("fixture leave interrupt")
    io_error = OSError(errno.EIO, "fixture owner operation failed")
    close_error = OSError(errno.EIO, "fixture guard close failed")
    close, enter, replace, unlink = os.close, home._generation_enter, os.replace, os.unlink
    guard_fd = None
    enter_error = None
    closed = []

    def enter_guard(parent, guard, identity, **kwargs):
        nonlocal guard_fd, enter_error
        guard_fd = guard
        try:
            return enter(parent, guard, identity, **kwargs)
        except manager.CapabilityError as exc:
            enter_error = exc
            raise

    def close_guard(fd):
        close(fd)
        if fd == guard_fd:
            closed.append(fd)
            raise close_error

    def publish(source, target, **kwargs):
        if target == LEAVES[1]:
            raise io_error
        return replace(source, target, **kwargs)

    def remove(path, **kwargs):
        if path == LEAVES[1]:
            raise interrupt if case == "control-flow" else io_error
        return unlink(path, **kwargs)

    expected_type = {
        "primary": RuntimeError,
        "uncertain": manager.CapabilityError,
        "control-flow": KeyboardInterrupt,
        "release": OSError,
    }
    with monkeypatch.context() as patch, pytest.raises(expected_type[case]) as caught:
        patch.setattr(home, "_generation_enter", enter_guard)
        patch.setattr(os, "close", close_guard)
        if case == "uncertain":
            patch.setattr(os, "replace", publish)
        elif case != "release":
            patch.setattr(os, "unlink", remove)
        with apply_guard(home, kind):
            assert case != "uncertain", "writer entered after uncertain publication"
            if case == "primary":
                raise primary

    assert closed == [guard_fd]
    assert (
        caught.value
        is {
            "primary": primary,
            "uncertain": enter_error,
            "control-flow": interrupt,
            "release": close_error,
        }[case]
    )
    assert lock.is_dir() is (case != "release")
    if case != "release":
        assert any(str(close_error) in note for note in caught.value.__notes__)
    if case == "uncertain":
        assert enter_error.publication == "uncertain"
        assert enter_error.__cause__ is io_error
        assert not list(lock.iterdir())
    assert home._generation_transition is None
    assert json.loads((home.capability_home / LEAVES[0]).read_bytes()) == stable


@pytest.mark.parametrize("recheck", ["home", "mac"])
def test_generation_unsupported_expectation_preserves_legacy_recheck(
    guard_manager, monkeypatch, recheck
):
    from mir.core.capabilities.host_approval_client import HostApprovalRefusal

    home = guard_manager
    home._generation_expected = True
    lock = home.capability_home / ".apply.lock"
    failure = manager.CapabilityError("fixture home recheck refused")
    mac_failure = HostApprovalRefusal("mismatch", "host-mode")
    assert_home = home._assert_capability_home_safe
    calls = []

    def recheck_home(**kwargs):
        if lock.is_dir() and not calls:
            calls.append(recheck)
            raise failure
        return assert_home(**kwargs)

    def recheck_mac(_resolve):
        assert lock.is_dir()
        calls.append(recheck)
        raise mac_failure

    monkeypatch.setattr(manager, "_generation_supported", lambda: False)
    if recheck == "home":
        monkeypatch.setattr(home, "_assert_capability_home_safe", recheck_home)
    else:
        home._legacy_mode_resolver = lambda: None
        monkeypatch.setattr(home, "_recheck_legacy_mac", recheck_mac)
    with pytest.raises(manager.CapabilityError) as caught:
        with apply_guard(home, "legacy"):
            pytest.fail("writer entered after failed recheck")
    assert calls == [recheck]
    if recheck == "home":
        assert caught.value is failure
    else:
        assert str(caught.value) == str(mac_failure)
        assert (caught.value.reason, caught.value.member) == ("mismatch", "host-mode")
        assert caught.value.__cause__ is mac_failure
    assert home_bytes(home.capability_home) == {}


@pytest.mark.parametrize(
    ("kind", "fault"), [("legacy", "home"), ("legacy", "guard"), ("converted", "guard")]
)
def test_generation_enter_checks_live_descriptors(guard_manager, monkeypatch, kind, fault):
    home = guard_manager
    enter, fstat = home._generation_enter, os.fstat
    faults = []

    def enter_guard(parent, guard, identity, *, check, expect_marker):
        target = parent if fault == "home" else guard
        other = guard if fault == "home" else parent

        def stat_descriptor(fd):
            if fd == target:
                faults.append(fd)
                return fstat(other)
            return fstat(fd)

        def checked():
            with monkeypatch.context() as patch:
                patch.setattr(os, "fstat", stat_descriptor)
                check()

        return enter(parent, guard, identity, check=checked, expect_marker=expect_marker)

    monkeypatch.setattr(home, "_generation_enter", enter_guard)
    with pytest.raises(manager.CapabilityError) as caught:
        with apply_guard(home, kind):
            pytest.fail("writer entered with a changed descriptor")
    assert len(faults) == 1
    diagnostic = (
        ("guard changed", "generation") if kind == "legacy" else ("lock changed", "apply-lock")
    )
    assert (str(caught.value), caught.value.member) == diagnostic
    assert caught.value.reason == "mismatch"
    assert home_bytes(home.capability_home) == {}


@pytest.mark.parametrize("step", ["enter", "release", "primary"])
def test_generation_legacy_ownership_probe_errors_are_typed_or_noted(
    guard_manager, monkeypatch, step
):
    home = guard_manager
    lock = home.capability_home / ".apply.lock"
    failure = OSError(errno.EIO, "fixture name probe failed")
    primary = RuntimeError("fixture writer error")
    enter, stat_name = home._generation_enter, manager._converted_entry_identity
    faults = []

    def probe(parent, name):
        if name == lock.name:
            faults.append(name)
            raise failure
        return stat_name(parent, name)

    def enter_guard(parent, guard, identity, *, check, expect_marker):
        def checked():
            with monkeypatch.context() as patch:
                patch.setattr(manager, "_converted_entry_identity", probe)
                check()

        return enter(parent, guard, identity, check=checked, expect_marker=expect_marker)

    expected_type = RuntimeError if step == "primary" else manager.CapabilityError
    with monkeypatch.context() as patch, pytest.raises(expected_type) as caught:
        if step == "enter":
            patch.setattr(home, "_generation_enter", enter_guard)
        with apply_guard(home, "legacy"):
            assert step != "enter", "writer entered after ownership probe failed"
            patch.setattr(manager, "_converted_entry_identity", probe)
            if step == "primary":
                raise primary
    assert faults == [lock.name]
    assert lock.is_dir() is (step != "enter")
    if step == "primary":
        assert caught.value is primary
        assert any("generation guard retained" in note for note in primary.__notes__)
    else:
        assert caught.value.__cause__ is failure
        assert (caught.value.reason, caught.value.member) == ("invalid", "generation-home")


@pytest.mark.parametrize("fault", ["home", "guard"])
def test_generation_legacy_rechecks_live_descriptors_before_rmdir(
    guard_manager, monkeypatch, fault
):
    home = guard_manager
    lock = home.capability_home / ".apply.lock"
    enter, fstat = home._generation_enter, os.fstat
    target = other = None

    def enter_guard(parent, guard, identity, **kwargs):
        nonlocal target, other
        target, other = (parent, guard) if fault == "home" else (guard, parent)
        return enter(parent, guard, identity, **kwargs)

    def stat_descriptor(fd):
        return fstat(other if fd == target else fd)

    with monkeypatch.context() as patch, pytest.raises(manager.CapabilityError) as caught:
        patch.setattr(home, "_generation_enter", enter_guard)
        with apply_guard(home, "legacy"):
            patch.setattr(os, "fstat", stat_descriptor)
    assert str(caught.value) == "guard changed"
    assert (caught.value.reason, caught.value.member) == ("mismatch", "generation")
    assert lock.is_dir() and not list(lock.iterdir())


def test_generation_legacy_release_interrupt_preserves_primary(guard_manager, monkeypatch):
    home = guard_manager
    lock = home.capability_home / ".apply.lock"
    primary = RuntimeError("fixture writer error")
    enter, fstat = home._generation_enter, os.fstat
    guard_fd = None
    faults = []

    def enter_guard(parent, guard, identity, **kwargs):
        nonlocal guard_fd
        guard_fd = guard
        return enter(parent, guard, identity, **kwargs)

    def stat_descriptor(fd):
        if fd == guard_fd:
            faults.append(fd)
            raise KeyboardInterrupt("fixture final guard fstat interrupt")
        return fstat(fd)

    with (
        monkeypatch.context() as patch,
        pytest.raises((RuntimeError, KeyboardInterrupt)) as caught,
    ):
        patch.setattr(home, "_generation_enter", enter_guard)
        with apply_guard(home, "legacy"):
            patch.setattr(os, "fstat", stat_descriptor)
            raise primary

    assert faults == [guard_fd]
    assert caught.value is primary
    assert primary.__notes__ == ["generation guard retained: fixture final guard fstat interrupt"]
    assert lock.is_dir() and not list(lock.iterdir())
    assert not (home.capability_home / LEAVES[0]).exists()


@pytest.mark.parametrize("step", ["acquire", "release"])
def test_generation_checked_walk_close_preserves_home_refusal(guard_manager, monkeypatch, step):
    home = guard_manager
    lock = home.capability_home / ".apply.lock"
    close, home_stat = os.close, home.capability_home.stat()
    foreign_uid = os.getuid() + 1
    closed = []

    def close_home(fd):
        fault = not closed and os.path.samestat(os.fstat(fd), home_stat)
        close(fd)
        if fault:
            closed.append(fd)
            raise OSError(errno.EIO, "fixture home walk close failed")

    with monkeypatch.context() as patch, pytest.raises(manager.CapabilityError) as caught:
        if step == "acquire":
            patch.setattr(os, "close", close_home)
            patch.setattr(os, "getuid", lambda: foreign_uid)
        with apply_guard(home, "legacy"):
            assert step == "release", "writer entered with an unsafe home"
            patch.setattr(os, "close", close_home)
            patch.setattr(os, "getuid", lambda: foreign_uid)

    assert len(closed) == 1
    assert str(caught.value) == "unsafe home"
    assert (caught.value.reason, caught.value.member) == ("invalid", "generation-home")
    assert any("fixture home walk close failed" in note for note in caught.value.__notes__)
    assert lock.is_dir() is (step == "release")


@pytest.mark.parametrize("kind", ["legacy", "converted"])
def test_generation_unprintable_guard_close_preserves_primary(guard_manager, monkeypatch, kind):
    class UnprintableCloseError(OSError):
        def __str__(self):
            raise RuntimeError("fixture formatting fault")

    home = guard_manager
    guard_stable(home)
    lock = home.capability_home / ".apply.lock"
    primary = RuntimeError("fixture writer error")
    enter, close, unlink = home._generation_enter, os.close, os.unlink
    guard_fd = None
    closed = []

    def enter_guard(parent, guard, identity, **kwargs):
        nonlocal guard_fd
        guard_fd = guard
        return enter(parent, guard, identity, **kwargs)

    def close_guard(fd):
        close(fd)
        if fd == guard_fd:
            closed.append(fd)
            raise UnprintableCloseError()

    def remove(path, **kwargs):
        if path == LEAVES[1]:
            raise OSError(errno.EIO, "fixture owner unlink failed")
        return unlink(path, **kwargs)

    with monkeypatch.context() as patch, pytest.raises(RuntimeError) as caught:
        patch.setattr(home, "_generation_enter", enter_guard)
        patch.setattr(os, "close", close_guard)
        with apply_guard(home, kind):
            patch.setattr(os, "unlink", remove)
            raise primary

    assert closed == [guard_fd]
    assert caught.value is primary
    assert "lock teardown failed" in primary.__notes__
    assert lock.is_dir()


def test_generation_legacy_first_lock_sample_types_io_error(guard_manager, monkeypatch):
    home = guard_manager
    lock = home.capability_home / ".apply.lock"
    failure = OSError(errno.EIO, "fixture first guard sample failed")
    path_type = type(lock)
    lstat = path_type.lstat
    faults = []

    def sample(path):
        if path == lock and not faults:
            faults.append(path)
            raise failure
        return lstat(path)

    with monkeypatch.context() as patch, pytest.raises(manager.CapabilityError) as caught:
        patch.setattr(path_type, "lstat", sample)
        with apply_guard(home, "legacy"):
            pytest.fail("writer entered after the first guard sample failed")

    assert faults == [lock]
    assert caught.value.__cause__ is failure
    assert (caught.value.reason, caught.value.member) == ("invalid", "generation-home")
    assert lock.is_dir() and not list(lock.iterdir())


@pytest.fixture
def edge_writer(tmp_path, monkeypatch):
    if os.name != "posix":
        pytest.skip("checked POSIX directory descriptors")

    class FixedDatetime(manager.datetime):
        @classmethod
        def now(cls, tz=None):
            return cls(2026, 11, 30, tzinfo=tz)

    monkeypatch.setattr(manager, "datetime", FixedDatetime)
    project = tmp_path / "project"
    project.mkdir()
    home_path = tmp_path / "provider"
    home_path.mkdir()
    home = manager.CapabilityManager(
        project,
        capability_home=home_path,
        user_home=tmp_path / "user",
        account_home=tmp_path / "account",
        codex_home=tmp_path / "codex",
    )
    home.active_path.mkdir()
    manager._atomic_write_json(
        home.lock_path,
        {"source": {"commit": "a" * 40}, "plugins": {}, "registration": {"status": "pending"}},
    )
    manager._atomic_write_json(home.active_receipt_path, {"commit": "a" * 40})
    manager._atomic_write_json(home.registry_path, {"consumers": {}})
    manager._atomic_write_json(home.consumer_bindings_path, {"bindings": {}})
    monkeypatch.setattr(home, "_active_integrity", lambda *_: True)
    monkeypatch.setattr(home, "_current_session_id", lambda _: "fixture-session")
    monkeypatch.setattr(
        home,
        "_activation_evidence",
        lambda *args, **kwargs: {
            "status": "verified",
            "runtimes": {"claude-code": {"verified": True}},
        },
    )
    monkeypatch.setattr(home, "_discovery_evidence", lambda _: {"status": "verified"})
    return home


def edge_marker(home):
    return home.capability_home / LEAVES[0]


def run_edge(home, writer):
    if writer == "attest":
        return home.attest("claude-code", [], apply=True)
    return home.finalize(apply=True, after_restart=True)


@pytest.mark.parametrize("platform_supported", [True, False])
def test_generation_unmarked_attest_finalize_unchanged(
    edge_writer, monkeypatch, platform_supported
):
    home = edge_writer
    receipt_before = home.active_receipt_path.read_bytes()
    lock_before = home.lock_path.read_bytes()

    def snapshot():
        return home_bytes(home.capability_home), home.lock_path.read_bytes()

    def forbidden(*args, **kwargs):
        pytest.fail("unmarked writer called a generation edge helper")

    monkeypatch.setattr(manager, "_replace_generation", forbidden)
    monkeypatch.setattr(home, "_generation_pins", forbidden)
    monkeypatch.setattr(home, "_generation_read_bytes", forbidden, raising=False)
    monkeypatch.setattr(home, "_generation_readback", forbidden, raising=False)
    with monkeypatch.context() as patch:
        patch.setattr(manager, "_generation_supported", lambda: False)
        control = [(run_edge(home, writer), snapshot()) for writer in ("attest", "finalize")]
    home.active_receipt_path.write_bytes(receipt_before)
    home.lock_path.write_bytes(lock_before)
    monkeypatch.setattr(manager, "_generation_supported", lambda: platform_supported)
    assert [(run_edge(home, writer), snapshot()) for writer in ("attest", "finalize")] == control
    assert not edge_marker(home).exists()


@pytest.mark.parametrize("member", ["active_receipt_path", "lock_path"])
def test_generation_readback_matches_atomic_write_json(edge_writer, member):
    home = edge_writer
    path = getattr(home, member)
    payload = {"z": [1, None], "a": {"thing": "\u00e9", "enabled": True}}
    expected = (json.dumps(payload, indent=2, sort_keys=True) + "\n").encode()
    manager._atomic_write_json(path, payload)
    assert path.read_bytes() == expected
    readback = getattr(home, "_generation_readback", None)
    if readback is not None:
        assert readback(path, expected) is True
        assert readback(path, expected + b"\n") is False


@pytest.mark.parametrize(
    "refusal", ["attest", "after-restart", "activation", "discovery", "registration"]
)
def test_generation_attest_finalize_preview_or_refusal_keeps_epoch(
    edge_writer, monkeypatch, refusal
):
    home = edge_writer
    guard_stable(home)
    marker = edge_marker(home)
    before = marker.read_bytes()
    assert home.attest("claude-code", [])["ready_to_attest"]
    assert home.finalize()["ready_to_finalize"]
    assert marker.read_bytes() == before

    if refusal == "attest":
        receipt = json.loads(home.active_receipt_path.read_bytes())
        receipt["discovery"] = []
        manager._atomic_write_json(home.active_receipt_path, receipt)
        guard_stable(home)
        before = marker.read_bytes()
        with pytest.raises(manager.CapabilityError, match="discovery receipt is invalid"):
            run_edge(home, "attest")
    elif refusal == "after-restart":
        with pytest.raises(manager.CapabilityError, match="requires --after-restart"):
            home.finalize(apply=True)
    else:
        if refusal == "activation":
            monkeypatch.setattr(
                home, "_activation_evidence", lambda *args, **kwargs: {"status": "incomplete"}
            )
            message = "installation could not be verified"
        elif refusal == "discovery":
            monkeypatch.setattr(home, "_discovery_evidence", lambda _: {"status": "incomplete"})
            message = "discovery receipts are incomplete"
        else:
            lock = json.loads(home.lock_path.read_bytes())
            lock["registration"] = []
            manager._atomic_write_json(home.lock_path, lock)
            message = "registration field is invalid"
        with pytest.raises(manager.CapabilityError, match=message):
            run_edge(home, "finalize")
    assert marker.read_bytes() == before
    assert not (home.capability_home / ".apply.lock").exists()


def assert_busy_covers_writes(home, monkeypatch, writer, paths):
    start = guard_stable(home)
    marker = edge_marker(home)
    original = manager._atomic_write_json
    writes = []

    def write(path, payload):
        busy = json.loads(marker.read_bytes())
        assert busy["phase"] == "busy"
        assert busy["prior_epoch"] == start["epoch"]
        assert busy["epoch"] != start["epoch"]
        writes.append((path, busy))
        original(path, payload)

    monkeypatch.setattr(manager, "_atomic_write_json", write)
    run_edge(home, writer)
    assert [path for path, _ in writes] == paths
    stable = json.loads(marker.read_bytes())
    assert stable["phase"] == "stable"
    assert all(busy["epoch"] == stable["epoch"] for _, busy in writes)
    assert stable["pins"] == dict(
        start["pins"],
        receipt_sha256=hashlib.sha256(home.active_receipt_path.read_bytes()).hexdigest(),
    )
    assert stable["pins"]["receipt_sha256"] != start["pins"]["receipt_sha256"]
    assert not (home.capability_home / ".apply.lock").exists()


def test_generation_attest_busy_covers_receipt_replace(edge_writer, monkeypatch):
    assert_busy_covers_writes(edge_writer, monkeypatch, "attest", [edge_writer.active_receipt_path])


def test_generation_finalize_busy_covers_lock_and_receipt(edge_writer, monkeypatch):
    assert_busy_covers_writes(
        edge_writer,
        monkeypatch,
        "finalize",
        [edge_writer.lock_path, edge_writer.active_receipt_path],
    )


@pytest.mark.parametrize("fault", ["read", "receipt-write", "lock-write"])
def test_generation_finalize_split_stays_blocked(edge_writer, monkeypatch, fault):
    home = edge_writer
    start = guard_stable(home)
    receipt_before = home.active_receipt_path.read_bytes()
    lock_before = home.lock_path.read_bytes()
    original_write = manager._atomic_write_json
    original_read = manager._read_json
    failure = OSError(errno.EIO, "fixture split")
    busy = []

    def write(path, payload):
        if path == home.lock_path:
            busy.append(json.loads(edge_marker(home).read_bytes()))
            if fault == "lock-write":
                raise failure
        elif fault == "receipt-write":
            raise failure
        original_write(path, payload)

    def read(path):
        if busy and path == home.active_receipt_path and fault == "read":
            raise failure
        return original_read(path)

    monkeypatch.setattr(manager, "_atomic_write_json", write)
    monkeypatch.setattr(manager, "_read_json", read)
    with pytest.raises(OSError) as caught:
        run_edge(home, "finalize")
    assert caught.value is failure
    assert home.active_receipt_path.read_bytes() == receipt_before
    assert (home.lock_path.read_bytes() == lock_before) == (fault == "lock-write")
    blocked = json.loads(edge_marker(home).read_bytes())
    assert blocked["phase"] == "interrupted"
    assert blocked["prior_epoch"] == start["epoch"]
    assert blocked["epoch"] == busy[0]["epoch"] != start["epoch"]
    assert (home.capability_home / ".apply.lock" / LEAVES[1]).is_file()
    with pytest.raises(manager.CapabilityError, match="another capability apply is active"):
        run_edge(home, "attest")


@pytest.mark.parametrize("writer", ["attest", "finalize"])
@pytest.mark.parametrize(
    "fault", ["receipt", "lock", "active", "registry", "ledger", "read", "pins"]
)
def test_generation_edge_verification_mismatch_blocks(edge_writer, monkeypatch, writer, fault):
    home = edge_writer
    start = guard_stable(home)
    original = manager._atomic_write_json
    original_read = manager._recovery_file
    pins = home._generation_pins
    failure = OSError(errno.EIO, "fixture verification read")
    busy = []

    def write(path, payload):
        original(path, payload)
        if path != home.active_receipt_path:
            return
        busy.append(json.loads(edge_marker(home).read_bytes()))
        if fault == "active":
            home.active_path.rename(home.capability_home / "old-active")
            home.active_path.mkdir()
        if fault in ("receipt", "lock", "registry", "ledger"):
            changed = {
                "receipt": home.active_receipt_path,
                "lock": home.lock_path,
                "registry": home.registry_path,
                "ledger": home.consumer_bindings_path,
            }[fault]
            changed.write_bytes(changed.read_bytes() + b"\n")

    def read(path, **kwargs):
        if fault == "read" and busy and path.name == home.lock_path.name:
            raise failure
        return original_read(path, **kwargs)

    def read_pins():
        if fault == "pins" and busy:
            raise failure
        return pins()

    monkeypatch.setattr(manager, "_atomic_write_json", write)
    monkeypatch.setattr(manager, "_recovery_file", read)
    monkeypatch.setattr(home, "_generation_pins", read_pins)
    blocked_inside = []
    original_writer = getattr(home, "_" + writer)

    def observe_writer(*args, **kwargs):
        try:
            return original_writer(*args, **kwargs)
        except manager.CapabilityError:
            blocked_inside.append(json.loads(edge_marker(home).read_bytes()))
            raise

    monkeypatch.setattr(home, "_" + writer, observe_writer)
    with pytest.raises(manager.CapabilityError) as caught:
        run_edge(home, writer)
    assert (caught.value.reason, caught.value.member) == ("interrupted", "generation")
    assert caught.value.__cause__ is (failure if fault in ("read", "pins") else None)
    blocked = json.loads(edge_marker(home).read_bytes())
    assert blocked_inside == [blocked]
    assert blocked["phase"] == "interrupted"
    assert blocked["prior_epoch"] == start["epoch"]
    assert blocked["epoch"] == busy[0]["epoch"] != start["epoch"]
    assert (home.capability_home / ".apply.lock" / LEAVES[1]).is_file()


@pytest.mark.parametrize("writer", ["attest", "finalize"])
def test_generation_finish_publishes_only_compared_pins(edge_writer, monkeypatch, writer):
    home = edge_writer
    guard_stable(home)
    capture = home._generation_pins
    changed = b'{"consumers": {"fixture": {}}}\n'
    compared = []

    def pins():
        if json.loads(edge_marker(home).read_bytes())["phase"] == "busy":
            if compared:
                home.registry_path.write_bytes(changed)
            else:
                compared.append(capture())
                return compared[0]
        return capture()

    monkeypatch.setattr(home, "_generation_pins", pins)
    run_edge(home, writer)
    stable = json.loads(edge_marker(home).read_bytes())
    assert stable["phase"] == "stable"
    assert stable["pins"] == compared[0]
    assert stable["pins"]["registry_sha256"] != hashlib.sha256(changed).hexdigest()


@pytest.mark.parametrize(
    ("target", "message"),
    [
        ("lock-final-leaf", "generation file changed during read"),
        ("lock-final-parent", "generation lock parent changed"),
        ("home-stream-leaf", "generation file changed during read"),
        ("home-final-parent", "unsafe home"),
    ],
)
def test_generation_read_rejects_replaced_path(edge_writer, monkeypatch, target, message):
    home = edge_writer
    path = home.lock_path if target.startswith("lock") else home.active_receipt_path
    replacement = path.with_name("replacement")
    replacement.write_bytes(path.read_bytes())
    read_file = manager._recovery_file

    def replace_parent():
        parent = path.parent
        displaced = parent.with_name("displaced")
        body = path.read_bytes()
        parent.rename(displaced)
        parent.mkdir()
        path.write_bytes(body)

    def read(leaf, *, parent, stream_for):
        @contextmanager
        def replace_during_read(fd, mode):
            with stream_for(fd, mode) as stream:
                yield stream
                if target == "home-stream-leaf":
                    replacement.replace(path)

        result = read_file(leaf, parent=parent, stream_for=replace_during_read)
        if target.startswith("lock"):
            check = home._assert_project_lock_path_safe

            def replace_during_check():
                check()
                if target == "lock-final-leaf":
                    replacement.replace(path)
                else:
                    replace_parent()

            monkeypatch.setattr(home, "_assert_project_lock_path_safe", replace_during_check)
        elif target == "home-final-parent":
            replace_parent()
        return result

    monkeypatch.setattr(manager, "_recovery_file", read)
    with pytest.raises(manager.CapabilityError, match=message):
        home._generation_read_bytes(path)


@pytest.mark.parametrize(
    ("writer", "fault"),
    [("attest", None), ("finalize", None), ("attest", "home"), ("finalize", "lock")],
)
def test_generation_payload_directories_are_synced_before_stable(
    edge_writer, monkeypatch, writer, fault
):
    home = edge_writer
    guard_stable(home)
    fsync = os.fsync
    write = manager._atomic_write_json
    replace = manager._replace_generation
    directory_labels = {
        home.capability_home.stat().st_ino: "home",
        home.lock_path.parent.stat().st_ino: "lock",
    }
    payload_written = False
    observed = []
    failure = OSError(errno.EIO, "fixture payload directory fsync")

    def observe_write(path, payload):
        nonlocal payload_written
        write(path, payload)
        if path == home.active_receipt_path:
            payload_written = True

    def observe_fsync(fd):
        label = directory_labels.get(os.fstat(fd).st_ino)
        if payload_written and label:
            observed.append(label)
            if label == fault and observed.count(label) == 1:
                raise failure
        fsync(fd)

    def observe_publication(*args, **kwargs):
        publication = args[2]
        if publication.get("phase") == "stable":
            observed.append("stable")
        return replace(*args, **kwargs)

    monkeypatch.setattr(manager, "_atomic_write_json", observe_write)
    monkeypatch.setattr(os, "fsync", observe_fsync)
    monkeypatch.setattr(manager, "_replace_generation", observe_publication)
    if fault is None:
        run_edge(home, writer)
        before_stable = observed[: observed.index("stable")]
        assert before_stable.count("home") == 1
        assert before_stable.count("lock") == (writer == "finalize")
    else:
        with pytest.raises(manager.CapabilityError, match="verification failed") as caught:
            run_edge(home, writer)
        assert caught.value.__cause__ is failure
        assert (caught.value.reason, caught.value.member) == ("interrupted", "generation")
        assert "stable" not in observed
        assert json.loads(edge_marker(home).read_bytes())["phase"] == "interrupted"


@pytest.mark.parametrize("closing", ["stream", "receipt-fd", "active-fd"])
def test_generation_pin_read_error_survives_close_error(edge_writer, monkeypatch, closing):
    home = edge_writer
    guard_stable(home)
    fdopen = os.fdopen
    close = os.close
    read_error = OSError(errno.EIO, "fixture pin read failed")
    close_error = OSError(errno.EIO, "fixture pin close failed")
    faults = []

    class FailingStream:
        def __init__(self, stream):
            self.stream = stream

        def fileno(self):
            return self.stream.fileno()

        def read(self):
            raise read_error

        def close(self):
            self.stream.close()
            if closing == "stream":
                faults.append(closing)
                raise close_error

        def __enter__(self):
            return self

        def __exit__(self, *_):
            self.close()

    def open_stream(fd, *args, **kwargs):
        stream = fdopen(fd, *args, **kwargs)
        if json.loads(edge_marker(home).read_bytes())["phase"] == "busy" and os.path.samestat(
            os.fstat(fd), home.active_receipt_path.stat()
        ):
            return FailingStream(stream)
        return stream

    def close_fd(fd):
        info = os.fstat(fd)
        close(fd)
        target = {
            "receipt-fd": home.active_receipt_path,
            "active-fd": home.active_path,
        }.get(closing)
        if target is not None and os.path.samestat(info, target.stat()):
            if json.loads(edge_marker(home).read_bytes())["phase"] == "busy":
                faults.append(closing)
                raise close_error

    monkeypatch.setattr(os, "fdopen", open_stream)
    monkeypatch.setattr(os, "close", close_fd)
    with pytest.raises(manager.CapabilityError, match="verification failed") as caught:
        run_edge(home, "attest")
    assert faults == [closing]
    pin_error = caught.value.__cause__
    assert str(pin_error) == "unsafe pin"
    assert pin_error.__cause__ is read_error
    assert json.loads(edge_marker(home).read_bytes())["phase"] == "interrupted"


def test_generation_record_read_error_survives_close_error(anchored_record, monkeypatch):
    owner, identity, parent, leaf, value = anchored_record
    write_record(leaf, json.dumps(value).encode())
    read = os.read
    close = os.close
    inode = leaf.stat()
    read_error = OSError(errno.EIO, "fixture record read failed")
    close_error = OSError(errno.EIO, "fixture record close failed")
    closed = []

    def read_fd(fd, size):
        if os.path.samestat(inode, os.fstat(fd)):
            raise read_error
        return read(fd, size)

    def close_fd(fd):
        matches = os.path.samestat(inode, os.fstat(fd))
        close(fd)
        if matches:
            closed.append(fd)
            raise close_error

    monkeypatch.setattr(os, "read", read_fd)
    monkeypatch.setattr(os, "close", close_fd)
    with pytest.raises(manager.CapabilityError, match="cannot read generation record") as caught:
        manager._read_generation(parent, identity, owner=owner)
    assert len(closed) == 1
    assert caught.value.__cause__ is read_error


def test_generation_publication_error_survives_unprintable_cleanup(anchored_record, monkeypatch):
    owner, identity, parent, _, value = anchored_record
    failure = OSError(errno.EIO, "fixture generation publication failed")
    faults = []

    class UnprintableCleanup(OSError):
        def __str__(self):
            raise RuntimeError("fixture cleanup formatting failed")

    def fail_fsync(_):
        raise failure

    def fail_unlink(*args, **kwargs):
        faults.append(args)
        raise UnprintableCleanup

    with monkeypatch.context() as patch:
        patch.setattr(os, "fsync", fail_fsync)
        patch.setattr(os, "unlink", fail_unlink)
        with pytest.raises(manager.CapabilityError, match="unsafe generation write") as caught:
            manager._replace_generation(
                parent, identity, value, expected=None, recheck=lambda: None, owner=owner
            )
    assert len(faults) == 1
    assert caught.value.__cause__ is failure
    assert caught.value.publication == "not-attempted"


@pytest.mark.parametrize("phase", ["stable", "interrupted"])
def test_generation_writer_preserves_publication_failure(edge_writer, monkeypatch, phase):
    home = edge_writer
    guard_stable(home)
    replace = manager._replace_generation
    failure = manager.CapabilityError("fixture marker publication failed", reason="invalid")

    def fail_replace(*args, **kwargs):
        raise failure

    def publish(*args, **kwargs):
        if args[2].get("phase") == phase:
            with monkeypatch.context() as patch:
                patch.setattr(os, "replace", fail_replace)
                return replace(*args, **kwargs)
        return replace(*args, **kwargs)

    monkeypatch.setattr(manager, "_replace_generation", publish)
    if phase == "interrupted":
        monkeypatch.setattr(home, "_generation_readback", lambda *args, **kwargs: False)
    with pytest.raises(manager.CapabilityError) as caught:
        run_edge(home, "attest")
    if phase == "stable":
        assert caught.value is failure
        assert caught.value.publication == "uncertain"
    else:
        assert (caught.value.reason, caught.value.member) == ("interrupted", "generation")
        assert caught.value.__cause__ is None
        assert "generation guard retained: fixture marker publication failed" in (
            caught.value.__notes__
        )
        assert failure.publication == "uncertain"
    assert json.loads(edge_marker(home).read_bytes())["phase"] == "busy"


def test_generation_writer_never_matches_missing_lock_against_empty_bytes(edge_writer):
    home = edge_writer
    start = guard_stable(home)["pins"]
    home.lock_path.write_bytes(b"")
    receipt = json.loads(home.active_receipt_path.read_bytes())
    with (
        pytest.raises(manager.CapabilityError, match="verification failed") as caught,
        home._capability_apply_guard(),
    ):
        transition = home._generation_transition
        _, caller = home._generation_writer_start(transition)
        assert caller == b""
        home.lock_path.unlink()
        home._generation_writer_finish(transition, start, receipt, caller)
    assert (caught.value.reason, caught.value.member) == ("interrupted", "generation")
    assert isinstance(caught.value.__cause__, FileNotFoundError)
    assert json.loads(edge_marker(home).read_bytes())["phase"] == "interrupted"


def test_generation_writer_rechecks_lease_before_payload_sync(edge_writer, monkeypatch):
    home = edge_writer
    start = guard_stable(home)["pins"]
    receipt = json.loads(home.active_receipt_path.read_bytes())
    lease_error = manager.CapabilityError(
        "fixture lease lost", reason="mismatch", member="apply-lock"
    )
    synced = []
    fsync = os.fsync

    def lost_lease():
        raise lease_error

    def observe_fsync(fd):
        synced.append(fd)
        return fsync(fd)

    with (
        pytest.raises(manager.CapabilityError, match="verification failed") as caught,
        home._capability_apply_guard(),
    ):
        transition = home._generation_transition
        _, caller = home._generation_writer_start(transition)
        transition.check = lost_lease
        monkeypatch.setattr(os, "fsync", observe_fsync)
        home._generation_writer_finish(transition, start, receipt, caller)
    assert caught.value.__cause__ is lease_error
    assert transition.parent not in synced
    assert json.loads(edge_marker(home).read_bytes())["phase"] == "busy"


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


def is_legacy_apply_stage(home, path):
    return (
        path.name == "active"
        and path.parent.name.startswith("apply-")
        and path.parent.parent == home.capability_home / "tmp"
    )


def test_generation_unmarked_legacy_apply_unchanged(legacy_apply, monkeypatch):
    home, apply = legacy_apply

    def forbidden(*args, **kwargs):
        pytest.fail("unmarked legacy apply used a generation writer helper")

    def snapshot():
        return home_bytes(home.capability_home), home_bytes(home.project_root)

    directory_identity = manager._directory_identity

    def observe_identity(path):
        if is_legacy_apply_stage(home, path):
            forbidden()
        return directory_identity(path)

    for name in ("_generation_pins", "_generation_read_bytes", "_generation_readback"):
        monkeypatch.setattr(home, name, forbidden)
    monkeypatch.setattr(manager, "_directory_identity", observe_identity)
    monkeypatch.setattr(manager, "_replace_generation", forbidden)
    with monkeypatch.context() as patch:
        patch.setattr(manager, "_generation_supported", lambda: False)
        control = apply(), snapshot()
    assert (apply(), snapshot()) == control
    assert not edge_marker(home).exists()


@pytest.mark.parametrize("drift", [False, True], ids=["restored", "drift"])
def test_generation_legacy_apply_failure_seals_only_restored_state(
    legacy_apply, monkeypatch, drift
):
    home, apply = legacy_apply
    start = guard_stable(home)
    replace = os.replace
    failure = OSError(errno.EIO, "fixture rename fault")
    phase_at_rename = []

    def fail_candidate(src, dst, *args, **kwargs):
        if dst == home.active_path:
            phase_at_rename.append(json.loads(edge_marker(home).read_bytes())["phase"])
            if drift:
                home.active_path.mkdir()
            raise failure
        return replace(src, dst, *args, **kwargs)

    monkeypatch.setattr(os, "replace", fail_candidate)
    with pytest.raises(manager.CapabilityError, match="local rollback was complete") as caught:
        apply()
    assert caught.value.__cause__ is failure
    blocked = json.loads(edge_marker(home).read_bytes())
    assert phase_at_rename == ["busy"]
    if not drift:
        # 8DG.1G: a verified complete rollback seals a fresh stable epoch.
        assert blocked["phase"] == "stable"
        assert blocked["epoch"] != start["epoch"]
        assert blocked["pins"] == start["pins"]
        assert not (home.capability_home / ".apply.lock").exists()
    else:
        assert blocked["phase"] == "interrupted"
        assert blocked["prior_epoch"] == start["epoch"]
        assert (home.capability_home / ".apply.lock" / LEAVES[1]).is_file()
        with pytest.raises(manager.CapabilityError, match="another capability apply is active"):
            apply()


@pytest.mark.parametrize("replace_active", [False, True], ids=["first-install", "replace"])
def test_generation_legacy_apply_busy_before_both_rename_forms(
    legacy_apply, monkeypatch, replace_active
):
    home, apply = legacy_apply
    if replace_active:
        apply()
    start = guard_stable(home)
    replace = os.replace
    fsync = os.fsync
    home_info = home.capability_home.stat()
    flushed_busy = []
    renames = []

    def observe_fsync(fd):
        fsync(fd)
        if os.path.samestat(os.fstat(fd), home_info):
            marker = json.loads(edge_marker(home).read_bytes())
            if marker["phase"] == "busy":
                flushed_busy.append(marker)

    def observe(src, dst, *args, **kwargs):
        if src == home.active_path or dst == home.active_path:
            busy = json.loads(edge_marker(home).read_bytes())
            assert busy["phase"] == "busy"
            assert busy["prior_epoch"] == start["epoch"]
            assert busy in flushed_busy
            renames.append(dst.name)
        return replace(src, dst, *args, **kwargs)

    monkeypatch.setattr(os, "fsync", observe_fsync)
    monkeypatch.setattr(os, "replace", observe)
    apply()
    assert renames == ([".active.previous", "active"] if replace_active else ["active"])


def test_generation_legacy_apply_busy_through_four_writes_and_locator(legacy_apply, monkeypatch):
    home, apply = legacy_apply
    guard_stable(home)
    documents = legacy_apply_documents(home)
    write = manager._atomic_write_json
    pointer = home._publish_account_pointer
    observed = []

    def observe_write(path, payload):
        if path in documents:
            observed.append(path)
            assert json.loads(edge_marker(home).read_bytes())["phase"] == "busy"
        write(path, payload)

    def observe_pointer():
        assert observed == list(documents)
        assert json.loads(edge_marker(home).read_bytes())["phase"] == "busy"
        observed.append("locator")
        return pointer()

    monkeypatch.setattr(manager, "_atomic_write_json", observe_write)
    monkeypatch.setattr(home, "_publish_account_pointer", observe_pointer)
    result = apply()
    assert observed == [*documents, "locator"]
    assert result["account_pointer"] == {"status": "skipped", "reason": "different-user-home"}


def test_generation_legacy_apply_preserves_tree_and_four_document_bytes(legacy_apply, monkeypatch):
    home, apply = legacy_apply
    control = apply()
    documents = legacy_apply_documents(home)

    def payload():
        return home_bytes(home.active_path), [path.read_bytes() for path in documents]

    expected_payload = payload()
    start = guard_stable(home)
    capture = home._generation_pins
    fsync = os.fsync
    replace = manager._replace_generation
    compared = []
    events = []
    directories = {
        home.capability_home.stat().st_ino: "home",
        home.lock_path.parent.stat().st_ino: "project-lock-parent",
    }
    pointer = home._publish_account_pointer

    def observe_pointer():
        events.append("locator")
        return pointer()

    def observe_pins():
        pins = capture()
        if json.loads(edge_marker(home).read_bytes())["phase"] == "busy":
            compared.append(pins)
        return pins

    def observe_sync(fd):
        if events:
            label = directories.get(os.fstat(fd).st_ino)
            if label is not None:
                events.append(label)
        return fsync(fd)

    def observe_publication(*args, **kwargs):
        if args[2].get("phase") == "stable":
            events.append("stable")
        return replace(*args, **kwargs)

    monkeypatch.setattr(home, "_publish_account_pointer", observe_pointer)
    monkeypatch.setattr(home, "_generation_pins", observe_pins)
    monkeypatch.setattr(manager, "_replace_generation", observe_publication)
    monkeypatch.setattr(os, "fsync", observe_sync)
    assert apply() == control
    assert payload() == expected_payload
    stable = json.loads(edge_marker(home).read_bytes())
    assert stable["phase"] == "stable"
    assert stable["epoch"] != start["epoch"]
    assert stable["pins"] == capture()
    assert compared == [stable["pins"]]
    assert events[: events.index("stable")] == ["locator", "project-lock-parent", "home"]


@pytest.mark.parametrize("cleanup", ["deferred", "blocked"])
def test_generation_legacy_committed_cleanup_survivor_preserves_stable(
    legacy_apply, monkeypatch, cleanup
):
    home, apply = legacy_apply
    apply()
    start = guard_stable(home)
    backup = home.capability_home / ".active.previous"
    remove = manager._rmtree
    replace = os.replace

    def retain_backup(path):
        if path == backup:
            raise PermissionError("fixture cleanup fault")
        return remove(path)

    def maybe_retain_name(src, dst, *args, **kwargs):
        if src == backup and cleanup == "blocked":
            raise PermissionError("fixture rename fault")
        return replace(src, dst, *args, **kwargs)

    monkeypatch.setattr(manager, "_rmtree", retain_backup)
    monkeypatch.setattr(os, "replace", maybe_retain_name)
    assert apply()["previous_capability_cleanup"] == cleanup
    stable = json.loads(edge_marker(home).read_bytes())
    assert stable["phase"] == "stable"
    assert stable["epoch"] != start["epoch"]
    assert stable["pins"] == home._generation_pins()
    if cleanup == "blocked":
        assert backup.is_dir()
    else:
        (stale,) = home.capability_home.glob(".active.stale-*")
        assert stale.is_dir()


@pytest.mark.parametrize("fault", ["active", "receipt", "registry", "ledger", "lock", "read"])
def test_generation_legacy_apply_seal_mismatch_blocks(legacy_apply, monkeypatch, fault):
    home, apply = legacy_apply
    start = guard_stable(home)
    paths = legacy_apply_documents(home)
    changed = dict(zip(("receipt", "registry", "ledger", "lock"), paths, strict=True))
    pointer = home._publish_account_pointer
    read = manager._recovery_file
    fault_armed = False
    failure = OSError(errno.EIO, "fixture verification read")

    def after_pointer():
        nonlocal fault_armed
        result = pointer()
        if fault == "active":
            home.active_path.rename(home.capability_home / "fixture-original")
            home.active_path.mkdir()
        elif fault in changed:
            path = changed[fault]
            path.write_bytes(path.read_bytes() + b"\n")
        fault_armed = True
        return result

    def fail_read(path, **kwargs):
        if fault == "read" and fault_armed and path.name == home.lock_path.name:
            raise failure
        return read(path, **kwargs)

    monkeypatch.setattr(home, "_publish_account_pointer", after_pointer)
    monkeypatch.setattr(manager, "_recovery_file", fail_read)
    with pytest.raises(manager.CapabilityError, match="verification failed") as caught:
        apply()
    assert (caught.value.reason, caught.value.member) == ("interrupted", "generation")
    assert caught.value.__cause__ is (failure if fault == "read" else None)
    blocked = json.loads(edge_marker(home).read_bytes())
    assert blocked["phase"] == "interrupted"
    assert blocked["prior_epoch"] == start["epoch"]
    assert (home.capability_home / ".apply.lock" / LEAVES[1]).is_file()
    assert home.active_path.is_dir()
    assert all(path.is_file() for path in paths)


def test_generation_legacy_apply_refuses_unreadable_stage_identity(legacy_apply, monkeypatch):
    home, apply = legacy_apply
    apply()
    guard_stable(home)
    marker = edge_marker(home)
    before = home_bytes(home.active_path), marker.read_bytes()
    directory_identity = manager._directory_identity
    stage_reads = []

    def unreadable_stage(path):
        if is_legacy_apply_stage(home, path):
            stage_reads.append(path)
            return None
        return directory_identity(path)

    def forbid_begin(transition):
        pytest.fail("generation began without a staged directory identity")

    monkeypatch.setattr(manager, "_directory_identity", unreadable_stage)
    monkeypatch.setattr(manager._GenerationTransition, "_generation_begin", forbid_begin)
    with pytest.raises(manager.CapabilityError, match="invalid staged active directory") as caught:
        apply()
    assert (caught.value.reason, caught.value.member) == ("invalid", "generation")
    assert len(stage_reads) == 1
    assert (home_bytes(home.active_path), marker.read_bytes()) == before
    assert not (home.capability_home / ".apply.lock").exists()


@pytest.mark.skipif(
    not manager._generation_supported(), reason="checked POSIX directory descriptors"
)
@pytest.mark.parametrize("marked", [True, False], ids=["marked", "unmarked"])
def test_generation_converted_publication_requires_continuation(
    private_transaction, monkeypatch, marked
):
    case = private_transaction
    prior = case.fixture.enroll(case.state.capture())
    bound = case.configure(prior)
    home = public_transaction_manager(case, prior, bound)
    marker = edge_marker(home)
    if marked:
        stable = guard_stable(home)
        marker_before = marker.read_bytes()

    def snapshot():
        return home_bytes(home.active_path), [
            path.read_bytes() for path in legacy_apply_documents(home)
        ]

    before = snapshot()
    publish = manager.CapabilityManager._converted_publish_candidate
    replace = os.replace
    refusals = []
    renames = []

    def observe_publish(owner, *args, lease, **kwargs):
        assert owner is lease.owner and owner is not home
        assert home._generation_transition is None
        transition = lease.owner._generation_transition
        assert transition is not None
        assert transition.marker == (stable if marked else None)
        if marked:
            kwargs["finalize"] = None
        try:
            return publish(owner, *args, lease=lease, **kwargs)
        except manager.CapabilityError as error:
            refusals.append(error)
            raise

    def observe_replace(src, dst, *args, **kwargs):
        if home.active_path in (src, dst):
            renames.append((src, dst))
        return replace(src, dst, *args, **kwargs)

    monkeypatch.setattr(manager.CapabilityManager, "_converted_publish_candidate", observe_publish)
    monkeypatch.setattr(os, "replace", observe_replace)
    result = apply_public_transaction(home, "update")
    if marked:
        assert not renames
        (error,) = refusals
        assert str(error) == "converted writer has no generation edge"
        assert (error.reason, error.member) == ("interrupted", "generation")
        assert (result["applied"], result["reason"], result["member"]) == (
            False,
            "interrupted",
            "generation",
        )
        assert result["recovery"].complete
        assert snapshot() == before
        assert marker.read_bytes() == marker_before
        assert json.loads(marker.read_bytes())["epoch"] == stable["epoch"]
        assert home._generation_pins() == stable["pins"]
    else:
        assert result["applied"] and result["cleanup"].complete, result
        assert not refusals and len(renames) == 2
        assert not marker.exists()
        tree, documents = snapshot()
        assert tree != before[0]
        assert all(old != new for old, new in zip(before[1], documents, strict=True))
    assert not (home.capability_home / ".apply.lock").exists()


def fail_legacy_lock_write(home, monkeypatch):
    failure = OSError(errno.EIO, "fixture lock write")
    write = manager._atomic_write_json

    def fail(path, payload):
        if path == home.lock_path:
            raise failure
        write(path, payload)

    monkeypatch.setattr(manager, "_atomic_write_json", fail)
    return failure


def fail_legacy_registration(home, monkeypatch):
    failure = OSError(errno.EIO, "fixture registration fault")
    install = home._install_and_verify

    def fail(*args):
        if hasattr(home, "_pending_native_artifacts"):
            raise failure
        return install(*args)

    monkeypatch.setattr(home, "_install_and_verify", fail)
    return failure


def fail_legacy_candidate_rename(home, monkeypatch, *, before_failure=lambda: None):
    failure = OSError(errno.EIO, "fixture candidate rename")
    replace = os.replace

    def fail(src, dst, *args, **kwargs):
        if dst == home.active_path and is_legacy_apply_stage(home, src):
            before_failure()
            raise failure
        return replace(src, dst, *args, **kwargs)

    monkeypatch.setattr(os, "replace", fail)
    return failure


def assert_legacy_apply_error(apply, failure, *, complete=True):
    with pytest.raises(manager.CapabilityError) as caught:
        apply()
    detail = "complete" if complete else "incomplete"
    error = caught.value
    assert type(error) is manager.CapabilityError
    assert str(error) == f"capability apply failed and local rollback was {detail}: {failure}"
    assert (error.reason, error.member) == (None, None)
    assert error.__cause__ is failure
    return error


def assert_legacy_rollback_blocked(home, start):
    blocked = json.loads(edge_marker(home).read_bytes())
    assert blocked["phase"] == "interrupted"
    assert blocked["prior_epoch"] == start["epoch"]
    assert (home.capability_home / ".apply.lock" / LEAVES[1]).is_file()


def assert_legacy_rollback_sealed(home, start):
    stable = json.loads(edge_marker(home).read_bytes())
    assert stable["phase"] == "stable"
    assert stable["epoch"] != start["epoch"]
    assert stable["pins"] == start["pins"]
    assert not (home.capability_home / ".apply.lock").exists()


def test_generation_unmarked_legacy_rollback_unchanged(legacy_apply, monkeypatch):
    home, apply = legacy_apply
    apply()
    before = home_bytes(home.capability_home), home_bytes(home.project_root)

    def forbidden(*args, **kwargs):
        pytest.fail("unmarked legacy rollback called a generation helper")

    for name in (
        "_generation_rollback_read",
        "_generation_rollback_finish",
        "_generation_read_bytes",
        "_generation_pins",
    ):
        monkeypatch.setattr(home, name, forbidden)
    monkeypatch.setattr(manager, "_replace_generation", forbidden)
    assert_legacy_apply_error(apply, fail_legacy_lock_write(home, monkeypatch))
    assert (home_bytes(home.capability_home), home_bytes(home.project_root)) == before


def test_generation_legacy_failure_with_incomplete_rollback_blocks(legacy_apply, monkeypatch):
    home, apply = legacy_apply
    apply()
    start = guard_stable(home)
    failure = fail_legacy_lock_write(home, monkeypatch)
    installs = []

    def install(*args):
        installs.append(args)
        return {"status": "registration-failed" if len(installs) == 2 else "restart-required"}

    monkeypatch.setattr(home, "_install_and_verify", install)
    assert_legacy_apply_error(apply, failure, complete=False)
    assert len(installs) == 2
    assert_legacy_rollback_blocked(home, start)


def test_generation_legacy_identical_verified_rollback_advances(legacy_apply, monkeypatch):
    home, apply = legacy_apply
    apply()
    start = guard_stable(home)
    failure = fail_legacy_registration(home, monkeypatch)
    before = home_bytes(home.active_path), home_bytes(home.project_root)
    capture, sync, construct = home._generation_pins, os.fsync, manager.CapabilityError.__init__
    finish = manager._GenerationTransition._generation_finish
    lock_parent = home.lock_path.parent.stat()
    provider = home.capability_home.stat()
    events = []

    def pins():
        actual = capture()
        if json.loads(edge_marker(home).read_bytes())["phase"] == "busy":
            events.append("pins")
            if events.count("pins") > 1:
                return actual | {"registry_sha256": "f" * 64}
        return actual

    def fsync(fd):
        info = os.fstat(fd)
        for name, directory in [("project", lock_parent), ("home", provider)]:
            if os.path.samestat(info, directory):
                events.append(name)
        sync(fd)

    def observe_finish(transition, *, verified, **kwargs):
        if verified:
            events.append("seal")
        return finish(transition, verified=verified, **kwargs)

    def error_init(error, message, *args, **kwargs):
        if message.startswith("capability apply failed and local rollback"):
            events.append(json.loads(edge_marker(home).read_bytes())["phase"])
        construct(error, message, *args, **kwargs)

    monkeypatch.setattr(home, "_generation_pins", pins)
    monkeypatch.setattr(os, "fsync", fsync)
    monkeypatch.setattr(manager._GenerationTransition, "_generation_finish", observe_finish)
    monkeypatch.setattr(manager.CapabilityError, "__init__", error_init)
    assert_legacy_apply_error(apply, failure)
    assert_legacy_rollback_sealed(home, start)
    assert events.count("pins") == 1
    assert "project" in events[: events.index("stable")]
    assert "home" in events[events.index("pins") : events.index("seal")]
    assert (home_bytes(home.active_path), home_bytes(home.project_root)) == before


def test_generation_legacy_runtime_rollback_reported_false_stays_blocked(legacy_apply, monkeypatch):
    home, apply = legacy_apply
    apply()
    start = guard_stable(home)
    failure = fail_legacy_registration(home, monkeypatch)
    before = home_bytes(home.active_path), home_bytes(home.project_root)
    monkeypatch.setattr(home, "_rollback_runtime_registration", lambda *_: False)
    assert_legacy_apply_error(apply, failure, complete=False)
    assert (home_bytes(home.active_path), home_bytes(home.project_root)) == before
    assert_legacy_rollback_blocked(home, start)


def test_generation_unmarked_legacy_apply_failure_keeps_base_error(legacy_apply, monkeypatch):
    home, apply = legacy_apply
    failure = fail_legacy_candidate_rename(home, monkeypatch)
    assert_legacy_apply_error(apply, failure)
    assert home._generation_transition is None
    assert not edge_marker(home).exists()
    assert not (home.capability_home / ".apply.lock").exists()


@pytest.mark.parametrize("fault", ["reported", "changed", "orphan"])
def test_generation_legacy_incomplete_runtime_or_derivative_restore_stays_blocked(
    legacy_apply, monkeypatch, fault
):
    home, apply = legacy_apply
    apply()
    derivative = home.project_root / "AGENTS.md"
    derivative.write_bytes(b"fixture prior derivative")
    start = guard_stable(home)
    failure = fail_legacy_lock_write(home, monkeypatch)
    regenerated = []

    def regenerate(*, raise_on_error=True):
        regenerated.append(raise_on_error)
        if raise_on_error:
            derivative.write_bytes(b"fixture candidate derivative")
        elif fault == "orphan":
            derivative.write_bytes(b"fixture prior derivative")
            orphan = home.project_root / "src" / "AGENTS.md"
            orphan.parent.mkdir()
            orphan.write_bytes(b"fixture orphan")
        return raise_on_error or fault != "reported"

    monkeypatch.setattr(home, "_regenerate_agent_derivatives", regenerate)
    assert_legacy_apply_error(apply, failure, complete=fault != "reported")
    assert regenerated == [True, False]
    assert_legacy_rollback_blocked(home, start)


@pytest.mark.parametrize("where", ["restore", "verification"])
def test_generation_legacy_restore_exception_preserves_original_diagnostics(
    legacy_apply, monkeypatch, where
):
    home, apply = legacy_apply
    apply()
    start = guard_stable(home)
    failure = fail_legacy_registration(home, monkeypatch)
    fault = OSError(errno.EIO, "fixture read or restore fault")
    write = manager._atomic_write_bytes
    pins = home._generation_pins

    def maybe_fail_write(path, body, **kwargs):
        if where == "restore" and path == home.lock_path:
            raise fault
        write(path, body, **kwargs)

    def maybe_fail_read():
        if (
            where == "verification"
            and json.loads(edge_marker(home).read_bytes())["phase"] == "busy"
        ):
            raise fault
        return pins()

    monkeypatch.setattr(manager, "_atomic_write_bytes", maybe_fail_write)
    monkeypatch.setattr(home, "_generation_pins", maybe_fail_read)
    if where == "restore":
        with pytest.raises(OSError) as caught:
            apply()
        assert caught.value is fault
        assert caught.value.__context__ is failure
    else:
        assert_legacy_apply_error(apply, failure)
        assert any(
            "fixture read or restore fault" in note for note in getattr(failure, "__notes__", ())
        )
    assert_legacy_rollback_blocked(home, start)


@pytest.mark.parametrize("fault", ["dangling", "unequal"])
def test_generation_legacy_rollback_requires_corroborated_snapshot(
    legacy_apply, monkeypatch, fault
):
    from pathlib import Path

    home, apply = legacy_apply
    command = home.project_root / next(iter(home.config.commands))
    command.parent.mkdir(parents=True)
    if fault == "dangling":
        command.symlink_to("fixture-absent")
    else:
        command.write_bytes(b"fixture snapshot")
    start = guard_stable(home)
    failure = fail_legacy_candidate_rename(home, monkeypatch)
    read_bytes = Path.read_bytes
    changed = []

    def change_after_snapshot(path):
        body = read_bytes(path)
        if fault == "unequal" and path == command and body == b"fixture snapshot":
            command.write_bytes(b"fixture changed before begin")
            changed.append(True)
        return body

    monkeypatch.setattr(Path, "read_bytes", change_after_snapshot)
    assert_legacy_apply_error(apply, failure)
    assert bool(changed) is (fault == "unequal")
    assert_legacy_rollback_blocked(home, start)


@pytest.mark.parametrize(
    "fault", ["state", "managed", "ledger-mode", "active", "active-content", "active-leaf-type"]
)
def test_generation_legacy_rollback_byte_mismatch_stays_blocked(legacy_apply, monkeypatch, fault):
    home, apply = legacy_apply
    apply()
    empty = home.active_path / "fixture-empty"
    if fault == "active-leaf-type":
        empty.touch()
    start = guard_stable(home)
    failure = fail_legacy_registration(home, monkeypatch)
    command = home.project_root / next(iter(home.config.commands))
    write = manager._atomic_write_bytes
    install = home._install_and_verify
    installs, checked = [], []
    open_file = os.open

    def observe_open(path, flags, *args, **kwargs):
        leaf = home.lock_path if fault == "state" else command
        if (
            os.fsdecode(path) == leaf.name
            and flags & os.O_NOFOLLOW
            and json.loads(edge_marker(home).read_bytes())["phase"] == "busy"
        ):
            checked.append(path)
        return open_file(path, flags, *args, **kwargs)

    def mutate_write(path, body, **kwargs):
        if (fault == "state" and path == home.lock_path) or (
            fault == "managed" and path == command and installs
        ):
            body += b"\n"
        write(path, body, **kwargs)

    def install_then_drift(*args):
        installs.append(args)
        if len(installs) == 2:
            if fault == "active":
                old = home.active_path.rename(home.capability_home / "fixture-original")
                manager.shutil.copytree(old, home.active_path)
            elif fault == "ledger-mode":
                home.consumer_bindings_path.chmod(0o644)
            elif fault == "active-content":
                (home.active_path / "fixture-extra").write_bytes(b"fixture drift")
            elif fault == "active-leaf-type":
                empty.unlink()
                empty.mkdir()
        return install(*args)

    monkeypatch.setattr(manager, "_atomic_write_bytes", mutate_write)
    monkeypatch.setattr(os, "open", observe_open)
    monkeypatch.setattr(os, "supports_dir_fd", os.supports_dir_fd | {observe_open})
    monkeypatch.setattr(home, "_install_and_verify", install_then_drift)
    assert_legacy_apply_error(apply, failure)
    assert len(installs) == 2
    assert_legacy_rollback_blocked(home, start)
    if fault in {"state", "managed"}:
        assert checked


def test_generation_legacy_rollback_rechecks_lease_before_payload_sync(legacy_apply, monkeypatch):
    home, apply = legacy_apply
    apply()
    start = guard_stable(home)
    failure = fail_legacy_registration(home, monkeypatch)
    pins, sync = home._generation_pins, os.fsync
    synced, rejected = [], []

    def inject_lease_failure():
        actual = pins()
        transition = home._generation_transition
        if transition is not None and transition.state == "busy":
            check = transition.check
            monkeypatch.setattr(os, "fsync", observe_sync)

            def check_before_sync():
                transition.check = check
                if not synced:
                    rejected.append(True)
                    raise manager.CapabilityError("fixture rollback lease lost")
                check()

            transition.check = check_before_sync
        return actual

    def observe_sync(fd):
        transition = home._generation_transition
        if transition is not None and transition.state == "busy" and fd == transition.parent:
            synced.append(True)
        sync(fd)

    monkeypatch.setattr(home, "_generation_pins", inject_lease_failure)
    assert_legacy_apply_error(apply, failure)
    assert rejected
    assert not synced
    assert_legacy_rollback_blocked(home, start)


@pytest.mark.parametrize("fault", ["leaf", "project-root", "home-symlink"])
def test_generation_legacy_rollback_rejects_displaced_readback(legacy_apply, monkeypatch, fault):
    home, apply = legacy_apply
    apply()
    target = home.project_root / next(iter(home.config.commands))
    start = guard_stable(home)
    failure = fail_legacy_registration(home, monkeypatch)
    registry = home.registry_path
    fdopen, pins, install = os.fdopen, home._generation_pins, home._install_and_verify
    installs, injected = [], []

    def drift_on_restore(*args):
        installs.append(args)
        if fault == "home-symlink" and len(installs) == 2:
            registry.rename(registry.with_suffix(".original"))
            registry.symlink_to(registry.with_suffix(".original").name)
            injected.append(fault)
        return install(*args)

    def restore_before_pins():
        if registry.is_symlink():
            registry.unlink()
            registry.with_suffix(".original").rename(registry)
        return pins()

    def displace(fd, *args, **kwargs):
        if len(installs) == 2 and not injected and os.path.samestat(os.fstat(fd), target.stat()):
            if fault == "leaf":
                target.rename(target.with_suffix(".original"))
                target.write_bytes(b"fixture replacement")
            else:
                root = home.project_root
                moved = root.rename(root.with_suffix(".original"))
                root.mkdir()
                for entry in moved.iterdir():
                    entry.rename(root / entry.name)
            injected.append(fault)
        return fdopen(fd, *args, **kwargs)

    monkeypatch.setattr(home, "_install_and_verify", drift_on_restore)
    monkeypatch.setattr(home, "_generation_pins", restore_before_pins)
    monkeypatch.setattr(os, "fdopen", displace)
    assert_legacy_apply_error(apply, failure)
    assert injected == [fault]
    assert_legacy_rollback_blocked(home, start)


def test_generation_legacy_rollback_declines_even_identical_derivative_restore(
    legacy_apply, monkeypatch
):
    home, apply = legacy_apply
    apply()
    start = guard_stable(home)
    derivative = home.project_root / "AGENTS.md"
    derivative.write_bytes(b"fixture original")
    failure = fail_legacy_lock_write(home, monkeypatch)
    regenerated = []

    def regenerate(*, raise_on_error=True):
        regenerated.append(raise_on_error)
        derivative.write_bytes(b"fixture candidate" if raise_on_error else b"fixture original")
        return True

    monkeypatch.setattr(home, "_regenerate_agent_derivatives", regenerate)
    assert_legacy_apply_error(apply, failure)
    assert regenerated == [True, False]
    assert derivative.read_bytes() == b"fixture original"
    assert_legacy_rollback_blocked(home, start)


def test_generation_legacy_rollback_capture_rejects_substituted_active_root(
    legacy_apply, monkeypatch
):
    home, apply = legacy_apply
    apply()
    start = guard_stable(home)
    failure = fail_legacy_candidate_rename(home, monkeypatch)
    root = home.active_path
    replacement = root.with_name("fixture-replacement")
    original = root.with_name("fixture-original")
    manager.shutil.copytree(root, replacement)
    tree = home._generation_rollback_tree
    injected = []

    def substitute(path, *args, **kwargs):
        if path != root or home._generation_transition.state != "ready":
            return tree(path, *args, **kwargs)
        root.rename(original)
        replacement.rename(root)
        injected.append(root.stat().st_ino)
        try:
            return tree(path, *args, **kwargs)
        finally:
            root.rename(replacement)
            original.rename(root)

    monkeypatch.setattr(home, "_generation_rollback_tree", substitute)
    assert_legacy_apply_error(apply, failure)
    assert injected == [replacement.stat().st_ino]
    assert root.stat().st_ino == start["pins"]["active"]["inode"]
    assert injected[0] != root.stat().st_ino
    assert_legacy_rollback_blocked(home, start)


def test_generation_legacy_rollback_declines_empty_prior_registration(legacy_apply, monkeypatch):
    from subprocess import CompletedProcess

    home, apply = legacy_apply
    claude_home = home.user_home / ".claude"
    claude_home.mkdir(parents=True)
    home.codex_home.mkdir()
    monkeypatch.setenv("HOME", str(home.user_home))
    monkeypatch.setenv("CLAUDE_CONFIG_DIR", str(claude_home))
    monkeypatch.setenv("CODEX_HOME", str(home.codex_home))
    start = guard_stable(home)
    assert start["pins"]["receipt_sha256"] is None
    failure = fail_legacy_registration(home, monkeypatch)
    calls = []

    def runner(argv, **kwargs):
        calls.append((argv, kwargs["cwd"], "env" in kwargs))
        payload = (
            '{"marketplaces":[]}'
            if argv == ["/fixture/codex", "plugin", "marketplace", "list", "--json"]
            else "[]"
        )
        return CompletedProcess(argv, 0, payload, "")

    monkeypatch.setattr(home, "which", lambda name: f"/fixture/{name}")
    monkeypatch.setattr(home, "command_runner", runner)
    assert_legacy_apply_error(apply, failure)
    assert_legacy_rollback_blocked(home, start)
    assert calls == [
        (
            ["/fixture/claude", "plugin", "uninstall", "mir-core@mir-yoke", "--scope", "user"],
            home.user_home,
            False,
        ),
        (
            ["/fixture/claude", "plugin", "marketplace", "remove", "mir-yoke", "--scope", "user"],
            home.user_home,
            False,
        ),
        (
            ["/fixture/codex", "plugin", "remove", "mir-core@mir-yoke", "--json"],
            home.codex_home,
            False,
        ),
        (
            ["/fixture/codex", "plugin", "marketplace", "remove", "mir-yoke", "--json"],
            home.codex_home,
            False,
        ),
    ]


@pytest.mark.parametrize("prior_receipt", [False, True])
def test_generation_legacy_rollback_declines_receipt_branch_disagreement(
    legacy_apply, monkeypatch, prior_receipt
):
    home, apply = legacy_apply
    if prior_receipt:
        apply()
    start = guard_stable(home)
    assert (start["pins"]["receipt_sha256"] is not None) is prior_receipt
    failure = fail_legacy_candidate_rename(home, monkeypatch)
    read = manager._read_json
    changed = []

    def transient_receipt(path, **kwargs):
        if path == home.active_receipt_path and home._generation_transition.state == "ready":
            changed.append(True)
            return None if prior_receipt else {}
        return read(path, **kwargs)

    monkeypatch.setattr(manager, "_read_json", transient_receipt)
    assert_legacy_apply_error(apply, failure)
    assert changed
    assert_legacy_rollback_blocked(home, start)


@pytest.mark.parametrize("route", ["sealed", "unmarked", "ready", "success"])
def test_generation_legacy_guard_rmdir_preserves_only_sealed_rollback_error(
    legacy_apply, monkeypatch, route
):
    home, apply = legacy_apply
    start = guard_stable(home) if route != "unmarked" else None
    guard = home.capability_home / ".apply.lock"
    extra = guard / "fixture-extra"

    def obstruct():
        extra.touch()

    if route == "ready":

        def fail_before_begin(*args, **kwargs):
            obstruct()
            raise manager.CapabilityError("fixture validation fault")

        monkeypatch.setattr(home, "_assert_commands_unchanged", fail_before_begin)
    elif route == "success":
        pointer = home._publish_account_pointer

        def obstruct_before_finish():
            obstruct()
            return pointer()

        monkeypatch.setattr(home, "_publish_account_pointer", obstruct_before_finish)
    else:
        failure = fail_legacy_candidate_rename(home, monkeypatch, before_failure=obstruct)

    if route == "sealed":
        error = assert_legacy_apply_error(apply, failure)
        assert any("generation guard retained" in note for note in error.__notes__)
        stable = json.loads(edge_marker(home).read_bytes())
        assert stable["phase"] == "stable"
        assert stable["epoch"] != start["epoch"]
        assert stable["pins"] == start["pins"]
    else:
        with pytest.raises(OSError) as caught:
            apply()
        assert caught.value.errno == errno.ENOTEMPTY
    assert extra.is_file()
    assert not (guard / LEAVES[1]).exists()


def test_generation_legacy_rollback_rechecks_missing_leaf_by_name(legacy_apply, monkeypatch):
    home, apply = legacy_apply
    command = home.project_root / next(iter(home.config.commands))
    command.parent.mkdir(parents=True)
    start = guard_stable(home)
    failure = fail_legacy_candidate_rename(home, monkeypatch)
    read_file = manager._recovery_file
    appeared = []

    def appear_after_missing_read(path, **kwargs):
        result = read_file(path, **kwargs)
        if path.name == command.name and home._generation_transition.state == "busy":
            assert result is None
            command.mkdir()
            appeared.append(True)
        return result

    monkeypatch.setattr(manager, "_recovery_file", appear_after_missing_read)
    assert_legacy_apply_error(apply, failure)
    assert appeared == [True]
    assert command.is_dir()
    assert_legacy_rollback_blocked(home, start)


@pytest.mark.parametrize("change", ["mode", "replaced"])
def test_generation_legacy_rollback_rechecks_active_entry(legacy_apply, monkeypatch, change):
    from pathlib import Path

    home, apply = legacy_apply
    apply()
    root = home.active_path
    leaf = root / "fixture-leaf"
    leaf.write_bytes(b"fixture contents")
    leaf.chmod(0o644)
    replacement = home.capability_home / "fixture-replacement"
    manager.shutil.copy2(leaf, replacement)
    start = guard_stable(home)
    lstat = Path.lstat
    root_before = lstat(root)
    injected = []

    def replace_after_lstat(path):
        info = lstat(path)
        transition = home._generation_transition
        if transition is None or transition.state != "busy":
            return info
        if path == root and injected and change == "replaced":
            # Expose the leaf recheck independently of the root ctime check.
            return root_before
        if path == leaf and not injected and change == "replaced":
            replacement.replace(leaf)
            injected.append(info.st_ino)
        return info

    def change_before_restore():
        if change == "mode":
            (root.with_name(".active.previous") / leaf.name).chmod(0o600)
            injected.append(True)

    failure = fail_legacy_candidate_rename(home, monkeypatch, before_failure=change_before_restore)
    monkeypatch.setattr(Path, "lstat", replace_after_lstat)
    assert_legacy_apply_error(apply, failure)
    assert len(injected) == 1
    if change == "replaced":
        assert leaf.stat().st_ino != injected[0]
    else:
        assert leaf.stat().st_mode & 0o777 == 0o600
    assert leaf.read_bytes() == b"fixture contents"
    assert_legacy_rollback_blocked(home, start)


@pytest.fixture
def generation_converted(private_transaction, request):
    if not manager._generation_supported():
        pytest.skip("checked POSIX directory descriptors")
    case = private_transaction
    prior = case.fixture.enroll(
        case.state.capture(empty=getattr(request, "param", None) == "empty")
    )
    bound = case.configure(prior)
    home = public_transaction_manager(case, prior, bound)
    return case, home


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


@pytest.mark.parametrize("supported", [True, False], ids=["unmarked", "inert"])
def test_generation_unmarked_converted_unchanged(generation_converted, monkeypatch, supported):
    case, home = generation_converted
    original = manager.CapabilityManager._converted_apply_documents
    documents = []

    def capture(owner, **kwargs):
        made = original(owner, **kwargs)
        documents.extend(made.values())
        return made

    def forbidden(*args, **kwargs):
        pytest.fail("unmarked or inert transaction called a generation edge")

    monkeypatch.setattr(manager, "_generation_supported", lambda: supported)
    monkeypatch.setattr(manager.CapabilityManager, "_converted_apply_documents", capture)
    for name in ("_generation_read_bytes", "_generation_pins", "_generation_rollback_read"):
        monkeypatch.setattr(manager.CapabilityManager, name, forbidden)
    for name in ("_generation_begin", "_generation_finish"):
        monkeypatch.setattr(manager._GenerationTransition, name, forbidden)
    before = converted_payload(home)
    result = run_converted(home)
    assert result["applied"] and result["cleanup"] == (True, (), False), result
    assert result["registration_status"] == "restart-required"
    assert not {"reason", "diagnostics", "recovery"} & result.keys()
    tree, files = converted_payload(home)
    assert tree != before[0] and files == tuple(documents)
    assert tree[Path("plugins/mir-core/bin/project-hooks")] == b"fixture host payload"
    assert not edge_marker(home).exists() and not case.fixture.guard.exists()


def watch_converted_replacements(monkeypatch, observe):
    publish = manager._replace_generation

    def replace(parent, home, record, **kwargs):
        observe(record, kwargs)
        return publish(parent, home, record, **kwargs)

    monkeypatch.setattr(manager, "_replace_generation", replace)


@pytest.mark.parametrize("generation_converted", ["installed", "empty"], indirect=True)
def test_generation_converted_busy_covers_swap_runtime_and_all_four_writes(
    generation_converted, monkeypatch
):
    case, home = generation_converted
    start = guard_stable(home)
    renames, writes, reads, events = [], [], [], []
    replace = os.replace
    write = manager._write_converted_file
    read = manager.CapabilityManager._generation_read_bytes
    install = manager.CapabilityManager._converted_install_and_verify
    commit = manager.CapabilityManager._converted_commit_with_lease
    busy, pin_reads = [], []
    pins = manager.CapabilityManager._generation_pins

    def read_pins(owner):
        if reads and owner is not home:
            assert not pin_reads, "compared pins were recaptured"
            pin_reads.append(None)
        return pins(owner)

    def assert_busy():
        marker = converted_generation(home)
        assert marker["phase"] == "busy" and marker["prior_epoch"] == start["epoch"]
        if busy:
            assert marker == busy[0]

    def swap(src, dst, *args, **kwargs):
        if src == home.active_path or dst == home.active_path:
            assert_busy()
            renames.append((src, dst))
        return replace(src, dst, *args, **kwargs)

    def runtime(owner, *args, **kwargs):
        assert_busy()
        assert len(renames) == (1 if start["pins"]["active"] is None else 2)
        events.append("runtime")
        return install(owner, *args, **kwargs)

    def write_document(state, path, payload, **kwargs):
        if path in case.paths:
            assert_busy()
            assert events == ["runtime"]
            writes.append(path)
        return write(state, path, payload, **kwargs)

    def read_document(owner, path, **kwargs):
        assert_busy()
        assert writes == list(case.paths)
        locked()
        assert kwargs.get("sync_parent", False) == (path == home.lock_path)
        reads.append(path)
        return read(owner, path, **kwargs)

    @contextmanager
    def observe_commit(owner, *args, **kwargs):
        with commit(owner, *args, **kwargs) as mark_committed:

            def mark():
                assert reads == list(case.paths)
                assert_busy()
                mark_committed()
                events.append("commit")

            yield mark

    def publish(record, kwargs):
        if kwargs.get("owner"):
            return
        if record["phase"] == "busy":
            assert not renames and not events
            busy.append(record)
        if record["phase"] == "stable":
            locked()
            assert reads == list(case.paths)
            assert events == ["runtime", "commit"]
            assert_busy()
            events.append("stable")

    monkeypatch.setattr(os, "replace", swap)
    monkeypatch.setattr(manager, "_write_converted_file", write_document)
    monkeypatch.setattr(manager.CapabilityManager, "_converted_install_and_verify", runtime)
    monkeypatch.setattr(manager.CapabilityManager, "_generation_read_bytes", read_document)
    monkeypatch.setattr(manager.CapabilityManager, "_generation_pins", read_pins)
    monkeypatch.setattr(manager.CapabilityManager, "_converted_commit_with_lease", observe_commit)
    watch_converted_replacements(monkeypatch, publish)
    with competing_root_lock(case.state.work.state) as exclusive:

        def locked():
            with pytest.raises(BlockingIOError):
                exclusive()

        result = run_converted(home)
    assert result["applied"] and result["cleanup"].complete, result
    assert events == ["runtime", "commit", "stable"] and len(busy) == 1
    stable = converted_generation(home)
    assert stable["phase"] == "stable" and stable["epoch"] == busy[0]["epoch"]
    assert stable["pins"] == home._generation_pins() and not case.fixture.guard.exists()


def refuse_converted_document(case, monkeypatch):
    write = manager._write_converted_file

    def refuse(state, path, payload, **kwargs):
        write(state, path, payload, **kwargs)
        if path == case.paths[-1] and not kwargs.get("restore"):
            raise OSError("fixture project lock write after replace")

    monkeypatch.setattr(manager, "_write_converted_file", refuse)


def test_generation_converted_rollback_declines_under_held_root_lock(
    generation_converted, monkeypatch
):
    case, home = generation_converted
    start = guard_stable(home)
    before = converted_payload(home)
    restore = manager.CapabilityManager._restore_converted_runtime_registration
    events = []

    def restore_runtime(owner, *args, **kwargs):
        assert converted_generation(home)["phase"] == "busy"
        assert converted_payload(home) == before
        with pytest.raises(BlockingIOError):
            exclusive()
        events.append("restored")
        return restore(owner, *args, **kwargs)

    refuse_converted_document(case, monkeypatch)
    monkeypatch.setattr(
        manager.CapabilityManager, "_restore_converted_runtime_registration", restore_runtime
    )
    with competing_root_lock(case.state.work.state) as exclusive:
        result = run_converted(home)
    assert (result["applied"], result["reason"], result["member"]) == (
        False,
        "invalid",
        "project_lock",
    )
    assert "fixture project lock write after replace" in result["diagnostics"]
    assert [event for event, _ in case.events].count("derivatives") == 2
    assert events == ["restored"] and converted_payload(home) == before
    assert case.fixture.guard in result["recovery"].pending
    assert_legacy_rollback_blocked(home, start)


def refuse_after_converted_registration(monkeypatch):
    install = manager.CapabilityManager._converted_install_and_verify

    def refuse(owner, *args, **kwargs):
        install(owner, *args, **kwargs)
        raise manager.CapabilityError(
            "fixture failure after registration", reason="invalid", member="registration"
        )

    monkeypatch.setattr(manager.CapabilityManager, "_converted_install_and_verify", refuse)


@pytest.mark.parametrize("fault", [None, "pin-drift", "unprintable-verifier"])
def test_generation_converted_pre_root_restore_seals_under_apply_guard(
    generation_converted, monkeypatch, fault
):
    case, home = generation_converted
    start = guard_stable(home)
    before = converted_payload(home)
    events, verifications = [], []
    restore = manager.CapabilityManager._restore_converted_runtime_registration
    seal = manager.CapabilityManager._generation_rollback_finish

    def restore_runtime(owner, *args, **kwargs):
        assert converted_generation(home)["phase"] == "busy"
        assert converted_payload(home) == before
        result = restore(owner, *args, **kwargs)
        events.append("runtime")
        if fault == "pin-drift":
            transition = owner._generation_transition
            pins = transition.pins
            transition.pins = lambda: pins() | {"registry_sha256": "f" * 64}
        return result

    def publish(record, kwargs):
        if not kwargs.get("owner") and record["phase"] == "stable":
            assert case.fixture.guard.is_dir()
            with competing_root_lock(case.state.work.state) as exclusive:
                exclusive()
            assert converted_generation(home)["phase"] == "busy"
            assert events == ["runtime"]
            events.append("stable")

    def verify(owner, transition, *args, **kwargs):
        verifications.append(transition.state)
        return seal(owner, transition, *args, **kwargs)

    refuse_after_converted_registration(monkeypatch)
    monkeypatch.setattr(
        manager.CapabilityManager, "_restore_converted_runtime_registration", restore_runtime
    )
    monkeypatch.setattr(manager.CapabilityManager, "_generation_rollback_finish", verify)
    if fault == "unprintable-verifier":
        original = manager.CapabilityManager._generation_rollback_read

        def fail_read(owner, path, **options):
            if options.get("sync"):
                raise UnprintableConvertedError("fixture rollback read")
            return original(owner, path, **options)

        monkeypatch.setattr(manager.CapabilityManager, "_generation_rollback_read", fail_read)
    watch_converted_replacements(monkeypatch, publish)
    result = run_converted(home)
    assert not result["applied"] and result["member"] == "registration", result
    assert "fixture failure after registration" in result["diagnostics"]
    assert verifications == ["busy"]
    assert converted_payload(home) == before and not case.backup.exists()
    assert not {"derivatives", "commit"} & {event for event, _ in case.events}
    if fault is None:
        assert events == ["runtime", "stable"] and result["recovery"].complete
        assert_legacy_rollback_sealed(home, start)
    else:
        assert events == ["runtime"] and not result["recovery"].complete
        assert case.fixture.guard in result["recovery"].pending
        assert_legacy_rollback_blocked(home, start)


@pytest.mark.parametrize("fault", ["runtime", "derivatives", "pre-busy", "uncertain-busy"])
def test_generation_converted_incomplete_or_repeated_recovery_never_seals(
    generation_converted, monkeypatch, fault
):
    case, home = generation_converted
    start = guard_stable(home)
    before = converted_payload(home)
    before_marker = edge_marker(home).read_bytes()
    phases, runtime_restores, verifications = [], [], []
    seal = manager.CapabilityManager._generation_rollback_finish
    restore = manager.CapabilityManager._restore_converted_runtime_registration
    bind = manager.CapabilityManager._bind_converted_derivatives
    publication = manager._replace_generation
    replace = os.replace

    def publish(parent, identity, record, **kwargs):
        if not kwargs.get("owner"):
            phases.append(record["phase"])
            assert record["phase"] != "stable"
            if fault == "uncertain-busy" and record["phase"] == "busy":
                publication(parent, identity, record, **kwargs)
                return "uncertain"
        return publication(parent, identity, record, **kwargs)

    def runtime(owner, *args, **kwargs):
        assert converted_generation(home)["phase"] == "busy"
        runtime_restores.append(kwargs["attempted"])
        result = restore(owner, *args, **kwargs)
        if fault == "runtime":
            return result._replace(complete=False, pending=(Path("fixture-runtime"),))
        return result

    def bind_generator(owner, *args, **kwargs):
        run = bind(owner, *args, **kwargs)
        attempts = []

        def regenerate():
            attempts.append(None)
            return (fault != "derivatives" or len(attempts) == 1) and run()

        return regenerate

    def check_replace(src, dst, *args, **kwargs):
        if fault in {"pre-busy", "uncertain-busy"}:
            assert home.active_path not in (src, dst)
        return replace(src, dst, *args, **kwargs)

    def refuse_backup(_owner):
        raise manager.CapabilityError("fixture pre-busy refusal", reason="invalid", member="backup")

    def verify(owner, transition, *args, **kwargs):
        verifications.append(transition.state)
        return seal(owner, transition, *args, **kwargs)

    refuse_converted_document(case, monkeypatch)
    monkeypatch.setattr(manager, "_replace_generation", publish)
    monkeypatch.setattr(
        manager.CapabilityManager, "_restore_converted_runtime_registration", runtime
    )
    monkeypatch.setattr(manager.CapabilityManager, "_bind_converted_derivatives", bind_generator)
    monkeypatch.setattr(manager.CapabilityManager, "_generation_rollback_finish", verify)
    monkeypatch.setattr(os, "replace", check_replace)
    if fault == "pre-busy":
        monkeypatch.setattr(
            manager.CapabilityManager, "_assert_converted_backup_absent", refuse_backup
        )
    result = run_converted(home)
    assert not result["applied"], result
    if fault == "pre-busy":
        assert result["member"] == "backup" and result["recovery"].complete
        assert edge_marker(home).read_bytes() == before_marker
        assert not phases and not case.fixture.guard.exists()
    elif fault == "uncertain-busy":
        assert result["member"] == "generation" and not result["recovery"].complete
        assert phases == ["busy"] and converted_generation(home)["phase"] == "busy"
        assert case.fixture.guard in result["recovery"].pending
    else:
        assert result["member"] == "project_lock" and not result["recovery"].complete
        assert phases == ["busy", "interrupted"]
        assert_legacy_rollback_blocked(home, start)
        if fault == "runtime":
            assert any(path.name == "fixture-runtime" for path in result["recovery"].pending)
    assert converted_payload(home) == before
    assert not verifications
    assert len(runtime_restores) == int(fault in {"runtime", "derivatives"})


@pytest.mark.parametrize("landed", [False, True], ids=["before-replace", "uncertain-replace"])
def test_generation_converted_stable_failure_preserves_committed_payload_and_backup(
    generation_converted, monkeypatch, landed
):
    case, home = generation_converted
    start = guard_stable(home)
    tree, files = converted_payload(home)
    replace = manager._replace_generation

    def fail_stable(parent, identity, record, **kwargs):
        if kwargs.get("owner") or record["phase"] != "stable":
            return replace(parent, identity, record, **kwargs)
        if landed:
            replace(parent, identity, record, **kwargs)
        raise manager.CapabilityError(
            "fixture stable write refused", reason="invalid", member="generation"
        )

    def forbidden(*args, **kwargs):
        pytest.fail("unstable committed transaction entered compensation or cleanup")

    monkeypatch.setattr(manager, "_replace_generation", fail_stable)
    monkeypatch.setattr(manager.CapabilityManager, "_restore_converted_state", forbidden)
    monkeypatch.setattr(manager.CapabilityManager, "_dispose_converted_backup", forbidden)
    result = run_converted(home)
    assert (result["applied"], result["reason"], result["member"]) == (
        True,
        "invalid",
        "generation",
    )
    assert "fixture stable write refused" in result["diagnostics"]
    assert set(result["cleanup"].pending) == {case.backup, case.fixture.guard}
    assert not result["cleanup"].complete and "recovery" not in result
    active, documents = converted_payload(home)
    assert active != tree and all(old != new for old, new in zip(files, documents, strict=True))
    assert home_bytes(case.backup) == tree
    marker = converted_generation(home)
    assert marker["epoch"] != start["epoch"]
    assert marker["phase"] == ("stable" if landed else "busy")
    owner = json.loads((case.fixture.guard / LEAVES[1]).read_bytes())
    assert owner["stable_confirmed"] is False


def test_generation_converted_committed_cleanup_survivor_preserves_stable(
    generation_converted, monkeypatch
):
    case, home = generation_converted
    start = guard_stable(home)
    before = home_bytes(home.active_path)
    remove = manager._rmtree

    def refuse_backup(path):
        if path == case.backup:
            locked_marker = converted_generation(home)
            assert locked_marker["phase"] == "stable"
            assert locked_marker["pins"] == home._generation_pins()
            owner = json.loads((case.fixture.guard / LEAVES[1]).read_bytes())
            assert owner["stable_confirmed"] is True
            raise OSError("fixture backup cleanup refused")
        return remove(path)

    monkeypatch.setattr(manager, "_rmtree", refuse_backup)
    result = run_converted(home)
    assert result["applied"] and "reason" not in result, result
    assert not result["cleanup"].complete and result["cleanup"].pending == (case.backup,)
    assert not case.fixture.guard.exists() and home_bytes(case.backup) == before
    assert converted_generation(home)["epoch"] != start["epoch"]


class UnprintableConvertedError(OSError):
    def __str__(self):
        raise RuntimeError("fixture cannot format error")


def test_generation_converted_staging_preserves_generation(commit_checkpoint, monkeypatch):
    from types import SimpleNamespace

    work, home, candidate, admission, _, _, _ = commit_checkpoint
    guard_stable(home)
    marker = edge_marker(home)
    owner = marker.parent / ".apply.lock" / LEAVES[1]
    before = marker.read_bytes()

    def forbidden(*args, **kwargs):
        pytest.fail("standalone staging started a generation transition")

    monkeypatch.setattr(manager.CapabilityManager, "_generation_enter", forbidden)
    monkeypatch.setattr(manager._GenerationTransition, "_generation_begin", forbidden)
    client = SimpleNamespace(verify_bytes=lambda *_: None)
    assert not owner.exists()
    with standalone_stage(work, home, admission, candidate, client) as staged:
        assert staged.is_dir()
        assert marker.read_bytes() == before and not owner.exists()
    assert marker.read_bytes() == before and not owner.exists()

    owner.parent.mkdir()
    owner.write_bytes(b"fixture owner")
    with (
        pytest.raises(manager.CapabilityError) as caught,
        standalone_stage(work, home, admission, candidate, client),
    ):
        pytest.fail("standalone staging acquired an existing guard")
    assert (caught.value.reason, caught.value.member) == ("busy", "apply-lock")
    assert marker.read_bytes() == before and owner.read_bytes() == b"fixture owner"


def test_generation_converted_late_journal_entry_declines_seal(generation_converted, monkeypatch):
    case, home = generation_converted
    start = guard_stable(home)
    agent = home.project_root / ".claude/agents/fixture-0.md"
    before = agent.read_bytes()
    write = manager._write_converted_file
    late = []

    def fail_managed_write(state, path, payload, **kwargs):
        write(state, path, payload, **kwargs)
        if path == agent and not kwargs.get("restore"):
            assert converted_generation(home)["phase"] == "busy"
            assert not state.derivatives_attempted
            assert path in state.files
            late.append(path)
            raise OSError("fixture late journal failure")

    monkeypatch.setattr(manager, "_write_converted_file", fail_managed_write)
    result = run_converted(home)
    assert late == [agent] and agent.read_bytes() == before
    assert result["member"] == "managed"
    assert result["recovery"].pending == (case.fixture.guard,)
    assert_legacy_rollback_blocked(home, start)


@pytest.mark.parametrize("fault", ["mode", "active-recheck", "combined", "incomplete", "not-busy"])
def test_generation_converted_final_restore_checks(generation_converted, monkeypatch, fault):
    case, home = generation_converted
    start = guard_stable(home)
    restore_runtime = manager.CapabilityManager._restore_converted_runtime_registration
    restore_state = manager.CapabilityManager._restore_converted_state
    seal = manager.CapabilityManager._generation_rollback_finish
    lock_bytes = home.lock_path.read_bytes()
    lock_mode = home.lock_path.stat().st_mode
    verified, restored = [], []

    def restore_files(owner, state):
        report = restore_state(owner, state)
        assert report.complete and not report.pending
        assert home.lock_path not in state.touched
        return report._replace(complete=False) if fault == "incomplete" else report

    def restore(owner, *args, **kwargs):
        result = restore_runtime(owner, *args, **kwargs)
        assert not result.pending
        restored.append(None)
        if fault in {"mode", "combined"}:
            home.lock_path.chmod((lock_mode ^ 0o100) & 0o777)
        if fault in {"active-recheck", "combined"}:
            case.backup.mkdir()
        if fault == "not-busy":
            owner._generation_transition._generation_finish(verified=False)
        return result

    def verify(owner, transition, *args, **kwargs):
        verified.append(transition.state)
        return seal(owner, transition, *args, **kwargs)

    refuse_after_converted_registration(monkeypatch)
    monkeypatch.setattr(manager.CapabilityManager, "_restore_converted_state", restore_files)
    monkeypatch.setattr(
        manager.CapabilityManager, "_restore_converted_runtime_registration", restore
    )
    monkeypatch.setattr(manager.CapabilityManager, "_generation_rollback_finish", verify)
    result = run_converted(home)
    assert restored == [None] and not verified
    assert (result["reason"], result["member"]) == ("invalid", "registration")
    expected = {case.fixture.guard}
    if fault in {"mode", "combined"}:
        assert (
            home.lock_path.read_bytes() == lock_bytes and home.lock_path.stat().st_mode != lock_mode
        )
        expected.add(home.lock_path)
    if fault in {"active-recheck", "combined"}:
        expected.add(case.backup)
    assert set(result["recovery"].pending) == expected
    assert_legacy_rollback_blocked(home, start)


def test_generation_converted_regeneration_alone_declines_seal(generation_converted, monkeypatch):
    case, home = generation_converted
    start = guard_stable(home)
    capture = manager.CapabilityManager._capture_converted_state
    seal = manager.CapabilityManager._generation_rollback_finish
    captured = []
    verified = []

    def capture_early(owner, paths, **kwargs):
        if kwargs.get("read"):
            paths = (
                *paths,
                *home.config.agents,
                *home.config.commands,
                "config/capability-sources.json",
            )
            state = capture(owner, paths, **kwargs)
            captured.append((set(state.files), set(state.parents)))
        else:
            state = capture(owner, paths, **kwargs)
            [(files, parents)] = captured
            assert not state.files.keys() - files
            assert not state.parents.keys() - parents
        return state

    def verify(owner, transition, *args, **kwargs):
        verified.append(transition.state)
        return seal(owner, transition, *args, **kwargs)

    refuse_converted_document(case, monkeypatch)
    monkeypatch.setattr(manager.CapabilityManager, "_capture_converted_state", capture_early)
    monkeypatch.setattr(manager.CapabilityManager, "_generation_rollback_finish", verify)
    result = run_converted(home)
    assert [event for event, _ in case.events].count("derivatives") == 2
    assert result["member"] == "project_lock" and not verified
    assert result["recovery"].pending == (case.fixture.guard,)
    assert_legacy_rollback_blocked(home, start)


def test_generation_converted_flock_failure_defers_recovery(generation_converted, monkeypatch):
    import fcntl

    case, home = generation_converted
    start = guard_stable(home)
    commit_locked = manager.CapabilityManager._converted_commit_locked
    restore = manager.CapabilityManager._restore_converted_state
    in_commit = False
    calls = []

    @contextmanager
    def observe_commit(owner, *args, **kwargs):
        nonlocal in_commit
        in_commit = True
        try:
            with commit_locked(owner, *args, **kwargs) as committed:
                yield committed
        finally:
            in_commit = False

    def fail_flock(fd, operation):
        assert in_commit and operation == fcntl.LOCK_SH | fcntl.LOCK_NB
        raise BlockingIOError("fixture root flock refusal")

    def recover(owner, state):
        calls.append(in_commit)
        return restore(owner, state)

    monkeypatch.setattr(fcntl, "flock", fail_flock)
    monkeypatch.setattr(manager.CapabilityManager, "_converted_commit_locked", observe_commit)
    monkeypatch.setattr(manager.CapabilityManager, "_restore_converted_state", recover)
    result = run_converted(home)
    assert (result["reason"], result["member"]) == ("invalid", "root-lock")
    assert calls == [False]
    assert case.fixture.guard in result["recovery"].pending
    assert_legacy_rollback_blocked(home, start)


@pytest.mark.parametrize("fault", ["prior-pins", "forward-pins"])
def test_generation_converted_compares_pins(generation_converted, monkeypatch, fault):
    case, home = generation_converted
    start = guard_stable(home)
    before = converted_payload(home)
    check_backup = manager.CapabilityManager._assert_converted_backup_absent
    readback = manager.CapabilityManager._generation_readback
    observations = []

    def drift(owner):
        transition = owner._generation_transition
        pins = transition.pins

        def read_drifted():
            transition.pins = pins
            observations.append(converted_generation(home)["phase"])
            return pins() | {"registry_sha256": "f" * 64}

        transition.pins = read_drifted

    def before_swap(owner):
        check_backup(owner)
        drift(owner)

    def forward(owner, path, *args, **kwargs):
        matches = readback(owner, path, *args, **kwargs)
        if path == home.lock_path:
            drift(owner)
        return matches

    if fault == "prior-pins":
        monkeypatch.setattr(
            manager.CapabilityManager, "_assert_converted_backup_absent", before_swap
        )
    else:
        monkeypatch.setattr(manager.CapabilityManager, "_generation_readback", forward)
    result = run_converted(home)
    assert not result["applied"] and result["member"] == "generation"
    assert converted_payload(home) == before and not case.backup.exists()
    if fault == "prior-pins":
        assert observations == ["stable"] and result["reason"] == "mismatch"
        assert converted_generation(home) == start
        assert all(event != "commit" for event, _ in case.events)
    else:
        assert observations == ["busy"] and result["reason"] == "interrupted"
        assert_legacy_rollback_blocked(home, start)


@pytest.mark.parametrize("fault", ["lease", "fsync", "unprintable-cause"])
def test_generation_converted_forward_sync_errors_are_blocking(
    generation_converted, monkeypatch, fault
):
    case, home = generation_converted
    start = guard_stable(home)
    enter = manager.CapabilityManager._converted_commit_with_lease
    sync = os.fsync
    transition = None
    calls = []
    stable_write = False
    rename = os.replace

    @contextmanager
    def after_commit(owner, *args, **kwargs):
        with enter(owner, *args, **kwargs) as mark:

            def committed():
                nonlocal transition
                mark()
                transition = owner._generation_transition
                if fault == "lease":
                    check = transition.check

                    def refuse():
                        transition.check = check
                        calls.append("lease")
                        raise OSError("fixture forward lease failed")

                    transition.check = refuse

            yield committed

    def fsync(fd):
        if transition is not None and fd == transition.parent and not calls:
            calls.append("fsync")
            if fault == "fsync":
                raise OSError("fixture forward fsync failed")
        return sync(fd)

    def replace(record, kwargs):
        nonlocal stable_write
        if fault == "unprintable-cause" and not kwargs.get("owner") and record["phase"] == "stable":
            stable_write = True

    def replace_leaf(src, dst, *args, **kwargs):
        if stable_write and dst == LEAVES[0]:
            failure = UnprintableConvertedError()
            failure.add_note("fixture cause note")
            raise failure
        return rename(src, dst, *args, **kwargs)

    monkeypatch.setattr(os, "replace", replace_leaf)
    monkeypatch.setattr(manager.CapabilityManager, "_converted_commit_with_lease", after_commit)
    monkeypatch.setattr(os, "fsync", fsync)
    watch_converted_replacements(monkeypatch, replace)
    result = run_converted(home)
    assert result["applied"] and result["member"] == "generation"
    assert result["reason"] == ("invalid" if fault == "unprintable-cause" else "interrupted")
    assert calls == ["lease" if fault == "lease" else "fsync"]
    assert set(result["cleanup"].pending) == {case.backup, case.fixture.guard}
    if fault == "unprintable-cause":
        assert "exception text unavailable" in result["diagnostics"]
        assert "fixture cause note" in result["diagnostics"]
    marker = converted_generation(home)
    assert marker["phase"] == ("busy" if fault == "unprintable-cause" else "interrupted")
    assert marker["epoch"] != start["epoch"]


@pytest.mark.parametrize("route", ["inner", "outer"])
def test_generation_converted_unprintable_secondary_recovery(
    generation_converted, monkeypatch, route
):
    case, home = generation_converted
    start = guard_stable(home)

    def fail_recovery(*args, **kwargs):
        raise UnprintableConvertedError()

    if route == "inner":
        refuse_converted_document(case, monkeypatch)
    else:
        refuse_after_converted_registration(monkeypatch)
    monkeypatch.setattr(manager.CapabilityManager, "_restore_converted_state", fail_recovery)
    result = run_converted(home)
    assert not result["applied"] and result["reason"] == "invalid"
    assert result["member"] == ("project_lock" if route == "inner" else "registration")
    assert "recovery failed: exception text unavailable" in result["diagnostics"]
    assert {case.backup, home.active_path, case.fixture.guard} <= set(result["recovery"].pending)
    assert_legacy_rollback_blocked(home, start)


def test_generation_converted_unprintable_cause_before_publication(
    generation_converted, monkeypatch
):
    case, home = generation_converted
    start = guard_stable(home)

    def refuse(owner, *args, **kwargs):
        assert owner._generation_transition.marker == start
        failure = UnprintableConvertedError()
        failure.add_note("fixture cause note")
        raise manager.CapabilityError(
            "fixture prior refusal", reason="invalid", member="prior-state"
        ) from failure

    monkeypatch.setattr(manager.CapabilityManager, "_capture_and_verify_converted_prior", refuse)
    result = run_converted(home)
    assert (result["applied"], result["reason"], result["member"]) == (
        False,
        "invalid",
        "prior-state",
    )
    assert result["diagnostics"] == (
        "fixture prior refusal",
        "exception text unavailable",
        "fixture cause note",
    )
    assert result["recovery"].complete
    assert converted_generation(home) == start and not case.fixture.guard.exists()


@pytest.mark.parametrize("fault", ["fsync-mode", "tree", "journal-bytes"])
def test_generation_converted_late_rollback_mismatch_reports_path(
    generation_converted, monkeypatch, fault
):
    case, home = generation_converted
    start = guard_stable(home)
    restore = manager.CapabilityManager._restore_converted_runtime_registration
    read = manager.CapabilityManager._generation_rollback_read
    fsync = os.fsync
    home_id = home.capability_home.stat()
    lock_mode = home.lock_path.stat().st_mode
    injected = []
    runtime_restored = False
    target = home.active_path if fault == "tree" else home.lock_path

    def restore_runtime(owner, *args, **kwargs):
        nonlocal runtime_restored
        result = restore(owner, *args, **kwargs)
        runtime_restored = True
        if fault == "tree":
            (home.active_path / "fixture-new-entry").write_bytes(b"fixture change")
            injected.append(target)
        return result

    def sync(fd):
        fsync(fd)
        if (
            fault == "fsync-mode"
            and runtime_restored
            and os.path.samestat(os.fstat(fd), home_id)
            and converted_generation(home)["phase"] == "busy"
            and not case.backup.exists()
            and not injected
        ):
            home.lock_path.chmod((lock_mode ^ 0o100) & 0o777)
            injected.append(target)

    def read_rollback(owner, path, **kwargs):
        result = read(owner, path, **kwargs)
        if fault == "journal-bytes" and path == target and kwargs.get("sync"):
            injected.append(path)
            return b"fixture different readback"
        return result

    refuse_after_converted_registration(monkeypatch)
    monkeypatch.setattr(os, "fsync", sync)
    monkeypatch.setattr(manager.CapabilityManager, "_generation_rollback_read", read_rollback)
    monkeypatch.setattr(
        manager.CapabilityManager, "_restore_converted_runtime_registration", restore_runtime
    )
    result = run_converted(home)
    assert injected == [target]
    assert (result["reason"], result["member"]) == ("invalid", "registration")
    assert set(result["recovery"].pending) == {target, case.fixture.guard}
    assert_legacy_rollback_blocked(home, start)


def test_generation_legacy_rollback_passes_no_final_check(legacy_apply, monkeypatch):
    home, apply = legacy_apply
    start = guard_stable(home)
    failure = fail_legacy_candidate_rename(home, monkeypatch)
    seal = home._generation_rollback_finish
    calls = []

    def verify(*args, **kwargs):
        calls.append(kwargs)
        return seal(*args, **kwargs)

    monkeypatch.setattr(home, "_generation_rollback_finish", verify)
    assert_legacy_apply_error(apply, failure)
    assert calls == [{}]
    assert_legacy_rollback_sealed(home, start)


@pytest.mark.parametrize("route", ["inner", "outer"])
def test_generation_unmarked_recovery_note_formats_error_once(
    generation_converted, monkeypatch, route
):
    case, home = generation_converted

    class Note(str):
        def __format__(self, spec):
            return "fixture formatted twice"

    class RecoveryError(OSError):
        def __format__(self, spec):
            return Note("fixture formatted once")

    def fail_recovery(*args, **kwargs):
        raise RecoveryError("fixture recovery")

    if route == "inner":
        refuse_converted_document(case, monkeypatch)
    else:
        refuse_after_converted_registration(monkeypatch)
    monkeypatch.setattr(manager.CapabilityManager, "_restore_converted_state", fail_recovery)
    result = run_converted(home)
    assert "recovery failed: fixture formatted once" in result["diagnostics"]


@pytest.mark.parametrize("generation_origin", [False, True], ids=["member-only", "guard-entry"])
def test_generation_converted_formatting_uses_failure_origin(
    generation_converted, monkeypatch, generation_origin
):
    _, home = generation_converted

    def refuse(*args, **kwargs):
        raise manager.CapabilityError(
            "fixture primary failure", reason="invalid", member="generation"
        ) from UnprintableConvertedError()

    if generation_origin:
        monkeypatch.setattr(manager.CapabilityManager, "_generation_enter", refuse)
        result = run_converted(home)
        assert (result["reason"], result["member"]) == ("invalid", "generation")
        assert "exception text unavailable" in result["diagnostics"]
    else:
        monkeypatch.setattr(manager.CapabilityManager, "_converted_install_and_verify", refuse)
        with pytest.raises(RuntimeError, match="fixture cannot format error"):
            run_converted(home)


@pytest.mark.parametrize("document", [False, True], ids=["publication", "document"])
def test_generation_converted_unprintable_write_keeps_primary_cause(
    generation_converted, monkeypatch, document
):
    case, home = generation_converted
    guard_stable(home)
    failure = UnprintableConvertedError()
    publish = manager.CapabilityManager._converted_publish_candidate
    write = manager._write_converted_file
    caught = []

    def observe(*args, **kwargs):
        with pytest.raises(manager.CapabilityError) as error:
            publish(*args, **kwargs)
        caught.append(error.value.__cause__)
        raise error.value

    def refuse_write(state, path, payload, **kwargs):
        if path == case.paths[-1] and not kwargs.get("restore"):
            raise failure
        return write(state, path, payload, **kwargs)

    def refuse_install(*args, **kwargs):
        raise failure

    monkeypatch.setattr(manager.CapabilityManager, "_converted_publish_candidate", observe)
    if document:
        monkeypatch.setattr(manager, "_write_converted_file", refuse_write)
    else:
        monkeypatch.setattr(
            manager.CapabilityManager, "_converted_install_and_verify", refuse_install
        )
    result = run_converted(home)
    assert (result["reason"], result["member"]) == (
        "invalid",
        "project_lock" if document else "registration",
    )
    assert caught == [failure]
    assert "exception text unavailable" in result["diagnostics"]


@pytest.mark.parametrize("scratch", ["export", "view"])
def test_generation_converted_unprintable_scratch_note_preserves_primary(
    generation_converted, monkeypatch, scratch
):
    _, home = generation_converted
    guard_stable(home)
    rmtree, rmdir = manager._rmtree, Path.rmdir
    pending = []

    class CleanupError(manager.CapabilityError):
        def __str__(self):
            raise RuntimeError("fixture cleanup cannot format error")

    def refuse(path):
        pending.append(path)
        raise CleanupError("fixture cleanup failed", reason="invalid", member="fixture-cleanup")

    def remove_export(path):
        if path.name.startswith("mir-capability-check-"):
            refuse(path)
        return rmtree(path)

    def remove_view(path):
        if path.name.startswith("views-"):
            refuse(path)
        return rmdir(path)

    refuse_after_converted_registration(monkeypatch)
    if scratch == "export":
        monkeypatch.setattr(manager, "_rmtree", remove_export)
    else:
        monkeypatch.setattr(Path, "rmdir", remove_view)
    result = run_converted(home)
    assert (result["reason"], result["member"]) == ("invalid", "registration")
    assert pending and tuple(pending) == result["recovery"].pending


@pytest.mark.parametrize("pending_kind", ["report", "runtime"])
def test_generation_converted_pending_alone_declines_rollback_seal(
    generation_converted, monkeypatch, pending_kind
):
    case, home = generation_converted
    start = guard_stable(home)
    restore_state = manager.CapabilityManager._restore_converted_state
    restore_runtime = manager.CapabilityManager._restore_converted_runtime_registration
    pending = Path("fixture-pending")

    def restore_files(owner, state):
        report = restore_state(owner, state)
        assert report.complete and not report.pending
        return report._replace(pending=(pending,)) if pending_kind == "report" else report

    def restore_registration(owner, *args, **kwargs):
        report = restore_runtime(owner, *args, **kwargs)
        assert report.complete and not report.pending
        return report._replace(pending=(pending,)) if pending_kind == "runtime" else report

    refuse_after_converted_registration(monkeypatch)
    monkeypatch.setattr(manager.CapabilityManager, "_restore_converted_state", restore_files)
    monkeypatch.setattr(
        manager.CapabilityManager, "_restore_converted_runtime_registration", restore_registration
    )
    result = run_converted(home)
    assert set(result["recovery"].pending) == {pending, case.fixture.guard}
    assert_legacy_rollback_blocked(home, start)


@pytest.mark.parametrize("late_key", ["files", "parents"])
def test_generation_converted_sole_late_journal_key_declines_rollback_seal(
    generation_converted, monkeypatch, late_key
):
    case, home = generation_converted
    start = guard_stable(home)
    capture = manager.CapabilityManager._capture_converted_state
    restore = manager.CapabilityManager._restore_converted_state
    write = manager._write_converted_file
    agent = home.project_root / ".claude/agents/fixture-0.md"
    baseline = {}

    def capture_early(owner, paths, **kwargs):
        if not kwargs.get("read"):
            return capture(owner, paths, **kwargs)
        state = capture(
            owner,
            (*paths, *home.config.agents, *home.config.commands, "config/capability-sources.json"),
            **kwargs,
        )
        if late_key == "files":
            del state.files[agent]
        else:
            del state.parents[agent.parent]
        baseline.update(files=set(state.files), parents=set(state.parents))
        return state

    def refuse_write(state, path, payload, **kwargs):
        if path == agent and not kwargs.get("restore"):
            raise OSError("fixture failure after journal union")
        return write(state, path, payload, **kwargs)

    def restore_files(owner, state):
        assert not state.derivatives_attempted
        assert state.files.keys() - baseline["files"] == ({agent} if late_key == "files" else set())
        assert state.parents.keys() - baseline["parents"] == (
            {agent.parent} if late_key == "parents" else set()
        )
        return restore(owner, state)

    monkeypatch.setattr(manager.CapabilityManager, "_capture_converted_state", capture_early)
    monkeypatch.setattr(manager.CapabilityManager, "_restore_converted_state", restore_files)
    monkeypatch.setattr(manager, "_write_converted_file", refuse_write)
    result = run_converted(home)
    assert result["member"] == "managed"
    assert "fixture failure after journal union" in result["diagnostics"]
    assert result["recovery"].pending == (case.fixture.guard,)
    assert_legacy_rollback_blocked(home, start)


def test_generation_converted_rollback_reads_begin_snapshot(generation_converted, monkeypatch):
    _, home = generation_converted
    start = guard_stable(home)
    restore = manager.CapabilityManager._restore_converted_state
    seen = []

    def change_current_snapshot(owner, state):
        report = restore(owner, state)
        assert report.complete and not report.pending
        _, mode = state.files[home.lock_path]
        state.files[home.lock_path] = b"fixture current journal snapshot", mode
        seen.append(home.lock_path)
        return report

    refuse_after_converted_registration(monkeypatch)
    monkeypatch.setattr(
        manager.CapabilityManager, "_restore_converted_state", change_current_snapshot
    )
    result = run_converted(home)
    assert seen == [home.lock_path]
    assert result["member"] == "registration" and result["recovery"].complete
    assert_legacy_rollback_sealed(home, start)
