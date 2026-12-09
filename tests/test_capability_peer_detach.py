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
from test_capability_host_approval import guarded_prior as guarded_prior
from test_capability_host_approval import legacy_prior as legacy_prior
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
    from test_capability_host_approval import installed_prior_runtime_inputs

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
    from test_capability_host_approval import installed_prior_runtime_inputs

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
        from test_capability_host_approval import restrict_prior_marketplaces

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
    from test_capability_host_approval import CONFIG, prepared_candidate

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
    from test_capability_host_approval import CONFIG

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
    from test_capability_host_approval import GitClient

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
    from test_capability_host_approval import GitClient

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
    from test_capability_host_approval import ORIGIN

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
    from test_capability_host_approval import FETCH_ORIGIN, LOCK, admission_verdict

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
