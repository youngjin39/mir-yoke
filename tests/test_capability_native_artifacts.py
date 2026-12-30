"""Offline native artifact placement and exact tree verification regressions."""

import hashlib
import json
import os
import sys

import pytest
from support_capability import DATA, api, manifest


@pytest.mark.parametrize(
    ("system", "machine", "expected"),
    [
        ("Darwin", "arm64", "aarch64-apple-darwin"),
        ("Darwin", "x86_64", "x86_64-apple-darwin"),
        ("Linux", "x86_64", "x86_64-unknown-linux-gnu"),
        ("Linux", "aarch64", "aarch64-unknown-linux-gnu"),
        ("Windows", "AMD64", "x86_64-pc-windows-msvc"),
        ("Windows", "ARM64", None),
        ("Other", "unknown", None),
    ],
)
def test_host_target(system, machine, expected):
    assert api().host_target(system, machine) == expected


@pytest.mark.parametrize("answer", ["glibc 2.34", None, "", OSError(22, "x"), ValueError("x")])
def test_a_linux_without_glibc_has_no_target(monkeypatch, answer):
    def confstr(name):
        assert name == "CS_GNU_LIBC_VERSION"
        if isinstance(answer, Exception):
            raise answer
        return answer

    monkeypatch.setattr(api().platform, "system", lambda: "Linux")
    monkeypatch.setattr(api().platform, "machine", lambda: "aarch64")
    monkeypatch.setattr(api().os, "confstr", confstr, raising=False)
    found = "aarch64-unknown-linux-gnu" if answer == "glibc 2.34" else None
    assert api().host_target() == found


@pytest.mark.parametrize("name", ["handoff-packet", "project-hooks"])
@pytest.mark.parametrize("uri", [False, True])
@pytest.mark.parametrize("target", ["aarch64-apple-darwin", "x86_64-pc-windows-msvc"])
def test_placement(tmp_path, monkeypatch, uri, target, name):
    source = tmp_path / "source"
    source.write_bytes(DATA)
    records = manifest(source.as_uri() if uri else str(source))
    records[name] = records.pop("handoff-packet")
    records[name]["install_path"] = f"bin/{name}"
    assert api().validate_artifacts(records, {"mir-lifecycle-hooks"}) == records
    records[name]["targets"][target] = records[name]["targets"].pop(
        "aarch64-apple-darwin"
    )
    root = tmp_path / "plugin"
    root.mkdir()
    (root / "reference").write_bytes(b"python")
    monkeypatch.setenv("MIR_CAPABILITY_NATIVE_ARTIFACTS", "1")
    api().place_artifacts(root, "mir-lifecycle-hooks", records, target=target)
    path = root / (f"bin/{name}" + (".exe" if "windows" in target else ""))
    assert path.read_bytes() == DATA
    assert os.name == "nt" or path.stat().st_mode & 0o111  # Windows has no mode bits
    with api().source_tree(root, "mir-lifecycle-hooks", records, target=target) as view:
        assert sorted(p.name for p in view.iterdir()) == ["reference"]
    path.write_bytes(b"tampered")
    with pytest.raises(ValueError, match="native artifact"):
        with api().source_tree(root, "mir-lifecycle-hooks", records, target=target):
            pass


@pytest.mark.parametrize("setting", [None, "0"])
def test_default_placement_and_explicit_opt_out(tmp_path, monkeypatch, setting):
    if setting is None:
        monkeypatch.delenv("MIR_CAPABILITY_NATIVE_ARTIFACTS", raising=False)
    else:
        monkeypatch.setenv("MIR_CAPABILITY_NATIVE_ARTIFACTS", setting)
    source = tmp_path / "source"
    source.write_bytes(DATA)
    records = manifest(str(source))
    root = tmp_path / "plugin"
    root.mkdir()
    (root / "reference").write_bytes(b"python")
    if setting == "0":
        def unexpected_read(*args):
            pytest.fail("opt-out must skip native artifact downloads")
        monkeypatch.setattr(api(), "_read", unexpected_read)
    api().place_artifacts(root, "mir-lifecycle-hooks", records, target="aarch64-apple-darwin")
    binary = root / "bin/handoff-packet"
    assert binary.exists() == (setting is None)
    if setting is None:
        assert binary.read_bytes() == DATA
    assert (root / "reference").read_bytes() == b"python"


@pytest.mark.parametrize("failure", ["digest", "size", "target", "source", "url"])
def test_lifecycle_failure_reports_native_unavailable(tmp_path, monkeypatch, capsys, failure):
    source = tmp_path / "source"
    source.write_bytes(DATA)
    records = manifest(str(source))
    pin = records["handoff-packet"]["targets"]["aarch64-apple-darwin"]
    if failure == "digest":
        pin["sha256"] = "0" * 64
    elif failure == "size":
        pin["size"] -= 1
    elif failure == "target":
        records["handoff-packet"]["targets"] = {}
    elif failure == "url":
        # urlsplit accepts it; httpx raises InvalidURL, which is not an HTTPError.
        pin["url"] = "http://host:abc/artifact"
    else:
        source.unlink()
    root = tmp_path / "plugin"
    root.mkdir()
    (root / "reference").write_bytes(b"python")
    monkeypatch.delenv("MIR_CAPABILITY_NATIVE_ARTIFACTS", raising=False)
    api().place_artifacts(root, "mir-lifecycle-hooks", records, target="aarch64-apple-darwin")
    assert list(root.iterdir()) == [root / "reference"]
    diagnostic = capsys.readouterr().err
    assert diagnostic.count("Warning: native artifact") == 1
    assert "lifecycle native runtime unavailable" in diagnostic
    assert "SessionStart/UserPromptSubmit stay silent (exit 0)" in diagnostic
    assert "PreToolUse and Stop emit a note (stderr, exit 0)" in diagnostic
    assert "using Python reference" not in diagnostic


@pytest.mark.parametrize(
    "path", ["/tmp/bin", "../bin", "bin/../x", "C:/bin", "bin\\x", "bin/x.exe"]
)
def test_unsafe_install_path(path):
    records = manifest()
    records["handoff-packet"]["install_path"] = path
    with pytest.raises(ValueError):
        api().validate_artifacts(records, {"mir-lifecycle-hooks"})


@pytest.mark.parametrize("url", ["/opt/fixture/bin", "file:///tmp/bin", "C:\\bin"])
def test_portable_lock_rejects_host_sources(url):
    with pytest.raises(ValueError):
        api().validate_artifacts(manifest(url), {"mir-lifecycle-hooks"}, portable=True)


def test_optional_section():
    assert api().validate_artifacts({}, {"mir-lifecycle-hooks"}) == {}
    assert json.dumps(api().validate_artifacts(manifest(), {"mir-lifecycle-hooks"}))


def test_tree_integrity(tmp_path, monkeypatch):
    from mir.core.capabilities.manager import _tree_digest

    root = tmp_path / "plugin"
    root.mkdir()
    (root / "reference").write_bytes(b"python")
    expected = _tree_digest(root)
    source = tmp_path / "source"
    source.write_bytes(DATA)
    records = manifest(str(source))
    monkeypatch.setenv("MIR_CAPABILITY_NATIVE_ARTIFACTS", "1")
    api().place_artifacts(root, "mir-lifecycle-hooks", records, target="aarch64-apple-darwin")
    with api().source_tree(
        root,
        "mir-lifecycle-hooks",
        records,
        target="aarch64-apple-darwin",
    ) as view:
        assert _tree_digest(view) == expected
    (root / "bin" / "extra").write_bytes(b"extra")
    with api().source_tree(
        root,
        "mir-lifecycle-hooks",
        records,
        target="aarch64-apple-darwin",
    ) as view:
        assert _tree_digest(view) != expected


@pytest.mark.parametrize("setting", [None, "0", "1"])
@pytest.mark.parametrize("target", ["aarch64-apple-darwin", "x86_64-pc-windows-msvc"])
def test_manager_materializes_and_verifies_artifacts(tmp_path, monkeypatch, setting, target):
    from support_capability import CopyGit, make_project, runtime_runner

    from mir.core.capabilities import CapabilityManager

    monkeypatch.setattr(api(), "host_target", lambda: target)
    monkeypatch.setattr("mir.core.capabilities.manager.host_target", lambda: target)
    enabled = setting != "0"
    if setting is None:
        monkeypatch.delenv("MIR_CAPABILITY_NATIVE_ARTIFACTS", raising=False)
    else:
        monkeypatch.setenv("MIR_CAPABILITY_NATIVE_ARTIFACTS", setting)
    project = make_project(tmp_path)
    home, codex = tmp_path / "provider", tmp_path / "codex"
    manager = CapabilityManager(
        project,
        capability_home=home,
        user_home=tmp_path / "user",
        codex_home=codex,
        git=CopyGit(),
        command_runner=runtime_runner(home / "active", codex),
        which=lambda executable: f"/fake/{executable}",
    )
    manager.update(apply=True)
    before = {
        str(p.relative_to(manager.active_path)): p.read_bytes()
        for p in manager.active_path.rglob("*")
        if p.is_file()
    }
    source = tmp_path / "artifact"
    source.write_bytes(DATA)
    lock = json.loads(manager.lock_path.read_text())
    records = manifest(str(source))
    records["handoff-packet"]["targets"][target] = records["handoff-packet"]["targets"].pop(
        "aarch64-apple-darwin"
    )
    continuity_source = tmp_path / "continuity-artifact"
    continuity_data = DATA + b"-continuity"
    continuity_source.write_bytes(continuity_data)
    records["runtime-continuity"] = {
        "plugin": "mir-lifecycle-hooks", "install_path": "bin/runtime-continuity",
        "targets": {target: {
            "url": str(continuity_source),
            "sha256": hashlib.sha256(continuity_data).hexdigest(), "size": len(continuity_data),
        }},
    }
    # Provider pins are portable; the fixture resolves relative assets to local file URLs.
    local_read = api()._read
    sources = {"handoff-packet": source, "runtime-continuity": continuity_source}
    for name, record in records.items():
        record["targets"][target]["url"] = name
    monkeypatch.setattr(api(), "_read", lambda url, size: local_read(sources[url].as_uri(), size))
    assert "native_artifacts" not in lock
    manager.git.native_artifacts = records
    preview = manager.update()
    manager.update(apply=True)
    lock = json.loads(manager.lock_path.read_text())
    assert lock["native_artifacts"] == records
    suffix = ".exe" if "windows" in target else ""
    binary = manager.active_path / f"plugins/mir-lifecycle-hooks/bin/handoff-packet{suffix}"
    assert binary.exists() == enabled
    continuity = binary.with_name("runtime-continuity" + suffix)
    assert continuity.exists() == enabled
    if enabled:
        assert preview["native_artifacts"]["mir-lifecycle-hooks"] == [
            {"name": name, "target": target, "sha256": record["targets"][target]["sha256"]}
            for name, record in records.items()
        ]
    else:
        assert preview["native_artifacts"] == {}
    if enabled:
        assert binary.read_bytes() == DATA
        assert continuity.read_bytes() == continuity_data
    if not enabled:
        assert not binary.parent.exists()
        assert before == {
            str(p.relative_to(manager.active_path)): p.read_bytes()
            for p in manager.active_path.rglob("*")
            if p.is_file()
        }
    assert manager._active_integrity(lock, tuple(lock["plugins"]))
    receipt = json.loads(manager.active_receipt_path.read_text())
    assert manager._provider_active_integrity(receipt)
    if enabled:
        legacy_consumer = {key: value for key, value in lock.items() if key != "native_artifacts"}
        assert manager._active_integrity(legacy_consumer, tuple(lock["plugins"]))
        stale_consumer = json.loads(json.dumps(lock))
        stale_consumer["native_artifacts"]["handoff-packet"]["targets"][target]["sha256"] = "0" * 64
        assert manager._active_integrity(stale_consumer, tuple(lock["plugins"]))
        assert manager.status()["active_integrity"]
        binary.write_bytes(b"tampered")
        assert not manager._active_integrity(lock, tuple(lock["plugins"]))
        assert not manager._provider_active_integrity(receipt)
        binary.write_bytes(DATA)
        extra = binary.parent / "extra"
        extra.write_bytes(b"extra")
        assert not manager._active_integrity(lock, tuple(lock["plugins"]))
        extra.unlink()
    # A later provider without pins must not inherit the consumer's old pins.
    manager.git.native_artifacts = None
    manager.update(apply=True)
    assert not binary.exists()
    assert not continuity.exists()
    assert "native_artifacts" not in json.loads(manager.lock_path.read_text())
    assert "native_artifacts" not in json.loads(manager.active_receipt_path.read_text())
    assert manager.status()["active_integrity"]
    assert before


@pytest.fixture
def console_manager(tmp_path, monkeypatch):
    from support_capability import CopyGit, make_project, sticky_runtime_runner

    from mir.core.capabilities import CapabilityManager

    target = "aarch64-apple-darwin"
    monkeypatch.setattr(api(), "host_target", lambda: target)
    monkeypatch.setattr("mir.core.capabilities.manager.host_target", lambda: target)
    monkeypatch.delenv("MIR_CAPABILITY_NATIVE_ARTIFACTS", raising=False)
    records = manifest("project-hooks")
    records["project-hooks"] = records.pop("handoff-packet")
    records["project-hooks"]["install_path"] = "bin/project-hooks"
    records["mir"] = manifest("mir")["handoff-packet"]
    records["mir"]["install_path"] = "bin/mir"

    def read_artifact(url, size):
        assert url in records
        assert size == len(DATA)
        return DATA

    monkeypatch.setattr(api(), "_read", read_artifact)
    home, codex, claude = tmp_path / "provider", tmp_path / "codex", tmp_path / "claude"
    runner, _, cache_path = sticky_runtime_runner(home / "active", codex, claude)
    manager = CapabilityManager(
        make_project(tmp_path), capability_home=home, user_home=tmp_path / "user",
        codex_home=codex, git=CopyGit(native_artifacts=records),
        command_runner=runner, which=lambda executable: f"/fake/{executable}",
    )
    return manager, cache_path


@pytest.mark.parametrize("location", ["active", "claude", "codex"])
@pytest.mark.parametrize("tamper", [
    "byte", "size",
    pytest.param("mode", marks=pytest.mark.skipif(os.name == "nt", reason="POSIX mode bits")),
])
def test_manager_places_and_verifies_console(console_manager, location, tamper):
    manager, cache_path = console_manager
    result = manager.update(apply=True)
    assert result["applied"] is True
    assert result["registration_status"] == "restart-required"
    lock = json.loads(manager.lock_path.read_text())
    assert lock["native_artifacts"]["mir"] == manager.git.native_artifacts["mir"]
    plugin = "mir-lifecycle-hooks"
    active = manager.active_path / "plugins" / plugin
    assert (active / "bin/project-hooks").read_bytes() == DATA
    binary = (active if location == "active" else cache_path(location, plugin)) / "bin/mir"
    assert binary.read_bytes() == DATA
    assert os.name == "nt" or binary.stat().st_mode & 0o111

    if location == "active":
        assert manager.status()["active_integrity"] is True
    else:
        args = ["plugin", "list", "--json"]
        assert manager._probe_runtime(location, args, lock["plugins"])["verified"] is True

    if tamper == "byte":
        binary.write_bytes(b"X" + DATA[1:])
    elif tamper == "size":
        # Keep the bytes and digest intact to isolate the size check.
        receipt = json.loads(manager.active_receipt_path.read_text())
        receipt["native_artifacts"]["mir"]["targets"]["aarch64-apple-darwin"]["size"] += 1
        manager.active_receipt_path.write_text(json.dumps(receipt))
    else:
        binary.chmod(0o644)

    if location == "active":
        assert manager.status()["active_integrity"] is False
    else:
        evidence = manager._probe_runtime(location, args, lock["plugins"])
        assert evidence["verified"] is False
        assert evidence["plugins"][plugin]["status"] == "digest-mismatch"


def test_manager_accepts_older_lock_without_console(console_manager):
    manager, cache_path = console_manager
    del manager.git.native_artifacts["mir"]
    result = manager.update(apply=True)
    assert result["applied"] is True
    assert result["registration_status"] == "restart-required"
    lock = json.loads(manager.lock_path.read_text())
    assert set(lock["native_artifacts"]) == {"project-hooks"}
    plugin = "mir-lifecycle-hooks"
    active = manager.active_path / "plugins" / plugin
    for root in (active, cache_path("claude", plugin), cache_path("codex", plugin)):
        assert (root / "bin/project-hooks").read_bytes() == DATA
        assert not (root / "bin/mir").exists()
    assert manager.status()["active_integrity"] is True


def test_bootstrap_rejects_invalid_native_section(tmp_path):
    from mir.cli.bootstrap import _capability_lock_evidence

    directory = tmp_path / ".mir"
    directory.mkdir()
    (directory / "capability-lock.json").write_text(
        json.dumps(
            {
                "source": {"commit": "a" * 40},
                "plugins": {"mir-lifecycle-hooks": {}},
                "native_artifacts": [],
            }
        )
    )
    assert _capability_lock_evidence(tmp_path)[0] == "failed"


def test_linked_native_root_rejected(tmp_path, monkeypatch):
    root = tmp_path / "root"
    root.mkdir()
    source = tmp_path / "artifact"
    source.write_bytes(DATA)
    records = manifest(str(source))
    monkeypatch.setenv("MIR_CAPABILITY_NATIVE_ARTIFACTS", "1")
    api().place_artifacts(root, "mir-lifecycle-hooks", records, target="aarch64-apple-darwin")
    linked = tmp_path / "linked"
    linked.symlink_to(root, target_is_directory=True)
    with pytest.raises(ValueError, match="linked"):
        with api().source_tree(
            linked, "mir-lifecycle-hooks", records, target="aarch64-apple-darwin"
        ):
            pass


@pytest.mark.parametrize("failure", ["absent", "digest", "url", "section", "portable"])
def test_provider_native_failures_keep_update_without_legacy_handlers(
    tmp_path, monkeypatch, capsys, failure
):
    from support_capability import CopyGit, make_project, runtime_runner

    from mir.core.capabilities import CapabilityManager

    monkeypatch.delenv("MIR_CAPABILITY_NATIVE_ARTIFACTS", raising=False)
    monkeypatch.setattr(api(), "host_target", lambda: "aarch64-apple-darwin")
    monkeypatch.setattr("mir.core.capabilities.manager.host_target",
                        lambda: "aarch64-apple-darwin")
    source = tmp_path / "artifact"
    source.write_bytes(DATA)
    records = manifest("artifact")
    pin = records["handoff-packet"]["targets"]["aarch64-apple-darwin"]
    if failure == "digest":
        pin["sha256"] = "0" * 64
    elif failure == "url":
        pin["url"] = "invalid://artifact"
    elif failure == "portable":
        pin["url"] = source.as_uri()
    elif failure == "section":
        records = []
    else:
        records = None
    local_read = api()._read
    monkeypatch.setattr(api(), "_read", lambda url, size: local_read(source.as_uri(), size))
    home, codex = tmp_path / "provider", tmp_path / "codex"
    manager = CapabilityManager(
        make_project(tmp_path), capability_home=home, user_home=tmp_path / "user",
        codex_home=codex, git=CopyGit(native_artifacts=records),
        command_runner=runtime_runner(home / "active", codex),
        which=lambda executable: f"/fake/{executable}",
    )
    result = manager.update(apply=True)
    assert result["applied"] is True
    plugin = manager.active_path / "plugins/mir-lifecycle-hooks"
    assert not (plugin / "bin/handoff-packet").exists()
    assert (plugin / "hooks/hooks.json").is_file()
    assert not (plugin / "hooks/runtime_continuity.py").exists()
    scripts = plugin / "skills/runtime-continuity/scripts"
    assert not scripts.exists() or not any(scripts.iterdir())
    assert ("Warning: native artifact" in capsys.readouterr().err) == (failure != "absent")
    lock = json.loads(manager.lock_path.read_text())
    assert manager._active_integrity(lock, tuple(lock["plugins"]))
    assert manager._provider_active_integrity(json.loads(manager.active_receipt_path.read_text()))


@pytest.mark.parametrize("present", [False, True])
def test_git_export_includes_optional_provider_lock(tmp_path, present):
    import subprocess

    from mir.core.capabilities.manager import GitClient

    commit = "a" * 40
    config = "config/capability-sources.json"
    lock = ".mir/capability-lock.json"
    checkouts = []

    def runner(args, *, cwd, **kwargs):
        output = ""
        if "init" in args:
            (cwd / ".git").mkdir()
        elif "rev-parse" in args:
            output = commit
        elif "ls-tree" in args and ".gitmodules" not in args:
            output = f"100644 blob {commit}\t{config}\0"
            if present:
                output += f"100644 blob {commit}\t{lock}\0"
        elif "checkout" in args:
            checkouts.append(args[args.index("--") + 1:])
        return subprocess.CompletedProcess(args, 0, output, "")

    GitClient(runner).export("https://example.com/source.git", "main", commit,
                             [config, lock], tmp_path / "checkout")
    assert checkouts == [[config, lock] if present else [config]]


def mcp_manifest(url="artifact"):
    record = manifest(url)["handoff-packet"]
    record["plugin"] = "mir-mcp"
    record["install_path"] = "bin/mir-mcp"
    return {"mir-mcp": record}


def test_mcp_placement_records_only_successful_installs(tmp_path, monkeypatch):
    mac, windows = "aarch64-apple-darwin", "x86_64-pc-windows-msvc"
    for failure, target in (
        (None, mac), (None, windows), ("digest", mac), ("target", mac), ("source", mac),
        ("opt-out", mac),
    ):
        folder = tmp_path / f"{failure}-{target}"
        root = folder / "plugin"
        root.mkdir(parents=True)
        (root / "mir_mcp.py").write_bytes(b"python reference")
        source = folder / "artifact"
        source.write_bytes(DATA)
        records = mcp_manifest(str(source))
        pin = records["mir-mcp"]["targets"].pop(mac)
        records["mir-mcp"]["targets"][target] = pin
        if failure == "digest":
            pin["sha256"] = "0" * 64
        elif failure == "target":
            records["mir-mcp"]["targets"] = {}
        elif failure == "source":
            source.unlink()
        with monkeypatch.context() as patch:
            patch.delenv("MIR_CAPABILITY_NATIVE_ARTIFACTS", raising=False)
            if failure == "opt-out":
                patch.setenv("MIR_CAPABILITY_NATIVE_ARTIFACTS", "0")
            api().place_artifacts(root, "mir-mcp", records, target=target)
        placed = {path.relative_to(root).as_posix(): path.read_bytes()
                  for path in root.rglob("*") if path.is_file()}
        assert placed.pop("mir_mcp.py") == b"python reference"
        if failure is None:
            assert json.loads(placed.pop("bin/native-artifacts.json")) == {"mir-mcp": {
                "target": target, "sha256": pin["sha256"], "size": pin["size"],
            }}
            assert placed == {"bin/mir-mcp" + (".exe" if target == windows else ""): DATA}
        else:
            assert placed == {}, failure


def test_mcp_artifact_is_outside_exact_source_admission(tmp_path, monkeypatch):
    import shutil

    from support_capability import ROOT

    from mir.core.capabilities.manager import CapabilityError, _validate_plugin

    root = tmp_path / "mir-mcp"
    shutil.copytree(ROOT / "plugins/mir-mcp", root)
    expected = _validate_plugin(root, "mir-mcp", package_kind="mcp-stdio")
    source = tmp_path / "artifact"
    source.write_bytes(DATA)
    records = mcp_manifest(str(source))
    assert api().validate_artifacts(records, {"mir-mcp"}) == records
    monkeypatch.delenv("MIR_CAPABILITY_NATIVE_ARTIFACTS", raising=False)
    api().place_artifacts(root, "mir-mcp", records, target="aarch64-apple-darwin")
    with api().source_tree(root, "mir-mcp", records, target="aarch64-apple-darwin") as view:
        assert _validate_plugin(view, "mir-mcp", package_kind="mcp-stdio") == expected
    (root / "bin/undeclared").write_bytes(b"extra")
    with api().source_tree(root, "mir-mcp", records, target="aarch64-apple-darwin") as view:
        with pytest.raises(CapabilityError, match="undeclared"):
            _validate_plugin(view, "mir-mcp", package_kind="mcp-stdio")


@pytest.mark.parametrize("failure", ["missing", "tampered", "linked", "undeclared"])
def test_mcp_source_admission_rejects_invalid_native_metadata(tmp_path, monkeypatch, failure):
    source = tmp_path / "artifact"
    source.write_bytes(DATA)
    records = mcp_manifest(str(source))
    root = tmp_path / "plugin"
    root.mkdir()
    monkeypatch.delenv("MIR_CAPABILITY_NATIVE_ARTIFACTS", raising=False)
    api().place_artifacts(root, "mir-mcp", records, target="aarch64-apple-darwin")
    metadata = root / "bin/native-artifacts.json"
    if failure == "missing":
        metadata.unlink()
    elif failure == "linked":
        metadata.unlink()
        metadata.symlink_to(source)
    elif failure == "undeclared":
        (root / "bin/mir-mcp").unlink()
    else:
        metadata.write_text(json.dumps({"mir-mcp": {"target": "other"}}))
    with pytest.raises(ValueError, match="native artifact"):
        with api().source_tree(root, "mir-mcp", records, target="aarch64-apple-darwin"):
            pass


def test_mcp_metadata_failure_removes_binary_and_preserves_python(tmp_path, monkeypatch, capsys):
    source = tmp_path / "artifact"
    source.write_bytes(DATA)
    root = tmp_path / "plugin"
    root.mkdir()
    (root / "reference").write_bytes(b"python")
    monkeypatch.delenv("MIR_CAPABILITY_NATIVE_ARTIFACTS", raising=False)
    replace = api().os.replace

    def fail_metadata(source, destination):
        if destination.name == "native-artifacts.json":
            raise OSError("fixture metadata write failure")
        return replace(source, destination)

    monkeypatch.setattr(api().os, "replace", fail_metadata)
    api().place_artifacts(root, "mir-mcp", mcp_manifest(str(source)),
                          target="aarch64-apple-darwin")
    assert list(root.iterdir()) == [root / "reference"]
    assert (root / "reference").read_bytes() == b"python"
    diagnostic = capsys.readouterr().err
    assert "native runtime unavailable" in diagnostic
    assert "lifecycle" not in diagnostic
    assert "using Python reference" not in diagnostic


@pytest.mark.parametrize('kind', ['fifo', 'oversized'])
def test_mcp_source_admission_rejects_special_or_oversized_metadata(tmp_path, kind):
    import os
    import subprocess
    import sys

    if kind == 'fifo' and not hasattr(os, 'mkfifo'):
        pytest.skip('named FIFO fixture requires POSIX')
    root = tmp_path / 'plugin'
    directory = root / 'bin'
    directory.mkdir(parents=True)
    (directory / 'mir-mcp').write_bytes(DATA)
    records = mcp_manifest()
    metadata = directory / 'native-artifacts.json'
    if kind == 'fifo':
        os.mkfifo(metadata)
    else:
        pin = records['mir-mcp']['targets']['aarch64-apple-darwin']
        metadata.write_text(json.dumps({'mir-mcp': {
            'target': 'aarch64-apple-darwin', 'size': pin['size'], 'sha256': pin['sha256'],
        }}) + ' ' * 4096)
    wrapper = '''
from pathlib import Path
import importlib.util
import json
import sys

spec = importlib.util.spec_from_file_location('native_probe', sys.argv[1])
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)
try:
    with module.source_tree(Path(sys.argv[2]), 'mir-mcp', json.loads(sys.argv[3]),
                            target='aarch64-apple-darwin'):
        raise AssertionError('invalid metadata admitted')
except ValueError as error:
    assert 'metadata' in str(error)
'''
    result = subprocess.run(
        [sys.executable, '-I', '-B', '-c', wrapper, api().__file__, str(root),
         json.dumps(records)],
        capture_output=True, timeout=5,
    )
    assert (result.returncode, result.stdout, result.stderr) == (0, b'', b'')


def test_placement_warmup_is_windows_only_and_best_effort(tmp_path, monkeypatch):
    import subprocess
    from unittest.mock import Mock

    monkeypatch.delenv("MIR_CAPABILITY_NATIVE_ARTIFACTS", raising=False)
    source = tmp_path / "artifact"
    source.write_bytes(DATA)
    mac, windows = "aarch64-apple-darwin", "x86_64-pc-windows-msvc"
    answers = {
        "starts": {"return_value": subprocess.CompletedProcess([], 0)},
        "exit": {"return_value": subprocess.CompletedProcess([], 9)},
        "timeout": {"side_effect": subprocess.TimeoutExpired("warmup", 30)},
        "spawn": {"side_effect": OSError("spawn unavailable")},
    }
    for answer, target in ((None, mac), *((name, windows) for name in answers)):
        records = manifest(str(source))
        targets = records["handoff-packet"]["targets"]
        targets[target] = targets.pop(mac)
        run = Mock(**answers.get(answer, {}))
        root = tmp_path / f"plugin-{answer}"
        root.mkdir()
        with monkeypatch.context() as patch:
            patch.setattr(subprocess, "run", run)
            api().place_artifacts(root, "mir-lifecycle-hooks", records, target=target)
        binary = root / ("bin/handoff-packet.exe" if target == windows else "bin/handoff-packet")
        assert binary.read_bytes() == DATA, answer
        if target == windows:
            run.assert_called_once_with(
                [str(binary), "--mir-warmup"], stdin=subprocess.DEVNULL,
                stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=30, check=False,
            )
        else:
            run.assert_not_called()


@pytest.mark.parametrize("target", ["aarch64-apple-darwin", "x86_64-pc-windows-msvc"])
def test_update_warms_each_runtime_cache_copy(tmp_path, monkeypatch, target):
    import subprocess
    from unittest.mock import Mock

    from support_capability import CopyGit, make_project, sticky_runtime_runner

    from mir.core.capabilities import CapabilityManager

    monkeypatch.setattr(api(), "host_target", lambda: target)
    monkeypatch.setattr("mir.core.capabilities.manager.host_target", lambda: target)
    monkeypatch.delenv("MIR_CAPABILITY_NATIVE_ARTIFACTS", raising=False)
    source = tmp_path / "artifact"
    source.write_bytes(DATA)
    records = manifest("artifact")
    records["handoff-packet"]["targets"][target] = records["handoff-packet"]["targets"].pop(
        "aarch64-apple-darwin"
    )
    monkeypatch.setattr(api(), "_read", lambda url, size: source.read_bytes())
    run = Mock(return_value=subprocess.CompletedProcess([], 0))
    monkeypatch.setattr(subprocess, "run", run)
    home, codex, claude = tmp_path / "provider", tmp_path / "codex", tmp_path / "claude"
    manager = CapabilityManager(
        make_project(tmp_path), capability_home=home, user_home=tmp_path / "user",
        codex_home=codex, git=CopyGit(native_artifacts=records),
        command_runner=sticky_runtime_runner(home / "active", codex, claude)[0],
        which=lambda executable: f"/fake/{executable}",
    )
    manager.update(apply=True)
    calls = [call.args[0] for call in run.call_args_list]
    if "windows" in target:
        assert len(calls) == 3
        assert all(argv[1:] == ["--mir-warmup"] for argv in calls)
        assert sum(str(codex / "plugins/cache") in argv[0] for argv in calls) == 1
        assert sum(str(claude / "plugins/cache") in argv[0] for argv in calls) == 1
    else:
        assert calls == []


@pytest.mark.parametrize("field,value", [
    ("sha256", "bad"), ("size", 0), ("url", ""),
])
def test_project_hooks_schema_rejects_invalid_pin(field, value):
    records = manifest()
    records["project-hooks"] = records.pop("handoff-packet")
    records["project-hooks"]["install_path"] = "bin/project-hooks"
    records["project-hooks"]["targets"]["aarch64-apple-darwin"][field] = value
    with pytest.raises(ValueError, match="invalid native artifact target pin"):
        api().validate_artifacts(records, {"mir-lifecycle-hooks"})


@pytest.mark.parametrize(
    "mutation", [None, "extra-arg", "wrong-path", "tampered-binary", "not-executable",
                 "missing-bin", "declaration-directory"],
)
def test_direct_mcp_declarations_preserve_immutable_source_digest(tmp_path, monkeypatch, mutation):
    import shutil

    from support_capability import ROOT

    from mir.core.capabilities.manager import CapabilityError, _validate_plugin

    root = tmp_path / "mir-mcp"
    shutil.copytree(ROOT / "plugins/mir-mcp", root)
    expected = _validate_plugin(root, "mir-mcp", package_kind="mcp-stdio")
    source = tmp_path / "artifact"
    source.write_bytes(DATA)
    records = mcp_manifest(str(source))
    target = "aarch64-apple-darwin"
    monkeypatch.delenv("MIR_CAPABILITY_NATIVE_ARTIFACTS", raising=False)
    api().place_artifacts(root, "mir-mcp", records, target=target)
    for runtime in ("claude", "codex"):
        prefix = "${CLAUDE_PLUGIN_ROOT}" if runtime == "claude" else "."
        server = {
            "command": f"{prefix}/bin/mir-mcp",
            "args": ["--reference-python", "python3", "--reference-script",
                     f"{prefix}/mir_mcp.py"],
            **({"type": "stdio"} if runtime == "claude" else {"cwd": ".", "env_vars": []}),
        }
        if mutation == "extra-arg":
            server["args"].append("--extra")
        if mutation == "wrong-path":
            server["command"] += "-wrong"
        (root / f".mcp.{runtime}.json").write_text(
            json.dumps({"mcpServers": {"mir-mcp": server}}, indent=2) + "\n")
    if mutation == "tampered-binary":
        (root / "bin/mir-mcp").write_bytes(b"bad")
    if mutation == "not-executable":
        if sys.platform == "win32":
            pytest.skip("Windows has no POSIX executable bit")
        (root / "bin/mir-mcp").chmod(0o644)
    if mutation == "missing-bin":
        shutil.rmtree(root / "bin")
    if mutation == "declaration-directory":
        (root / ".mcp.claude.json").unlink()
        (root / ".mcp.claude.json").mkdir()
    if mutation:
        with pytest.raises((ValueError, CapabilityError)):
            with api().source_tree(root, "mir-mcp", records, target=target) as view:
                _validate_plugin(view, "mir-mcp", package_kind="mcp-stdio")
    else:
        with api().source_tree(root, "mir-mcp", records, target=target) as view:
            assert _validate_plugin(view, "mir-mcp", package_kind="mcp-stdio") == expected
