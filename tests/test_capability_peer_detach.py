"""Fixture-only evidence for historical schema-3 consumer rows."""

import json
import os
import shutil
import traceback
from pathlib import Path
from types import SimpleNamespace

import pytest
from support_capability_generation import legacy_apply as legacy_apply

from mir.core.capabilities import manager as module

ORIGIN = "https://github.com/fixture-lab/fixture-provider.git"
ACTIVE = "b" * 40
LOCK = ".mir/capability-lock.json"
CONFIG = "config/capability-sources.json"
CORE = "mir-core"
PEER = "fixture-peer"
PEER_BINDING = "b" * 64
POSIX = pytest.mark.skipif(os.name != "posix", reason="detached reads require POSIX keys")


def put(root, relative, value):
    path = root / relative
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(value) if not isinstance(value, str) else value)
    return path


def provider(root):
    profiles = ["code_app", "hybrid_pipeline", "infra_runtime", "content_workspace"]
    agents = [f".claude/agents/fixture-{index}.md" for index in range(len(profiles))]
    plugins = {name: {"path": f"plugins/{name}", "skills": [name]} for name in (CORE, PEER)}
    for agent in agents:
        put(root, agent, "# Fixture agent\n")
    for runtime in ("claude", "codex"):
        entries = []
        for name, plugin in plugins.items():
            manifest = {"name": name, "version": "1.0.0"}
            source = f"./{plugin['path']}"
            entry = {"name": name, "source": source, "version": "1.0.0"}
            if runtime == "codex":
                manifest["skills"] = "./skills/"
                entry = {
                    "name": name,
                    "source": {"source": "local", "path": source},
                    "policy": {"installation": "AVAILABLE", "authentication": "ON_INSTALL"},
                }
            put(root, f"{plugin['path']}/.{runtime}-plugin/plugin.json", manifest)
            put(root, f"{plugin['path']}/skills/{name}/SKILL.md", "# Fixture\n")
            entries.append(entry)
        marketplace = ".claude-plugin" if runtime == "claude" else ".agents/plugins"
        put(root, f"{marketplace}/marketplace.json", {"name": "mir-yoke", "plugins": entries})
    put(root, LOCK, {})
    return put(
        root,
        CONFIG,
        {
            "schema_version": 1,
            "source": {"url": ORIGIN, "ref": "main"},
            "plugins": plugins,
            "agents": {"allowlist": agents},
            "profiles": {
                "aliases": {"default": profiles[0]},
                "packs": {
                    name: {"plugins": [CORE], "agents": [agent]}
                    for name, agent in zip(profiles, agents, strict=True)
                },
            },
            "required_project_paths": ["AGENTS.md"],
            "runtime_support": {
                "supported": ["claude-code", "codex-cli", "codex-desktop"],
                "unsupported": {"codex-ide-extension": "fixture"},
            },
            "policy": {"activation_required_runtimes": ["codex-cli-desktop"]},
        },
    )


def captured_enrollment(config, entry, *, binding=None):
    plugins = {
        name: {"path": config.plugins[name], "sha256": digest}
        for name, digest in entry["plugins"].items()
    }
    lock = {
        "schema_version": 1,
        "source": {"url": config.source_url, "ref": config.source_ref, "commit": entry["commit"]},
        "profile": entry["profile"],
        "plugins": plugins,
        "agents": {
            path: {"project_path": path, "sha256": "a" * 64}
            for path in config.resolve_profile(entry["profile"])[1].agents
        },
        "registration": {"status": "active"},
        "synced_at": "fixture",
    }
    if binding is not None:
        lock.update(schema_version=2, consumer_binding=binding)
        for name, metadata in plugins.items():
            metadata["package_kind"] = config.plugin_kinds[name]
    return json.dumps(lock).encode()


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
@pytest.mark.parametrize("anchor", ["_capability_home_anchor", "_codex_home_anchor", "user_home"])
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


def replace_stat_identity(info, target):
    fields = list(info)
    fields[1:3] = [target.st_ino, target.st_dev]
    return os.stat_result(fields)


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


@pytest.mark.parametrize(
    ("runtime", "fault"),
    [
        *(
            (runtime, fault)
            for runtime in ("claude", "codex")
            for fault in ("status", "plugin-source", "identity", "marketplace-name")
        ),
        ("claude", "install-path"),
        ("claude", "marketplace-source"),
        ("codex", "two-lists"),
    ],
)
def test_direct_prior_refuses_ambiguous_runtime_rows(
    direct_legacy_prior, monkeypatch, runtime, fault
):
    fixture = direct_legacy_prior
    home, row, market = fixture.home, fixture.plugins[runtime][0], fixture.markets[runtime]
    if fault == "status":
        row["status"] = "fixture-paused"
    elif fault == "plugin-source":
        row["source"] = "./plugins/fixture-other"
    elif fault == "identity":
        row["name"] = "fixture-other"
    elif fault == "marketplace-name":
        market["name"] = ""
    elif fault == "install-path":
        row["installPath"] = str(home.user_home / "fixture-elsewhere" / CORE / "1.0.0")
    elif fault == "marketplace-source":
        del market["installLocation"]
    else:
        run = home.command_runner

        def two_lists(argv, **options):
            result = run(argv, **options)
            if tuple(argv[1:]) == ("plugin", "list", "--json"):
                payload = json.loads(result.stdout)
                if "installed" in payload:
                    result.stdout = json.dumps(payload | {"plugins": payload["installed"]})
            return result

        monkeypatch.setattr(home, "command_runner", two_lists)
    with home._capability_apply_guard():
        assert_direct_prior_refusal(home, module._RUNTIMES[0 if runtime == "claude" else 1])


def test_direct_prior_refuses_a_plugin_without_its_marketplace(direct_legacy_prior, monkeypatch):
    home = direct_legacy_prior.home
    run = home.command_runner

    def no_marketplace(argv, **options):
        result = run(argv, **options)
        if Path(argv[0]).name == "claude" and argv[2] == "marketplace":
            result.stdout = "[]"
        return result

    monkeypatch.setattr(home, "command_runner", no_marketplace)
    with home._capability_apply_guard():
        assert_direct_prior_refusal(home, "runtime-registration")


def test_direct_prior_accepts_own_sources_and_rows_of_other_marketplaces(direct_legacy_prior):
    fixture = direct_legacy_prior
    home, (claude,), (codex,) = fixture.home, *fixture.plugins.values()
    cache = home.user_home / ".claude/plugins/cache/mir-yoke" / CORE
    claude.update(source=f"./plugins/{CORE}", installPath=str(cache / "1.0.0"))
    codex["source"] = dict(source="local", path=str(home.active_path / "plugins" / CORE))
    fixture.plugins["claude"].append(dict(id=f"{CORE}@fixture-market", enabled=True, scope="user"))
    fixture.plugins["codex"].append(dict(pluginId=f"{CORE}@fixture-market", enabled=True))
    fixture.persist_codex()
    with home._capability_apply_guard():
        assert home._verify_legacy_schema3_prior() == fixture.receipt["plugins"]


def test_direct_prior_accepts_marketplace_qualified_names(direct_legacy_prior):
    fixture = direct_legacy_prior
    home = fixture.home
    for runtime, identity in (("claude", "id"), ("codex", "pluginId")):
        row = fixture.plugins[runtime][0]
        del row[identity]
        row["name"] = CORE
        row["marketplaceName"] = "mir-yoke"

    with home._capability_apply_guard():
        assert home._verify_legacy_schema3_prior() == fixture.receipt["plugins"]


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


@POSIX
def test_receipt_of_an_approved_release_is_no_evidence_until_an_apply_replaces_it(
    direct_legacy_apply,
):
    fixture = direct_legacy_apply
    home = fixture.home
    assert home.status()["active_integrity"] is True
    approval = dict(
        approval_id="a" * 64,
        provider=ORIGIN,
        export_commit=fixture.receipt["commit"],
        source_commit="b" * 40,
        release_kind="candidate",
        release_tag="fixture-tag",
        native_build_commits={},
    )
    receipt = fixture.receipt | approval | {"schema_version": 3}
    module._atomic_write_json(home.active_receipt_path, receipt)

    status = home.status()
    assert status["active_integrity"] is False and status["ready"] is False
    assert home._rollback_runtime_registration((CORE,), receipt) is False
    with home._capability_apply_guard():
        assert_direct_prior_refusal(home, "active-receipt")

    assert fixture.apply()["status"] == "restart-required"
    written = module._read_json(home.active_receipt_path)
    assert written["schema_version"] == 2
    assert not approval.keys() & written.keys()
    assert home.status()["active_integrity"] is True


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
    "case", ["nul-key", "unreadable-anchor", "root-lstat-error", "absent-root"]
)
def test_detached_legacy_peer_sample_types_anchor_and_key_faults(
    direct_legacy_apply, monkeypatch, case
):
    fixture = direct_legacy_apply
    home = fixture.home
    registry = module._read_json(home.registry_path)
    key, row = fixture.peer, registry["consumers"][fixture.peer]
    peer_root, stat_path = fixture.peer_lock.parents[1], os.stat
    if case == "nul-key":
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
def test_detached_host_mutants_preserve_intact_outputs_and_legacy_refusals(
    direct_legacy_apply, monkeypatch, capsys
):
    from mir.cli import capability as cli

    fixture = direct_legacy_apply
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
def test_detached_receipt_evidence_never_crosses_a_commit(direct_legacy_apply):
    fixture = direct_legacy_apply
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
def test_detached_result_fields_reach_the_cli_payload(direct_legacy_apply, monkeypatch, capsys):
    from mir.cli import capability as cli

    fixture = direct_legacy_apply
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
