"""Fixture-only evidence for historical schema-3 consumer rows."""

import json
import os
import shutil
import traceback
from pathlib import Path
from types import SimpleNamespace

import pytest
from test_capability_generation import legacy_apply as legacy_apply
from test_capability_host_approval import (
    ACTIVE,
    CORE,
    PEER,
    REMOTE,
    captured_enrollment,
    lagging_row,
    planning_inputs,
    provider,
)
from test_capability_host_approval import converted_guard as converted_guard
from test_capability_host_approval import converted_plan as converted_plan
from test_capability_host_approval import prior_checkpoint as prior_checkpoint

from mir.core.capabilities import manager as module

PEER_BINDING = "b" * 64
POSIX = pytest.mark.skipif(os.name != "posix", reason="detached reads require POSIX keys")


@pytest.fixture
def published(tmp_path):
    project = tmp_path / "fixture-project"
    provider(project)
    home = module.CapabilityManager(
        project,
        capability_home=tmp_path / "fixture-provider",
        user_home=tmp_path / "fixture-user",
        account_home=tmp_path / "fixture-account",
        codex_home=tmp_path / "fixture-codex",
        which=lambda _: None,
    )
    shutil.copytree(project / "plugins", home.active_path / "plugins")
    hashes = {CORE: module._tree_digest(home.active_path / "plugins" / CORE)}
    caller = module._consumer_key(home.project_root)
    row = dict(commit=ACTIVE, profile="code_app", plugins=hashes, binding="a" * 64)
    registry = dict(schema_version=3, active_commit=ACTIVE, active_plugins=hashes)
    registry["consumers"] = {caller: row}
    receipt = dict(
        schema_version=2, commit=ACTIVE, plugins=hashes, materialized_plugins=dict(hashes)
    )
    lock = json.loads(captured_enrollment(home.config, row, binding=row["binding"]))
    module._atomic_write_json(home.lock_path, lock)
    return with_peer(home, registry, receipt, {caller: row["binding"]}, lock, tmp_path)


def with_peer(home, registry, receipt, bindings, lock, tmp_path):
    caller = module._consumer_key(home.project_root)
    peer_lock = tmp_path / "fixture-peer" / ".mir" / "capability-lock.json"
    peer = module._consumer_key(peer_lock.parents[1])
    module._atomic_write_json(peer_lock, dict(lock, consumer_binding=PEER_BINDING))
    registry["consumers"][peer] = dict(registry["consumers"][caller], binding=PEER_BINDING)
    return home, registry, receipt, bindings | {peer: PEER_BINDING}, peer, peer_lock


def read_union(published):
    home, registry, receipt, bindings, _, _ = published
    module._atomic_write_json(home.registry_path, registry)
    module._atomic_write_json(home.active_receipt_path, receipt)
    module._atomic_write_json(
        home.consumer_bindings_path, {"schema_version": 1, "consumers": bindings}
    )
    return home._schema2_active_union(
        home._load_registry(),
        module._read_json(home.active_receipt_path),
        receipt["materialized_plugins"],
    )


def test_unmarked_registry_preserves_names_union_and_live_refusals(published, monkeypatch):
    home, registry, receipt, bindings, peer, peer_lock = published
    read_json = module._read_json
    reads = []

    def observe(path, **kwargs):
        if path == peer_lock:
            reads.append(path)
        return read_json(path, **kwargs)

    monkeypatch.setattr(module, "_read_json", observe)
    assert home._registered_plugin_names(registry["consumers"], bindings) == {"mir-core"}
    assert read_union(published) == receipt["plugins"]
    assert reads == []
    registry["schema_version"] = 2
    assert read_union(published) == receipt["plugins"]
    assert reads == [peer_lock]
    registry["consumers"][peer]["plugins"] = {"mir-core": "a" * 64}
    assert read_union(published) is None
    assert reads == [peer_lock]


@POSIX
def test_detached_schema3_history_contributes_verified_inventory_names(published, tmp_path):
    _, registry, receipt, _, peer, _ = published
    package = tmp_path / "fixture-history"
    module._atomic_write_bytes(package / "fixture.txt", b"Verified fixture inventory.\n")
    digest = module._tree_digest(package)
    row = registry["consumers"][peer]
    row.update(
        detached=True,
        commit="b" * 40,
        profile="fixture-retired-profile",
        plugins={"fixture-history": "c" * 64, "fixture-retired": "d" * 64},
    )
    receipt["materialized_plugins"]["fixture-history"] = digest
    expected = dict(receipt["plugins"], **{"fixture-history": digest})
    receipt["plugins"] = registry["active_plugins"] = expected
    assert read_union(published) == expected

    # The receipt and active registry cannot replace the trusted inventory digest.
    receipt["plugins"] = registry["active_plugins"] = expected | {"fixture-history": "c" * 64}
    assert read_union(published) is None
    receipt["plugins"] = registry["active_plugins"] = {
        name: value for name, value in expected.items() if name != "fixture-history"
    }
    assert read_union(published) is None


@pytest.fixture(
    params=[
        ("marker", False, "registry"),
        ("marker", None, "registry"),
        ("marker", 0, "registry"),
        ("marker", 1, "registry"),
        ("marker", "true", "registry"),
        ("marker", {"value": True}, "registry"),
        ("marker", [True], "registry"),
        ("ledger", "e" * 64, "bindings"),
        ("ledger", None, "bindings"),
        ("ledger", "not-a-binding", "bindings"),
        ("key", "relative/fixture-peer", "registry"),
        ("key", "traversal", "registry"),
        pytest.param(("key", "double-slash", "registry"), marks=POSIX),
        ("commit", "not-a-commit", "registry"),
        ("profile", [], "registry"),
        ("plugins", {"fixture-retired": "bad-digest"}, "registry"),
    ],
)
def invalid_history(published, tmp_path, request):
    fault, value, member = request.param
    _, registry, _, bindings, peer, peer_lock = published
    rows = registry["consumers"]
    row = rows[peer]
    row["detached"] = True
    if fault == "marker":
        row["detached"] = value
    elif fault == "ledger":
        if value is None:
            del bindings[peer]
        else:
            bindings[peer] = value
            if value == "not-a-binding":
                row["binding"] = value
    elif fault == "key":
        if value == "traversal":
            value = str(tmp_path / ".." / "fixture-peer")
        elif value == "double-slash":
            value = "/" + str(peer_lock.parents[1] / "missing")
        rows[value] = rows.pop(peer)
        bindings[value] = bindings.pop(peer)
    else:
        row[fault] = value
    return published, member


def test_detached_reader_rejects_invalid_history(invalid_history):
    published, _ = invalid_history
    assert read_union(published) is None


def test_detached_names_report_typed_invalid_history(invalid_history):
    published, member = invalid_history
    home, registry, receipt, bindings, _, _ = published
    with pytest.raises(module.CapabilityError) as caught:
        home._registered_plugin_names(
            registry["consumers"], bindings, inventory=receipt["materialized_plugins"]
        )
    assert (caught.value.reason, caught.value.member) == ("invalid", member)


def test_detached_schema2_union_still_requires_live_peer_lock(published):
    _, registry, receipt, _, peer, peer_lock = published
    registry["schema_version"] = 2
    registry["consumers"][peer]["detached"] = False
    assert read_union(published) == receipt["plugins"]
    peer_lock.unlink()
    assert read_union(published) is None


@pytest.mark.parametrize("marker", [False, True])
def test_schema3_names_refuse_marker_without_inventory(published, marker):
    home, registry, _, bindings, peer, _ = published
    registry["consumers"][peer]["detached"] = marker
    with pytest.raises(module.CapabilityError) as caught:
        home._registered_plugin_names(registry["consumers"], bindings)
    assert (caught.value.reason, caught.value.member) == ("invalid", "registry")


@pytest.mark.parametrize("schema", [1, 2])
def test_legacy_apply_removes_reserved_marker_on_migration(legacy_apply, tmp_path, schema):
    home, apply = legacy_apply
    assert apply()["status"] == "restart-required"
    registry = home._load_registry()
    receipt = module._read_json(home.active_receipt_path)
    published = with_peer(
        home,
        registry,
        receipt,
        home._load_consumer_bindings(),
        module._read_json(home.lock_path),
        tmp_path,
    )
    _, _, _, _, peer, _ = published
    registry["schema_version"] = schema
    row = registry["consumers"][peer]
    row.update(detached=False, fixture_note="keep")
    if schema == 2:
        assert read_union(published) == receipt["plugins"]
    else:
        assert read_union(published) is None
    assert apply()["status"] == "restart-required"
    migrated = home._load_registry()
    assert migrated["schema_version"] == 3
    assert migrated["consumers"][peer] == {
        key: value for key, value in row.items() if key != "detached"
    }
    actual_receipt = module._read_json(home.active_receipt_path)
    assert (
        home._schema2_active_union(migrated, actual_receipt, actual_receipt["materialized_plugins"])
        == receipt["plugins"]
    )


@POSIX
@pytest.mark.parametrize("schema", [1, 2])
def test_converted_plan_removes_reserved_marker_on_migration(converted_plan, schema):
    work, home, candidate = converted_plan
    inputs = planning_inputs(work, schema=schema)
    peer = str(work.root / "fixture-peer")
    hashes = {CORE: "a" * 64, PEER: "d" * 64}
    row = lagging_row(inputs, peer, {PEER: hashes[PEER]}, commit=REMOTE)
    row.update(profile="code_app", detached=False, fixture_note="keep")
    lock = captured_enrollment(candidate, row, binding=row["binding"])
    for field in ("project_locks", "verified_project_paths", "verified_active_trees"):
        inputs[field][peer] = lock
    plan = home._converted_registration_plan(
        candidate, REMOTE, "code_app", [CORE], hashes, **inputs
    )
    assert row["detached"] is False
    migrated = json.loads(plan.registry)
    assert migrated["schema_version"] == 3
    assert migrated["consumers"][peer] == {
        key: value for key, value in row.items() if key != "detached"
    }
    receipt = dict(schema_version=2, commit=REMOTE, plugins=hashes)
    pending = module.copy(home)
    pending.config = candidate
    assert (
        pending._schema2_active_union(migrated, receipt, hashes, bindings=json.loads(plan.bindings))
        == hashes
    )


@POSIX
@pytest.mark.parametrize("marker", [False, True])
def test_converted_plan_refuses_marked_lagging_peer(converted_plan, marker):
    work, home, candidate = converted_plan
    inputs = planning_inputs(work, schema=3)
    inputs["registry"]["active_commit"] = ACTIVE
    peer = str(work.root / "fixture-peer")
    lagging_row(inputs, peer, {PEER: "old digest"})
    hashes = {CORE: "a" * 64, PEER: "d" * 64}
    args = (candidate, REMOTE, "code_app", [CORE], hashes)
    assert set(home._converted_registration_plan(*args, **inputs).registration_union) == set(hashes)
    inputs["registry"]["consumers"][peer]["detached"] = marker
    with pytest.raises(module.CapabilityError) as caught:
        home._converted_registration_plan(*args, **inputs)
    assert (caught.value.reason, caught.value.member) == ("invalid", "registry")


@POSIX
@pytest.mark.parametrize("marker", [False, True])
def test_converted_prior_refuses_marked_lagging_peer(prior_checkpoint, marker):
    state = prior_checkpoint
    prior = state.capture()
    peer = str(state.work.root / "fixture-peer")
    row = lagging_row(prior, peer, {CORE: "0" * 64})
    assert dict(state.verify(prior).plugins) == {CORE: prior["materialized_plugins"][CORE]}
    row["detached"] = marker
    with pytest.raises(module.CapabilityError) as caught:
        state.verify(prior)
    assert (caught.value.reason, caught.value.member) == ("invalid", "registry")


@pytest.mark.parametrize("marker", [False, True])
def test_old_source_preflight_refuses_marked_schema3_registry(published, marker):
    home, registry, receipt, bindings, peer, _ = published
    assert home.config.source_schema_version < 3
    assert read_union(published) == receipt["plugins"]
    args = (receipt["commit"], [CORE], receipt["plugins"], bindings, None)
    assert home._assert_global_version(*args) == registry
    registry["consumers"][peer]["detached"] = marker
    module._atomic_write_json(home.registry_path, registry)
    with pytest.raises(module.CapabilityError) as caught:
        home._assert_global_version(*args)
    assert (caught.value.reason, caught.value.member) == ("invalid", "registry")


def test_schema2_names_ignore_marker_even_with_inventory(published):
    home, registry, receipt, bindings, peer, _ = published
    registry["consumers"][peer]["detached"] = False
    assert home._registered_plugin_names(
        registry["consumers"], bindings, schema=2, inventory=receipt["materialized_plugins"]
    ) == {"mir-core"}


def detached_names(published, root):
    home, registry, receipt, bindings, peer, _ = published
    row = dict(registry["consumers"][peer], detached=True)
    return home._registered_plugin_names(
        {os.fspath(root): row},
        {os.fspath(root): bindings[peer]},
        inventory=receipt["materialized_plugins"],
    )


def assert_detached_root_refused(published, root):
    with pytest.raises(module.CapabilityError) as caught:
        detached_names(published, root)
    assert (caught.value.reason, caught.value.member) == ("invalid", "registry")
    assert caught.value.__cause__ is None
    assert str(root) not in "".join(traceback.format_exception(caught.value))


@POSIX
def test_detached_key_requires_platform_normcase(published, monkeypatch):
    _, _, _, _, _, peer_lock = published
    p = peer_lock.parents[1]
    original = os.path.normcase

    def normcase(path):
        return original(path).replace("Fixture-Peer", "fixture-peer")

    monkeypatch.setattr(os.path, "normcase", normcase)
    assert detached_names(published, p) == {"mir-core"}
    assert_detached_root_refused(published, p.with_name("Fixture-Peer"))


@POSIX
def test_detached_key_refuses_caller_root_equality(published):
    home, _, _, _, _, _ = published
    assert_detached_root_refused(published, home.project_root)


@POSIX
def test_detached_key_refuses_caller_root_overlap_by_path_parts(published):
    home, _, _, _, _, _ = published
    assert_detached_root_refused(published, home.lock_path.parent / "missing")
    assert_detached_root_refused(published, home.project_root.parent)
    sibling = home.project_root.with_name(home.project_root.name + "-sibling")
    assert detached_names(published, sibling) == {CORE}


@POSIX
@pytest.mark.parametrize(
    "anchor", ["_capability_home_anchor", "_codex_home_anchor", "user_home", "_host_state_root"]
)
def test_detached_key_refuses_protected_anchor_overlap(published, tmp_path, monkeypatch, anchor):
    home, _, _, _, _, _ = published
    configured = tmp_path / "fixture-parent" / "Fixture-Anchor"
    monkeypatch.setattr(home, anchor, configured)
    protected = configured / ".claude" if anchor == "user_home" else configured
    original = os.path.normcase
    monkeypatch.setattr(os.path, "normcase", lambda path: original(path).lower())
    for key in (protected, protected / "missing", protected.parent):
        assert_detached_root_refused(published, str(key).lower())


@POSIX
def test_detached_names_only_use_lexical_paths(published, monkeypatch):
    _, _, _, _, _, peer_lock = published
    candidate = peer_lock.parents[1] / "missing"

    def unexpected(*args, **kwargs):
        raise AssertionError("detached reader touched the filesystem")

    with monkeypatch.context() as patch:
        for name in ("open", "stat", "lstat", "fstat", "close"):
            patch.setattr(os, name, unexpected)
        for name in ("open", "resolve"):
            patch.setattr(Path, name, unexpected)
        assert detached_names(published, candidate) == {CORE}


def test_detached_schema3_refuses_windows_keys(published, monkeypatch):
    _, _, _, _, peer, _ = published
    monkeypatch.setattr(module, "os", SimpleNamespace(name="nt", path=os.path))
    assert_detached_root_refused(published, peer)


@POSIX
@pytest.mark.parametrize("absent", [True, False], ids=["absent", "unreadable"])
def test_detached_schema3_never_opens_peer_lock(published, monkeypatch, absent):
    _, registry, receipt, _, peer, peer_lock = published
    registry["consumers"][peer].update(detached=True, profile="fixture-retired-profile")
    if absent:
        peer_lock.unlink()
        peer_lock.parent.rmdir()
        peer_lock.parent.parent.rmdir()
    else:
        peer_lock.chmod(0)
    path_open, os_open = Path.open, os.open

    def observe_path(path, *args, **kwargs):
        assert path != peer_lock
        return path_open(path, *args, **kwargs)

    def observe_fd(path, *args, **kwargs):
        assert os.fspath(path) not in {str(peer_lock), peer_lock.name}
        return os_open(path, *args, **kwargs)

    monkeypatch.setattr(Path, "open", observe_path)
    monkeypatch.setattr(os, "open", observe_fd)
    assert read_union(published) == receipt["plugins"]
