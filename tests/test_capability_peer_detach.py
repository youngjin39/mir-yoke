"""Fixture-only evidence for historical schema-3 consumer rows."""

import json
import os
import shutil
import traceback
from pathlib import Path
from types import SimpleNamespace

import pytest
from support_capability_generation import legacy_apply as legacy_apply
from support_host_approval import (
    ACTIVE,
    CORE,
    PEER,
    REMOTE,
    captured_enrollment,
    lagging_row,
    planning_inputs,
    provider,
)
from support_host_approval import converted_guard as converted_guard
from support_host_approval import converted_plan as converted_plan
from support_host_approval import guarded_prior as guarded_prior
from support_host_approval import legacy_prior as legacy_prior
from support_host_approval import prior_checkpoint as prior_checkpoint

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


@POSIX
@pytest.mark.parametrize("marker", [False, True])
def test_old_source_preflight_refuses_marked_schema3_registry(published, marker):
    home, registry, receipt, bindings, peer, _ = published
    assert home.config.source_schema_version < 3
    assert read_union(published) == receipt["plugins"]
    args = (receipt["commit"], [CORE], receipt["plugins"], bindings, None)
    assert home._assert_global_version(*args) == registry
    registry["consumers"][peer]["detached"] = marker
    module._atomic_write_json(home.registry_path, registry)
    if marker:
        # A bound, well-formed marker passes; the legacy union verifies the peer later.
        assert home._assert_global_version(*args) == registry
        return
    with pytest.raises(module.CapabilityError) as caught:
        home._assert_global_version(*args)
    assert (caught.value.reason, caught.value.member) == ("invalid", "registry")


@POSIX
@pytest.mark.parametrize("layout", ["returned", "absent", "lagging", "none"])
def test_old_source_apply_on_detached_schema3_registry_keeps_base_outcome(
    direct_legacy_apply, monkeypatch, layout
):
    from dataclasses import replace

    fixture = direct_legacy_apply
    home = fixture.home
    monkeypatch.setattr(home, "config", replace(home.config, source_schema_version=2))
    registry = home._load_registry()
    assert registry["schema_version"] == 3
    row = registry["consumers"][fixture.peer]
    if layout != "none":
        row["detached"] = True
    if layout == "lagging":
        row["commit"] = "b" * 40
    module._atomic_write_json(home.registry_path, registry)
    if layout == "absent":
        fixture.peer_lock.unlink()
    before, active = direct_documents(home), module._directory_identity(home.active_path)
    if layout in ("absent", "lagging"):
        refusal = "rollback was complete: global consumer registry entry is invalid"
        with pytest.raises(module.CapabilityError, match=refusal):
            fixture.apply()
        assert direct_documents(home) == before
        assert module._directory_identity(home.active_path) == active
        return
    result = fixture.apply()
    assert result == {"status": "restart-required", "account_pointer": result["account_pointer"]}
    assert module._read_json(home.registry_path)["schema_version"] == 2
    assert b'"detached"' not in home.registry_path.read_bytes()


@POSIX
@pytest.mark.parametrize(
    ("marker", "member"),
    [(False, "registry"), ("true", "registry"), (None, "bindings")],
    ids=["false", "string", "unbound"],
)
def test_old_source_preflight_refuses_unbound_or_malformed_marker(published, marker, member):
    home, registry, receipt, bindings, peer, _ = published
    registry["consumers"][peer]["detached"] = True if marker is None else marker
    module._atomic_write_json(home.registry_path, registry)
    if marker is None:
        # The row keeps its binding; the ledger no longer holds one for it.
        bindings = {key: value for key, value in bindings.items() if key != peer}
    with pytest.raises(module.CapabilityError) as caught:
        home._assert_global_version(receipt["commit"], [CORE], receipt["plugins"], bindings, None)
    assert (caught.value.reason, caught.value.member) == ("invalid", member)


@POSIX
def test_old_source_schema2_reserved_marker_bytes_unchanged(direct_legacy_apply, monkeypatch):
    from dataclasses import replace

    fixture = direct_legacy_apply
    home = fixture.home
    monkeypatch.setattr(home, "config", replace(home.config, source_schema_version=2))
    registry = mark_rows(home, home._load_registry(), fixture.peer, schema=2)

    assert fixture.apply()["status"] == "restart-required"
    written = module._read_json(home.registry_path)
    assert written["schema_version"] == 2
    assert written["consumers"][fixture.peer] == registry["consumers"][fixture.peer]


@POSIX
def test_old_source_preflight_checks_every_marked_schema3_row(published):
    home, registry, receipt, bindings, peer, _ = published
    second = peer + "-second"
    registry["consumers"][second] = dict(registry["consumers"][peer])
    bindings = bindings | {second: bindings[peer]}
    args = (receipt["commit"], [CORE], receipt["plugins"], bindings, None)
    both = mark_rows(home, registry, peer, second)
    assert home._assert_global_version(*args) == both
    for good, bad in ((peer, second), (second, peer)):
        rows = mark_rows(home, registry, good)
        rows["consumers"][bad]["detached"] = "true"
        module._atomic_write_json(home.registry_path, rows)
        with pytest.raises(module.CapabilityError) as caught:
            home._assert_global_version(*args)
        assert (caught.value.reason, caught.value.member) == ("invalid", "registry")


@POSIX
def test_old_source_preflight_ignores_reserved_marker_in_schema2_registry(published):
    home, registry, receipt, bindings, peer, _ = published
    rows = mark_rows(home, registry, schema=2)
    rows["consumers"][peer]["detached"] = "true"
    module._atomic_write_json(home.registry_path, rows)
    args = (receipt["commit"], [CORE], receipt["plugins"], bindings, None)
    assert home._assert_global_version(*args) == rows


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


@pytest.fixture
def converted_prior_with_peers(prior_checkpoint):
    state = prior_checkpoint
    prior = state.capture()
    peer = str(state.work.root / "fixture-active-peer")
    stale = str(state.work.root / "fixture-lagging-peer")
    hashes = prior["materialized_plugins"]
    row = lagging_row(prior, peer, {PEER: hashes[PEER]}, commit=ACTIVE)
    row["profile"] = "code_app"
    lagging_row(prior, stale, {CORE: "fixture-historical-digest"}, binding="c" * 64)
    config = module.load_capability_config(
        state.manager.active_path / "config/capability-sources.json",
        text=prior["active_config"].decode(),
    )
    lock = captured_enrollment(config, row, binding=row["binding"])
    for field in ("project_locks", "verified_project_paths", "verified_active_trees"):
        prior[field][peer] = lock
    expected = {name: hashes[name] for name in (CORE, PEER)}
    prior["registry"]["active_plugins"] = expected
    prior["receipt"] = json.dumps(dict(json.loads(prior["receipt"]), plugins=expected)).encode()
    prior["runtime_registration"] = dict.fromkeys(
        prior["runtime_registration"],
        ("mir-yoke", str(state.manager.active_path), tuple(sorted(expected))),
    )
    return state, prior, peer, stale


def prior_without_peer_capture(prior, peer):
    return prior | {
        field: {key: value for key, value in prior[field].items() if key != peer}
        for field in ("project_locks", "verified_project_paths", "verified_active_trees")
    }


def verify_with_peer(state, prior, observe_peer, *, observe=None, derive=None):
    if observe is None:

        def observe(config, *, legacy):
            assert not legacy
            return prior["runtime_registration"]

    if derive is None:

        def derive(operation, receipt, *, current_records):
            return prior["materialized_plugins"], {}

    with state.manager._converted_apply_guard():
        return state.manager._verify_converted_prior(
            prior, client=state.client, observe=observe, derive=derive, observe_peer=observe_peer
        )


def observe_unexpected_peer(peer):
    pytest.fail(f"classified peer before proving prior state: {Path(peer).name}")


def test_intact_converted_prior_preserves_result_and_refusals(converted_prior_with_peers):
    state, prior, peer, _ = converted_prior_with_peers
    base = state.verify(prior)
    assert base.approval_id == state.approval_id
    assert base.plugins == tuple(sorted(prior["registry"]["active_plugins"].items()))
    assert base.registration == tuple(sorted(prior["runtime_registration"].items()))
    prior["project_locks"][peer] = prior["verified_project_paths"][peer] = b"{}"
    with pytest.raises(module.CapabilityError) as caught:
        state.verify(prior)
    assert (caught.value.reason, caught.value.member) == ("invalid", "project-lock")


def test_detached_converted_prior_intact_observation_matches_strict_proof(
    converted_prior_with_peers,
):
    state, prior, peer, _ = converted_prior_with_peers
    base = state.verify(prior)
    state.calls.clear()
    lock = json.loads(prior["project_locks"][peer])
    lock["source"]["ref"] = "fixture-project-ref"

    def observe_peer(key):
        assert key == peer
        assert len(state.calls) == 1
        return module._ConvertedPeerObservation(lock)

    assert verify_with_peer(state, prior_without_peer_capture(prior, peer), observe_peer) == base


@POSIX
@pytest.mark.parametrize("fault", ["persisted", "missing", "drift", "schema", "source-url"])
def test_detached_converted_prior_preserves_exact_shared_union(
    converted_prior_with_peers, monkeypatch, fault
):
    state, prior, peer, _ = converted_prior_with_peers
    base = state.verify(prior)
    state.calls.clear()
    lock = json.loads(prior["project_locks"][peer])
    prior = prior_without_peer_capture(prior, peer)
    row = prior["registry"]["consumers"][peer]
    if fault == "persisted":
        row.update(detached=True, profile="fixture-retired-profile")
        row["plugins"] = {PEER: "d" * 64, "fixture-retired": "e" * 64}
    elif fault == "drift":
        lock["profile"] = "fixture-drift"
    elif fault == "schema":
        lock["schema_version"] = 3
        match_fields = module.CapabilityManager._consumer_lock_fields_match

        def require_supported_schema(self, candidate, *args):
            assert candidate["schema_version"] in (1, 2)
            return match_fields(self, candidate, *args)

        monkeypatch.setattr(
            module.CapabilityManager, "_consumer_lock_fields_match", require_supported_schema
        )
    elif fault == "source-url":
        lock["source"]["url"] = "https://example.invalid/fixture-other.git"

    def observe_peer(key):
        assert key == peer and fault != "persisted"
        assert len(state.calls) == 1
        return module._ConvertedPeerObservation(None if fault == "missing" else lock)

    detached = verify_with_peer(state, prior, observe_peer)
    assert detached.detached_peers == (peer,)
    assert detached._replace(detached_peers=()) == base
    assert ("detached" in row) is (fault == "persisted")


@pytest.mark.parametrize(
    ("fault", "pair"),
    [
        ("config", ("mismatch", "active-config")),
        ("receipt-union", ("mismatch", "registry")),
        ("active-registration", ("mismatch", "registry")),
        ("active-row-pin", ("mismatch", "registry")),
        ("ledger", ("invalid", "bindings")),
        ("lagging-ledger", ("invalid", "bindings")),
        ("lagging-row-shape", ("invalid", "registry")),
        ("marker", ("invalid", "registry")),
        ("runtime", ("mismatch", "runtime-registration")),
        ("approval", ("missing", "fixture-approval")),
        ("materialization", ("mismatch", "materialized-plugins")),
        ("shared-read", ("invalid", "prior-state")),
    ],
)
def test_detached_converted_prior_rejects_shared_corruption_before_classification(
    converted_prior_with_peers, fault, pair
):
    state, prior, peer, stale = converted_prior_with_peers
    prior = prior_without_peer_capture(prior, peer)
    shared_error = module.CapabilityError("fixture shared read", reason=pair[0], member=pair[1])
    if fault == "config":
        prior["active_config"] += b" "
    elif fault == "receipt-union":
        prior["receipt"] = json.dumps(dict(json.loads(prior["receipt"]), plugins={})).encode()
    elif fault == "active-registration":
        prior["registry"]["active_plugins"] = {}
    elif fault == "active-row-pin":
        prior["registry"]["consumers"][peer]["plugins"] = {PEER: "0" * 64}
    elif fault == "ledger":
        prior["bindings"][peer] = "0" * 64
    elif fault == "lagging-ledger":
        prior["bindings"][stale] = "0" * 64
    elif fault == "lagging-row-shape":
        prior["registry"]["consumers"][stale]["profile"] = None
    elif fault == "marker":
        prior["registry"]["consumers"][peer]["detached"] = False
    elif fault == "runtime":
        prior["runtime_registration"].pop("claude-code")
    elif fault == "approval":

        def refuse(*args):
            from mir.core.capabilities.host_approval_client import HostApprovalRefusal

            raise HostApprovalRefusal(*pair)

        state.client.active = refuse

    def derive(operation, receipt, *, current_records):
        if fault == "shared-read":
            raise shared_error
        hashes = prior["materialized_plugins"]
        return (hashes | {PEER: "0" * 64} if fault == "materialization" else hashes), {}

    with pytest.raises(module.CapabilityError) as caught:
        verify_with_peer(state, prior, observe_unexpected_peer, derive=derive)
    assert (caught.value.reason, caught.value.member) == pair
    if fault == "shared-read":
        assert caught.value is shared_error


@pytest.mark.parametrize("fault", ["missing", "provenance", "native", "marked"])
def test_detached_converted_prior_keeps_strict_caller_enrollment(converted_prior_with_peers, fault):
    state, prior, peer, _ = converted_prior_with_peers
    prior = prior_without_peer_capture(prior, peer)
    current = str(state.work.project)
    lock = json.loads(prior["project_locks"][current])
    if fault == "provenance":
        lock["source"]["url"] = "https://example.invalid/fixture-other.git"
    elif fault == "native":
        lock["native_artifacts"] = {"fixture-bin": []}
    elif fault == "marked":
        prior["registry"]["consumers"][current]["detached"] = True
    data = None if fault == "missing" else json.dumps(lock).encode()
    prior["project_locks"][current] = prior["verified_project_paths"][current] = data
    with pytest.raises(module.CapabilityError) as caught:
        verify_with_peer(state, prior, observe_unexpected_peer)
    assert (caught.value.reason, caught.value.member) == (
        "invalid",
        "registry" if fault == "marked" else "project-lock",
    )


@pytest.mark.parametrize("schema", [1, 2])
def test_detached_schema12_converted_migration_still_refuses_peer_fault(
    legacy_prior, guarded_prior, monkeypatch, schema
):
    from support_host_approval import installed_prior_runtime_inputs

    state, install, _ = guarded_prior
    prior = legacy_prior(schema)
    manager = state.manager
    current = str(state.work.project)
    peer = state.work.root / "fixture-legacy-peer"
    peer.mkdir()
    rows = prior["registry"]["consumers"]
    rows[str(peer)] = dict(rows[current])
    verify = manager._verify_converted_prior
    for field in ("project_locks", "verified_project_paths", "verified_active_trees"):
        prior[field][str(peer)] = prior[field][current]
    with manager._converted_apply_guard():
        intact = verify(prior, client=state.client, observe_peer=observe_unexpected_peer)
    assert intact.plugins == tuple(sorted(json.loads(prior["receipt"])["plugins"].items()))
    install(prior)
    inputs = installed_prior_runtime_inputs(state, prior)
    calls = []

    def inject_observer(*args, **kwargs):
        calls.append(True)
        return verify(*args, **kwargs, observe_peer=observe_unexpected_peer)

    def reach_migration(*args, **kwargs):
        pytest.fail("migration proceeded with a missing peer lock")

    monkeypatch.setattr(manager, "_verify_converted_prior", inject_observer)
    with manager._converted_apply_guard() as lease, pytest.raises(module.CapabilityError) as caught:
        manager._capture_and_verify_converted_prior(
            prior, client=state.client, inputs=inputs, lease=lease, continuation=reach_migration
        )
    assert (caught.value.reason, caught.value.member) == ("invalid", "project-lock")
    assert calls == [True]


def test_detached_converted_prior_omitted_capture_cannot_create_detachment(
    converted_prior_with_peers,
):
    state, prior, peer, _ = converted_prior_with_peers
    prior = prior_without_peer_capture(prior, peer)
    with pytest.raises(module.CapabilityError) as caught:
        state.verify(prior)
    assert (caught.value.reason, caught.value.member) == ("invalid", "project-lock")
    for invalid in (None, {"lock": None}, module._ConvertedPeerObservation([])):
        with pytest.raises(module.CapabilityError) as caught:
            verify_with_peer(state, prior, lambda key, invalid=invalid: invalid)
        assert (caught.value.reason, caught.value.member) == ("invalid", "project-lock")


def test_legacy_prior_with_schema3_registry_requires_peer_capture(legacy_prior, prior_checkpoint):
    state = prior_checkpoint
    prior = legacy_prior(registry_schema=3)
    current = str(state.work.project)
    peer = str(state.work.root / "fixture-legacy-peer")
    row = prior["registry"]["consumers"][current]
    prior["registry"]["consumers"][peer] = dict(row)
    prior["bindings"][peer] = row["binding"]
    for field in ("project_locks", "verified_project_paths", "verified_active_trees"):
        prior[field][peer] = prior[field][current]
    with state.manager._converted_apply_guard():
        intact = state.manager._verify_converted_prior(
            prior, client=state.client, observe_peer=observe_unexpected_peer
        )
        assert intact.detached_peers == ()
        with pytest.raises(module.CapabilityError) as caught:
            state.manager._verify_converted_prior(
                prior_without_peer_capture(prior, peer),
                client=state.client,
                observe_peer=observe_unexpected_peer,
            )
    assert (caught.value.reason, caught.value.member) == ("invalid", "project-lock")


@pytest.mark.parametrize("field", ["source", "schema_version"])
def test_detached_converted_prior_wraps_peer_lock_type_error(converted_prior_with_peers, field):
    state, prior, peer, _ = converted_prior_with_peers
    error = TypeError("fixture malformed lock")

    class BrokenLock(dict):
        def get(self, key, default=None):
            if key == field:
                raise error
            return super().get(key, default)

    lock = BrokenLock(json.loads(prior["project_locks"][peer]))
    del lock["source"]["ref"]
    with pytest.raises(module.CapabilityError) as caught:
        verify_with_peer(
            state,
            prior_without_peer_capture(prior, peer),
            lambda key: module._ConvertedPeerObservation(lock),
        )
    assert (caught.value.reason, caught.value.member) == ("invalid", "project-lock")
    assert caught.value.__cause__ is error


@pytest.mark.parametrize("where", ["observer", "normalization"])
def test_detached_converted_prior_propagates_observation_errors(converted_prior_with_peers, where):
    state, prior, peer, _ = converted_prior_with_peers
    error = (
        TypeError("fixture observer fault")
        if where == "observer"
        else module.CapabilityError("fixture lock refusal", reason="mismatch", member="fixture")
    )

    class RefusingLock(dict):
        def get(self, key, default=None):
            raise error

    def observe_peer(key):
        if where == "observer":
            raise error
        return module._ConvertedPeerObservation(RefusingLock())

    with pytest.raises(type(error)) as caught:
        verify_with_peer(state, prior_without_peer_capture(prior, peer), observe_peer)
    assert caught.value is error


@POSIX
def test_detached_converted_prior_reads_peer_ledger_outside_the_sample_guard(
    converted_prior_with_peers,
):
    state, prior, peer, _ = converted_prior_with_peers
    base = state.verify(prior)
    lock = json.loads(prior["project_locks"][peer])

    class IndexRefusing(dict):
        def __getitem__(self, key):
            if key == peer:
                raise KeyError(key)
            return super().__getitem__(key)

    prior = prior_without_peer_capture(prior, peer)
    prior["bindings"] = IndexRefusing(prior["bindings"])

    def observe_peer(key):
        assert key == peer
        return module._ConvertedPeerObservation(lock)

    assert verify_with_peer(state, prior, observe_peer) == base


def test_converted_prior_without_observer_stops_at_first_marker(prior_checkpoint):
    state = prior_checkpoint
    prior = state.capture()
    row = lagging_row(prior, str(state.work.root / "fixture-peer"), {CORE: "0" * 64})
    row["detached"] = True

    class Unsearchable(dict):
        def __contains__(self, key):
            raise TypeError("fixture row cannot be searched")

    later = str(state.work.root / "fixture-later-peer")
    lagging_row(prior, later, {CORE: "0" * 64})
    prior["registry"]["consumers"][later] = Unsearchable(prior["registry"]["consumers"][later])
    with pytest.raises(module.CapabilityError) as caught:
        state.verify(prior)
    assert (caught.value.reason, caught.value.member) == ("invalid", "registry")


@pytest.fixture
def guarded_peer(converted_prior_with_peers, guarded_prior):
    from support_host_approval import installed_prior_runtime_inputs

    state, prior, peer, _ = converted_prior_with_peers
    _, install, _ = guarded_prior
    install(prior)
    lock_path = Path(peer) / ".mir/capability-lock.json"
    lock_path.parent.mkdir(parents=True)
    lock_path.write_bytes(prior["project_locks"][peer])
    manager = state.manager

    def verify(*, continuation=lambda *_args, **_kwargs: None):
        inputs = installed_prior_runtime_inputs(state, prior)
        with manager._converted_apply_guard() as lease:
            return manager._capture_and_verify_converted_prior(
                prior,
                inputs=inputs,
                lease=lease,
                client=state.client,
                continuation=continuation,
            )[1]

    return state, prior, lock_path, verify


def assert_peer_path_refused(verify):
    with pytest.raises(module.CapabilityError) as caught:
        verify()
    assert (caught.value.reason, caught.value.member) == ("invalid", "project-lock")
    assert str(caught.value) == "invalid peer lock path"
    assert caught.value.__cause__ is None
    assert caught.value.__context__ is None


@POSIX
def test_guarded_converted_peer_matches_strict_capture(guarded_peer, monkeypatch):
    state, prior, lock, verify = guarded_peer
    expected = state.verify(prior)
    parent = lock.parent.stat()
    active, open_fd = state.client.active, os.open
    events = []

    def prove(*args):
        result = active(*args)
        events.append("shared proof")
        return result

    def record(path, *args, **kwargs):
        fd = kwargs.get("dir_fd")
        if path == str(lock) or (
            path == lock.name and fd is not None and os.path.samestat(os.fstat(fd), parent)
        ):
            events.append("peer lock open")
        return open_fd(path, *args, **kwargs)

    monkeypatch.setattr(state.client, "active", prove)
    monkeypatch.setattr(os, "open", record)
    assert verify() == expected
    assert events == ["shared proof", "peer lock open"]


@POSIX
@pytest.mark.parametrize("fault", ["deleted", "moved", "lock", "edited", "malformed"])
def test_detached_converted_prior_handles_deleted_moved_or_edited_peer(guarded_peer, fault):
    state, prior, lock, verify = guarded_peer
    expected = state.verify(prior)
    root = lock.parent.parent
    if fault == "deleted":
        shutil.rmtree(root)
    elif fault == "moved":
        root.rename(root.with_name("fixture-moved-peer"))
    elif fault == "lock":
        lock.unlink()
    elif fault == "malformed":
        lock.write_bytes(b"{")
    else:
        lock.write_text(json.dumps(dict(json.loads(lock.read_bytes()), profile="fixture-edited")))
    assert verify() == expected._replace(detached_peers=(str(root),))


@POSIX
def test_detached_converted_prior_does_not_open_persisted_peer_lock(guarded_peer, monkeypatch):
    state, prior, lock, verify = guarded_peer
    root = lock.parent.parent
    prior["registry"]["consumers"][str(root)]["detached"] = True
    state.manager.registry_path.write_text(json.dumps(prior["registry"]))
    parent = lock.parent.stat()
    open_fd, probe = os.open, os.stat

    def no_peer_open(path, *args, **kwargs):
        fd = kwargs.get("dir_fd")
        assert Path(path) not in (root, lock) and Path(path).name != root.name
        assert not (path == lock.name and fd is not None and os.path.samestat(os.fstat(fd), parent))
        return open_fd(path, *args, **kwargs)

    def no_absolute_peer_probe(path, *args, **kwargs):
        assert path != str(root)
        return probe(path, *args, **kwargs)

    def select(_verified, captures, _recheck, *, read_selected_peers):
        read_selected_peers(ACTIVE, captures=captures)

    with monkeypatch.context() as patch:
        patch.setattr(os, "open", no_peer_open)
        patch.setattr(os, "stat", no_absolute_peer_probe)
        assert verify(continuation=select).detached_peers == (str(root),)


@POSIX
@pytest.mark.parametrize("alias", ["link", "hardlink", "caller-mir"])
def test_detached_converted_peer_alias_never_enters_history(guarded_peer, alias):
    state, prior, lock, verify = guarded_peer
    root = lock.parent.parent
    caller = state.manager.lock_path
    if alias == "link":
        root.rename(root.with_name("fixture-link-target"))
        root.symlink_to(root.with_name("fixture-link-target"), target_is_directory=True)
    elif alias == "hardlink":
        lock.unlink()
        os.link(caller, lock)
    else:
        peer = str(caller.parent / "fixture-absent-peer")
        for rows in (prior["registry"]["consumers"], prior["bindings"]):
            rows[peer] = rows.pop(str(root))
        state.manager.registry_path.write_text(json.dumps(prior["registry"]))
        state.manager.consumer_bindings_path.write_text(
            json.dumps({"schema_version": 1, "consumers": prior["bindings"]})
        )
    assert_peer_path_refused(verify)


@POSIX
@pytest.mark.parametrize("fault", ["ancestor", "absent", "transient-link"])
def test_guarded_converted_peer_rechecks_named_directories(guarded_peer, monkeypatch, fault):
    _, _, lock, verify = guarded_peer
    root = lock.parent.parent
    moved = root.with_name("fixture-original-peer")
    open_fd, probe = os.open, os.stat
    if fault == "absent":
        shutil.rmtree(root)
    fired = []

    def change(path, *args, **kwargs):
        if path == root.name and kwargs.get("dir_fd") is not None and not fired:
            fired.append(path)
            try:
                return probe(path, *args, **kwargs)
            finally:
                if fault != "absent":
                    root.rename(moved)
                if fault == "transient-link":
                    root.symlink_to(moved, target_is_directory=True)
                else:
                    root.mkdir()

        return probe(path, *args, **kwargs)

    def restore(path, flags, *args, **kwargs):
        try:
            return open_fd(path, flags, *args, **kwargs)
        finally:
            if fault == "transient-link" and path == root.name and fired:
                root.unlink()
                moved.rename(root)

    monkeypatch.setattr(os, "stat", change)
    monkeypatch.setattr(os, "open", restore)
    assert_peer_path_refused(verify)
    assert fired == [root.name]


@POSIX
def test_guarded_converted_peer_checks_new_protected_home(guarded_peer, monkeypatch):
    state, _, lock, verify = guarded_peer
    manager = state.manager
    home = lock.parents[2] / "fixture-new-host-home"
    monkeypatch.setattr(manager, "_host_state_root", home)
    monkeypatch.setattr(manager, "_host_state_identity", None)
    home.mkdir()
    actual = home.stat()
    root = lock.parent.parent
    probe, fstat = os.stat, os.fstat
    original = root.stat()

    def alias(info):
        if os.path.samestat(info, original):
            fields = list(info)
            fields[1:3] = [actual.st_ino, actual.st_dev]
            return os.stat_result(fields)
        return info

    monkeypatch.setattr(os, "stat", lambda *args, **kwargs: alias(probe(*args, **kwargs)))
    monkeypatch.setattr(os, "fstat", lambda fd: alias(fstat(fd)))
    assert_peer_path_refused(verify)


@POSIX
@pytest.mark.parametrize(
    "errors",
    [
        (RuntimeError("fixture close detail"),),
        (KeyboardInterrupt(),),
        (KeyboardInterrupt(), SystemExit("fixture second control")),
        (KeyboardInterrupt(), RuntimeError("fixture second ordinary")),
        (RuntimeError("fixture first ordinary"), KeyboardInterrupt()),
    ],
    ids=["ordinary", "control", "two-control", "control-ordinary", "ordinary-control"],
)
def test_guarded_converted_peer_closes_all_descriptors(guarded_peer, monkeypatch, errors):
    state, _, lock, verify = guarded_peer
    root = lock.parent.parent
    open_fd, close, active = os.open, os.close, state.client.active
    opened, sampled = set(), set()
    failed = []
    ready = False
    origin = None

    def prove(*args):
        nonlocal ready
        result = active(*args)
        ready = True
        return result

    def record(path, *args, **kwargs):
        nonlocal origin
        fd = open_fd(path, *args, **kwargs)
        parent = kwargs.get("dir_fd")
        if ready and path == "/" and origin is None:
            origin = fd
        if fd == origin or parent in opened:
            opened.add(fd)
        if path == root.name or parent in sampled:
            sampled.add(fd)
        return fd

    def fail(fd):
        close(fd)
        opened.discard(fd)
        if fd in sampled:
            sampled.remove(fd)
            if len(failed) < len(errors):
                error = errors[len(failed)]
                failed.append(error)
                raise error

    monkeypatch.setattr(state.client, "active", prove)
    monkeypatch.setattr(os, "open", record)
    monkeypatch.setattr(os, "close", fail)
    control = next((error for error in errors if not isinstance(error, Exception)), None)
    if control is not None:
        with pytest.raises(type(control)) as caught:
            verify()
        assert caught.value is control
    else:
        assert_peer_path_refused(verify)
    assert origin is not None and failed == list(errors)
    assert not opened and not sampled


@POSIX
@pytest.mark.parametrize("fault", ["runtime", "fingerprint", "marketplace"])
def test_guarded_converted_peer_waits_for_shared_proof(guarded_peer, monkeypatch, fault):
    state, prior, lock, verify = guarded_peer
    manager = state.manager
    if fault == "runtime":
        monkeypatch.setattr(manager, "_observe_prior_runtime", lambda *_args, **_kwargs: {})
        expected = ("mismatch", "runtime-registration")
    elif fault == "fingerprint":
        active = state.client.active

        def change(*args):
            receipt = manager.active_receipt_path
            receipt.write_bytes(receipt.read_bytes() + b" ")
            return active(*args)

        monkeypatch.setattr(state.client, "active", change)
        expected = ("mismatch", "prior-state")
    else:
        from support_host_approval import restrict_prior_marketplaces

        plugins = {CORE: prior["materialized_plugins"][CORE]}
        prior["registry"]["active_plugins"] = plugins
        peer = prior["registry"]["consumers"][str(lock.parents[1])]
        peer["plugins"] = plugins
        project_lock = json.loads(lock.read_bytes())
        project_lock["plugins"] = {CORE: {"path": f"plugins/{CORE}", "sha256": plugins[CORE]}}
        lock.write_text(json.dumps(project_lock))
        manager.registry_path.write_text(json.dumps(prior["registry"]))
        receipt = dict(json.loads(prior["receipt"]), plugins=plugins)
        manager.active_receipt_path.write_text(json.dumps(receipt))
        prior["runtime_registration"] = {
            runtime: (name, root, (CORE,))
            for runtime, (name, root, _) in prior["runtime_registration"].items()
        }
        restrict_prior_marketplaces(manager, {PEER})
        expected = ("invalid", module._MARKETPLACE_PATHS[0])
    open_fd = os.open
    peer_opens = []

    def record_peer_open(path, *args, **kwargs):
        if Path(path).name == lock.parents[1].name:
            peer_opens.append(path)
        return open_fd(path, *args, **kwargs)

    with monkeypatch.context() as patch, pytest.raises(module.CapabilityError) as caught:
        patch.setattr(os, "open", record_peer_open)
        verify()
    assert (caught.value.reason, caught.value.member) == expected
    assert not peer_opens
    if fault == "marketplace":
        assert str(caught.value) == "unregistered plugin"
        assert len(state.calls) == 1


@POSIX
@pytest.mark.parametrize(
    "edit", ["format", "material", "type", "irrelevant", "absent-then-present"]
)
def test_guarded_converted_peer_checks_lock_reread(guarded_peer, monkeypatch, edit):
    state, prior, lock, verify = guarded_peer
    expected = state.verify(prior)
    contents = json.loads(lock.read_bytes())
    parent = lock.parent.stat()
    probe = os.stat
    probes = []

    if edit == "absent-then-present":
        lock.unlink()

    def rewrite(path, *args, **kwargs):
        fd = kwargs.get("dir_fd")
        if path == lock.name and fd is not None and os.path.samestat(os.fstat(fd), parent):
            probes.append(path)
            if len(probes) == 2:
                if edit == "material":
                    contents["profile"] = "fixture-changed"
                if edit == "type":
                    contents["schema_version"] = float(contents["schema_version"])
                if edit == "irrelevant":
                    contents["fixture_note"] = "irrelevant"
                lock.write_text(json.dumps(contents, indent=2))
        return probe(path, *args, **kwargs)

    captured = {}

    def capture(_verified, captures, _recheck, **_kwargs):
        key = str(lock.parents[1])
        for field in ("project_locks", "verified_project_paths"):
            captured[field] = captures[field][key]

    monkeypatch.setattr(os, "stat", rewrite)
    if edit == "absent-then-present":
        assert_peer_path_refused(verify)
        assert len(probes) == 2
    else:
        detached = () if edit in {"format", "irrelevant"} else (str(lock.parents[1]),)
        assert verify(continuation=capture) == expected._replace(detached_peers=detached)
        assert len(probes) == 3
        if not detached:
            rewritten = json.dumps(contents, indent=2).encode("utf-8")
            assert captured == dict(project_locks=rewritten, verified_project_paths=rewritten)


def save_guarded_peer_rows(state, prior, old, new, *, persisted=False):
    manager = state.manager
    rows = prior["registry"]["consumers"]
    rows[new] = rows.pop(old)
    if persisted:
        rows[new]["detached"] = True
    prior["bindings"][new] = prior["bindings"].pop(old)
    manager.registry_path.write_text(json.dumps(prior["registry"]))
    manager.consumer_bindings_path.write_text(
        json.dumps({"schema_version": 1, "consumers": prior["bindings"]})
    )


def replace_stat_identity(info, target):
    fields = list(info)
    fields[1:3] = [target.st_ino, target.st_dev]
    return os.stat_result(fields)


@POSIX
@pytest.mark.parametrize(
    "anchor",
    [
        "caller",
        "caller-mir",
        "capability",
        "codex",
        "claude",
        "host",
        "shared-config",
        "materialized-package",
    ],
)
def test_guarded_persisted_peer_checks_every_protected_identity(guarded_peer, monkeypatch, anchor):
    state, prior, lock, verify = guarded_peer
    manager = state.manager
    root = lock.parents[1]
    protected = {
        "caller": manager.project_root,
        "caller-mir": manager.lock_path.parent,
        "capability": manager._capability_home_anchor,
        "codex": manager._codex_home_anchor,
        "claude": manager.user_home / ".claude",
        "host": manager._host_state_root,
        "shared-config": manager.active_path / "config",
        "materialized-package": manager.active_path / manager.config.plugins[CORE],
    }[anchor]
    protected.mkdir(parents=True, exist_ok=True)
    info, probe = protected.stat(), os.stat
    save_guarded_peer_rows(state, prior, str(root), str(root), persisted=True)

    def alias(path, *args, **kwargs):
        observed = probe(path, *args, **kwargs)
        if path == root.name and kwargs.get("dir_fd") is not None:
            return replace_stat_identity(observed, info)
        return observed

    open_fd, peer_opens = os.open, []

    def record_peer_open(path, *args, **kwargs):
        if Path(path).name == root.name:
            peer_opens.append(path)
        return open_fd(path, *args, **kwargs)

    monkeypatch.setattr(os, "stat", alias)
    monkeypatch.setattr(os, "open", record_peer_open)
    assert_peer_path_refused(verify)
    assert not peer_opens


@POSIX
@pytest.mark.parametrize("fault", ["symlink", "ancestor", "non-directory", "appeared"])
def test_guarded_persisted_peer_refuses_ambiguous_metadata(guarded_peer, monkeypatch, fault):
    state, prior, lock, verify = guarded_peer
    root = lock.parents[1]
    path = root / "fixture-nested-peer" if fault == "ancestor" else root
    save_guarded_peer_rows(state, prior, str(root), str(path), persisted=True)
    shutil.rmtree(root)
    fired = []
    if fault == "symlink":
        root.symlink_to(state.manager._codex_home_anchor, target_is_directory=True)
    elif fault == "non-directory":
        root.touch()
    elif fault == "ancestor":
        path.mkdir(parents=True)

    probe = os.stat

    def change(name, *args, **kwargs):
        if (
            fault in {"ancestor", "appeared"}
            and name == path.name
            and kwargs.get("dir_fd") is not None
            and not fired
        ):
            fired.append(name)
            try:
                return probe(name, *args, **kwargs)
            finally:
                if fault == "ancestor":
                    root.rename(root.with_name("fixture-moved-ancestor"))
                else:
                    path.mkdir()
        return probe(name, *args, **kwargs)

    monkeypatch.setattr(os, "stat", change)
    assert_peer_path_refused(verify)
    if fault in {"ancestor", "appeared"}:
        assert fired == [path.name]


@POSIX
@pytest.mark.parametrize("persisted", [False, True], ids=["sampled", "persisted"])
@pytest.mark.parametrize("spelling", ["literal", "normalized"])
def test_guarded_peer_checks_lexical_overlap_when_both_names_are_absent(
    guarded_peer, monkeypatch, persisted, spelling
):
    state, prior, lock, verify = guarded_peer
    root = lock.parents[1]
    shutil.rmtree(root)
    anchor = root / "fixture-missing-home"
    peer = root if spelling == "literal" else root.with_name(root.name.upper())
    monkeypatch.setattr(state.manager, "_host_state_root", anchor)
    monkeypatch.setattr(state.manager, "_host_state_identity", None)
    save_guarded_peer_rows(state, prior, str(root), str(peer), persisted=persisted)
    if persisted and spelling == "literal":
        with pytest.raises(module.CapabilityError, match="invalid detached consumer row") as caught:
            verify()
        assert (caught.value.reason, caught.value.member) == ("invalid", "registry")
    else:
        assert_peer_path_refused(verify)


@POSIX
@pytest.mark.parametrize("alias", ["protected-ancestor", "captured-directory", "materialized-tree"])
def test_guarded_sampled_peer_refuses_directory_alias_before_missing_lock(
    guarded_peer, monkeypatch, alias
):
    state, _, lock, verify = guarded_peer
    root = lock.parents[1]
    manager = state.manager
    if alias == "protected-ancestor":
        protected = root.with_name("fixture-other-spelling")
        protected.mkdir()
        monkeypatch.setattr(manager, "_host_state_root", protected / "fixture-missing-home")
        monkeypatch.setattr(manager, "_host_state_identity", None)
    elif alias == "captured-directory":
        protected = manager.active_path / "config"
    else:
        protected = manager.active_path / manager.config.plugins[CORE]
    original, target = root.stat(), protected.stat()
    probe, fstat = os.stat, os.fstat
    shutil.rmtree(lock.parent)

    def changed(info):
        if os.path.samestat(info, original):
            return replace_stat_identity(info, target)
        return info

    monkeypatch.setattr(os, "stat", lambda *args, **kwargs: changed(probe(*args, **kwargs)))
    monkeypatch.setattr(os, "fstat", lambda fd: changed(fstat(fd)))
    assert_peer_path_refused(verify)


@POSIX
def test_guarded_peer_refuses_changed_protected_pin(guarded_peer, monkeypatch):
    state, _, lock, verify = guarded_peer
    home = lock.parents[2] / "fixture-protected-state"
    home.mkdir()
    monkeypatch.setattr(state.manager, "_host_state_root", home)
    monkeypatch.setattr(state.manager, "_host_state_identity", (-1, -1))
    assert_peer_path_refused(verify)


@POSIX
@pytest.mark.parametrize("entry", ["directory", "leaf"])
def test_guarded_peer_binds_open_descriptor_to_named_probe(guarded_peer, monkeypatch, entry):
    _, _, lock, verify = guarded_peer
    target = lock if entry == "leaf" else lock.parents[1]
    original, fstat = target.stat(), os.fstat
    fired = []

    def changed(fd):
        info = fstat(fd)
        if os.path.samestat(info, original):
            fired.append(fd)
            fields = list(info)
            fields[1] += 1
            return os.stat_result(fields)
        return info

    monkeypatch.setattr(os, "fstat", changed)
    assert_peer_path_refused(verify)
    assert fired


@POSIX
@pytest.mark.parametrize("first_leaf", ["stable", "removed", "replaced"])
def test_guarded_peer_checks_every_sampled_leaf_for_cross_peer_alias(
    guarded_peer, monkeypatch, first_leaf
):
    state, prior, lock, verify = guarded_peer
    root = lock.parents[1]
    other = root.with_name("fixture-second-peer")
    rows = prior["registry"]["consumers"]
    rows[str(other)] = dict(rows[str(root)])
    prior["bindings"][str(other)] = prior["bindings"][str(root)]
    state.manager.registry_path.write_text(json.dumps(prior["registry"]))
    state.manager.consumer_bindings_path.write_text(
        json.dumps({"schema_version": 1, "consumers": prior["bindings"]})
    )
    other_lock = other / ".mir" / lock.name
    other_lock.parent.mkdir(parents=True)
    os.link(lock, other_lock)
    replacement = lock.with_name("fixture-replacement-lock")
    replacement.write_bytes(lock.read_bytes())
    parent, probe = lock.parent.stat(), os.stat
    probes = []

    def change(path, *args, **kwargs):
        fd = kwargs.get("dir_fd")
        if path == lock.name and fd is not None and os.path.samestat(os.fstat(fd), parent):
            probes.append(path)
            if len(probes) == 2 and first_leaf != "stable":
                if first_leaf == "removed":
                    lock.unlink()
                else:
                    replacement.rename(lock)
        return probe(path, *args, **kwargs)

    monkeypatch.setattr(os, "stat", change)
    assert_peer_path_refused(verify)
    assert len(probes) == (2 if first_leaf == "stable" else 3)


@POSIX
def test_guarded_peer_preserves_shared_root_drift_during_walk(guarded_peer, monkeypatch):
    state, _, _, verify = guarded_peer
    project = state.manager.project_root
    open_fd = os.open
    fired = []

    def change(path, *args, **kwargs):
        if path == project.name and state.calls and not fired:
            fired.append(path)
            project.rename(project.with_name("fixture-displaced-caller"))
        return open_fd(path, *args, **kwargs)

    monkeypatch.setattr(os, "open", change)
    with pytest.raises(module.CapabilityError) as caught:
        verify()
    assert (caught.value.reason, caught.value.member) == ("mismatch", "prior-state")
    assert fired


@POSIX
def test_guarded_peer_rechecks_shared_proof_after_verifier_without_samples(
    guarded_peer, monkeypatch
):
    state, prior, lock, verify = guarded_peer
    root = str(lock.parents[1])
    save_guarded_peer_rows(state, prior, root, root, persisted=True)
    manager = state.manager
    verify_prior = manager._verify_converted_prior

    def change(*args, **kwargs):
        plan = verify_prior(*args, **kwargs)
        receipt = manager.active_receipt_path
        receipt.write_bytes(receipt.read_bytes() + b" ")
        return plan

    monkeypatch.setattr(manager, "_verify_converted_prior", change)
    with pytest.raises(module.CapabilityError) as caught:
        verify()
    assert (caught.value.reason, caught.value.member) == ("mismatch", "prior-state")


@POSIX
def test_guarded_peer_refuses_directory_alias_after_first_lock_is_absent(guarded_peer, monkeypatch):
    state, prior, lock, verify = guarded_peer
    root = lock.parents[1]
    other = root.with_name("fixture-second-peer")
    other_mir = other / ".mir"
    other_mir.mkdir(parents=True)
    lock.unlink()
    rows = prior["registry"]["consumers"]
    rows[str(other)] = dict(rows[str(root)])
    prior["bindings"][str(other)] = prior["bindings"][str(root)]
    state.manager.registry_path.write_text(json.dumps(prior["registry"]))
    state.manager.consumer_bindings_path.write_text(
        json.dumps({"schema_version": 1, "consumers": prior["bindings"]})
    )
    aliases = [(other.stat(), root.stat()), (other_mir.stat(), lock.parent.stat())]
    probe, fstat = os.stat, os.fstat

    def alias(info):
        for original, target in aliases:
            if os.path.samestat(info, original):
                return replace_stat_identity(info, target)
        return info

    monkeypatch.setattr(os, "stat", lambda *args, **kwargs: alias(probe(*args, **kwargs)))
    monkeypatch.setattr(os, "fstat", lambda fd: alias(fstat(fd)))
    assert_peer_path_refused(verify)


@pytest.fixture
def detached_candidate(guarded_prior, monkeypatch):
    from support_host_approval import CONFIG
    from support_host_approval import prepared_candidate as prepared_candidate

    fixture = prepared_candidate.__wrapped__(guarded_prior, monkeypatch)
    work = fixture.state.work
    prior = fixture.state.capture()
    candidate_path = work.next_provider / CONFIG
    config = json.loads(candidate_path.read_bytes())
    config["profiles"]["packs"]["code_app"]["plugins"] = [CORE]
    candidate_path.write_text(json.dumps(config))
    return fixture, prior


def observe_candidate_peer(monkeypatch, lock):
    parent = lock.parent.stat()
    open_file = os.open
    open_path = Path.open
    reads = []

    def record(path, *args, **kwargs):
        fd = kwargs.get("dir_fd")
        if Path(path) == lock or (
            path == lock.name and fd is not None and os.path.samestat(os.fstat(fd), parent)
        ):
            reads.append(path)
        return open_file(path, *args, **kwargs)

    def record_path(path, mode="r", *args, **kwargs):
        if path == lock and "r" in mode:
            reads.append(path)
        return open_path(path, mode, *args, **kwargs)

    monkeypatch.setattr(os, "open", record)
    monkeypatch.setattr(Path, "open", record_path)
    return reads


def add_candidate_peer(fixture, prior, name, *, commit, plugins, binding=PEER_BINDING):
    from support_host_approval import CONFIG

    work = fixture.state.work
    root = work.root / name
    lock = root / ".mir/capability-lock.json"
    config = module.load_capability_config(
        (work.next_provider if commit == REMOTE else work.provider) / CONFIG,
        skip_inline_acknowledgements=True,
    )
    row = lagging_row(prior, str(root), plugins, binding=binding, commit=commit)
    row["profile"] = "code_app"
    if commit != ACTIVE and PEER in plugins:
        expected = prior["registry"]["active_plugins"] | {PEER: prior["materialized_plugins"][PEER]}
        prior["registry"]["active_plugins"] = expected
        prior["receipt"] = json.dumps(dict(json.loads(prior["receipt"]), plugins=expected)).encode()
        prior["runtime_registration"] = {
            runtime: (name, path, tuple(sorted(expected)))
            for runtime, (name, path, _) in prior["runtime_registration"].items()
        }
    live = dict(
        row, plugins={key: value for key, value in plugins.items() if key in config.plugins}
    )
    lock.parent.mkdir(parents=True)
    lock.write_bytes(captured_enrollment(config, live, binding=binding))
    return str(root), row, lock


@POSIX
@pytest.mark.parametrize("intact", [True, False], ids=["intact-control", "local-drift"])
def test_detached_lagging_peer_at_candidate_commit_uses_names_only(
    detached_candidate, monkeypatch, intact
):
    from mir.core.capabilities.manager import GitClient

    fixture, prior = detached_candidate
    hashes = prior["materialized_plugins"]
    peer, row, lock = add_candidate_peer(
        fixture, prior, "fixture-candidate-peer", commit=REMOTE, plugins={PEER: hashes[PEER]}
    )
    if not intact:
        lock.write_bytes(b"{")
    _, _, other_lock = add_candidate_peer(
        fixture, prior, "fixture-other-peer", commit="7" * 40, plugins={}, binding="c" * 64
    )
    fixture.enroll(prior)
    candidate_reads = observe_candidate_peer(monkeypatch, lock)
    other_reads = observe_candidate_peer(monkeypatch, other_lock)
    other_root_opens = observe_candidate_peer(monkeypatch, other_lock.parents[1])
    other_mir_opens = observe_candidate_peer(monkeypatch, other_lock.parent)
    fixture.prepare(prior, "update")
    [(verified, admission, _)] = fixture.continued
    assert other_reads == other_root_opens == other_mir_opens == []
    assert len(candidate_reads) == 1
    assert verified[1].detached_peers == ()
    prospective = json.loads(admission.plan.registry)
    assert prospective["consumers"][peer] == (row if intact else row | {"detached": True})
    assert prospective["active_plugins"] == hashes
    if intact:
        state, work = fixture.state, fixture.state.work
        previewed = []
        monkeypatch.setattr(
            state.client, "preview", lambda proof: previewed.append(proof), raising=False
        )
        assert work.manager(state.client, git=GitClient(work.run)).update()["ready_to_apply"]
        [preview] = previewed
        assert preview["registration_union"] == admission.inputs["registration_union"]


@POSIX
def test_detached_converted_admits_exact_candidate_union(detached_candidate, monkeypatch):
    fixture, prior = detached_candidate
    state = fixture.state
    manager = state.manager
    hashes = prior["materialized_plugins"]
    peer, row, lock = add_candidate_peer(
        fixture,
        prior,
        "fixture-history",
        commit=REMOTE,
        plugins={PEER: "9" * 64, "fixture-retired": "8" * 64},
    )
    lock.write_bytes(b"{")
    fixture.enroll(prior)
    before = {
        path: path.read_bytes()
        for path in (
            manager.registry_path,
            manager.lock_path,
            manager.active_receipt_path,
            manager.consumer_bindings_path,
        )
    }
    admission = module.CapabilityManager._converted_admit
    observed = []

    def check_admission(self, *args, **kwargs):
        captures = kwargs["capture"]()
        for field in ("project_locks", "verified_project_paths"):
            assert peer not in captures[field]
        fixture_admit = state.client.admit

        def admit(proof):
            assert proof["registration_union"] == sorted(hashes)
            assert all(path.read_bytes() == data for path, data in before.items())
            observed.append(proof["registration_union"])
            return fixture_admit(proof)

        monkeypatch.setattr(state.client, "admit", admit)
        return admission(self, *args, **kwargs)

    monkeypatch.setattr(module.CapabilityManager, "_converted_admit", check_admission)
    fixture.prepare(prior, "update")
    [(_, admitted, _)] = fixture.continued
    prospective = json.loads(admitted.plan.registry)
    assert observed == [sorted(hashes)]
    assert prospective["active_plugins"] == hashes
    assert prospective["consumers"][peer] == row | {"detached": True}
    assert all(path.read_bytes() == data for path, data in before.items())


@POSIX
def test_detached_preview_intersects_history_without_peer_open(detached_candidate, monkeypatch):
    from mir.core.capabilities.manager import GitClient

    fixture, prior = detached_candidate
    state, work = fixture.state, fixture.state.work
    peer, row, lock = add_candidate_peer(
        fixture,
        prior,
        "fixture-preview-peer",
        commit=REMOTE,
        plugins={PEER: "9" * 64, "fixture-retired": "8" * 64},
    )
    lock.write_bytes(b"{")
    fixture.enroll(prior)
    committed = state.manager.registry_path
    original = json.loads(committed.read_bytes())
    assert original["consumers"][peer] == row

    seen = []
    monkeypatch.setattr(state.client, "preview", lambda proof: seen.append(proof), raising=False)
    manager = work.manager(state.client, git=GitClient(work.run))
    reads = observe_candidate_peer(monkeypatch, lock)
    pending = manager.update()
    assert (pending["ready_to_apply"], pending["member"]) == (False, "consumers")
    assert seen == []
    original["consumers"][peer] = row | {"detached": True}
    committed.write_text(json.dumps(original))
    assert manager.update()["ready_to_apply"]
    [proof] = seen
    assert proof["registration_union"] == sorted((CORE, PEER))
    assert reads == []


@POSIX
@pytest.mark.parametrize("historical", [False, True], ids=["matching", "historical-digest"])
def test_detached_returning_converted_caller_reuses_binding(
    detached_candidate, monkeypatch, historical
):
    fixture, prior = detached_candidate
    manager = fixture.state.manager
    caller = str(manager.project_root)
    row = prior["registry"]["consumers"][caller]
    row["detached"] = True
    if historical:
        row["plugins"] = {CORE: "9" * 64}
    fixture.enroll(prior)
    if historical:
        lock = json.loads(manager.lock_path.read_bytes())
        lock["plugins"][CORE]["path"] = "plugins/fixture-historical"
        manager.lock_path.write_text(json.dumps(lock))
    before = manager.registry_path.read_bytes()
    plan = module.CapabilityManager._converted_registration_plan

    def check_marker(self, *args, **kwargs):
        captured_row = kwargs["registry"]["consumers"][caller]
        assert captured_row["detached"] is True
        result = plan(self, *args, **kwargs)
        assert captured_row["detached"] is True
        return result

    monkeypatch.setattr(module.CapabilityManager, "_converted_registration_plan", check_marker)
    fixture.prepare(prior, "sync")
    [(verified, admission, _)] = fixture.continued
    assert caller not in verified[1].detached_peers
    assert admission.plan.registration_union == (CORE,)
    fresh = json.loads(admission.plan.registry)["consumers"][caller]
    assert fresh == {
        "commit": ACTIVE,
        "profile": row["profile"],
        "plugins": {CORE: prior["materialized_plugins"][CORE]},
        "binding": row["binding"],
    }
    assert json.loads(admission.plan.bindings)[caller] == row["binding"]
    assert manager.registry_path.read_bytes() == before
    assert json.loads(before)["consumers"][caller]["detached"] is True


@POSIX
def test_detached_candidate_does_not_resample_peer_that_returns_after_prior(
    detached_candidate, monkeypatch
):
    fixture, prior = detached_candidate
    hashes = prior["materialized_plugins"]
    peer, row, lock = add_candidate_peer(
        fixture, prior, "fixture-returning-peer", commit=ACTIVE, plugins={CORE: hashes[CORE]}
    )
    restored = lock.read_bytes()
    lock.unlink()
    fixture.enroll(prior)
    sampled_after_return = observe_candidate_peer(monkeypatch, lock)
    work = fixture.state.work

    def git(argv, **kwargs):
        if not lock.exists():
            lock.write_bytes(restored)
        return work.run(argv, **kwargs)

    fixture.prepare(prior, "sync", git=git)
    [(verified, admission, _)] = fixture.continued
    assert verified[1].detached_peers == (peer,)
    assert sampled_after_return == []
    assert json.loads(admission.plan.registry)["consumers"][peer] == row | {"detached": True}
    assert lock.read_bytes() == restored


@POSIX
def test_detached_candidate_refuses_alias_to_prior_live_peer(detached_candidate, monkeypatch):
    fixture, prior = detached_candidate
    core = {CORE: prior["materialized_plugins"][CORE]}
    _, _, live = add_candidate_peer(
        fixture, prior, "fixture-prior-peer", commit=ACTIVE, plugins=core
    )
    _, _, candidate = add_candidate_peer(
        fixture, prior, "fixture-candidate-peer", commit=REMOTE, plugins=core, binding="c" * 64
    )
    fixture.enroll(prior)
    work = fixture.state.work
    aliased = False
    reads = observe_candidate_peer(monkeypatch, candidate)
    planned = []
    plan = module.CapabilityManager._converted_registration_plan

    def record_plan(self, *args, **kwargs):
        planned.append(True)
        return plan(self, *args, **kwargs)

    def git(argv, **kwargs):
        nonlocal aliased
        if not aliased:
            candidate.unlink()
            os.link(live, candidate)
            aliased = True
        return work.run(argv, **kwargs)

    monkeypatch.setattr(module.CapabilityManager, "_converted_registration_plan", record_plan)
    with pytest.raises(module.CapabilityError) as caught:
        fixture.prepare(prior, "update", git=git)
    assert aliased and (caught.value.reason, caught.value.member) == ("invalid", "project-lock")
    assert reads == planned == []
    assert ("admit", REMOTE) not in fixture.trace


@POSIX
@pytest.mark.parametrize("fault", [None, "url", "same-commit-history-url"])
def test_detached_returning_caller_checks_historical_url(detached_candidate, fault):
    from support_host_approval import ORIGIN

    fixture, prior = detached_candidate
    manager = fixture.state.manager
    caller = str(manager.project_root)
    row = prior["registry"]["consumers"][caller]
    row["detached"] = True
    lagging = fault != "same-commit-history-url"
    if not lagging:
        row["plugins"] = {CORE: "9" * 64}
    fixture.enroll(prior, lagging=lagging)
    lock = json.loads(manager.lock_path.read_bytes())
    lock["source"]["url"] = "https://example.invalid/fixture.git" if fault else ORIGIN
    manager.lock_path.write_text(json.dumps(lock))
    if fault:
        with pytest.raises(module.CapabilityError) as error:
            fixture.prepare(prior, "sync")
        assert (error.value.reason, error.value.member) == ("invalid", "project-lock")
        assert not fixture.continued and all(step != "admit" for step, _ in fixture.trace)
        return
    fixture.prepare(prior, "sync")
    [(_, admission, _)] = fixture.continued
    assert admission.plan.registration_union == (CORE,)
    fresh = json.loads(admission.plan.registry)["consumers"][caller]
    assert fresh["commit"] == ACTIVE
    assert fresh["binding"] == row["binding"] and "detached" not in fresh


def standalone_admission(converted_plan, converted_guard, monkeypatch):
    from support_host_approval import FETCH_ORIGIN, LOCK, admission_verdict

    work, manager, candidate = converted_plan
    _, _, client = converted_guard
    captures = planning_inputs(work, schema=3)
    captures["registry"]["active_commit"] = REMOTE
    hashes = {CORE: "a" * 64}
    current = str(work.project)
    row = lagging_row(captures, current, hashes, commit=REMOTE, binding="c" * 64)
    row["profile"] = "code_app"
    lock = captured_enrollment(candidate, row, binding=row["binding"])
    captures["project_locks"][current] = captures["verified_project_paths"][current] = lock
    admitted = []

    def admit(proof):
        admitted.append(proof)
        return admission_verdict(work)

    monkeypatch.setattr(client, "admit", admit)

    def capture():
        assert (work.capability / ".apply.lock").is_dir()
        return captures

    def invoke(*, borrowed=False, **verified):
        if not borrowed:
            return manager._converted_guarded_admission(*args, **options, **verified)
        with manager._converted_apply_guard(generation=False) as lease:
            return manager._converted_guarded_admission_with_lease(
                *args, **options, lease=lease, **verified
            )

    args = candidate, "code_app", [CORE], hashes
    options = dict(
        client=client,
        capture=capture,
        export_tree=work.next_provider,
        export_lock=work.next_provider / LOCK,
        export_proof=(FETCH_ORIGIN, REMOTE),
    )

    return SimpleNamespace(
        work=work,
        manager=manager,
        candidate=candidate,
        captures=captures,
        hashes=hashes,
        current=current,
        admitted=admitted,
        invoke=invoke,
    )


@POSIX
def test_detached_admission_refuses_verdict_in_capture(
    converted_plan, converted_guard, monkeypatch
):
    probe = standalone_admission(converted_plan, converted_guard, monkeypatch)
    del probe.captures["registry"]["consumers"][probe.current]
    del probe.captures["bindings"][probe.current]
    for field in ("project_locks", "verified_project_paths"):
        probe.captures[field][probe.current] = None
    peer = str(probe.work.root / "fixture-candidate-peer")
    lagging_row(probe.captures, peer, probe.hashes, commit=REMOTE)
    probe.captures["detached_peers"] = (peer,)
    with pytest.raises(module.CapabilityError) as error:
        probe.invoke()
    assert (error.value.reason, error.value.member) == ("invalid", "registry")
    assert probe.admitted == []


@POSIX
@pytest.mark.parametrize("field", ["returning_caller", "verified_prior_enrollment"])
def test_detached_admission_refuses_caller_return_in_capture(
    converted_plan, converted_guard, monkeypatch, field
):
    probe = standalone_admission(converted_plan, converted_guard, monkeypatch)
    probe.captures[field] = True
    with pytest.raises(module.CapabilityError) as error:
        probe.invoke()
    assert (error.value.reason, error.value.member) == ("invalid", "registry")
    assert probe.admitted == []


@POSIX
@pytest.mark.parametrize("prior_enrollment", [False, True], ids=["no-proof", "binding-only"])
@pytest.mark.parametrize("omit_lock", [False, True], ids=["with-lock", "omitted-lock"])
def test_detached_admission_refuses_unverified_caller_return(
    converted_plan, converted_guard, monkeypatch, prior_enrollment, omit_lock
):
    probe = standalone_admission(converted_plan, converted_guard, monkeypatch)
    row = probe.captures["registry"]["consumers"][probe.current]
    proof = (
        {"verified_prior_enrollment": module._ConvertedPriorEnrollment(row["binding"])}
        if (prior_enrollment)
        else {}
    )
    row["detached"] = True
    if omit_lock:
        for field in ("project_locks", "verified_project_paths"):
            del probe.captures[field][probe.current]
    with pytest.raises(module.CapabilityError) as error:
        if prior_enrollment:
            probe.manager._converted_registration_plan(
                probe.candidate, REMOTE, "code_app", [CORE], probe.hashes, **probe.captures, **proof
            )
        else:
            probe.invoke()
    assert (error.value.reason, error.value.member) == (
        ("missing", "current-project-lock") if omit_lock else ("invalid", "registry")
    )
    assert probe.admitted == []


@POSIX
@pytest.mark.parametrize("borrowed", [False, True], ids=["ordinary", "lease"])
@pytest.mark.parametrize("verdict", ["valid-peers", "return-with-lock", "return-with-none"])
def test_detached_admission_rejects_separately_supplied_verdict(
    converted_plan, converted_guard, monkeypatch, borrowed, verdict
):
    probe = standalone_admission(converted_plan, converted_guard, monkeypatch)
    if verdict == "valid-peers":
        del probe.captures["registry"]["consumers"][probe.current]
        del probe.captures["bindings"][probe.current]
        for field in ("project_locks", "verified_project_paths"):
            probe.captures[field][probe.current] = None
        peer = str(probe.work.root / "fixture-candidate-peer")
        lagging_row(probe.captures, peer, probe.hashes, commit=REMOTE)
        proof = {"detached_peers": (peer,)}
    else:
        row = probe.captures["registry"]["consumers"][probe.current]
        row["detached"] = True
        if verdict == "return-with-none":
            for field in ("project_locks", "verified_project_paths"):
                probe.captures[field][probe.current] = None
        proof = {
            "verified_prior_enrollment": module._ConvertedPriorEnrollment(row["binding"], True)
        }

    with pytest.raises(TypeError, match=next(iter(proof))):
        probe.invoke(borrowed=borrowed, **proof)
    assert probe.admitted == []


@POSIX
@pytest.mark.parametrize("change", ["alias", "fingerprint", "directory"])
def test_detached_candidate_rechecks_attached_sample_before_admission(
    detached_candidate, monkeypatch, change
):
    fixture, prior = detached_candidate
    manager = fixture.state.manager
    core = {CORE: prior["materialized_plugins"][CORE]}
    _, _, first = add_candidate_peer(fixture, prior, "fixture-first", commit=REMOTE, plugins=core)
    _, _, second = add_candidate_peer(
        fixture, prior, "fixture-second", commit=REMOTE, plugins=core, binding="c" * 64
    )
    fixture.enroll(prior)
    first_parent, second_parent = first.parent.stat(), second.parent.stat()
    identity = module._converted_entry_identity
    original = first.read_bytes()
    first_pins = []
    changed = []
    planned = []
    plan = module.CapabilityManager._converted_registration_plan

    def probe(parent, name, **kwargs):
        pin = identity(parent, name, **kwargs)
        if name == first.name and os.path.samestat(os.fstat(parent), first_parent):
            first_pins.append(pin)
        if (
            name == second.name
            and os.path.samestat(os.fstat(parent), second_parent)
            and not changed
        ):
            if change == "alias":
                first.unlink()
                first.symlink_to(manager.lock_path)
            elif change == "fingerprint":
                first.write_bytes(original + b"\n")
            else:
                first.parent.rename(first.parent.with_name("fixture-old"))
                first.parent.mkdir()
                first.write_bytes(original)
            changed.append(pin is not None)
        return pin

    def record_plan(self, *args, **kwargs):
        planned.append(True)
        return plan(self, *args, **kwargs)

    monkeypatch.setattr(module, "_converted_entry_identity", probe)
    monkeypatch.setattr(module.CapabilityManager, "_converted_registration_plan", record_plan)
    with pytest.raises(module.CapabilityError) as error:
        fixture.prepare(prior, "update")
    assert changed == [True]
    if change == "directory":
        initial, after_read, after_replacement = first_pins
        assert initial is not None and initial == after_read == after_replacement
    assert (error.value.reason, error.value.member) == ("invalid", "project-lock")
    assert planned == [] and not fixture.continued
    assert all(step != "admit" for step, _ in fixture.trace)


@POSIX
@pytest.mark.parametrize("failure", ["close", "late-check", "later-sample"])
@pytest.mark.parametrize("control", [False, True], ids=["ordinary", "control"])
def test_detached_candidate_closes_transferred_descriptors(
    detached_candidate, monkeypatch, failure, control
):
    fixture, prior = detached_candidate
    core = {CORE: prior["materialized_plugins"][CORE]}
    _, _, first = add_candidate_peer(fixture, prior, "fixture-first", commit=REMOTE, plugins=core)
    _, _, second = add_candidate_peer(
        fixture, prior, "fixture-second", commit=REMOTE, plugins=core, binding="c" * 64
    )
    fixture.enroll(prior)
    first_parent, second_parent = first.parent.stat(), second.parent.stat()
    open_fd, close_fd = os.open, os.close
    identity = module._converted_entry_identity
    opened, peer_scopes, sampled = {}, [], set()
    first_probes, failures, faulted = [], [], []
    close_error = OSError("fixture first close")
    next_error = KeyboardInterrupt() if control else OSError("fixture second close")
    prior_error = OSError("fixture peer observation")

    def open_path(path, *args, **kwargs):
        fd = open_fd(path, *args, **kwargs)
        parent = kwargs.get("dir_fd")
        if path == "/":
            opened[fd] = set()
        elif parent in opened:
            opened[fd] = opened[parent]
        if fd in opened:
            opened[fd].add(fd)
            if path in (first.parents[1].name, second.parents[1].name):
                peer_scopes.append(opened[fd])
            if path == first.parents[1].name or parent in sampled:
                sampled.add(fd)
        return fd

    def close_path(fd):
        close_fd(fd)
        if fd in opened:
            opened.pop(fd).remove(fd)
        if fd in sampled:
            sampled.remove(fd)
            if len(failures) < 2:
                error = (close_error, next_error)[len(failures)]
                failures.append(error)
                raise error

    def probe(parent, name, **kwargs):
        if name == first.name:
            info = os.fstat(parent)
            if os.path.samestat(info, first_parent):
                first_probes.append(True)
                if failure == "late-check" and len(first_probes) == 3:
                    faulted.append(failure)
                    raise prior_error
            if os.path.samestat(info, second_parent) and failure == "later-sample":
                faulted.append(failure)
                raise prior_error
        return identity(parent, name, **kwargs)

    monkeypatch.setattr(os, "open", open_path)
    monkeypatch.setattr(os, "close", close_path)
    monkeypatch.setattr(module, "_converted_entry_identity", probe)
    with pytest.raises(KeyboardInterrupt if control else module.CapabilityError) as error:
        fixture.prepare(prior, "update")
    assert failures == [close_error, next_error]
    assert len(peer_scopes) == 2 and all(not scope for scope in peer_scopes)
    assert not sampled
    assert faulted == ([] if failure == "close" else [failure])
    if control:
        assert error.value is next_error
    else:
        assert (error.value.reason, error.value.member) == ("invalid", "project-lock")
        expected_cause = {
            "close": close_error,
            "late-check": prior_error,
            "later-sample": None,
        }[failure]
        assert error.value.__cause__ is expected_cause
    assert not fixture.continued and all(step != "admit" for step, _ in fixture.trace)


@POSIX
def test_detached_candidate_rechecks_protected_receipt_after_selection(
    detached_candidate, monkeypatch
):
    fixture, prior = detached_candidate
    manager = fixture.state.manager
    core = {CORE: prior["materialized_plugins"][CORE]}
    _, peer_row, _ = add_candidate_peer(
        fixture, prior, "fixture-candidate-peer", commit=REMOTE, plugins=core
    )
    fixture.enroll(prior)
    receipt = manager.active_receipt_path
    original = receipt.read_bytes()
    binding = module.CapabilityManager._converted_caller_binding
    plan = module.CapabilityManager._converted_registration_plan
    observed = []

    def bind(lock, row, ledger):
        checked = binding(lock, row, ledger)
        if row == peer_row:
            assert receipt.read_bytes() == original
            receipt.write_bytes(original + b"\n")
            observed.append("selected")
        return checked

    def record_plan(self, *args, **kwargs):
        observed.append("planned")
        return plan(self, *args, **kwargs)

    monkeypatch.setattr(module.CapabilityManager, "_converted_caller_binding", staticmethod(bind))
    monkeypatch.setattr(module.CapabilityManager, "_converted_registration_plan", record_plan)
    with pytest.raises(module.CapabilityError) as error:
        fixture.prepare(prior, "update")
    assert observed == ["selected"]
    assert (error.value.reason, error.value.member) == ("mismatch", "prior-state")
    assert not fixture.continued and all(step != "admit" for step, _ in fixture.trace)


@POSIX
def test_detached_off_commit_history_is_not_a_lagging_drop(detached_candidate):
    fixture, prior = detached_candidate
    peer, row, _ = add_candidate_peer(
        fixture, prior, "fixture-old", commit="7" * 40, plugins={"fixture-retired": "8" * 64}
    )
    row["detached"] = True
    fixture.enroll(prior)
    fixture.prepare(prior, "update")
    [(_, admission, _)] = fixture.continued
    assert admission.plan.lagging_dropped == ()
    assert admission.plan.registration_union == (CORE,)
    assert json.loads(admission.plan.registry)["consumers"][peer] == row


@POSIX
@pytest.mark.parametrize("fault", ["unknown", "caller", "marker-value"])
def test_detached_plan_refuses_invalid_verified_set(
    converted_plan, converted_guard, monkeypatch, fault
):
    probe = standalone_admission(converted_plan, converted_guard, monkeypatch)
    row = probe.captures["registry"]["consumers"][probe.current]
    peer = str(probe.work.root / "fixture-peer")
    if fault == "marker-value":
        lagging_row(probe.captures, peer, probe.hashes, commit=REMOTE)["detached"] = 1
    with pytest.raises(module.CapabilityError) as error:
        probe.manager._converted_registration_plan(
            probe.candidate,
            REMOTE,
            "code_app",
            [CORE],
            probe.hashes,
            verified_prior_enrollment=module._ConvertedPriorEnrollment(row["binding"]),
            detached_peers=(probe.current if fault == "caller" else peer,),
            **probe.captures,
        )
    assert (error.value.reason, error.value.member) == ("invalid", "registry")


@POSIX
def test_detached_prior_refuses_caller_return_without_continuation(guarded_prior):
    state, install, verify = guarded_prior
    prior = state.capture()
    prior["registry"]["consumers"][str(state.work.project)]["detached"] = True
    install(prior)
    with pytest.raises(module.CapabilityError) as error:
        verify(prior)
    assert (error.value.reason, error.value.member) == ("invalid", "registry")


@POSIX
@pytest.mark.parametrize("fault", ["marker-value", "selected-path", "missing", "binding"])
def test_detached_returning_caller_refuses_invalid_own_evidence(
    detached_candidate, monkeypatch, fault
):
    fixture, prior = detached_candidate
    manager = fixture.state.manager
    row = prior["registry"]["consumers"][str(manager.project_root)]
    row["detached"] = 1 if fault == "marker-value" else True
    fixture.enroll(prior)
    if fault == "missing":
        manager.lock_path.unlink()
    elif fault != "marker-value":
        lock = json.loads(manager.lock_path.read_bytes())
        if fault == "binding":
            lock["consumer_binding"] = "9" * 64
        else:
            lock["plugins"][CORE]["path"] = "plugins/fixture-elsewhere"
        manager.lock_path.write_text(json.dumps(lock))
    planned = []
    plan = module.CapabilityManager._converted_registration_plan

    def record_plan(self, *args, **kwargs):
        planned.append(True)
        return plan(self, *args, **kwargs)

    monkeypatch.setattr(module.CapabilityManager, "_converted_registration_plan", record_plan)
    with pytest.raises(module.CapabilityError) as error:
        fixture.prepare(prior, "sync")
    assert (error.value.reason, error.value.member) == {
        "marker-value": ("invalid", "registry"),
        "selected-path": ("invalid", "project-lock"),
        "missing": ("invalid", "project-lock"),
        "binding": ("invalid", "current-enrollment"),
    }[fault]
    assert planned == [] and not fixture.continued
    assert all(step != "admit" for step, _ in fixture.trace)


@POSIX
def test_detached_candidate_can_reobserve_its_own_prior_pins(detached_candidate, monkeypatch):
    fixture, prior = detached_candidate
    core = {CORE: prior["materialized_plugins"][CORE]}
    peer, row, lock = add_candidate_peer(
        fixture, prior, "fixture-peer", commit=ACTIVE, plugins=core
    )
    fixture.enroll(prior)
    reads = observe_candidate_peer(monkeypatch, lock)
    fixture.prepare(prior, "sync")
    [(verified, admission, _)] = fixture.continued
    assert len(reads) == 2
    assert verified[1].detached_peers == ()
    assert json.loads(admission.plan.registry)["consumers"][peer] == row


@POSIX
@pytest.mark.parametrize("intact", [True, False], ids=["attached", "detached"])
def test_detached_candidate_preserves_prior_capture_maps(detached_candidate, monkeypatch, intact):
    fixture, prior = detached_candidate
    core = {CORE: prior["materialized_plugins"][CORE]}
    peer, row, lock = add_candidate_peer(
        fixture, prior, "fixture-peer", commit=REMOTE, plugins=core
    )
    if not intact:
        lock.write_bytes(b"{")
    fixture.enroll(prior)
    capture = module.CapabilityManager._capture_and_verify_converted_prior
    mappings = []
    fields = ("project_locks", "verified_project_paths")

    def record_capture(self, *args, continuation, **kwargs):
        def inspect(verified, captured, recheck, **reader):
            before = [captured[field].copy() for field in fields]
            continuation(verified, captured, recheck, **reader)
            mappings.append((before, [captured[field].copy() for field in fields]))

        return capture(self, *args, continuation=inspect, **kwargs)

    monkeypatch.setattr(
        module.CapabilityManager, "_capture_and_verify_converted_prior", record_capture
    )
    fixture.prepare(prior, "update")
    [(before, after)] = mappings
    assert before == after
    assert all(peer not in field for field in after)
    [(_, admission, _)] = fixture.continued
    expected = row if intact else row | {"detached": True}
    assert json.loads(admission.plan.registry)["consumers"][peer] == expected


@pytest.fixture
def detached_publication(guarded_prior, monkeypatch):
    from support_capability_generation import guard_stable
    from support_host_approval import CONFIG, public_transaction_manager
    from support_host_approval import prepared_candidate as prepared_candidate
    from support_host_approval import private_transaction as private_transaction

    prepared = prepared_candidate.__wrapped__(guarded_prior, monkeypatch)
    case = private_transaction.__wrapped__(prepared, monkeypatch)

    def configure(
        *,
        peers=True,
        history=False,
        marked=True,
        extra_plugin=False,
        same_commit=True,
        second_peer=False,
        prior_origin=None,
        returning=False,
    ):
        state = case.state
        prior = state.capture()
        current = str(state.work.project)
        active_commit = REMOTE if same_commit else ACTIVE
        prior["registry"]["active_commit"] = active_commit
        prior["registry"]["consumers"][current]["commit"] = active_commit
        state.metadata["export_commit"] = active_commit
        receipt = json.loads(prior["receipt"])
        receipt.update(commit=active_commit, export_commit=active_commit)
        if prior_origin is not None:
            import hashlib

            config = json.loads(prior["active_config"])
            config["source"]["url"] = prior_origin
            prior["active_config"] = data = json.dumps(config).encode()
            (state.work.provider / CONFIG).write_bytes(data)
            receipt.update(
                provider=prior_origin,
                source_url=prior_origin,
                config_sha256=hashlib.sha256(data).hexdigest(),
            )
            state.metadata["provider"] = prior_origin
        lock = peer = None
        rows = {}
        if peers:
            plugins = receipt["plugins"]
            if extra_plugin:
                plugins = plugins | {PEER: prior["materialized_plugins"][PEER]}
            peer, row, lock = add_candidate_peer(
                prepared, prior, "fixture-peer", commit=active_commit, plugins=plugins
            )
            receipt["plugins"] = prior["registry"]["active_plugins"]
            rows[peer] = row
            lagging, row, _ = add_candidate_peer(
                prepared,
                prior,
                "fixture-lagging",
                commit=ACTIVE if same_commit else "7" * 40,
                plugins={CORE: plugins[CORE]},
            )
            rows[lagging] = row
        if second_peer:
            second, row, _ = add_candidate_peer(
                prepared, prior, "fixture-second", commit=active_commit, plugins=receipt["plugins"]
            )
            rows[second] = row
        if history:
            retained = str(state.work.root / "fixture-history")
            rows[retained] = lagging_row(
                prior, retained, {"fixture-retired": "9" * 64}, binding="c" * 64
            )
            rows[retained]["detached"] = True
        receipt["discovery"] = {key: {"fixture": "discovered"} for key in rows}
        receipt["installation_sessions"] = {key: {"claude": "fixture-peer-session"} for key in rows}
        if returning:
            prior["registry"]["consumers"][current]["detached"] = True
            receipt["discovery"][current] = {"fixture": "stale-caller-discovery"}
        prior["receipt"] = json.dumps(receipt).encode()
        prepared.enroll(prior)
        if prior_origin is not None:
            caller = json.loads(prior["project_locks"][current])
            caller["source"]["url"] = prior_origin
            data = json.dumps(caller).encode()
            prior["project_locks"][current] = prior["verified_project_paths"][current] = data
            state.manager.lock_path.write_bytes(data)
        path = state.work.next_provider / CONFIG
        candidate = json.loads(path.read_bytes())
        pack = candidate["profiles"]["packs"]["code_app"]
        pack["plugins"] = [CORE, PEER] if extra_plugin else [CORE]
        path.write_text(json.dumps(candidate))
        bound = case.configure(prior)
        if extra_plugin:
            candidate = json.loads(path.read_bytes())
            candidate["profiles"]["packs"]["code_app"]["plugins"] = [CORE]
            path.write_text(json.dumps(candidate))
        home = public_transaction_manager(case, prior, bound)
        start = guard_stable(home) if marked else None
        return SimpleNamespace(
            case=case,
            home=home,
            bound=bound,
            start=start,
            peer=peer,
            lock=lock,
            rows=rows,
            receipt=receipt,
        )

    return configure


def change_peer_at_publication(monkeypatch, case, point, *, inventory_drift=None):
    from contextlib import contextmanager

    from support_host_approval import competing_root_lock

    manager = module.CapabilityManager
    stage = manager._converted_stage_guarded
    begin = module._GenerationTransition._generation_begin
    install = manager._converted_install_and_verify
    client = case.case.state.client
    verify, commit = client.verify_bytes, client.commit
    original = case.lock.read_bytes()
    changes = []
    inventory = None

    def change():
        changes.append(point)
        case.lock.write_bytes(b"{")
        if inventory_drift == "digest":
            inventory[CORE] = "0" * 64
        elif inventory_drift == "names":
            del inventory[PEER]

    @contextmanager
    def staged(owner, *args, expected_plugins, **kwargs):
        nonlocal inventory
        inventory = expected_plugins
        with stage(owner, *args, expected_plugins=expected_plugins, **kwargs) as path:
            if point == "stage":
                change()
            yield path

    def busy(transition):
        begin(transition)
        if point == "published":
            change()

    def verified(*args):
        if point == "stage" and args[1] == "published":
            case.lock.write_bytes(original)
        verify(*args)

    def runtime(owner, *args, **kwargs):
        if point == "published":
            case.lock.write_bytes(original)
        result = install(owner, *args, **kwargs)
        if point == "runtime":
            change()
        return result

    def committing(**kwargs):
        if point == "runtime":
            case.lock.write_bytes(original)
        verdict = commit(**kwargs)
        if point == "commit":
            with competing_root_lock(case.case.state.work.state) as exclusive:
                with pytest.raises(BlockingIOError):
                    exclusive()
                change()
        return verdict

    monkeypatch.setattr(manager, "_converted_stage_guarded", staged)
    monkeypatch.setattr(module._GenerationTransition, "_generation_begin", busy)
    monkeypatch.setattr(manager, "_converted_install_and_verify", runtime)
    monkeypatch.setattr(client, "verify_bytes", verified)
    monkeypatch.setattr(client, "commit", committing)
    return changes


@POSIX
@pytest.mark.parametrize("marked", [True, False], ids=["marked", "unmarked"])
def test_detached_converted_intact_publication_matches_base(detached_publication, marked):
    from hashlib import sha256

    from support_capability_generation import converted_generation, converted_payload, run_converted

    case = detached_publication(marked=marked)
    result = run_converted(case.home)
    assert result["applied"] and result["cleanup"].complete, result
    assert result["registration_status"] == "restart-required"
    assert (
        not {"reason", "diagnostics", "detached_peers", "detached_plugins_dropped"} & result.keys()
    )
    receipt, registry, ledger, caller = [json.loads(path.read_bytes()) for path in case.case.paths]
    assert {key: registry["consumers"][key] for key in case.rows} == case.rows
    assert receipt["discovery"] == case.receipt["discovery"]
    current = str(case.home.project_root)
    assert receipt["installation_sessions"] == case.receipt["installation_sessions"] | {
        current: {module._RUNTIMES[0]: "fixture-session"}
    }
    assert receipt["plugins"] == registry["active_plugins"] == case.receipt["plugins"]
    assert ledger["consumers"] == {
        key: row["binding"] for key, row in registry["consumers"].items()
    }
    assert caller["consumer_binding"] == ledger["consumers"][current]
    assert (case.home.active_path / "plugins/mir-core/bin/project-hooks").read_bytes() == (
        b"fixture host payload"
    )
    assert all(names == {CORE} for names in case.bound.runtime.names.values())
    tree, documents = converted_payload(case.home)
    observed = repr((sorted(tree.items()), documents, result, case.bound.runtime.events))
    stable = observed.replace(str(case.case.state.work.root), "fixture-root")
    # The accepted base produced these bytes with either generation mode.
    assert sha256(stable.encode()).hexdigest() == (
        "502672f32df02e08126673988538faace38aec7e5ab01cbcad132e5222a31a14"
    )
    if marked:
        marker = converted_generation(case.home)
        assert marker["phase"] == "stable" and marker["epoch"] != case.start["epoch"]


@POSIX
@pytest.mark.parametrize("point", ["stage", "published", "runtime", "commit"])
def test_detached_converted_peer_changes_during_stage_runtime_or_commit(
    detached_publication, monkeypatch, point
):
    from support_capability_generation import converted_generation, run_converted

    case = detached_publication()
    changes = change_peer_at_publication(monkeypatch, case, point)
    result = run_converted(case.home)
    assert changes == [point]
    assert result["applied"] and result["cleanup"].complete, result
    receipt, registry = [json.loads(path.read_bytes()) for path in case.case.paths[:2]]
    assert registry["consumers"][case.peer] == case.rows[case.peer] | {"detached": True}
    assert case.peer not in receipt["discovery"]
    assert case.peer not in receipt["installation_sessions"]
    assert set(receipt["discovery"]) == case.rows.keys() - {case.peer}
    assert receipt["plugins"] == registry["active_plugins"] == case.receipt["plugins"]
    assert all(names == {CORE} for names in case.bound.runtime.names.values())
    marker = converted_generation(case.home)
    assert marker["phase"] == "stable" and marker["epoch"] != case.start["epoch"]


@POSIX
@pytest.mark.parametrize("point", ["stage", "published", "runtime", "commit"])
@pytest.mark.parametrize("drift", ["names", "digest"])
def test_detached_converted_late_refresh_preserves_admitted_union(
    detached_publication, monkeypatch, point, drift
):
    from support_capability_generation import converted_payload, run_converted

    case = detached_publication(extra_plugin=drift == "names")
    before = converted_payload(case.home)
    changes = change_peer_at_publication(monkeypatch, case, point, inventory_drift=drift)
    result = run_converted(case.home)
    assert changes == [point]
    assert not result["applied"] and result["reason"] == "mismatch", result
    assert result["recovery"].complete == (point != "commit"), result
    assert converted_payload(case.home) == before
    assert all(
        names == case.receipt["plugins"].keys() for names in case.bound.runtime.names.values()
    )


@POSIX
@pytest.mark.parametrize("refusal", ["approval", "union"])
def test_detached_converted_refused_commit_preserves_previous_registry_and_receipt(
    detached_publication, monkeypatch, refusal
):
    from support_capability_generation import converted_payload, run_converted

    from mir.core.capabilities.host_approval_client import HostApprovalRefusal

    case = detached_publication()
    changes = change_peer_at_publication(
        monkeypatch, case, "commit", inventory_drift="digest" if refusal == "union" else None
    )
    client = case.case.state.client
    commit = client.commit
    write = module._write_converted_file
    writes = []

    def refuse(**kwargs):
        commit(**kwargs)
        raise HostApprovalRefusal("mismatch", "fixture-approval")

    def record(state, path, payload, **options):
        if path in case.case.paths and not options.get("restore"):
            writes.append(path)
        return write(state, path, payload, **options)

    if refusal == "approval":
        monkeypatch.setattr(client, "commit", refuse)
    monkeypatch.setattr(module, "_write_converted_file", record)
    before = converted_payload(case.home)
    result = run_converted(case.home)
    assert changes == ["commit"]
    assert not result["applied"] and result["recovery"].active_restored, result
    assert result["recovery"].pending == (case.case.fixture.guard,), result
    assert not writes and converted_payload(case.home) == before
    assert not {"detached_peers", "detached_plugins_dropped"} & result.keys()


@POSIX
def test_detached_converted_result_uses_committed_state_without_warning(
    detached_publication, monkeypatch
):
    from support_capability_generation import run_converted

    case = detached_publication(history=True)
    change_peer_at_publication(monkeypatch, case, "commit")
    result = run_converted(case.home)
    assert result["applied"] and result["cleanup"].complete, result
    registry = json.loads(case.home.registry_path.read_bytes())
    detached = sorted(key for key, row in registry["consumers"].items() if row.get("detached"))
    assert detached == sorted([case.peer, str(case.case.state.work.root / "fixture-history")])
    assert result["detached_peers"] == detached
    assert result["detached_plugins_dropped"] == ["fixture-retired"]
    assert not {"warning", "warnings", "reason", "member", "diagnostics"} & result.keys()
    receipt = json.loads(case.home.active_receipt_path.read_bytes())
    assert not set(detached) & receipt["discovery"].keys()
    assert not set(detached) & receipt["installation_sessions"].keys()


@POSIX
def test_detached_converted_zero_samples_still_rechecks_shared_state(
    detached_publication, monkeypatch
):
    from contextlib import contextmanager

    from support_capability_generation import converted_generation, run_converted

    case = detached_publication(peers=False)
    stage = module.CapabilityManager._converted_stage_guarded
    receipt = case.home.active_receipt_path
    checks = []

    @contextmanager
    def changed(owner, *args, **kwargs):
        with stage(owner, *args, **kwargs) as path:
            checks.append(path)
            receipt.write_bytes(receipt.read_bytes() + b"\n")
            yield path

    monkeypatch.setattr(module.CapabilityManager, "_converted_stage_guarded", changed)
    result = run_converted(case.home)
    assert len(checks) == 1
    assert (result["applied"], result["reason"], result["member"]) == (
        False,
        "mismatch",
        "prior-state",
    )
    assert not case.bound.runtime.events
    marker = converted_generation(case.home)
    assert marker["phase"] == "interrupted" and marker["prior_epoch"] == case.start["epoch"]


@POSIX
@pytest.mark.parametrize("fault", ["formatting", "published-alias", "source", "hard-link"])
def test_detached_converted_final_sample_checks_lock_evidence(
    detached_publication, monkeypatch, fault
):
    from support_capability_generation import converted_payload, run_converted

    case = detached_publication()
    client = case.case.state.client
    commit = client.commit
    before = converted_payload(case.home)
    alias = case.lock.with_name("fixture-link")

    def after_verdict(**kwargs):
        verdict = commit(**kwargs)
        if fault == "formatting":
            lock = json.loads(case.lock.read_bytes())
            case.lock.write_text(json.dumps(lock, sort_keys=True, indent=2))
        elif fault == "published-alias":
            case.lock.unlink()
            os.link(case.home.active_path / "config/capability-sources.json", case.lock)
        elif fault == "hard-link":
            os.link(case.lock, alias)
        else:
            lock = json.loads(case.lock.read_bytes())
            lock["source"]["url"] = "https://example.invalid/another"
            case.lock.write_text(json.dumps(lock))
        return verdict

    monkeypatch.setattr(client, "commit", after_verdict)
    result = run_converted(case.home)
    if fault == "hard-link":
        assert alias.samefile(case.lock) and case.lock.stat().st_nlink == 2
    if fault in {"published-alias", "hard-link"}:
        assert not result["applied"], result
        assert (result["reason"], result["member"]) == ("invalid", "project-lock")
        assert converted_payload(case.home) == before
    else:
        assert result["applied"], result
        assert result.get("detached_peers") == ([case.peer] if fault == "source" else None)


@POSIX
@pytest.mark.parametrize("when", ["persisted", "before-busy", "published"])
def test_detached_converted_resamples_detached_root_under_commit_lock(
    detached_publication, monkeypatch, when
):
    from support_capability_generation import converted_payload, run_converted

    case = detached_publication(history=when == "persisted")
    key = (
        case.peer
        if when != "persisted"
        else next(key for key, row in case.rows.items() if row.get("detached"))
    )
    root = Path(key)
    client = case.case.state.client
    commit = client.commit
    before = converted_payload(case.home)
    point = {"before-busy": "stage", "published": "published"}.get(when)
    if point is None:
        root.mkdir()
    else:
        changes = change_peer_at_publication(monkeypatch, case, point)
        commit = client.commit

    def alias(**kwargs):
        verdict = commit(**kwargs)
        if root.exists():
            root.rename(root.with_name("fixture-displaced"))
        root.symlink_to(case.home.project_root, target_is_directory=True)
        return verdict

    forbidden_opens = []

    def forbid_open(name, *args, **kwargs):
        if Path(os.fsdecode(name)).name == root.name:
            forbidden_opens.append(name)
            raise AssertionError("persisted peer root was opened")
        return open_fd(name, *args, **kwargs)

    if point is None:
        open_fd = os.open
        monkeypatch.setattr(os, "open", forbid_open)
        monkeypatch.setattr(os, "supports_dir_fd", os.supports_dir_fd | {forbid_open})
    monkeypatch.setattr(client, "commit", alias)
    result = run_converted(case.home)

    assert not forbidden_opens
    if point is not None:
        assert changes == [point], result
    assert root.is_symlink()
    assert not result["applied"], result
    assert (result["reason"], result["member"]) == ("invalid", "project-lock")
    assert converted_payload(case.home) == before


@POSIX
@pytest.mark.parametrize("initial", ["malformed", "absent", "attached", "persisted"])
def test_detached_converted_final_batch_closes_all_named_checks(
    detached_publication, monkeypatch, initial
):
    from support_capability_generation import converted_payload, run_converted

    case = detached_publication(history=initial == "persisted", second_peer=True)
    if initial == "persisted":
        root = next(Path(key) for key, row in case.rows.items() if row.get("detached"))
    else:
        root = Path(case.peer)
    client = case.case.state.client
    commit = client.commit
    before = converted_payload(case.home)
    identity = module._converted_entry_identity
    final, fired = False, []

    def after_verdict(**kwargs):
        nonlocal final
        verdict = commit(**kwargs)
        if initial == "malformed":
            case.lock.write_bytes(b"{")
        elif initial == "absent":
            case.lock.unlink()
        final = True
        return verdict

    def probe(parent, name, **options):
        if final and not fired and name == "fixture-second":
            fired.append(name)
            if initial == "persisted":
                root.symlink_to(case.home.project_root, target_is_directory=True)
            else:
                if initial != "absent":
                    case.lock.unlink()
                case.lock.symlink_to(case.home.lock_path)
        return identity(parent, name, **options)

    monkeypatch.setattr(client, "commit", after_verdict)
    monkeypatch.setattr(module, "_converted_entry_identity", probe)
    result = run_converted(case.home)

    assert fired == ["fixture-second"]
    assert not result["applied"], result
    assert (result["reason"], result["member"]) == ("invalid", "project-lock")
    assert converted_payload(case.home) == before


@POSIX
@pytest.mark.parametrize("target", ["root", "dot-mir", "leaf"])
def test_detached_converted_final_sample_rejects_replaced_identity(
    detached_publication, monkeypatch, target
):
    from support_capability_generation import converted_payload, run_converted

    case = detached_publication()
    path = {"root": case.lock.parents[1], "dot-mir": case.lock.parent, "leaf": case.lock}[target]
    client = case.case.state.client
    commit = client.commit
    before = converted_payload(case.home)
    original = case.lock.read_bytes()

    def replace(**kwargs):
        verdict = commit(**kwargs)
        path.rename(path.with_name("fixture-displaced"))
        case.lock.parent.mkdir(parents=True, exist_ok=True)
        case.lock.write_bytes(original)
        return verdict

    monkeypatch.setattr(client, "commit", replace)
    result = run_converted(case.home)

    assert case.lock.read_bytes() == original
    assert not result["applied"], result
    assert (result["reason"], result["member"]) == ("invalid", "project-lock")
    assert converted_payload(case.home) == before


@POSIX
@pytest.mark.parametrize(
    ("history", "drift"),
    [
        (False, "inventory"),
        (True, "inventory"),
        (False, "runtime"),
        (True, "runtime"),
        (True, "historical"),
        (True, "historical-with-detach"),
    ],
)
def test_detached_converted_post_install_refuses_registration_drift(
    detached_publication, monkeypatch, history, drift
):
    from contextlib import contextmanager

    from support_capability_generation import converted_payload, run_converted

    case = detached_publication(history=history)
    before = converted_payload(case.home)
    manager = module.CapabilityManager
    stage = manager._converted_stage_guarded
    install = manager._converted_install_and_verify
    inventory, changed = None, []

    @contextmanager
    def staged(owner, *args, expected_plugins, **options):
        nonlocal inventory
        inventory = expected_plugins
        with stage(owner, *args, expected_plugins=expected_plugins, **options) as path:
            yield path

    def installed(owner, *args, **options):
        registration = install(owner, *args, **options)
        if drift in {"historical", "historical-with-detach"}:
            assert "fixture-retired" not in inventory
            inventory["fixture-retired"] = "9" * 64
            if drift == "historical-with-detach":
                case.lock.write_bytes(b"{")
        else:
            plugins = inventory if drift == "inventory" else registration["plugins"]
            assert plugins[CORE] != "0" * 64
            plugins[CORE] = "0" * 64
        changed.append(drift)
        return registration

    monkeypatch.setattr(manager, "_converted_stage_guarded", staged)
    monkeypatch.setattr(manager, "_converted_install_and_verify", installed)
    result = run_converted(case.home)

    assert changed == [drift]
    assert not result["applied"], result
    assert (result["reason"], result["member"]) == ("mismatch", "registry")
    assert all(event != "commit" for event, _ in case.case.events)
    assert converted_payload(case.home) == before


@POSIX
@pytest.mark.parametrize("checkpoint", ["candidate-selection", "late-sampling"])
def test_detached_converted_peer_batch_closes_with_shared_recheck(
    detached_publication, monkeypatch, checkpoint
):
    from support_capability_generation import run_converted

    late = checkpoint == "late-sampling"
    case = detached_publication(peers=late)
    receipt = case.home.active_receipt_path
    registry = case.home.registry_path
    old_registry = registry.read_bytes()
    manager = module.CapabilityManager
    client = case.case.state.client
    capture, commit = manager._capture_and_verify_converted_prior, client.commit
    probe = module._converted_entry_identity
    changed, final = [], False

    def drift():
        changed.append(checkpoint)
        receipt.write_bytes(receipt.read_bytes() + b"\n")

    def capture_and_change(owner, *args, continuation, **options):
        def selected(*args, read_selected_peers, **kwargs):
            def read(*args, **kwargs):
                drift()
                return read_selected_peers(*args, **kwargs)

            return continuation(*args, read_selected_peers=read, **kwargs)

        return capture(owner, *args, continuation=selected, **options)

    def committing(**kwargs):
        nonlocal final
        verdict = commit(**kwargs)
        final = True
        return verdict

    def probe_and_change(parent, name, **options):
        identity = probe(parent, name, **options)
        if final and not changed and name == case.lock.name:
            drift()
        return identity

    if late:
        monkeypatch.setattr(client, "commit", committing)
        monkeypatch.setattr(module, "_converted_entry_identity", probe_and_change)
    else:
        monkeypatch.setattr(manager, "_capture_and_verify_converted_prior", capture_and_change)
    result = run_converted(case.home)

    assert changed == [checkpoint]
    if not late:
        assert "admit" not in [event for event, _ in case.case.events]
    assert not result["applied"], result
    assert (result["reason"], result["member"]) == ("mismatch", "prior-state")
    assert registry.read_bytes() == old_registry


@POSIX
def test_detached_converted_unapplied_write_does_not_report_pending_markers(
    detached_publication, monkeypatch
):
    from support_capability_generation import converted_payload, run_converted

    case = detached_publication()
    change_peer_at_publication(monkeypatch, case, "commit")
    before = converted_payload(case.home)
    write = module._write_converted_file
    attempted = []

    def refuse(state, path, payload, **options):
        if path == case.home.registry_path and not options.get("restore"):
            assert json.loads(payload)["consumers"][case.peer]["detached"] is True
            attempted.append(path)
            raise OSError("fixture registry write refusal")
        return write(state, path, payload, **options)

    monkeypatch.setattr(module, "_write_converted_file", refuse)
    result = run_converted(case.home)

    assert attempted == [case.home.registry_path]
    assert not result["applied"], result
    assert not {"detached_peers", "detached_plugins_dropped"} & result.keys()
    assert converted_payload(case.home) == before


@POSIX
def test_detached_converted_metadata_rejects_published_root_identity(
    detached_publication, monkeypatch
):
    from support_capability_generation import converted_payload, run_converted

    case = detached_publication(history=True)
    root = next(Path(key) for key, row in case.rows.items() if row.get("detached"))
    root.mkdir()
    client = case.case.state.client
    commit, stat_path = client.commit, os.stat
    before = converted_payload(case.home)
    published, probes = None, []

    def committing(**kwargs):
        nonlocal published
        verdict = commit(**kwargs)
        published = case.home.active_path.stat()
        return verdict

    def alias(name, *args, **options):
        info = stat_path(name, *args, **options)
        if published is not None and name == root.name and options.get("dir_fd") is not None:
            probes.append(name)
            return replace_stat_identity(info, published)
        return info

    monkeypatch.setattr(os, "stat", alias)
    monkeypatch.setattr(client, "commit", committing)
    result = run_converted(case.home)

    assert probes
    assert not result["applied"], result
    assert (result["reason"], result["member"]) == ("invalid", "project-lock")
    assert converted_payload(case.home) == before


@POSIX
def test_detached_converted_late_lagging_lock_uses_prior_source(detached_publication):
    from support_capability_generation import run_converted

    source = "https://github.com/fixture-lab/fixture-prior.git"
    case = detached_publication(same_commit=False, prior_origin=source)
    assert json.loads(case.lock.read_bytes())["source"]["url"] == source
    result = run_converted(case.home)

    assert result["applied"], result
    assert "detached_peers" not in result
    registry = json.loads(case.home.registry_path.read_bytes())
    assert registry["active_commit"] == REMOTE
    assert registry["consumers"][case.peer] == case.rows[case.peer]


def test_detached_converted_refresh_drops_only_still_lagging_names(published):
    home, registry, _, bindings, peer, _ = published
    registry["consumers"][peer].update(commit=REMOTE, plugins={"fixture-retired": "9" * 64})
    registry["consumers"]["fixture-other"] = {
        "commit": REMOTE,
        "plugins": {"fixture-still-lagging": "8" * 64},
    }
    plan = module._ConvertedRegistrationPlan(
        (CORE,),
        json.dumps(registry).encode(),
        json.dumps(bindings).encode(),
        ("fixture-retired", "fixture-still-lagging"),
    )

    refreshed = home._converted_refresh_plan(plan, {peer}, registry["active_plugins"])

    assert json.loads(refreshed.registry)["consumers"][peer]["detached"] is True
    assert refreshed.lagging_dropped == ("fixture-still-lagging",)
    assert home._converted_refresh_plan(refreshed, {peer}, registry["active_plugins"]) is refreshed
    inventory = registry["active_plugins"] | {"fixture-unrelated": "7" * 64}
    assert home._converted_refresh_plan(refreshed, {peer}, inventory) is refreshed
    inventory["fixture-still-lagging"] = "8" * 64
    with pytest.raises(module.CapabilityError) as caught:
        home._converted_refresh_plan(refreshed, {peer}, inventory)
    assert (caught.value.reason, caught.value.member) == ("mismatch", "registry")


@POSIX
@pytest.mark.parametrize("field", ["schema_version", "consumer_binding", "source"])
def test_detached_converted_late_sampler_requires_bound_lock_under_schema2_selection(
    detached_publication, monkeypatch, field
):
    from dataclasses import replace

    from support_capability_generation import run_converted

    case = detached_publication()
    client = case.case.state.client
    commit = client.commit
    normalize = module.CapabilityManager._converted_lock_with_export_ref
    final = False

    def committing(**kwargs):
        nonlocal final
        verdict = commit(**kwargs)
        lock = json.loads(case.lock.read_bytes())
        lock[field] = {
            "schema_version": 1,
            "consumer_binding": "9" * 64,
            "source": {**lock["source"], "url": "https://example.invalid/fixture"},
        }[field]
        case.lock.write_text(json.dumps(lock))
        final = True
        return verdict

    def normalize_under_schema2(owner, lock):
        if final:
            owner.config = replace(owner.config, source_schema_version=2)
        return normalize(owner, lock)

    monkeypatch.setattr(client, "commit", committing)
    monkeypatch.setattr(
        module.CapabilityManager, "_converted_lock_with_export_ref", normalize_under_schema2
    )
    result = run_converted(case.home)

    assert result["applied"], result
    assert result.get("detached_peers") == [case.peer], result


@pytest.fixture
def direct_legacy_prior(legacy_apply, tmp_path, monkeypatch):
    from subprocess import CompletedProcess

    home, apply = legacy_apply
    assert apply()["status"] == "restart-required"
    published = with_peer(
        home,
        home._load_registry(),
        module._read_json(home.active_receipt_path),
        home._load_consumer_bindings(),
        home._load_lock(),
        tmp_path,
    )
    _, registry, receipt, bindings, peer, peer_lock = published
    assert read_union(published) == receipt["plugins"]
    root = str(home.active_path)
    markets = {
        "claude": dict(name="mir-yoke", source="directory", path=root, installLocation=root),
        "codex": dict(
            name="mir-yoke", root=root, marketplaceSource=dict(sourceType="local", source=root)
        ),
    }
    plugins = {
        "claude": [dict(id=f"{CORE}@mir-yoke", enabled=True, scope="user")],
        "codex": [dict(pluginId=f"{CORE}@mir-yoke", enabled=True)],
    }
    calls = []
    for path in (home.user_home, home.codex_home):
        path.mkdir(exist_ok=True)
    assert home._codex_home_identity_current(adopt=True)

    def persist_codex():
        source = markets["codex"]["marketplaceSource"]
        contents = [
            "[marketplaces.mir-yoke]",
            'source_type = "local"',
            f"source = {json.dumps(source['source'])}",
        ]
        for row in plugins["codex"]:
            contents.extend([f"[plugins.{json.dumps(row['pluginId'])}]", "enabled = true"])
        (home.codex_home / "config.toml").write_text("\n".join(contents) + "\n", encoding="utf-8")

    def run(argv, **options):
        executable = Path(argv[0]).name
        args = tuple(argv[1:])
        calls.append((executable, args))
        assert argv[0] == f"/fixture-runtime/{executable}"
        assert options["cwd"] == (home.user_home if executable == "claude" else home.codex_home)
        assert "env" not in options
        assert options["check"] is False
        if args == ("plugin", "marketplace", "list", "--json"):
            rows = [markets[executable]]
            payload = rows if executable == "claude" else {"marketplaces": rows}
        else:
            assert args == ("plugin", "list", "--json"), f"unexpected runtime command: {args}"
            rows = plugins[executable]
            payload = rows if executable == "claude" else {"installed": rows}
        return CompletedProcess(argv, 0, json.dumps(payload), "")

    persist_codex()
    monkeypatch.setattr(home, "which", lambda name: f"/fixture-runtime/{name}")
    monkeypatch.setattr(home, "command_runner", run)
    return SimpleNamespace(
        home=home,
        registry=registry,
        receipt=receipt,
        bindings=bindings,
        peer=peer,
        peer_lock=peer_lock,
        calls=calls,
        markets=markets,
        plugins=plugins,
        persist_codex=persist_codex,
    )


@pytest.mark.parametrize("runtime", ["claude", "codex"])
@pytest.mark.parametrize("fault", [None, "missing", "extra"])
def test_detached_legacy_schema3_prior_requires_exact_both_runtime_registrations(
    direct_legacy_prior, monkeypatch, runtime, fault
):
    fixture = direct_legacy_prior
    home = fixture.home
    fixture.peer_lock.unlink()
    read_json = module._read_json

    def reject_peer_read(path, **kwargs):
        assert path != fixture.peer_lock
        return read_json(path, **kwargs)

    monkeypatch.setattr(module, "_read_json", reject_peer_read)
    if fault == "missing":
        fixture.plugins[runtime].clear()
    if fault == "extra":
        extra = "fixture-extra@mir-yoke"
        fixture.plugins[runtime].append(
            dict(id=extra, enabled=True, scope="user")
            if runtime == "claude"
            else dict(pluginId=extra, enabled=True)
        )
    fixture.persist_codex()
    with home._capability_apply_guard():
        if fault is None:
            assert home._verify_legacy_schema3_prior() == fixture.receipt["plugins"]
        else:
            with pytest.raises(module.CapabilityError):
                home._verify_legacy_schema3_prior()
    assert sorted(fixture.calls) == sorted(
        (runtime, args)
        for runtime in ("claude", "codex")
        for args in (("plugin", "marketplace", "list", "--json"), ("plugin", "list", "--json"))
    )


@pytest.mark.parametrize(
    ("fault", "member"),
    [
        ("receipt-config", "active-config"),
        ("receipt-root", "active-receipt"),
        ("receipt-inventory", "active-receipt"),
        ("receipt-marketplace", "active-receipt"),
        ("ledger-missing", "bindings"),
        ("ledger-extra", "bindings"),
        ("ledger-binding", "bindings"),
        ("active-row-digest", "registry"),
        ("tree", "active-receipt"),
        ("caller-profile", "current-enrollment"),
    ],
)
def test_detached_legacy_schema3_prior_refuses_receipt_or_ledger_drift(
    direct_legacy_prior, tmp_path, fault, member
):
    fixture = direct_legacy_prior
    home = fixture.home
    if fault == "receipt-config":
        fixture.receipt["config_sha256"] = "0" * 64
    elif fault == "receipt-root":
        fixture.receipt["materialized_root"] = str(tmp_path)
    elif fault == "receipt-inventory":
        fixture.receipt["materialized_plugins"] = {CORE: "0" * 64}
    elif fault == "receipt-marketplace":
        fixture.receipt["marketplaces"] = {}
    elif fault == "ledger-missing":
        del fixture.bindings[fixture.peer]
    elif fault == "ledger-extra":
        fixture.bindings[str(tmp_path / "fixture-extra")] = "c" * 64
    elif fault == "ledger-binding":
        fixture.bindings[fixture.peer] = "c" * 64
    elif fault == "active-row-digest":
        fixture.registry["consumers"][fixture.peer]["plugins"] = {CORE: "0" * 64}
    elif fault == "caller-profile":
        module._atomic_write_json(
            home.lock_path, dict(home._load_lock(), profile="hybrid_pipeline")
        )
    else:
        skill = home.active_path / home.config.plugins[CORE] / "skills/fixture/SKILL.md"
        skill.write_text("# Changed fixture\n", encoding="utf-8")
    module._atomic_write_json(home.registry_path, fixture.registry)
    module._atomic_write_json(home.active_receipt_path, fixture.receipt)
    module._atomic_write_json(
        home.consumer_bindings_path, {"schema_version": 1, "consumers": fixture.bindings}
    )
    fixture.peer_lock.unlink()

    with home._capability_apply_guard(), pytest.raises(module.CapabilityError) as caught:
        home._verify_legacy_schema3_prior()
    assert caught.value.member == member
    assert not fixture.calls


@pytest.mark.parametrize(
    "fault", [None, "claude-source", "claude-scope", "codex-source", "codex-scope"]
)
def test_detached_legacy_scope_and_runtime_sources_remain_authoritative(
    direct_legacy_prior, tmp_path, fault
):
    from dataclasses import replace

    fixture = direct_legacy_prior
    home = fixture.home
    if fault == "claude-source":
        fixture.markets["claude"]["path"] = str(tmp_path / "fixture-other")
    elif fault == "claude-scope":
        fixture.plugins["claude"][0]["scope"] = "project"
    elif fault == "codex-source":
        other = str(tmp_path / "fixture-other")
        fixture.markets["codex"].update(
            root=other, marketplaceSource=dict(sourceType="local", source=other)
        )
        fixture.persist_codex()
    elif fault == "codex-scope":
        fixture.plugins["codex"][0]["scope"] = "project"
    candidate = replace(home.config, plugins={}, source_ref="fixture-candidate")
    home.config = candidate

    with home._capability_apply_guard():
        if fault is None:
            assert home._verify_legacy_schema3_prior() == fixture.receipt["plugins"]
        else:
            with pytest.raises(module.CapabilityError) as caught:
                home._verify_legacy_schema3_prior()
            assert caught.value.member == "runtime-registration"
    assert home.config is candidate


@pytest.mark.parametrize("schema", [1, 2])
def test_direct_legacy_schema12_preflight_still_requires_peer_lock(direct_legacy_prior, schema):
    fixture = direct_legacy_prior
    home = fixture.home
    fixture.registry["schema_version"] = schema
    module._atomic_write_json(home.registry_path, fixture.registry)
    commit = fixture.registry["active_commit"]
    hashes = fixture.receipt["plugins"]
    args = (commit, tuple(hashes), hashes, fixture.bindings, None)

    with home._capability_apply_guard():
        assert home._assert_global_version(*args) == fixture.registry
        fixture.peer_lock.unlink()
        with pytest.raises(module.CapabilityError, match="global consumer registry is invalid"):
            home._assert_global_version(*args)
    assert not fixture.calls


def test_detached_legacy_prior_rechecks_receipt_after_observing_both_runtimes(
    direct_legacy_prior, monkeypatch
):
    fixture = direct_legacy_prior
    home = fixture.home
    run = home.command_runner

    def change_receipt(argv, **options):
        result = run(argv, **options)
        if len(fixture.calls) == 4:
            module._atomic_write_json(
                home.active_receipt_path, dict(fixture.receipt, updated_at="fixture-new-state")
            )
        return result

    monkeypatch.setattr(home, "command_runner", change_receipt)
    with home._capability_apply_guard(), pytest.raises(module.CapabilityError) as caught:
        home._verify_legacy_schema3_prior()
    assert caught.value.member == "prior-state"
    assert len(fixture.calls) == 4


def assert_direct_prior_refusal(home, member):
    with pytest.raises(module.CapabilityError) as caught:
        home._verify_legacy_schema3_prior()
    assert caught.value.member == member
    assert caught.value.reason == "mismatch"
    assert caught.value.args == ("unverified legacy prior",)
    assert caught.value.__cause__ is None
    assert caught.value.__suppress_context__ or caught.value.__context__ is None


@pytest.mark.parametrize("runtime", ["claude", "codex"])
@pytest.mark.parametrize(
    "fault", ["bare", "bare-duplicate", "market-scope", "plugin-scope", "missing", "extra"]
)
def test_direct_prior_requires_runtime_membership_witnesses(direct_legacy_prior, runtime, fault):
    fixture = direct_legacy_prior
    row = fixture.plugins[runtime][0]
    identity = "id" if runtime == "claude" else "pluginId"
    member = "runtime-registration"
    if fault.startswith("bare"):
        bare = {key: value for key, value in row.items() if key != identity} | {"name": CORE}
        if fault == "bare":
            fixture.plugins[runtime][:] = [bare]
        else:
            fixture.plugins[runtime].append(bare)
        member = module._RUNTIMES[0 if runtime == "claude" else 1]
    elif fault == "market-scope":
        fixture.markets[runtime]["scope"] = "project"
    elif fault == "plugin-scope":
        row["scope"] = "project"
    else:
        if fault == "missing":
            fixture.plugins[runtime].clear()
        else:
            fixture.plugins[runtime].append(row | {identity: "fixture-extra@mir-yoke"})
        fixture.persist_codex()
    with fixture.home._capability_apply_guard():
        assert_direct_prior_refusal(fixture.home, member)


@pytest.mark.parametrize("qualified", [False, True])
def test_direct_prior_runtime_observer_keeps_default_membership_rules(
    direct_legacy_prior, qualified
):
    fixture = direct_legacy_prior
    home = fixture.home
    for runtime, identity in (("claude", "id"), ("codex", "pluginId")):
        row = fixture.plugins[runtime][0]
        del row[identity]
        row["name"] = CORE
        if qualified:
            row["marketplaceName"] = "mir-yoke"

    def read_list(runtime, *args):
        executable = "claude" if runtime == module._RUNTIMES[0] else "codex"
        result = home.command_runner(
            [home.which(executable), *args], cwd=home._runtime_cwd(executable), check=False
        )
        return json.loads(result.stdout)

    with home._capability_apply_guard():
        if qualified:
            assert home._verify_legacy_schema3_prior() == fixture.receipt["plugins"]
        else:
            observed = home._observe_prior_runtime(
                module._RUNTIMES,
                inputs=SimpleNamespace(homes={module._RUNTIMES[0]: home.user_home / ".claude"}),
                config=home.config,
                reads=(read_list, home._codex_config),
            )
            assert observed == dict.fromkeys(
                module._RUNTIMES, ("mir-yoke", str(home.active_path), (CORE,))
            )


@pytest.mark.parametrize("fault", ["scope-market", "scope-plugin", "bare-key", "symlink"])
def test_direct_prior_requires_safe_codex_persistence(direct_legacy_prior, tmp_path, fault):
    home = direct_legacy_prior.home
    config = home.codex_home / "config.toml"
    contents = config.read_bytes()
    member = module._RUNTIMES[1]
    if fault == "symlink":
        target = tmp_path / "fixture-codex.toml"
        target.write_bytes(contents)
        config.unlink()
        config.symlink_to(target)
    elif fault == "scope-market":
        config.write_bytes(contents.replace(b"[plugins.", b'scope = "project"\n[plugins.'))
    elif fault == "scope-plugin":
        config.write_bytes(contents + b'scope = "project"\n')
    else:
        config.write_bytes(contents + f'[plugins."{CORE}"]\nenabled = true\n'.encode("ascii"))
    with home._capability_apply_guard():
        assert_direct_prior_refusal(home, member)


@pytest.mark.parametrize(
    "pin", ["inventory", "claude-market", "codex-market", "config", "caller-lock", "active"]
)
def test_direct_prior_rechecks_each_pin_after_runtime_sample(
    direct_legacy_prior, monkeypatch, tmp_path, pin
):
    fixture = direct_legacy_prior
    home = fixture.home
    run = home.command_runner

    def mutate_after_sample(argv, **options):
        result = run(argv, **options)
        if len(fixture.calls) != 4:
            return result
        if pin == "active":
            previous = home.active_path.rename(tmp_path / "previous")
            shutil.copytree(previous, home.active_path)
        else:
            relative = {
                "inventory": f"{home.config.plugins[CORE]}/skills/fixture/SKILL.md",
                "claude-market": ".claude-plugin/marketplace.json",
                "codex-market": ".agents/plugins/marketplace.json",
                "config": "config/capability-sources.json",
            }
            if pin == "caller-lock":
                module._atomic_write_json(home.lock_path, dict(home._load_lock(), fixture="drift"))
            else:
                path = home.active_path / relative[pin]
                path.write_bytes(path.read_bytes() + b"\n")
        return result

    monkeypatch.setattr(home, "command_runner", mutate_after_sample)
    with home._capability_apply_guard():
        assert_direct_prior_refusal(home, "prior-state")
    assert len(fixture.calls) == 4


@pytest.mark.parametrize(
    "spelling", ["relative", "traversal", "doubled", "trailing", "root", "nul"]
)
def test_direct_prior_refuses_noncanonical_shared_keys(direct_legacy_prior, spelling):
    fixture = direct_legacy_prior
    home = fixture.home
    key = {
        "relative": "fixture-peer",
        "traversal": fixture.peer + os.sep + "..",
        "doubled": fixture.peer + os.sep * 2 + "fixture",
        "trailing": fixture.peer + os.sep,
        "root": Path(fixture.peer).anchor,
        "nul": fixture.peer + "\0",
    }[spelling]
    rows = fixture.registry["consumers"]
    rows[key] = rows.pop(fixture.peer)
    fixture.bindings[key] = fixture.bindings.pop(fixture.peer)
    read_union((home, fixture.registry, fixture.receipt, fixture.bindings, key, fixture.peer_lock))
    with home._capability_apply_guard():
        assert_direct_prior_refusal(home, "registry")
    assert not fixture.calls


@pytest.mark.parametrize(
    ("document", "marker", "member"),
    [
        ("registry", 3.0, "registry"),
        ("registry", 2, "registry"),
        ("receipt", 2.0, "active-receipt"),
        ("ledger", 1.0, "bindings"),
        ("ledger", True, "bindings"),
    ],
)
def test_direct_prior_requires_exact_integer_markers(direct_legacy_prior, document, marker, member):
    fixture = direct_legacy_prior
    home = fixture.home
    documents = {
        "registry": (home.registry_path, fixture.registry),
        "receipt": (home.active_receipt_path, fixture.receipt),
        "ledger": (home.consumer_bindings_path, {"consumers": fixture.bindings}),
    }
    path, payload = documents[document]
    module._atomic_write_json(path, dict(payload, schema_version=marker))
    with home._capability_apply_guard():
        assert_direct_prior_refusal(home, member)
    assert not fixture.calls


@pytest.mark.parametrize(
    "fault",
    [
        "missing-ref",
        "numeric-ref",
        "empty-ref",
        "wrong-url",
        "lagging-url",
        "extra-field",
        "sync-ref",
    ],
)
def test_direct_prior_requires_full_caller_source(direct_legacy_prior, fault):
    fixture = direct_legacy_prior
    home = fixture.home
    lock = home._load_lock()
    source = lock["source"]
    if fault == "missing-ref":
        del source["ref"]
    elif fault == "numeric-ref":
        source["ref"] = 1
    elif fault == "empty-ref":
        source["ref"] = ""
    elif fault in ("wrong-url", "lagging-url"):
        source["url"] = "https://example.invalid/different.git"
        if fault == "lagging-url":
            source["commit"] = "b" * 40
            fixture.registry["consumers"][module._consumer_key(home.project_root)]["commit"] = (
                source["commit"]
            )
            module._atomic_write_json(home.registry_path, fixture.registry)
    elif fault == "extra-field":
        source["fixture"] = "unexpected"
    else:
        source["ref"] = "fixture-sync-ref"
    module._atomic_write_json(home.lock_path, lock)
    with home._capability_apply_guard():
        if fault == "sync-ref":
            assert home._verify_legacy_schema3_prior() == fixture.receipt["plugins"]
        else:
            assert_direct_prior_refusal(home, "current-enrollment")
            assert not fixture.calls


def test_direct_prior_refuses_nonregular_fresh_caller_lock(direct_legacy_prior):
    fixture = direct_legacy_prior
    home = fixture.home
    key = module._consumer_key(home.project_root)
    del fixture.registry["consumers"][key]
    del fixture.bindings[key]
    read_union(
        (home, fixture.registry, fixture.receipt, fixture.bindings, fixture.peer, fixture.peer_lock)
    )
    home.lock_path.unlink()
    with home._capability_apply_guard():
        assert home._verify_legacy_schema3_prior() == fixture.receipt["plugins"]
        fixture.calls.clear()
        home.lock_path.mkdir()
        assert_direct_prior_refusal(home, "current-enrollment")
        assert not fixture.calls


@pytest.mark.parametrize(
    ("fault", "member"),
    [
        ("registry-json", "registry"),
        ("receipt-json", "active-receipt"),
        ("ledger-json", "bindings"),
        ("ledger-vanished", "bindings"),
        ("lock-json", "current-enrollment"),
        ("config-unbound", "active-config"),
        ("final-digest", "prior-state"),
        ("missing-cli", "claude-code"),
        ("runtime-json", "claude-code"),
        ("runtime-io", "claude-code"),
        ("interrupt", None),
        ("system-exit", None),
    ],
)
def test_direct_prior_normalizes_only_ordinary_failures(
    direct_legacy_prior, monkeypatch, fault, member
):
    fixture = direct_legacy_prior
    home = fixture.home
    documents = {
        "registry-json": home.registry_path,
        "receipt-json": home.active_receipt_path,
        "ledger-json": home.consumer_bindings_path,
        "lock-json": home.lock_path,
    }
    error = OSError("fixture path /fixture-private/member")
    if fault in documents:
        documents[fault].write_bytes(b"{")
    elif fault == "config-unbound":
        module._atomic_write_json(
            home.active_receipt_path, dict(fixture.receipt, config_sha256="0" * 64)
        )
    elif fault == "ledger-vanished":
        read_json = module._read_json

        def remove_ledger(path, **options):
            if path == home.consumer_bindings_path:
                path.unlink()
            return read_json(path, **options)

        monkeypatch.setattr(module, "_read_json", remove_ledger)
    elif fault == "final-digest":
        digest = module._file_digest

        def unreadable_after_sample(path):
            if len(fixture.calls) == 4 and path.name == "capability-sources.json":
                raise error
            return digest(path)

        monkeypatch.setattr(module, "_file_digest", unreadable_after_sample)
    elif fault == "missing-cli":
        monkeypatch.setattr(home, "which", lambda _: None)
    else:

        def runtime_fault(argv, **options):
            if fault == "runtime-json":
                return SimpleNamespace(returncode=0, stdout="{")
            if fault == "interrupt":
                raise KeyboardInterrupt
            if fault == "system-exit":
                raise SystemExit(29)
            raise error

        monkeypatch.setattr(home, "command_runner", runtime_fault)

    with home._capability_apply_guard():
        if fault == "interrupt":
            with pytest.raises(KeyboardInterrupt):
                home._verify_legacy_schema3_prior()
        elif fault == "system-exit":
            with pytest.raises(SystemExit) as caught:
                home._verify_legacy_schema3_prior()
            assert caught.value.code == 29
        else:
            assert_direct_prior_refusal(home, member)


@POSIX
@pytest.mark.parametrize("detached", [False, True])
def test_direct_prior_proves_peer_only_membership_without_reading_an_intact_lock(
    direct_legacy_prior, tmp_path, monkeypatch, detached
):
    fixture = direct_legacy_prior
    home = fixture.home
    catalog = tmp_path / "fixture-catalog"
    provider(catalog)
    shutil.copytree(catalog / "plugins" / PEER, home.active_path / "plugins" / PEER)
    config = home.active_path / "config/capability-sources.json"
    payload = json.loads(config.read_bytes())
    payload["plugins"][PEER] = dict(path=f"plugins/{PEER}", package_kind="skills", skills=[PEER])
    module._atomic_write_json(config, payload)
    fixture.receipt["config_sha256"] = module._file_digest(config)
    for relative in module._MARKETPLACE_PATHS:
        path = home.active_path / relative
        rows = json.loads(path.read_bytes())
        extra = json.loads((catalog / relative).read_bytes())["plugins"]
        rows["plugins"].extend(row for row in extra if row["name"] == PEER)
        module._atomic_write_json(path, rows)
        fixture.receipt["marketplaces"][relative]["sha256"] = module._file_digest(path)
    digest = module._tree_digest(home.active_path / "plugins" / PEER)
    fixture.receipt["materialized_plugins"][PEER] = digest
    expected = fixture.receipt["plugins"] | {PEER: digest}
    fixture.receipt["plugins"] = fixture.registry["active_plugins"] = expected
    row = fixture.registry["consumers"][fixture.peer]
    row["plugins"] = {PEER: digest}
    if detached:
        row.update(detached=True, plugins={PEER: "c" * 64})
    fixture.plugins["claude"].append(dict(id=f"{PEER}@mir-yoke", enabled=True, scope="user"))
    fixture.plugins["codex"].append(dict(pluginId=f"{PEER}@mir-yoke", enabled=True))
    fixture.persist_codex()
    read_union(
        (home, fixture.registry, fixture.receipt, fixture.bindings, fixture.peer, fixture.peer_lock)
    )
    assert fixture.peer_lock.is_file()
    read_json = module._read_json

    def reject_peer_read(path, **options):
        assert path != fixture.peer_lock
        return read_json(path, **options)

    monkeypatch.setattr(module, "_read_json", reject_peer_read)
    with home._capability_apply_guard():
        assert home._verify_legacy_schema3_prior() == expected
        fixture.plugins["claude"].pop()
        assert_direct_prior_refusal(home, "runtime-registration")


@pytest.mark.parametrize(
    "document", ["registry", "receipt", "caller-lock", "detached", "registry-value"]
)
def test_direct_prior_rechecks_document_snapshots_type_sensitively(
    direct_legacy_prior, monkeypatch, document
):
    fixture = direct_legacy_prior
    home = fixture.home
    if document == "detached":
        fixture.registry["consumers"][fixture.peer].update(detached=True, plugins={CORE: "c" * 64})
        read_union((home, fixture.registry, fixture.receipt, fixture.bindings, fixture.peer, None))
        with home._capability_apply_guard():
            assert home._verify_legacy_schema3_prior() == fixture.receipt["plugins"]
        assert home._load_registry()["consumers"][fixture.peer]["detached"] is True
        fixture.calls.clear()
    path = {
        "receipt": home.active_receipt_path,
        "caller-lock": home.lock_path,
    }.get(document, home.registry_path)
    run = home.command_runner

    def change_type_after_sample(argv, **options):
        result = run(argv, **options)
        if len(fixture.calls) == 4:
            payload = json.loads(path.read_bytes())
            if document == "detached":
                payload["consumers"][fixture.peer]["detached"] = 1
            elif document == "registry-value":
                payload["fixture"] = "drift"
            else:
                payload["schema_version"] = float(payload["schema_version"])
            module._atomic_write_json(path, payload)
        return result

    monkeypatch.setattr(home, "command_runner", change_type_after_sample)
    with home._capability_apply_guard():
        assert_direct_prior_refusal(home, "prior-state")
    assert len(fixture.calls) == 4


@pytest.mark.parametrize(
    "spelling",
    [f"{CORE}@", "@mir-yoke", f"{CORE}@fixture@other", f"fixture@{CORE}@mir-yoke"],
)
def test_direct_prior_requires_one_named_marketplace_per_codex_key(direct_legacy_prior, spelling):
    home = direct_legacy_prior.home
    config = home.codex_home / "config.toml"
    added = f'[plugins."{spelling}"]\nenabled = true\n'
    config.write_bytes(config.read_bytes() + added.encode("ascii"))
    with home._capability_apply_guard():
        assert_direct_prior_refusal(home, module._RUNTIMES[1])


@pytest.mark.parametrize(
    "fault",
    ["scalar-plugin", "scalar-market", "claude-run", "codex-run", "claude-which", "codex-which"],
)
def test_direct_prior_keeps_runtime_member_for_malformed_metadata_and_callbacks(
    direct_legacy_prior, monkeypatch, fault
):
    fixture = direct_legacy_prior
    home = fixture.home
    config = home.codex_home / "config.toml"
    plugin = f'[plugins."{CORE}@mir-yoke"]\nenabled = true\n'
    executable = fault.partition("-")[0]
    member = module._RUNTIMES[0 if executable == "claude" else 1]
    error = RuntimeError("fixture callback /fixture-private/runtime")
    if fault == "scalar-plugin":
        contents = config.read_text(encoding="utf-8")
        assert plugin in contents
        scalar = f'[plugins]\n"{CORE}@mir-yoke" = true\n'
        config.write_text(contents.replace(plugin, scalar), encoding="utf-8")
    elif fault == "scalar-market":
        config.write_text('[marketplaces]\n"mir-yoke" = "fixture"\n' + plugin, encoding="utf-8")
    elif fault.endswith("-run"):
        run = home.command_runner

        def fail_run(argv, **options):
            if Path(argv[0]).name == executable:
                raise error
            return run(argv, **options)

        monkeypatch.setattr(home, "command_runner", fail_run)
    else:

        def fail_which(name):
            if name == executable:
                raise error
            return f"/fixture-runtime/{name}"

        monkeypatch.setattr(home, "which", fail_which)
    with home._capability_apply_guard():
        assert_direct_prior_refusal(home, member)


def test_direct_prior_reads_a_fresh_caller_lock_once_observed_as_regular(
    direct_legacy_prior, monkeypatch
):
    fixture = direct_legacy_prior
    home = fixture.home
    key = module._consumer_key(home.project_root)
    contents = home.lock_path.read_bytes()
    del fixture.registry["consumers"][key]
    del fixture.bindings[key]
    read_union(
        (home, fixture.registry, fixture.receipt, fixture.bindings, fixture.peer, fixture.peer_lock)
    )
    home.lock_path.unlink()
    run, read_json = home.command_runner, module._read_json

    def create_lock_after_sample(argv, **options):
        result = run(argv, **options)
        if len(fixture.calls) == 4:
            home.lock_path.write_bytes(contents)
        return result

    def replace_during_read(path, **options):
        if path == home.lock_path and path.is_file():
            path.unlink()
            path.mkdir()
        return read_json(path, **options)

    monkeypatch.setattr(home, "command_runner", create_lock_after_sample)
    monkeypatch.setattr(module, "_read_json", replace_during_read)
    with home._capability_apply_guard():
        assert_direct_prior_refusal(home, "prior-state")
    assert len(fixture.calls) == 4
    assert home.lock_path.is_dir()


@pytest.mark.parametrize(
    ("spelling", "valid"),
    [
        ("C:\\Work\\Peer", True),
        ("C:\\Work\\Peer.Data\\Con-Peer", True),
        ("\\\\Fixture-Server\\Share\\Work\\Peer", True),
        ("C:\\Work\\Peer:stream", False),
        ("C:\\Work\\Peer::$DATA", False),
        ("\\\\Fixture-Server\\Share\\Peer:stream", False),
        ("C:\\Work\\Peer.", False),
        ("C:\\Work\\Peer \\Nested", False),
        ("C:\\Work\\Pe*er", False),
        ("C:\\Work\\A<B", False),
        ("C:\\Work\\A\x01B", False),
        ("C:\\Work\\NUL", False),
        ("C:\\Work\\COM1.txt\\Peer", False),
        ("\\\\?\\C:\\Work\\Peer", False),
        ("\\\\.\\C:\\Work\\Peer", False),
        ("\\\\.\\UNC\\Fixture-Server\\Share\\Peer", False),
    ],
)
def test_direct_prior_applies_windows_component_syntax_to_shared_keys(
    direct_legacy_prior, monkeypatch, spelling, valid
):
    import ntpath
    from pathlib import PureWindowsPath

    fixture = direct_legacy_prior
    home = fixture.home
    key = ntpath.normcase(spelling)
    rows = fixture.registry["consumers"]
    # Fresh caller: the Windows-spelled peer is the only shared key.
    del rows[module._consumer_key(home.project_root)]
    del fixture.bindings[module._consumer_key(home.project_root)]
    home.lock_path.unlink()
    rows[key] = rows.pop(fixture.peer)
    fixture.bindings[key] = fixture.bindings.pop(fixture.peer)
    read_union((home, fixture.registry, fixture.receipt, fixture.bindings, key, None))
    host_os, host_path, read_json = module.os, module.Path, module._read_json
    windows_os = SimpleNamespace(**{**vars(os), "path": ntpath})
    seen = []

    def host_flavor():
        monkeypatch.setattr(module, "os", host_os)
        monkeypatch.setattr(module, "Path", host_path)

    def windows_between_reads(path, **options):
        # Windows flavor covers exactly the key predicate: after the registry read,
        # until the receipt read that follows it.
        if path == home.active_receipt_path:
            host_flavor()
        result = read_json(path, **options)
        if path == home.registry_path and not seen:
            monkeypatch.setattr(module, "os", windows_os)
            monkeypatch.setattr(module, "Path", PureWindowsPath)
        seen.append(path)
        return result

    monkeypatch.setattr(module, "_read_json", windows_between_reads)
    with home._capability_apply_guard():
        try:
            if valid:
                assert home._verify_legacy_schema3_prior() == fixture.receipt["plugins"]
            else:
                assert_direct_prior_refusal(home, "registry")
        finally:
            host_flavor()
    assert seen[0] == home.registry_path
    assert (home.active_receipt_path in seen) is valid
    assert bool(fixture.calls) is valid


def test_direct_prior_keeps_the_aggregate_member_for_a_codex_comparison_failure(
    direct_legacy_prior,
):
    fixture = direct_legacy_prior
    fixture.plugins["codex"].append(dict(pluginId="fixture-extra@mir-yoke", enabled=True))
    with fixture.home._capability_apply_guard():
        assert_direct_prior_refusal(fixture.home, "runtime-registration")


def test_direct_prior_runtime_observer_default_keeps_callback_exceptions(direct_legacy_prior):
    home = direct_legacy_prior.home

    def read_list(runtime, *args):
        raise RuntimeError("fixture callback")

    with pytest.raises(RuntimeError) as caught:
        home._observe_prior_runtime(
            module._RUNTIMES,
            inputs=SimpleNamespace(homes={module._RUNTIMES[0]: home.user_home / ".claude"}),
            config=home.config,
            reads=(read_list, home._codex_config),
        )
    assert type(caught.value) is RuntimeError


@POSIX
def test_direct_prior_refuses_a_fifo_caller_lock_without_opening_it(direct_legacy_prior):
    import signal

    class Blocked(BaseException):
        pass

    def blocked(*_):
        raise Blocked

    home = direct_legacy_prior.home
    home.lock_path.unlink()
    os.mkfifo(home.lock_path)
    previous = signal.signal(signal.SIGALRM, blocked)
    signal.setitimer(signal.ITIMER_REAL, 5)
    try:
        with home._capability_apply_guard():
            assert_direct_prior_refusal(home, "current-enrollment")
    finally:
        signal.setitimer(signal.ITIMER_REAL, 0)
        signal.signal(signal.SIGALRM, previous)
    assert not direct_legacy_prior.calls


@pytest.fixture
def direct_legacy_apply(direct_legacy_prior, legacy_apply):
    fixture = direct_legacy_prior
    home = fixture.home
    receipt = module._read_json(home.active_receipt_path)
    receipt["discovery"] = {fixture.peer: {"claude": "fixture-peer-discovery"}}
    receipt["installation_sessions"] = {fixture.peer: {"claude": "fixture-peer-session"}}
    module._atomic_write_json(home.active_receipt_path, receipt)
    fixture.receipt = receipt
    fixture.apply = legacy_apply[1]
    fixture.caller = module._consumer_key(home.project_root)
    fixture.proofs = []
    prove = home._verify_legacy_schema3_prior

    def record_proof():
        try:
            fixture.proofs.append(prove())
        except module.CapabilityError as exc:
            fixture.proofs.append(exc)
            raise
        return fixture.proofs[-1]

    home._verify_legacy_schema3_prior = record_proof
    return fixture


def direct_documents(home):
    paths = (home.active_receipt_path, home.registry_path, home.consumer_bindings_path)
    return {path: path.read_bytes() for path in (*paths, home.lock_path)}


def direct_json(home):
    return {path: json.loads(body) for path, body in direct_documents(home).items()}


def test_direct_legacy_schema3_intact_apply_keeps_base_result_and_writes(direct_legacy_apply):
    fixture = direct_legacy_apply
    home = fixture.home
    before = direct_json(home)

    result = fixture.apply()

    after = direct_json(home)
    assert result == {"status": "restart-required", "account_pointer": result["account_pointer"]}
    rows = after[home.registry_path]["consumers"]
    assert rows[fixture.peer] == before[home.registry_path]["consumers"][fixture.peer]
    assert not any("detached" in row for row in rows.values())
    assert after[home.consumer_bindings_path] == before[home.consumer_bindings_path]
    receipt = after[home.active_receipt_path]
    assert receipt["discovery"] == fixture.receipt["discovery"]
    assert receipt["installation_sessions"][fixture.peer] == {"claude": "fixture-peer-session"}
    assert fixture.peer_lock.is_file()


def test_direct_legacy_schema3_defers_unused_prior_refusal_on_intact_path(direct_legacy_apply):
    fixture = direct_legacy_apply
    home = fixture.home
    control = fixture.apply(), direct_documents(home)
    assert fixture.proofs == [fixture.receipt["plugins"]]
    fixture.plugins["claude"].clear()

    assert (fixture.apply(), direct_documents(home)) == control
    assert isinstance(fixture.proofs[-1], module.CapabilityError)
    assert fixture.proofs[-1].member == "runtime-registration"


def test_direct_legacy_runtime_list_is_bounded(direct_legacy_apply, monkeypatch):
    fixture = direct_legacy_apply
    home = fixture.home
    run, timeouts = home.command_runner, []

    def bounded(argv, **options):
        timeouts.append(options.get("timeout"))
        return run(argv, **options)

    monkeypatch.setattr(home, "command_runner", bounded)
    # The reader matrix switches generation support off; peer sampling must not follow it.
    monkeypatch.setattr(module, "_generation_supported", lambda: False)
    result = fixture.apply()

    assert result == {"status": "restart-required", "account_pointer": result["account_pointer"]}
    assert timeouts == [30] * 4
    assert fixture.proofs == [fixture.receipt["plugins"]]
    assert module._peer_detach_supported() is True


def test_direct_legacy_single_consumer_apply_runs_no_runtime_list(direct_legacy_apply):
    fixture = direct_legacy_apply
    home = fixture.home
    peer = fixture.registry["consumers"].pop(fixture.peer)
    del fixture.bindings[fixture.peer]
    module._atomic_write_json(home.registry_path, fixture.registry)
    module._atomic_write_json(
        home.consumer_bindings_path, {"schema_version": 1, "consumers": fixture.bindings}
    )
    result = fixture.apply()

    assert result == {"status": "restart-required", "account_pointer": result["account_pointer"]}
    assert fixture.calls == [] and fixture.proofs == []
    registry = json.loads(home.registry_path.read_bytes())
    assert registry["consumers"].keys() == {fixture.caller}
    # Control: a persisted marker alone still runs the proof, though no peer is sampled.
    registry["consumers"][fixture.peer] = peer
    module._atomic_write_json(
        home.consumer_bindings_path,
        {"schema_version": 1, "consumers": fixture.bindings | {fixture.peer: peer["binding"]}},
    )
    mark_rows(home, registry, fixture.peer)
    fixture.apply()
    assert len(fixture.calls) == 4 and fixture.proofs == [fixture.receipt["plugins"]]


def test_direct_legacy_lagging_only_peer_runs_no_runtime_list(direct_legacy_apply):
    fixture = direct_legacy_apply
    home = fixture.home
    fixture.registry["consumers"][fixture.peer]["commit"] = "c" * 40
    module._atomic_write_json(home.registry_path, fixture.registry)
    result = fixture.apply()

    assert result == {"status": "restart-required", "account_pointer": result["account_pointer"]}
    assert fixture.calls == [] and fixture.proofs == []
    rows = json.loads(home.registry_path.read_bytes())["consumers"]
    assert rows[fixture.peer]["commit"] == "c" * 40 and "detached" not in rows[fixture.peer]


@POSIX
@pytest.mark.parametrize("layout", ["intact", "absent", "nested"])
def test_direct_legacy_unsupported_platform_keeps_base_outcome(
    direct_legacy_apply, monkeypatch, layout
):
    fixture = direct_legacy_apply
    home = fixture.home
    control = fixture.apply()
    if layout == "absent":
        fixture.peer_lock.unlink()
    elif layout == "nested":
        nested = os.path.normcase(str(Path(fixture.caller).parent))
        fixture.registry["consumers"][nested] = fixture.registry["consumers"].pop(fixture.peer)
        fixture.bindings[nested] = fixture.bindings.pop(fixture.peer)
        module._atomic_write_json(home.registry_path, fixture.registry)
        module._atomic_write_json(
            home.consumer_bindings_path, {"schema_version": 1, "consumers": fixture.bindings}
        )
    before = direct_documents(home)
    fixture.calls.clear()
    fixture.proofs.clear()
    opened = record_peer_opens(monkeypatch, fixture.peer_lock)
    # Keep generation support on: only the peer-detach predicate is switched off.
    monkeypatch.setattr(os, "supports_dir_fd", os.supports_dir_fd | {os.open})
    monkeypatch.setattr(module, "_peer_detach_supported", lambda: False)
    result = fixture.apply()

    assert result == control
    assert direct_documents(home) == before
    assert fixture.calls == [] and fixture.proofs == [] and not opened
    rows = json.loads(home.registry_path.read_bytes())["consumers"]
    assert not any("detached" in row for row in rows.values())
    # Positive control: a path open of the peer lock is seen.
    if layout != "absent":
        fixture.peer_lock.open("rb").close()
        assert opened[:1] == [fixture.peer_lock]


@POSIX
@pytest.mark.parametrize("fault", [False, True], ids=["intact", "fault"])
def test_direct_legacy_runtime_list_timeout_defers_or_refuses(
    direct_legacy_apply, monkeypatch, fault
):
    import subprocess

    fixture = direct_legacy_apply
    home = fixture.home
    control = fixture.apply(), direct_documents(home)

    def hung(argv, **options):
        raise subprocess.TimeoutExpired(argv, options.get("timeout"))

    monkeypatch.setattr(home, "command_runner", hung)
    if not fault:
        assert (fixture.apply(), direct_documents(home)) == control
    else:
        fixture.peer_lock.unlink()
        with pytest.raises(module.CapabilityError) as caught:
            fixture.apply()
        assert caught.value.args == ("unverified legacy prior",)
        assert caught.value.reason == "mismatch"
        assert caught.value is fixture.proofs[-1]
        assert direct_documents(home) == control[1]
    assert isinstance(fixture.proofs[-1], module.CapabilityError)
    assert fixture.proofs[-1].member == "claude-code"
    rows = json.loads(home.registry_path.read_bytes())["consumers"]
    assert not any("detached" in row for row in rows.values())


def test_detached_legacy_schema3_apply_commits_history_and_exact_candidate_union(
    direct_legacy_apply, monkeypatch
):
    fixture = direct_legacy_apply
    home = fixture.home
    # A persisted detached row whose name the candidate no longer ships.
    retired = module._consumer_key(fixture.peer_lock.parents[2] / "fixture-retired")
    fixture.registry["consumers"][retired] = dict(
        fixture.registry["consumers"][fixture.peer],
        plugins={"fixture-retired-plugin": "e" * 64},
        binding="f" * 64,
        detached=True,
    )
    fixture.bindings[retired] = "f" * 64
    module._atomic_write_json(home.registry_path, fixture.registry)
    module._atomic_write_json(
        home.consumer_bindings_path, {"schema_version": 1, "consumers": fixture.bindings}
    )
    before = direct_json(home)
    fixture.peer_lock.unlink()
    # The caller now selects nothing, so the peer alone selects the candidate's plugin.
    apply = home._apply
    monkeypatch.setattr(home, "_apply", lambda **kwargs: apply(**dict(kwargs, selected_plugins=[])))
    published, order = [], []
    replace = os.replace

    def record_replace(src, dst, *args, **kwargs):
        if Path(dst) == home.active_path:
            published.append(True)
        return replace(src, dst, *args, **kwargs)

    prove = home._verify_legacy_schema3_prior

    def record_order():
        order.append(bool(published))
        return prove()

    monkeypatch.setattr(os, "replace", record_replace)
    home._verify_legacy_schema3_prior = record_order
    result = fixture.apply()

    after = direct_json(home)
    assert order == [False]
    assert fixture.proofs == [fixture.receipt["plugins"]]
    assert result["detached_peers"] == sorted([fixture.peer, retired])
    assert result["detached_plugins_dropped"] == ["fixture-retired-plugin"]
    registry = after[home.registry_path]
    peer_row = before[home.registry_path]["consumers"][fixture.peer]
    assert registry["consumers"][fixture.peer] == dict(peer_row, detached=True)
    assert registry["consumers"][retired] == before[home.registry_path]["consumers"][retired]
    caller_fields = {"commit", "plugins", "profile", "binding"}
    assert registry["consumers"][fixture.caller].keys() == caller_fields
    assert registry["consumers"][fixture.caller]["plugins"] == {}
    assert after[home.consumer_bindings_path] == before[home.consumer_bindings_path]
    candidate = {CORE: module._tree_digest(home.active_path / home.config.plugins[CORE])}
    receipt = after[home.active_receipt_path]
    assert registry["active_plugins"] == receipt["plugins"] == candidate
    assert receipt["discovery"] == {}
    assert receipt["installation_sessions"].keys() == {fixture.caller}
    assert not fixture.peer_lock.exists()


@pytest.mark.parametrize("point", ["runtime", "derivatives"])
def test_detached_legacy_schema3_late_peer_change_preserves_runtime_plan(
    direct_legacy_apply, monkeypatch, point
):
    fixture = direct_legacy_apply
    home = fixture.home
    plans = []

    def install(plan, expected):
        plans.append((plan, expected))
        if point == "runtime" and len(plans) == 2:
            fixture.peer_lock.unlink()
        return {"status": "restart-required"}

    def derivatives(**_):
        if point == "derivatives" and len(plans) == 2:
            fixture.peer_lock.unlink()
        return True

    monkeypatch.setattr(home, "_install_and_verify", install)
    monkeypatch.setattr(home, "_regenerate_agent_derivatives", derivatives)
    control = fixture.apply()
    registry = module._read_json(home.registry_path)

    result = fixture.apply()

    assert plans[0] == plans[1]
    assert result["detached_peers"] == [fixture.peer]
    after = module._read_json(home.registry_path)
    assert after["active_plugins"] == registry["active_plugins"]
    assert after["consumers"][fixture.peer] == dict(
        registry["consumers"][fixture.peer], detached=True
    )
    assert {k: v for k, v in result.items() if not k.startswith("detached_")} == control


def test_detached_legacy_schema3_late_union_change_is_refused(direct_legacy_apply, monkeypatch):
    fixture = direct_legacy_apply
    home = fixture.home
    before = direct_documents(home)

    def install(plan, expected):
        fixture.peer_lock.unlink(missing_ok=True)
        monkeypatch.setattr(home, "_detached_plugin_names", lambda *_: {"fixture-extra"})
        return {"status": "restart-required"}

    monkeypatch.setattr(home, "_install_and_verify", install)
    with pytest.raises(module.CapabilityError, match="rollback was complete: state changed"):
        fixture.apply()
    assert direct_documents(home) == before


def test_detached_legacy_schema3_rollback_uses_prior_receipt_and_rows(
    direct_legacy_apply, monkeypatch
):
    fixture = direct_legacy_apply
    home = fixture.home
    before = direct_documents(home)
    fixture.peer_lock.unlink()
    attempted, rollbacks = [], []
    write = module._atomic_write_json
    rollback = home._rollback_runtime_registration

    def fail_registry(path, payload, **kwargs):
        if path == home.registry_path:
            attempted.append(json.loads(json.dumps(payload)))
            raise OSError("fixture registry write fault")
        return write(path, payload, **kwargs)

    def record_rollback(selected, receipt):
        rollbacks.append((selected, receipt, module._read_json(home.registry_path)))
        return rollback(selected, receipt)

    monkeypatch.setattr(module, "_atomic_write_json", fail_registry)
    monkeypatch.setattr(home, "_rollback_runtime_registration", record_rollback)
    with pytest.raises(module.CapabilityError, match="local rollback was complete"):
        fixture.apply()

    assert attempted[0]["consumers"][fixture.peer]["detached"] is True
    assert direct_documents(home) == before
    ((selected, receipt, restored),) = rollbacks
    assert receipt == fixture.receipt
    assert restored == json.loads(before[home.registry_path])
    assert "detached" not in restored["consumers"][fixture.peer]


@pytest.mark.parametrize("fault", [None, "peer", "rollback"])
def test_detached_returning_legacy_caller_reuses_binding(direct_legacy_apply, monkeypatch, fault):
    fixture = direct_legacy_apply
    home = fixture.home
    fixture.registry["consumers"][fixture.caller]["detached"] = True
    module._atomic_write_json(home.registry_path, fixture.registry)
    before = direct_json(home)
    binding = fixture.bindings[fixture.caller]
    if fault == "peer":
        fixture.peer_lock.unlink()
    if fault == "rollback":
        failure = OSError("fixture lock write fault")
        write = module._atomic_write_json

        def fail_lock(path, payload, **kwargs):
            if path == home.lock_path:
                raise failure
            return write(path, payload, **kwargs)

        monkeypatch.setattr(module, "_atomic_write_json", fail_lock)
        with pytest.raises(module.CapabilityError, match="local rollback was complete"):
            fixture.apply()
        assert direct_json(home) == before
        return

    result = fixture.apply()

    after = direct_json(home)
    rows = after[home.registry_path]["consumers"]
    assert "detached" not in rows[fixture.caller]
    assert rows[fixture.caller]["binding"] == binding
    assert after[home.consumer_bindings_path]["consumers"][fixture.caller] == binding
    assert after[home.lock_path]["consumer_binding"] == binding
    assert isinstance(fixture.proofs[0], dict)
    if fault == "peer":
        assert result["detached_peers"] == [fixture.peer]
        assert rows[fixture.peer]["detached"] is True
    else:
        assert "detached_peers" not in result
        assert rows[fixture.peer] == before[home.registry_path]["consumers"][fixture.peer]


@pytest.mark.parametrize("fault", ["runtime", "windows-source"])
def test_detached_legacy_new_detachment_requires_prior_proof(direct_legacy_apply, fault):
    fixture = direct_legacy_apply
    home = fixture.home
    if fault == "runtime":
        fixture.plugins["codex"].clear()
    else:
        # Codex for Windows reports its local source with the verbatim prefix.
        verbatim = "\\\\?\\" + str(home.active_path)
        fixture.markets["codex"].update(
            root=verbatim, marketplaceSource=dict(sourceType="local", source=verbatim)
        )
    fixture.persist_codex()
    control = fixture.apply(), direct_documents(home)
    assert isinstance(fixture.proofs[-1], module.CapabilityError)
    fixture.peer_lock.unlink()
    active = module._directory_identity(home.active_path)

    with pytest.raises(module.CapabilityError) as caught:
        fixture.apply()

    assert caught.value.args == ("unverified legacy prior",)
    assert caught.value.member == "runtime-registration"
    assert direct_documents(home) == control[1]
    assert module._directory_identity(home.active_path) == active


@POSIX
@pytest.mark.parametrize(
    ("fault", "detached"),
    [
        ("deleted-root", True),
        ("moved-root", True),
        ("removed-mir", True),
        ("malformed", True),
        ("edited-binding", True),
        ("reformatted", False),
        ("symlinked-root", None),
        ("hardlinked-caller-lock", None),
    ],
)
def test_detached_legacy_peer_sample_classifies_local_faults(direct_legacy_apply, fault, detached):
    fixture = direct_legacy_apply
    home = fixture.home
    peer_root = fixture.peer_lock.parents[1]
    lock = json.loads(fixture.peer_lock.read_text(encoding="utf-8"))
    if fault == "deleted-root":
        shutil.rmtree(peer_root)
    elif fault == "moved-root":
        peer_root.rename(peer_root.with_name("fixture-peer-moved"))
    elif fault == "removed-mir":
        shutil.rmtree(fixture.peer_lock.parent)
    elif fault == "malformed":
        fixture.peer_lock.write_text("{", encoding="utf-8")
    elif fault == "edited-binding":
        module._atomic_write_json(fixture.peer_lock, dict(lock, consumer_binding="c" * 64))
    elif fault == "reformatted":
        fixture.peer_lock.write_text(json.dumps(lock, indent=4), encoding="utf-8")
    elif fault == "symlinked-root":
        shutil.rmtree(peer_root)
        peer_root.symlink_to(home.project_root, target_is_directory=True)
    else:
        fixture.peer_lock.unlink()
        os.link(home.lock_path, fixture.peer_lock)
    before = direct_documents(home)

    if detached is None:
        with pytest.raises(module.CapabilityError) as caught:
            fixture.apply()
        assert caught.value.member == "project-lock"
        assert direct_documents(home) == before
        return
    result = fixture.apply()

    row = module._read_json(home.registry_path)["consumers"][fixture.peer]
    assert ("detached" in row) is detached
    assert ("detached_peers" in result) is detached


def test_direct_legacy_result_forwards_committed_detachment_fields(tmp_path, monkeypatch):
    from support_capability import CopyGit, make_project, runtime_runner

    home, codex_home = tmp_path / "capability-home", tmp_path / "codex-home"
    project = make_project(tmp_path)
    (project / "scripts" / "generate_codex_derivatives.py").write_text(
        "# Synthetic derivative entrypoint; handled by runtime_runner.\n", encoding="utf-8"
    )
    manager = module.CapabilityManager(
        project,
        capability_home=home,
        user_home=tmp_path / "user",
        codex_home=codex_home,
        git=CopyGit(),
        command_runner=runtime_runner(home / "active", codex_home),
        which=lambda executable: f"/fake/{executable}",
    )
    control = manager.sync("code_app", apply=True)
    apply = manager._apply
    fields = dict(detached_peers=["/fixture-peer"], detached_plugins_dropped=["fixture-old"])
    monkeypatch.setattr(manager, "_apply", lambda **kwargs: dict(apply(**kwargs), **fields))

    result = manager.sync("code_app", apply=True)

    assert not control.keys() & fields.keys()
    assert {key: result[key] for key in fields} == fields
    assert result["applied"] is True


@POSIX
def test_detached_legacy_refuses_protected_overlap_before_publication(
    direct_legacy_apply, monkeypatch
):
    fixture = direct_legacy_apply
    home = fixture.home
    # An ancestor of the caller: the walk meets no protected identity, so the lexical check refuses.
    nested = os.path.normcase(str(Path(fixture.caller).parent))
    fixture.registry["consumers"][nested] = fixture.registry["consumers"].pop(fixture.peer)
    fixture.bindings[nested] = fixture.bindings.pop(fixture.peer)
    module._atomic_write_json(home.registry_path, fixture.registry)
    module._atomic_write_json(
        home.consumer_bindings_path, {"schema_version": 1, "consumers": fixture.bindings}
    )
    before = direct_documents(home)
    published = []
    replace = os.replace

    def record_replace(src, dst, *args, **kwargs):
        published.append(Path(dst) == home.active_path)
        return replace(src, dst, *args, **kwargs)

    monkeypatch.setattr(os, "replace", record_replace)
    with pytest.raises(module.CapabilityError) as caught:
        fixture.apply()

    assert caught.value.args == ("invalid detached consumer row",)
    assert caught.value.member == "registry"
    assert isinstance(fixture.proofs[0], dict)
    assert not any(published)
    assert direct_documents(home) == before


@pytest.mark.parametrize("late", [True, False], ids=["late-detachment", "intact-control"])
def test_detached_legacy_late_detachment_rechecks_shared_state(
    direct_legacy_apply, monkeypatch, late
):
    fixture = direct_legacy_apply
    home = fixture.home
    before = direct_documents(home)
    calls = []

    def install(plan, expected):
        calls.append(plan)
        if len(calls) == 1:
            if late:
                fixture.peer_lock.unlink()
            module._atomic_write_json(
                home.active_receipt_path, dict(fixture.receipt, updated_at="fixture-changed")
            )
        return {"status": "restart-required"}

    monkeypatch.setattr(home, "_install_and_verify", install)
    if not late:
        assert fixture.apply()["status"] == "restart-required"
        assert "detached" not in module._read_json(home.registry_path)["consumers"][fixture.peer]
        return
    with pytest.raises(module.CapabilityError, match="rollback was complete: state changed"):
        fixture.apply()
    assert direct_documents(home) == before


@pytest.mark.parametrize("proved", [True, False], ids=["proved", "unproved"])
def test_detached_legacy_persisted_peer_stays_detached_without_lock_open(
    direct_legacy_apply, monkeypatch, proved
):
    fixture = direct_legacy_apply
    home = fixture.home
    lock_bytes = fixture.peer_lock.read_bytes()
    fixture.peer_lock.unlink()
    first = fixture.apply()
    assert first["detached_peers"] == [fixture.peer]
    fixture.peer_lock.write_bytes(lock_bytes)
    committed = direct_documents(home)
    opened = []
    os_open, read_bytes, read_text = os.open, Path.read_bytes, Path.read_text

    def record(original):
        def observe(path, *args, **kwargs):
            if Path(path) in (fixture.peer_lock, fixture.peer_lock.parent):
                opened.append(path)
            return original(path, *args, **kwargs)

        return observe

    monkeypatch.setattr(os, "open", record(os_open))
    monkeypatch.setattr(Path, "read_bytes", record(read_bytes))
    monkeypatch.setattr(Path, "read_text", record(read_text))
    registry = module._read_json(home.registry_path)
    attached = {k: v for k, v in registry["consumers"][fixture.peer].items() if k != "detached"}
    commits = (registry["active_commit"],) * 2
    assert not home._legacy_peer_faults({fixture.peer: attached}, fixture.bindings, commits)
    assert opened
    opened.clear()
    if not proved:
        fixture.plugins["claude"].clear()
        with pytest.raises(module.CapabilityError) as caught:
            fixture.apply()
        assert caught.value.member == "runtime-registration"
        assert direct_documents(home) == committed
    else:
        assert fixture.apply() == first
        row = module._read_json(home.registry_path)["consumers"][fixture.peer]
        assert row["detached"] is True
    assert not opened


def rekey_direct_peer(fixture, root):
    home = fixture.home
    root.parent.mkdir(parents=True, exist_ok=True)
    fixture.peer_lock.parents[1].rename(root)
    key = module._consumer_key(root)
    fixture.registry["consumers"][key] = fixture.registry["consumers"].pop(fixture.peer)
    fixture.bindings[key] = fixture.bindings.pop(fixture.peer)
    module._atomic_write_json(home.registry_path, fixture.registry)
    module._atomic_write_json(
        home.consumer_bindings_path, {"schema_version": 1, "consumers": fixture.bindings}
    )
    fixture.peer, fixture.peer_lock = key, root / ".mir" / "capability-lock.json"


def assert_direct_peer_refused(fixture):
    home = fixture.home
    paths = (home.active_receipt_path, home.registry_path, home.consumer_bindings_path)
    paths += (home.lock_path,)

    def documents():
        return {path: path.read_bytes() if path.exists() else None for path in paths}

    before, active = documents(), module._directory_identity(home.active_path)
    with pytest.raises(module.CapabilityError) as caught:
        fixture.apply()
    assert caught.value.args == ("invalid peer lock path",)
    assert (caught.value.reason, caught.value.member) == ("invalid", "project-lock")
    assert isinstance(fixture.proofs[-1], dict)
    assert documents() == before
    assert module._directory_identity(home.active_path) == active


@POSIX
@pytest.mark.parametrize(
    "alias",
    ["project", "capability", "codex", "claude", "registry", "ledger", "receipt", "lock-mir"],
)
def test_detached_legacy_peer_walk_refuses_protected_identity(
    direct_legacy_apply, monkeypatch, alias
):
    fixture = direct_legacy_apply
    home = fixture.home
    peer_root = fixture.peer_lock.parents[1]
    fixture.peer_lock.unlink()
    if alias in ("registry", "ledger", "receipt"):
        shared = dict(
            registry=home.registry_path,
            ledger=home.consumer_bindings_path,
            receipt=home.active_receipt_path,
        )[alias]
        os.link(shared, fixture.peer_lock)
    else:
        target, component = home.project_root, peer_root
        if alias == "lock-mir":
            component = fixture.peer_lock.parent
        elif alias != "project":
            target = dict(
                capability=home._capability_home_anchor,
                codex=home._codex_home_anchor,
                claude=home.user_home / ".claude",
            )[alias]
        target.mkdir(parents=True, exist_ok=True)
        info, probe = target.stat(), os.lstat

        def aliased(path, *args, **kwargs):
            observed = probe(path, *args, **kwargs)
            if Path(path) == component:
                return replace_stat_identity(observed, info)
            return observed

        monkeypatch.setattr(os, "lstat", aliased)
    assert_direct_peer_refused(fixture)


@POSIX
@pytest.mark.parametrize(
    "fault",
    ["dangling-symlinked-ancestor", "file-ancestor", "file-mir", "fifo-lock", "directory-lock"],
)
def test_detached_legacy_peer_walk_refuses_ambiguous_entries(direct_legacy_apply, fault):
    import signal

    class Blocked(BaseException):
        pass

    def blocked(*_):
        raise Blocked

    fixture = direct_legacy_apply
    links = fixture.peer_lock.parents[2] / "fixture-links"
    rekey_direct_peer(fixture, links / "fixture-peer")
    if fault.endswith("-ancestor"):
        shutil.rmtree(links)
        if fault == "file-ancestor":
            links.write_text("fixture\n", encoding="utf-8")
        else:
            links.symlink_to(links.with_name("fixture-missing"), target_is_directory=True)
    elif fault == "file-mir":
        shutil.rmtree(fixture.peer_lock.parent)
        fixture.peer_lock.parent.write_text("fixture\n", encoding="utf-8")
    else:
        fixture.peer_lock.unlink()
        (os.mkfifo if fault == "fifo-lock" else os.mkdir)(fixture.peer_lock)
    previous = signal.signal(signal.SIGALRM, blocked)
    signal.setitimer(signal.ITIMER_REAL, 5)
    try:
        assert_direct_peer_refused(fixture)
    finally:
        signal.setitimer(signal.ITIMER_REAL, 0)
        signal.signal(signal.SIGALRM, previous)


@POSIX
@pytest.mark.parametrize("fault", ["unreadable", "swapped", "not-a-directory"])
def test_detached_legacy_peer_lock_open_faults_refuse(direct_legacy_apply, monkeypatch, fault):
    fixture = direct_legacy_apply
    if fault == "not-a-directory":
        probe = os.lstat

        def raced(path, *args, **kwargs):
            if Path(path) == fixture.peer_lock:
                raise NotADirectoryError(path)
            return probe(path, *args, **kwargs)

        monkeypatch.setattr(os, "lstat", raced)
    elif fault == "unreadable":
        fixture.peer_lock.chmod(0)
        if os.access(fixture.peer_lock, os.R_OK):
            pytest.skip("file modes do not restrict this user")
    else:
        open_fd, swapped = os.open, []

        def swap(path, *args, **kwargs):
            if Path(path) == fixture.peer_lock and not swapped:
                body = fixture.peer_lock.read_bytes()
                fixture.peer_lock.unlink()
                fixture.peer_lock.write_bytes(body)
                swapped.append(path)
            return open_fd(path, *args, **kwargs)

        monkeypatch.setattr(os, "open", swap)
    try:
        assert_direct_peer_refused(fixture)
    finally:
        fixture.peer_lock.chmod(0o600)


@POSIX
def test_detached_legacy_fresh_caller_refuses_case_alias_of_its_root(direct_legacy_apply):
    fixture = direct_legacy_apply
    home = fixture.home
    alias = home.project_root.with_name(home.project_root.name.upper())
    if not alias.is_dir():
        pytest.skip("case-sensitive filesystem")
    home.lock_path.unlink()
    caller = fixture.registry["consumers"].pop(fixture.caller)
    fixture.bindings.pop(fixture.caller)
    key = str(alias)
    fixture.registry["consumers"][key] = dict(caller, binding=PEER_BINDING)
    fixture.registry["consumers"].pop(fixture.peer)
    fixture.bindings[key] = fixture.bindings.pop(fixture.peer)
    module._atomic_write_json(home.registry_path, fixture.registry)
    module._atomic_write_json(
        home.consumer_bindings_path, {"schema_version": 1, "consumers": fixture.bindings}
    )
    assert_direct_peer_refused(fixture)


@pytest.mark.parametrize("member", ["registry", "bindings"])
def test_detached_legacy_proof_is_tied_to_written_rows(direct_legacy_apply, member):
    fixture = direct_legacy_apply
    home = fixture.home
    fixture.registry["fixture-flag"] = 1
    module._atomic_write_json(home.registry_path, fixture.registry)
    fixture.peer_lock.unlink()
    prove = home._verify_legacy_schema3_prior

    def drift():
        if member == "registry":
            # Equal under ==, different on disk: the match must be type-sensitive.
            fixture.registry["fixture-flag"] = True
        else:
            fixture.registry["consumers"][fixture.peer]["binding"] = "d" * 64
            fixture.bindings[fixture.peer] = "d" * 64
            module._atomic_write_json(
                home.consumer_bindings_path, {"schema_version": 1, "consumers": fixture.bindings}
            )
        module._atomic_write_json(home.registry_path, fixture.registry)
        return prove()

    home._verify_legacy_schema3_prior = drift
    before, active = direct_documents(home), module._directory_identity(home.active_path)

    with pytest.raises(module.CapabilityError) as caught:
        fixture.apply()

    assert caught.value.args == ("state changed",)
    assert (caught.value.reason, caught.value.member) == ("mismatch", member)
    assert isinstance(fixture.proofs[-1], dict)
    after = direct_documents(home)
    assert after[home.lock_path] == before[home.lock_path]
    assert "detached" not in module._read_json(home.registry_path)["consumers"][fixture.peer]
    assert module._directory_identity(home.active_path) == active


def test_detached_legacy_late_fault_with_refused_proof_refuses(direct_legacy_apply, monkeypatch):
    fixture = direct_legacy_apply
    home = fixture.home
    fixture.plugins["claude"].clear()
    before = direct_documents(home)

    def install(plan, expected):
        fixture.peer_lock.unlink(missing_ok=True)
        return {"status": "restart-required"}

    monkeypatch.setattr(home, "_install_and_verify", install)
    with pytest.raises(module.CapabilityError, match="rollback was complete: unverified legacy"):
        fixture.apply()

    assert fixture.proofs[-1].member == "runtime-registration"
    assert direct_documents(home) == before


@pytest.mark.parametrize("edit", ["source", "fields", "profile", "lagging-binding"])
def test_detached_legacy_changed_peer_enrollment_detaches(direct_legacy_apply, edit):
    fixture = direct_legacy_apply
    home = fixture.home
    lock = json.loads(fixture.peer_lock.read_text(encoding="utf-8"))
    if edit == "source":
        lock["source"] = dict(lock["source"], url="https://example.invalid/fixture-other.git")
    elif edit == "fields":
        lock["plugins"][CORE] = dict(lock["plugins"][CORE], path="plugins/fixture-other")
    elif edit == "profile":
        lock["profile"] = "hybrid_pipeline"
    else:
        lock["consumer_binding"] = "c" * 64
    module._atomic_write_json(fixture.peer_lock, lock)
    if edit == "lagging-binding":
        # A peer at the active commit when the candidate moves on: only its binding is checked.
        registry = module._read_json(home.registry_path)
        commits = registry["active_commit"], "c" * 40
        rows = registry["consumers"]
        assert rows[fixture.peer]["commit"] == commits[0]
        assert home._legacy_peer_faults(rows, fixture.bindings, commits) == {fixture.peer}
        return

    result = fixture.apply()

    assert result["detached_peers"] == [fixture.peer]
    assert module._read_json(home.registry_path)["consumers"][fixture.peer]["detached"] is True


def test_detached_legacy_malformed_persisted_marker_refuses_before_proof(direct_legacy_apply):
    fixture = direct_legacy_apply
    home = fixture.home
    fixture.registry["consumers"][fixture.peer]["detached"] = 1
    module._atomic_write_json(home.registry_path, fixture.registry)
    before = direct_documents(home)

    with pytest.raises(module.CapabilityError) as caught:
        fixture.apply()

    assert caught.value.args == ("invalid detached consumer row",)
    assert (caught.value.reason, caught.value.member) == ("invalid", "registry")
    assert fixture.proofs == []
    assert direct_documents(home) == before


def test_detached_returning_legacy_caller_rollback_leaves_manager_unchanged(
    direct_legacy_apply, monkeypatch
):
    fixture = direct_legacy_apply
    home = fixture.home
    fixture.registry["consumers"][fixture.caller]["detached"] = True
    module._atomic_write_json(home.registry_path, fixture.registry)
    before = direct_documents(home)
    write = module._atomic_write_json

    def fail_lock(path, payload, **kwargs):
        if path == home.lock_path:
            raise OSError("fixture lock write fault")
        return write(path, payload, **kwargs)

    monkeypatch.setattr(module, "_atomic_write_json", fail_lock)
    with pytest.raises(module.CapabilityError, match="local rollback was complete"):
        fixture.apply()

    assert "_returning_caller" not in vars(home)
    assert direct_documents(home) == before


@POSIX
def test_detached_legacy_peer_key_needs_canonical_spelling(direct_legacy_apply):
    fixture = direct_legacy_apply
    home = fixture.home
    (fixture.peer_lock.parents[2] / "fixture-links").mkdir()
    dotted = str(fixture.peer_lock.parents[2] / "fixture-links" / ".." / "fixture-peer")
    registry = module._read_json(home.registry_path)
    rows = {dotted: registry["consumers"][fixture.peer]}
    commits = (registry["active_commit"],) * 2

    with pytest.raises(module.CapabilityError) as caught:
        home._legacy_peer_faults(rows, {dotted: fixture.bindings[fixture.peer]}, commits)

    assert (caught.value.reason, caught.value.member) == ("invalid", "project-lock")


@pytest.mark.parametrize("late", [True, False], ids=["late-fault", "intact-control"])
@pytest.mark.parametrize("member", ["registry", "bindings"])
def test_detached_legacy_late_fault_is_tied_to_written_rows(
    direct_legacy_apply, monkeypatch, member, late
):
    fixture = direct_legacy_apply
    home = fixture.home
    fixture.registry["fixture-flag"] = 1
    module._atomic_write_json(home.registry_path, fixture.registry)
    prove, drifted = home._verify_legacy_schema3_prior, []

    def drift():
        if member == "registry":
            # Equal under ==, different on disk: the match must be type-sensitive.
            fixture.registry["fixture-flag"] = True
        else:
            fixture.registry["consumers"][fixture.peer]["binding"] = "d" * 64
            fixture.bindings[fixture.peer] = "d" * 64
            module._atomic_write_json(
                home.consumer_bindings_path, {"schema_version": 1, "consumers": fixture.bindings}
            )
        module._atomic_write_json(home.registry_path, fixture.registry)
        drifted.append(direct_documents(home))
        return prove()

    def install(plan, expected):
        if late:
            fixture.peer_lock.unlink(missing_ok=True)
        return {"status": "restart-required"}

    home._verify_legacy_schema3_prior = drift
    monkeypatch.setattr(home, "_install_and_verify", install)
    if not late:
        # An unused mismatch on the intact path stays deferred.
        assert fixture.apply()["status"] == "restart-required"
        assert "detached" not in module._read_json(home.registry_path)["consumers"][fixture.peer]
        return
    with pytest.raises(module.CapabilityError, match="rollback was complete: state changed"):
        fixture.apply()

    assert isinstance(fixture.proofs[-1], dict)
    assert direct_documents(home) == drifted[-1]


@POSIX
@pytest.mark.parametrize(
    "alias", ["project-parent", "project-grandparent", "claude-parent", "caller-mir"]
)
def test_detached_legacy_faulted_peer_refuses_alias_of_protected_ancestor(
    direct_legacy_apply, monkeypatch, alias
):
    fixture = direct_legacy_apply
    home = fixture.home
    if alias == "caller-mir":
        # A bind-mount spelling of the caller's .mir reached through the peer's .mir.
        target, component = home.lock_path.parent, fixture.peer_lock.parent
        fixture.peer_lock.unlink()
    else:
        target = {
            "project-parent": home.project_root.parent,
            "project-grandparent": home.project_root.parents[1],
            "claude-parent": home.user_home,
        }[alias]
        component = fixture.peer_lock.parents[1]
        shutil.rmtree(fixture.peer_lock.parent)
    info, probe = target.stat(), os.lstat

    def aliased(path, *args, **kwargs):
        observed = probe(path, *args, **kwargs)
        if Path(path) == component:
            return replace_stat_identity(observed, info)
        return observed

    monkeypatch.setattr(os, "lstat", aliased)
    assert_direct_peer_refused(fixture)


@POSIX
@pytest.mark.parametrize(
    "case", ["state-parent", "nul-key", "unreadable-anchor", "root-lstat-error", "absent-root"]
)
def test_detached_legacy_peer_sample_types_anchor_and_key_faults(
    direct_legacy_apply, monkeypatch, case
):
    fixture = direct_legacy_apply
    home = fixture.home
    registry = module._read_json(home.registry_path)
    key, row = fixture.peer, registry["consumers"][fixture.peer]
    peer_root, stat_path = fixture.peer_lock.parents[1], os.stat
    if case == "state-parent":
        state = peer_root.with_name("fixture-state")
        (state / "root").mkdir(parents=True)
        monkeypatch.setattr(home, "_host_state_root", state / "root")
        shutil.rmtree(fixture.peer_lock.parent)
        info, probe = state.stat(), os.lstat

        def aliased(path, *args, **kwargs):
            observed = probe(path, *args, **kwargs)
            return replace_stat_identity(observed, info) if Path(path) == peer_root else observed

        monkeypatch.setattr(os, "lstat", aliased)
    elif case == "nul-key":
        key = str(peer_root.with_name("fixture\0peer"))
    elif case == "unreadable-anchor":

        def denied(path, *args, **kwargs):
            if Path(path) == home.user_home / ".claude":
                raise PermissionError(path)
            return stat_path(path, *args, **kwargs)

        monkeypatch.setattr(os, "stat", denied)
    elif case == "root-lstat-error":
        shutil.rmtree(fixture.peer_lock.parent)
        probe, seen = os.lstat, []

        def racing(path, *args, **kwargs):
            # The walk reads the root; the identity check's second read then fails.
            if Path(path) == peer_root:
                seen.append(path)
                if len(seen) > 1:
                    raise PermissionError(path)
            return probe(path, *args, **kwargs)

        monkeypatch.setattr(os, "lstat", racing)
    else:
        shutil.rmtree(peer_root)
    rows, bindings = {key: row}, {key: fixture.bindings[fixture.peer]}
    commits = (registry["active_commit"],) * 2
    if case == "absent-root":
        # A root that is absent aliases nothing: it still detaches.
        assert home._legacy_peer_faults(rows, bindings, commits) == {key}
        return

    with pytest.raises(module.CapabilityError) as caught:
        home._legacy_peer_faults(rows, bindings, commits)

    assert (caught.value.reason, caught.value.member) == ("invalid", "project-lock")


def attestation(home, lock, *, mcp=False):
    entry = dict(
        commit=lock["source"]["commit"],
        plugins={name: metadata["sha256"] for name, metadata in lock["plugins"].items()},
        session_id="fixture-attested-session",
        observed_skills=sorted(home._expected_runtime_skills(lock)),
        observed_hooks=sorted(home._expected_runtime_hooks(lock)),
        attestation_kind="operator-observed-runtime-catalog-and-hooks",
    )
    if mcp:
        tools = {"tools_list": {"sha256": "c" * 64, "bytes": 2}}
        entry.update(
            attestation_kind="operator-observed-runtime-catalog-hooks-and-mcp",
            observed_mcp={name: tools for name in entry["plugins"]},
        )
    return {runtime: dict(entry) for runtime in module._RUNTIMES}


def save_discovery(home, discovery):
    receipt = module._read_json(home.active_receipt_path)
    receipt["discovery"] = discovery
    home.active_receipt_path.write_text(json.dumps(receipt), encoding="utf-8")
    return receipt


def mark_rows(home, registry, *keys, schema=3):
    registry = json.loads(json.dumps(registry))
    registry["schema_version"] = schema
    for key in keys:
        registry["consumers"][key]["detached"] = True
    module._atomic_write_json(home.registry_path, registry)
    return registry


def record_peer_opens(monkeypatch, peer_lock):
    import io

    # Path.open and dir_fd-relative component opens come from the candidate observer.
    opened = observe_candidate_peer(monkeypatch, peer_lock)
    watched = (peer_lock, peer_lock.parent, peer_lock.parents[1])

    def record(original):
        def observe(path, *args, **kwargs):
            if isinstance(path, str | os.PathLike) and Path(path) in watched:
                opened.append(path)
            return original(path, *args, **kwargs)

        return observe

    monkeypatch.setattr(os, "open", record(os.open))
    monkeypatch.setattr(io, "open", record(io.open))
    monkeypatch.setattr(Path, "read_bytes", record(Path.read_bytes))
    monkeypatch.setattr(Path, "read_text", record(Path.read_text))
    return opened


def runtime_observations(home):
    lock = home._load_lock()
    return sorted(home._expected_runtime_skills(lock)), sorted(home._expected_runtime_hooks(lock))


@POSIX
def test_detached_discovery_ignores_receipt_entries_without_attached_claimant(
    direct_legacy_apply, monkeypatch
):
    from dataclasses import replace

    fixture = direct_legacy_apply
    home = fixture.home
    monkeypatch.setattr(home, "config", replace(home.config, plugin_mcp={CORE: {}}))
    monkeypatch.setattr(home, "_mcp_observations_valid", lambda *_args, **_kwargs: True)
    lock = home._load_lock()
    attested = attestation(home, lock, mcp=True)
    receipt = save_discovery(home, {fixture.peer: attested})
    registry = home._load_registry()

    def discovered(rows):
        return (
            home._discovery_evidence(lock, consumer_key=fixture.peer)["status"],
            home._provider_mcp_discovered(receipt, rows),
        )

    assert discovered(registry) == ("verified", True)
    detached = mark_rows(home, registry, fixture.peer)
    # The caller still selects the package but has not attested: no claimant is borrowed.
    assert discovered(detached) == ("incomplete", False)
    receipt = save_discovery(home, {fixture.peer: attested, fixture.caller: attested})
    assert discovered(detached) == ("incomplete", True)
    # A package registered only through detached history has no verified claimant.
    history = dict(detached, consumers={fixture.peer: detached["consumers"][fixture.peer]})
    module._atomic_write_json(home.registry_path, history)
    assert discovered(history) == ("incomplete", False)


@POSIX
def test_detached_status_reports_persisted_row_without_borrowed_discovery(
    direct_legacy_apply, monkeypatch
):
    fixture = direct_legacy_apply
    home = fixture.home
    lock = home._load_lock()
    attested = attestation(home, lock)
    save_discovery(home, {fixture.caller: attested, fixture.peer: attested})
    registry = home._load_registry()
    control = home.status()
    assert control["consumer"] == {"status": "enrolled", "integration": "active"}
    assert control["discovery"]["status"] == "verified"
    assert control["active_integrity"] is True
    opened = record_peer_opens(monkeypatch, fixture.peer_lock)
    mark_rows(home, registry, fixture.peer)

    # Intact caller evidence is unchanged by a persisted detached peer.
    assert home.status() == control
    assert home._discovery_evidence(lock, consumer_key=fixture.peer)["status"] == "incomplete"
    mark_rows(home, registry, fixture.caller)
    committed = direct_documents(home)
    status = home.status()

    assert status["consumer"] == {"status": "enrolled", "integration": "detached"}
    assert (status["ready"], status["active_integrity"]) == (False, False)
    assert status["discovery"]["status"] == "incomplete"
    assert {item["status"] for item in status["discovery"]["runtimes"].values()} == {"missing"}
    assert direct_documents(home) == committed
    assert not opened
    # Positive controls: descriptor-relative and Path.open reads of the peer lock are seen.
    parent = os.open(fixture.peer_lock.parent, os.O_RDONLY)
    opened.clear()
    os.close(os.open(fixture.peer_lock.name, os.O_RDONLY, dir_fd=parent))
    os.close(parent)
    fixture.peer_lock.open("rb").close()
    assert opened[:2] == [fixture.peer_lock.name, fixture.peer_lock]


@POSIX
def test_detached_attest_and_finalize_refuse_to_borrow_detached_attestation(
    direct_legacy_apply,
):
    fixture = direct_legacy_apply
    home = fixture.home
    skills, hooks = runtime_observations(home)
    save_discovery(home, {fixture.caller: attestation(home, home._load_lock())})
    registry = home._load_registry()
    for rows in (registry, mark_rows(home, registry, fixture.peer)):
        module._atomic_write_json(home.registry_path, rows)
        assert home.attest("claude-code", skills, hooks)["missing_skills"] == []
        assert home.finalize()["discovery"]["status"] == "verified"
    mark_rows(home, registry, fixture.caller)
    committed = direct_documents(home)
    for call in (
        lambda: home.attest("claude-code", skills, hooks),
        lambda: home.attest("claude-code", skills, hooks, apply=True),
        lambda: home.finalize(),
        lambda: home.finalize(apply=True, after_restart=True),
    ):
        with pytest.raises(module.CapabilityError, match="failed current validation"):
            call()
    assert direct_documents(home) == committed


@POSIX
@pytest.mark.parametrize("fault", [None, "binding", "missing"])
def test_detached_peer_can_return_only_through_own_authenticated_apply(direct_legacy_apply, fault):
    fixture = direct_legacy_apply
    home = fixture.home
    skills, hooks = runtime_observations(home)
    save_discovery(home, {fixture.caller: attestation(home, home._load_lock())})
    mark_rows(home, home._load_registry(), fixture.caller)
    committed = direct_documents(home)
    binding = fixture.bindings[fixture.caller]
    # Status, attest and finalize never return the detached caller.
    assert home.status()["consumer"]["integration"] == "detached"
    for call in (lambda: home.attest("claude-code", skills, hooks), home.finalize):
        with pytest.raises(module.CapabilityError, match="failed current validation"):
            call()
    assert direct_documents(home) == committed
    if fault is not None:
        lock = json.loads(committed[home.lock_path])
        if fault == "binding":
            module._atomic_write_json(home.lock_path, dict(lock, consumer_binding="d" * 64))
        else:
            home.lock_path.unlink()
        state = {path: body for path, body in committed.items() if path != home.lock_path}
        with pytest.raises(module.CapabilityError, match="current consumer enrollment is invalid"):
            fixture.apply()
        assert {path: path.read_bytes() for path in state} == state
        return

    fixture.apply()

    after = direct_json(home)
    row = after[home.registry_path]["consumers"][fixture.caller]
    assert "detached" not in row and row["binding"] == binding
    assert after[home.lock_path]["consumer_binding"] == binding
    assert fixture.caller not in after[home.active_receipt_path]["discovery"]
    status = home.status()
    assert status["consumer"] == {"status": "enrolled", "integration": "active"}
    assert status["discovery"]["status"] == "incomplete"
    assert home.attest("claude-code", skills, hooks)["missing_skills"] == []


@POSIX
@pytest.mark.parametrize("cohort", ["legacy", "converted"])
def test_detached_host_mutants_preserve_intact_outputs_and_legacy_refusals(
    request, monkeypatch, capsys, cohort
):
    if cohort == "converted":
        from support_capability_generation import run_converted

        case = request.getfixturevalue("detached_publication")(history=True)
        home = case.home
        result = run_converted(home)
        assert result["applied"] and result["cleanup"].complete, result
        rows = json.loads(home.registry_path.read_bytes())["consumers"]
        retained = [key for key, row in rows.items() if row.get("detached") is True]
        receipt = json.loads(home.active_receipt_path.read_bytes())
        assert retained and not set(retained) & receipt["discovery"].keys()
        assert receipt["discovery"][case.peer] == case.receipt["discovery"][case.peer]
        lock = home._load_lock()
        current = str(home.project_root)
        stale = dict.fromkeys([*retained, current], attestation(home, lock))
        save_discovery(home, receipt["discovery"] | stale)
        assert home._discovery_evidence(lock)["status"] == "verified"
        for key in retained:
            assert home._discovery_evidence(lock, consumer_key=key)["status"] == "incomplete"
        return

    from mir.cli import capability as cli

    fixture = request.getfixturevalue("direct_legacy_apply")
    home = fixture.home
    # Every peer intact: base result and receipt evidence, including the peer's.
    result = fixture.apply()
    assert result == {"status": "restart-required", "account_pointer": result["account_pointer"]}
    receipt = module._read_json(home.active_receipt_path)
    assert receipt["discovery"] == fixture.receipt["discovery"]
    # Persisted detachment, then the peer returns without calling apply.
    lock_bytes = fixture.peer_lock.read_bytes()
    fixture.peer_lock.unlink()
    assert fixture.apply()["detached_peers"] == [fixture.peer]
    receipt = module._read_json(home.active_receipt_path)
    assert fixture.peer not in receipt["discovery"].keys() | receipt["installation_sessions"].keys()
    fixture.peer_lock.write_bytes(lock_bytes)
    lock = home._load_lock()
    attested = attestation(home, lock)
    save_discovery(home, {fixture.caller: attested, fixture.peer: attested})
    registry = home._load_registry()
    opened = record_peer_opens(monkeypatch, fixture.peer_lock)
    status = home.status()
    assert status["consumer"] == {"status": "enrolled", "integration": "active"}
    assert status["discovery"]["status"] == "verified" and status["active_integrity"] is True
    assert home._discovery_evidence(lock, consumer_key=fixture.peer)["status"] == "incomplete"
    assert registry["consumers"][fixture.peer]["detached"] is True
    assert not opened
    # The CLI renders the manager's payload for a detached caller unchanged.
    mark_rows(home, registry, fixture.caller)
    monkeypatch.setattr(cli, "CapabilityManager", lambda *_args, **_kwargs: home)
    assert cli.main(["status", "--json", "--project-root", str(home.project_root)]) == 0
    payload = json.loads(capsys.readouterr().out)
    assert payload["consumer"] == {"status": "enrolled", "integration": "detached"}
    assert payload["ready"] is False and payload["discovery"]["status"] == "incomplete"
    # A reserved marker in a schema-2 registry stays ignored by every reader.
    mark_rows(home, registry, fixture.caller, fixture.peer, schema=2)
    assert home._discovery_evidence(lock, consumer_key=fixture.peer)["status"] == "verified"
    assert home.status()["consumer"] == {"status": "enrolled", "integration": "active"}


@POSIX
@pytest.mark.parametrize("marker", [True, False, "true"])
def test_detached_status_marker_is_exact_and_never_ready(direct_legacy_apply, monkeypatch, marker):
    from dataclasses import replace

    fixture = direct_legacy_apply
    home = fixture.home
    # Only the caller row decides here: the other readiness gates are held open.
    monkeypatch.setattr(home, "config", replace(home.config, required_runtimes=()))
    monkeypatch.setattr(home, "_active_integrity", lambda *_args, **_kwargs: True)
    monkeypatch.setattr(home, "_missing_project_paths", lambda: [])
    monkeypatch.setattr(home, "_activation_evidence", lambda _lock: {"status": "active"})
    registry = home._load_registry()
    control = home.status()
    assert control["consumer"] == {"status": "enrolled", "integration": "active"}
    assert control["ready"] is True
    registry["schema_version"] = 3
    registry["consumers"][fixture.caller]["detached"] = marker
    module._atomic_write_json(home.registry_path, registry)

    status = home.status()

    expected = "detached" if marker is True else "invalid"
    assert status["consumer"] == {"status": "enrolled", "integration": expected}
    if marker is not True:
        # A malformed marker is not detachment; the integrity reader refuses it.
        monkeypatch.delattr(home, "_active_integrity")
        status = home.status()
        assert status["consumer"]["integration"] == "invalid"
        assert status["active_integrity"] is False
    assert status["ready"] is False


@POSIX
@pytest.mark.parametrize("cohort", ["legacy", "converted"])
def test_detached_receipt_evidence_never_crosses_a_commit(request, cohort):
    if cohort == "converted":
        from support_capability_generation import run_converted

        source = "https://github.com/fixture-lab/fixture-prior.git"
        case = request.getfixturevalue("detached_publication")(
            same_commit=False, prior_origin=source
        )
        assert case.receipt["commit"] != REMOTE and case.receipt["discovery"]
        result = run_converted(case.home)
        assert result["applied"] and result["cleanup"].complete, result
        receipt = json.loads(case.home.active_receipt_path.read_bytes())
        assert receipt["export_commit"] == REMOTE
        assert receipt["discovery"] == {}
        assert receipt["installation_sessions"].keys() == {str(case.home.project_root)}
        return

    fixture = request.getfixturevalue("direct_legacy_apply")
    home = fixture.home
    previous = dict(fixture.receipt, commit="9" * 40)
    previous["discovery"] = dict(previous["discovery"], **{fixture.caller: {"claude": "stale"}})
    module._atomic_write_json(home.active_receipt_path, previous)

    result = fixture.apply()

    assert result == {"status": "restart-required", "account_pointer": result["account_pointer"]}
    receipt = module._read_json(home.active_receipt_path)
    assert receipt["commit"] == "a" * 40
    assert receipt["discovery"] == {}
    assert receipt["installation_sessions"].keys() == {fixture.caller}


@POSIX
@pytest.mark.parametrize("source", [2, 3])
def test_detached_reserved_marker_below_schema3_keeps_receipt_evidence(
    direct_legacy_apply, monkeypatch, source
):
    from dataclasses import replace

    fixture = direct_legacy_apply
    home = fixture.home
    if source < 3:
        monkeypatch.setattr(home, "config", replace(home.config, source_schema_version=source))
    mark_rows(home, home._load_registry(), fixture.peer, schema=2)

    result = fixture.apply()

    assert result == {"status": "restart-required", "account_pointer": result["account_pointer"]}
    receipt = module._read_json(home.active_receipt_path)
    assert receipt["discovery"] == fixture.receipt["discovery"]
    assert receipt["installation_sessions"][fixture.peer] == {"claude": "fixture-peer-session"}


@POSIX
def test_detached_converted_caller_returns_through_its_own_apply(detached_publication):
    from support_capability_generation import run_converted

    case = detached_publication(returning=True)
    home = case.home
    current = str(home.project_root)
    before = json.loads(home.registry_path.read_bytes())["consumers"][current]
    assert before["detached"] is True
    assert json.loads(home.active_receipt_path.read_bytes())["discovery"][current]

    result = run_converted(home)

    assert result["applied"] and result["cleanup"].complete, result
    assert "detached_peers" not in result
    receipt, registry, ledger, caller = [json.loads(path.read_bytes()) for path in case.case.paths]
    row = registry["consumers"][current]
    assert "detached" not in row and row["binding"] == before["binding"]
    assert ledger["consumers"][current] == caller["consumer_binding"] == before["binding"]
    assert current not in receipt["discovery"]
    assert receipt["discovery"][case.peer] == case.receipt["discovery"][case.peer]


@POSIX
def test_detached_converted_status_and_cli_report_persisted_rows(
    detached_publication, monkeypatch, capsys
):
    from support_capability_generation import run_converted

    from mir.cli import capability as cli

    case = detached_publication(history=True)
    home = case.home
    assert run_converted(home)["applied"]
    monkeypatch.setattr(home, "which", lambda _executable: None)
    registry = home._load_registry()
    retained = sorted(key for key, row in registry["consumers"].items() if row.get("detached"))
    assert retained
    receipt = json.loads(home.active_receipt_path.read_bytes())
    receipt["discovery"][str(home.project_root)] = attestation(home, home._load_lock())
    home.active_receipt_path.write_text(json.dumps(receipt), encoding="utf-8")
    control = home.status()
    assert control["consumer"] == {"status": "enrolled", "integration": "active"}
    assert control["discovery"]["status"] == "verified"
    registry["consumers"][str(home.project_root)]["detached"] = True
    home.registry_path.write_text(json.dumps(registry), encoding="utf-8")
    monkeypatch.setattr(cli, "CapabilityManager", lambda *_args, **_kwargs: home)

    status = home.status()
    assert cli.main(["status", "--json", "--project-root", str(home.project_root)]) == 0
    payload = json.loads(capsys.readouterr().out)

    for report in (status, payload):
        assert report["consumer"] == {"status": "enrolled", "integration": "detached"}
        assert report["ready"] is False
        assert report["discovery"]["status"] == "incomplete"
    assert {key: payload[key] for key in status} == json.loads(json.dumps(status))


@POSIX
@pytest.mark.parametrize("cohort", ["legacy", "converted"])
def test_detached_result_fields_reach_the_cli_payload(request, monkeypatch, capsys, cohort):
    from mir.cli import capability as cli

    if cohort == "converted":
        case = request.getfixturevalue("detached_publication")(history=True)
        home, command = case.home, "update"
        expected = dict(
            detached_peers=[str(case.case.state.work.root / "fixture-history")],
            detached_plugins_dropped=["fixture-retired"],
        )
    else:
        fixture = request.getfixturevalue("direct_legacy_apply")
        home, command = fixture.home, "sync"
        fixture.peer_lock.unlink()
        # The CLI sync entry reaches the real legacy apply; sync forwarding has its own test.
        monkeypatch.setattr(home, "sync", lambda *_args, **_kwargs: fixture.apply())
        expected = dict(detached_peers=[fixture.peer], detached_plugins_dropped=[])
    monkeypatch.setattr(cli, "CapabilityManager", lambda *_args, **_kwargs: home)

    argv = [command, "--apply", "--json", "--project-root", str(home.project_root)]
    assert cli.main(argv) == 0

    payload = json.loads(capsys.readouterr().out)
    assert {key: payload[key] for key in expected} == expected
    registry = home._load_registry()
    detached = sorted(key for key, row in registry["consumers"].items() if row.get("detached"))
    assert detached == expected["detached_peers"]
