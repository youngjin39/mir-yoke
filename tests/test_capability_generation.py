"""Fixture-only coverage for the closed generation v1 records."""

import errno
import hashlib
import json
import os
from contextlib import contextmanager

import pytest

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
