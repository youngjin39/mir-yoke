"""Refusals of the capability manager on its own documents, project files and paths."""

import hashlib
import shutil
from functools import partial
from subprocess import CompletedProcess

import pytest
from support_capability_generation import legacy_apply as legacy_apply
from support_capability_generation import legacy_apply_documents

from mir.core.capabilities import manager, native
from mir.core.capabilities.config import CapabilityConfigError

AGENT = ".claude/agents/fixture-0.md"
OTHER_AGENT = ".claude/agents/fixture-1.md"
COMMAND = ".claude/commands/fixture.md"


def test_export_refuses_a_fetched_commit_that_differs_from_the_required_one(tmp_path):
    required, fetched = "a" * 40, "b" * 40
    calls = []

    def runner(args, **kwargs):
        calls.append(args)
        return CompletedProcess(args, 0, f"{fetched}\n" if "rev-parse" in args else "", "")

    with pytest.raises(manager.CapabilityError, match="does not match required commit"):
        manager.GitClient(runner).export(
            "https://example.invalid/fixture.git", "main", required, ["plugins"], tmp_path / "out"
        )
    assert "rev-parse" in calls[-1], "the export went on after the mismatch"


@pytest.mark.parametrize("body", ["[]", '"fixture"', "null"])
def test_state_document_must_be_an_object(tmp_path, body):
    path = tmp_path / "consumers.json"
    path.write_text(body, encoding="utf-8")
    with pytest.raises(manager.CapabilityError, match="must contain an object"):
        manager._read_json(path)


def test_recovery_refuses_a_directory_that_is_a_file_or_a_link(tmp_path):
    folder, plain, link = tmp_path / "folder", tmp_path / "plain", tmp_path / "link"
    folder.mkdir()
    plain.write_bytes(b"fixture")
    link.symlink_to(folder, target_is_directory=True)
    info = folder.stat()
    assert manager._recovery_directory(folder) == (info.st_dev, info.st_ino)
    assert manager._recovery_directory(tmp_path / "absent") is None
    for path in (plain, link):
        with pytest.raises(manager.CapabilityError, match="unsafe recovery directory"):
            manager._recovery_directory(path)


def test_absent_directory_and_absent_ledger_are_empty_not_invalid(legacy_apply, tmp_path):
    home, _ = legacy_apply
    assert manager._directory_identity(tmp_path / "absent") is None
    assert not home.consumer_bindings_path.exists() and home._load_consumer_bindings() == {}


def test_lock_with_an_invalid_native_record_is_refused(legacy_apply):
    home, apply = legacy_apply
    apply()
    lock = manager._read_json(home.lock_path)
    lock["native_artifacts"] = {"fixture": {"plugin": "fixture-unknown"}}
    manager._atomic_write_json(home.lock_path, lock)
    with pytest.raises(manager.CapabilityError, match="invalid native artifact fields"):
        home._load_lock()


def test_mcp_opt_in_needs_a_source_that_admits_the_package(legacy_apply):
    home, _ = legacy_apply
    assert home._profile("code_app", None, False)[0] == "code_app"
    with pytest.raises(manager.CapabilityError, match="MCP opt-in requires schema 5"):
        home._profile("code_app", None, True)


@pytest.mark.parametrize("fault", ["url", "ref", "binding", "schema", "active-package"])
def test_consumer_lock_that_differs_from_its_row_does_not_match(legacy_apply, fault):
    home, apply = legacy_apply
    apply()
    root = home.project_root
    row = manager._read_json(home.registry_path)["consumers"][manager._consumer_key(root)]
    matches = partial(home._consumer_lock_matches, root, row, row["commit"], row["binding"])
    assert matches() is True
    lock = manager._read_json(home.lock_path)
    if fault in ("url", "ref"):
        lock["source"][fault] = "fixture-other"
    elif fault == "binding":
        lock["consumer_binding"] = "f" * 64
    elif fault == "schema":
        lock["schema_version"] = 1
    else:
        package = home.active_path / home.config.plugins["mir-core"]
        shutil.move(package, package.with_name("fixture-moved"))
        package.symlink_to(package.with_name("fixture-moved"), target_is_directory=True)
    manager._atomic_write_json(home.lock_path, lock)
    assert matches() is False


def test_codex_home_that_appeared_after_the_start_is_not_a_safe_path(legacy_apply):
    home, _ = legacy_apply
    cache = home.codex_home / "plugins/cache"
    assert not home.codex_home.exists() and home._codex_path_safe(cache) is True
    home.codex_home.mkdir()
    assert home._codex_path_safe(cache) is False


def write(home, relative, body):
    target = home.project_root / relative
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_bytes(body)
    return manager._file_digest(target)


def test_agent_changes_name_each_state_of_a_project_file(legacy_apply, monkeypatch):
    from dataclasses import replace

    home, _ = legacy_apply
    changes = home._agent_changes
    old = write(home, AGENT, b"old")
    lock = {"agents": {AGENT: {"sha256": old}}}
    assert changes(lock, {AGENT: old}, [AGENT]) == {AGENT: "unchanged"}
    assert changes(lock, {AGENT: "f" * 64}, [AGENT]) == {AGENT: "update"}
    assert changes(lock, {AGENT: "f" * 64}, []) == {AGENT: "remove"}
    write(home, AGENT, b"edited in the project")
    for selected in ([AGENT], []):
        assert changes(lock, {AGENT: "f" * 64}, selected) == {AGENT: "diverged"}
        assert changes(None, {AGENT: "f" * 64}, selected) == {AGENT: "diverged"}
    monkeypatch.setattr(home, "config", replace(home.config, provider_local_agents=(OTHER_AGENT,)))
    assert changes(None, {OTHER_AGENT: "f" * 64}, []) == {OTHER_AGENT: "absent"}
    local = write(home, OTHER_AGENT, b"local")
    assert changes(None, {OTHER_AGENT: local}, []) == {OTHER_AGENT: "provider-local"}
    assert changes(None, {OTHER_AGENT: "f" * 64}, []) == {OTHER_AGENT: "provider-local-diverged"}


def test_command_changes_keep_an_edited_file_out_of_a_removal(legacy_apply):
    home, _ = legacy_apply
    changes = home._command_changes
    assert changes(None, {COMMAND: "f" * 64}, []) == {COMMAND: "absent"}
    old = write(home, COMMAND, b"old")
    lock = {"commands": {COMMAND: {"sha256": old}}}
    assert changes(lock, {COMMAND: "f" * 64}, []) == {COMMAND: "remove"}
    write(home, COMMAND, b"edited in the project")
    assert changes(lock, {COMMAND: "f" * 64}, []) == {COMMAND: "diverged"}


def test_apply_refuses_an_edited_agent_before_it_writes(legacy_apply):
    home, apply = legacy_apply
    apply()
    write(home, AGENT, b"edited in the project")
    before = [path.read_bytes() for path in legacy_apply_documents(home)]
    active = manager._directory_identity(home.active_path)
    with pytest.raises(manager.CapabilityError, match="refusing overwrite"):
        apply()
    assert (home.project_root / AGENT).read_bytes() == b"edited in the project"
    assert [path.read_bytes() for path in legacy_apply_documents(home)] == before
    assert manager._directory_identity(home.active_path) == active


@pytest.mark.parametrize("fault", ["no-program", "failed"])
def test_derivative_failure_is_reported_or_raised(legacy_apply, monkeypatch, fault):
    home, _ = legacy_apply
    regenerate = partial(manager.CapabilityManager._regenerate_agent_derivatives, home)
    if fault == "failed":
        script = home.project_root / "scripts/generate_codex_derivatives.py"
        script.parent.mkdir()
        script.write_text("fixture\n", encoding="utf-8")
        monkeypatch.setattr(
            home,
            "command_runner",
            lambda argv, **_: CompletedProcess(argv, 3, "", "fixture detail"),
        )
    assert regenerate(raise_on_error=False) is False
    expected = "fixture detail" if fault == "failed" else "requires"
    with pytest.raises(manager.CapabilityError, match=expected):
        regenerate()


def test_unknown_profile_names_the_choices(legacy_apply):
    home, _ = legacy_apply
    with pytest.raises(CapabilityConfigError, match="unknown capability profile .*code_app"):
        home._profile("fixture-unknown", None, False)


def native_record(path):
    return {"plugin": "mir-mcp", "install_path": path, "targets": {}}


@pytest.mark.parametrize(
    ("records", "reason"),
    [
        ({"": native_record("bin/one")}, "invalid native artifact entry"),
        ({"one": []}, "invalid native artifact entry"),
        ({"one": native_record("bin/one"), "two": native_record("bin/one")}, "overlapping"),
        ({"one": native_record("bin/one"), "two": native_record("bin/one/two")}, "overlapping"),
        ({"one": native_record("bin/one/two"), "two": native_record("bin/one")}, "overlapping"),
    ],
)
def test_native_records_refuse_a_nameless_entry_and_shared_paths(records, reason):
    with pytest.raises(ValueError, match=reason):
        native.validate_artifacts(records, {"mir-mcp"})


def test_native_placement_without_declarations_leaves_an_empty_source_view(tmp_path, monkeypatch):
    monkeypatch.delenv("MIR_CAPABILITY_NATIVE_ARTIFACTS", raising=False)
    body, target = b"fixture", "aarch64-apple-darwin"
    source, root = tmp_path / "source", tmp_path / "plugin"
    source.write_bytes(body)
    root.mkdir()
    pin = {"url": str(source), "sha256": hashlib.sha256(body).hexdigest(), "size": len(body)}
    records = {"mir-mcp": native_record("bin/mir-mcp") | {"targets": {target: pin}}}
    native.place_artifacts(root, "mir-mcp", records, target=target)
    assert (root / "bin/mir-mcp").read_bytes() == body
    with native.source_tree(root, "mir-mcp", records, target=target) as view:
        assert view != root and list(view.rglob("*")) == []
