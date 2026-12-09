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
