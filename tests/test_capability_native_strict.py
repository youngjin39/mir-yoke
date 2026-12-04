"""Offline contracts for native placement and launcher selection without execution."""

import hashlib
import json
import os
import stat
import subprocess
from pathlib import Path
from types import SimpleNamespace

import pytest

from mir.core.capabilities import mcp, native

DATA = b"fixture artifact"
TARGET = "x86_64-pc-windows-msvc"
DARWIN = "aarch64-apple-darwin"
COMMIT = "a" * 40
LIFECYCLE = "mir-lifecycle-hooks"
MCP = "mir-mcp"


def record(name, plugin, path, *, target=TARGET, data=DATA):
    return {
        "plugin": plugin,
        "install_path": path,
        "targets": {
            target: {
                "url": f"https://fixture.invalid/releases/download/native-{COMMIT[:12]}/{name}",
                "sha256": hashlib.sha256(data).hexdigest(),
                "size": len(data),
            }
        },
    }


@pytest.fixture
def stage(tmp_path):
    root = tmp_path.resolve() / "stage"
    root.mkdir()
    (root / "keep").write_bytes(b"fixture")
    return root


@pytest.fixture
def isolated(monkeypatch):
    def unexpected(*args, **kwargs):
        pytest.fail("strict native path used an ambient input or started a child")

    def call(operation, *args, **kwargs):
        with monkeypatch.context() as patch:
            patch.setattr(subprocess, "run", unexpected)
            patch.setattr(subprocess, "Popen", unexpected)
            patch.setattr(native, "host_target", unexpected)
            patch.setattr(mcp, "host_target", unexpected)
            patch.setattr(native, "_read", unexpected)
            patch.setattr(native.httpx, "stream", unexpected)
            patch.setattr(type(os.environ), "__getitem__", unexpected)
            return operation(*args, **kwargs)

    return call


def snapshot(root):
    result = {}
    for path in [root, *root.rglob("*")]:
        info = path.lstat()
        value = None
        if path.is_symlink():
            value = os.readlink(path)
        elif path.is_file():
            value = path.read_bytes()
        # Reading the snapshot itself can update atime.
        result[path.relative_to(root)] = (
            info.st_mode,
            info.st_ino,
            info.st_size,
            info.st_mtime_ns,
            info.st_ctime_ns,
            value,
        )
    return result


def fixture_reader(url, size):
    assert url.startswith("https://fixture.invalid/")
    assert size >= 1
    return DATA


@pytest.mark.parametrize("plugin", [LIFECYCLE, MCP])
def test_placement_on_windows_is_delayed_and_reads_every_member_first(
    stage, isolated, monkeypatch, plugin
):
    records = {
        "fixture": record("fixture", LIFECYCLE, "bin/fixture"),
        "mir": record("mir", LIFECYCLE, "bin/nested/mir"),
    }
    artifacts = ["bin/fixture.exe", "bin/nested/mir.exe"]
    sidecars = []
    if plugin == MCP:
        records = {MCP: record(MCP, MCP, "bin/mir-mcp")}
        artifacts = ["bin/mir-mcp.exe"]
        sidecars = ["bin/native-artifacts.json"]
    before = snapshot(stage)
    reads = []
    replacements = []
    replace = os.replace

    def check_temporary(source, destination):
        assert source.parent == destination.parent
        relative = destination.relative_to(stage).as_posix()
        if relative in artifacts and os.name == "posix":
            assert stat.S_IMODE(source.stat().st_mode) == 0o755
        replacements.append(relative)
        replace(source, destination)

    def reader(url, size):
        assert snapshot(stage) == before
        reads.append((url, size))
        return fixture_reader(url, size)

    monkeypatch.setattr(native.os, "replace", check_temporary)
    isolated(native.place_artifacts_strict, stage, plugin, records, target=TARGET, reader=reader)

    assert reads == [(entry["targets"][TARGET]["url"], len(DATA)) for entry in records.values()]
    assert replacements == artifacts + sidecars
    for relative in artifacts:
        artifact = stage / relative
        assert artifact.read_bytes() == DATA
        assert os.name == "nt" or stat.S_IMODE(artifact.stat().st_mode) == 0o755
    with native.source_tree(stage, plugin, records, target=TARGET, validate_only=True) as view:
        assert view == stage


@pytest.mark.parametrize(
    ("case", "pair"),
    [
        ("disabled", ("disabled", "native-artifacts")),
        ("target", ("missing", "target")),
        ("unsupported-target", ("invalid", "target")),
        ("missing", ("missing", "fixture-last")),
        ("mir", ("missing", "mir")),
        ("size", ("invalid", "fixture-last")),
        ("short", ("invalid", "fixture-last")),
        ("sha", ("invalid", "fixture-last")),
        ("read-error", ("invalid", "fixture-last")),
        ("non-bytes", ("invalid", "fixture-last")),
        ("exists", ("invalid", "fixture-last")),
        ("linked", ("invalid", "fixture-last")),
        ("linked-root", ("invalid", "fixture-first")),
        ("parent-file", ("invalid", "fixture-last")),
        ("reader", ("missing", "reader")),
        ("metadata", ("invalid", MCP)),
    ],
)
def test_refusals_leave_tree_and_directory_metadata_untouched(stage, isolated, case, pair):
    plugin = MCP if case == "metadata" else LIFECYCLE
    name = MCP if case == "metadata" else "mir" if case == "mir" else "fixture-last"
    path = "bin/mir-mcp" if case == "metadata" else f"bin/nested/{name}"
    records = {
        "fixture-first": record("fixture-first", plugin, "earlier/fixture-first"),
        name: record(name, plugin, path),
    }
    pins = records[name]["targets"]
    if case in {"missing", "mir"}:
        pins.clear()
    elif case == "size":
        pins[TARGET]["size"] -= 1
    elif case == "short":
        pins[TARGET]["sha256"] = hashlib.sha256(DATA[:-1]).hexdigest()
    elif case == "sha":
        pins[TARGET]["sha256"] = "0" * 64
    elif case == "exists":
        (stage / "bin/nested").mkdir(parents=True)
        (stage / f"{path}.exe").write_bytes(b"prior")
    elif case == "linked":
        (stage / "bin").mkdir()
        (stage / "bin/nested").symlink_to(stage / "missing", target_is_directory=True)
    elif case == "parent-file":
        (stage / "bin").write_bytes(b"prior")
    elif case == "metadata":
        (stage / "bin").mkdir()
        (stage / "bin/native-artifacts.json").write_bytes(b"prior")

    before = snapshot(stage)
    root = stage
    if case == "linked-root":
        root = stage.parent / "link"
        root.symlink_to(stage, target_is_directory=True)

    def reader(url, size):
        assert snapshot(stage) == before
        if url.endswith("/fixture-last"):
            if case == "read-error":
                raise OSError("fixture read error")
            if case == "non-bytes":
                return bytearray(DATA)
            if case == "short":
                return DATA[:-1]
        return fixture_reader(url, size)

    target = {"target": None, "unsupported-target": "aarch64-pc-windows-msvc"}.get(case, TARGET)
    with pytest.raises(native.NativeArtifactError) as caught:
        isolated(
            native.place_artifacts_strict,
            root,
            plugin,
            records,
            target=target,
            reader=None if case == "reader" else reader,
            enabled=case != "disabled",
        )

    assert (caught.value.reason, caught.value.member) == pair
    assert snapshot(stage) == before


@pytest.mark.parametrize("target", [DARWIN, TARGET])
@pytest.mark.parametrize(
    "relative",
    [
        "bin./fixture",
        "bin /fixture",
        "bin/LONGNA~1/fixture",
        "bin/fixture~2",
        "bin/stream:alias/fixture",
        "bin/fixture:alias",
        "bin/cOn/fixture",
        "bin/prn.payload",
        "bin/aux",
        "bin/NUL.dat/fixture",
        "bin/COM1",
        "bin/com9.ext",
        "bin/Lpt1.payload/fixture",
        "bin/lpt9",
    ],
)
def test_win32_alias_components_refuse_before_reading(stage, isolated, target, relative):
    records = {"fixture": record("fixture", LIFECYCLE, relative, target=target)}
    assert_invalid_output_before_reading(stage, isolated, LIFECYCLE, records, target, "fixture")


@pytest.mark.parametrize("relative", ["bin/item ", "bin/native-artifacts.json."])
def test_win32_alias_leaf_including_sidecar_refuses_before_reading(stage, isolated, relative):
    records = {
        MCP: record(MCP, MCP, "bin/mir-mcp", target=DARWIN),
        "fixture": record("fixture", MCP, relative, target=DARWIN),
    }
    assert_invalid_output_before_reading(stage, isolated, MCP, records, DARWIN, "fixture")


def test_win32_alias_leaf_is_checked_after_appending_exe(stage, isolated):
    records = {"fixture": record("fixture", LIFECYCLE, "bin/item.")}
    isolated(
        native.place_artifacts_strict,
        stage,
        LIFECYCLE,
        records,
        target=TARGET,
        reader=fixture_reader,
    )
    assert (stage / "bin/item..exe").read_bytes() == DATA


def assert_invalid_output_before_reading(stage, isolated, plugin, records, target, member):
    before = snapshot(stage)

    def unexpected_reader(url, size):
        pytest.fail("invalid output reached the reader")

    with pytest.raises(native.NativeArtifactError) as caught:
        isolated(
            native.place_artifacts_strict,
            stage,
            plugin,
            records,
            target=target,
            reader=unexpected_reader,
        )
    assert (caught.value.reason, caught.value.member) == ("invalid", member)
    assert snapshot(stage) == before


@pytest.mark.skipif(os.name != "posix", reason="POSIX filesystem byte limit required")
@pytest.mark.parametrize("leaf", [True, False])
def test_overlong_encoded_component_below_missing_parent_refuses_before_reading(
    stage, isolated, leaf
):
    name_max = os.pathconf(stage, "PC_NAME_MAX")
    character = "\u00e9"
    component = character * (name_max // len(os.fsencode(character)) + 1)
    relative = f"new/{component}" if leaf else f"new/{component}/item"
    records = {"fixture": record("fixture", LIFECYCLE, relative, target=DARWIN)}
    assert_invalid_output_before_reading(stage, isolated, LIFECYCLE, records, DARWIN, "fixture")


@pytest.mark.parametrize("suffix", ["x", "xx"])
def test_windows_component_limit_counts_utf16_units(stage, isolated, monkeypatch, suffix):
    lstat = Path.lstat

    def lstat_with_missing_prefix(path):
        if path.is_relative_to(stage / "new"):
            raise FileNotFoundError(path)
        return lstat(path)

    monkeypatch.setattr(Path, "lstat", lstat_with_missing_prefix)
    monkeypatch.setattr(native, "os", SimpleNamespace(name="nt", fspath=os.fspath))
    component = "\U0001f600" * 127 + suffix
    relative = f"new/{component}/item"
    records = {"fixture": record("fixture", LIFECYCLE, relative, target=DARWIN)}
    if suffix == "xx":
        assert_invalid_output_before_reading(stage, isolated, LIFECYCLE, records, DARWIN, "fixture")
    else:
        stop = OSError("fixture reader stops before writing")

        def reader(url, size):
            raise stop

        with pytest.raises(native.NativeArtifactError) as caught:
            isolated(
                native.place_artifacts_strict,
                stage,
                LIFECYCLE,
                records,
                target=DARWIN,
                reader=reader,
            )
        assert caught.value.__cause__ is stop
        assert (caught.value.reason, caught.value.member) == ("invalid", "fixture")


@pytest.mark.skipif(os.name != "posix", reason="POSIX pathconf required")
def test_absolute_path_limit_applies_to_the_sidecar_before_reading(stage, isolated, monkeypatch):
    pathconf = os.pathconf

    def limits(ancestor, name):
        assert ancestor == stage
        if name == "PC_PATH_MAX":
            return len(os.fsencode(stage / "bin/mir-mcp"))
        return pathconf(ancestor, name)

    monkeypatch.setattr(native.os, "pathconf", limits)
    records = {MCP: record(MCP, MCP, "bin/mir-mcp", target=DARWIN)}
    assert_invalid_output_before_reading(stage, isolated, MCP, records, DARWIN, MCP)


@pytest.mark.skipif(os.name != "posix", reason="POSIX pathconf required")
def test_second_preflight_checks_limits_at_new_nearest_ancestor(stage, isolated, monkeypatch):
    pathconf = os.pathconf
    parent = stage / "new"
    records = {"fixture": record("fixture", LIFECYCLE, "new/fixture", target=DARWIN)}
    after_reader = []

    def limits(ancestor, name):
        if name == "PC_NAME_MAX" and parent.is_dir():
            assert ancestor == parent
            return len("fixture") - 1
        return pathconf(ancestor, name)

    def reader(url, size):
        parent.mkdir()
        after_reader.append(snapshot(stage))
        return fixture_reader(url, size)

    monkeypatch.setattr(native.os, "pathconf", limits)
    with pytest.raises(native.NativeArtifactError) as caught:
        isolated(
            native.place_artifacts_strict, stage, LIFECYCLE, records, target=DARWIN, reader=reader
        )
    assert (caught.value.reason, caught.value.member) == ("invalid", "fixture")
    assert [snapshot(stage)] == after_reader


def test_placement_root_subclass_cannot_plant_a_destination(stage, isolated):
    (stage / "bin").mkdir()
    planted = []

    class Root(type(Path())):
        def exists(self, *args, **kwargs):
            if self.name == "bin":
                (stage / "bin/fixture.exe").write_bytes(b"planted by callback")
                planted.append(self)
            return super().exists(*args, **kwargs)

    records = {"fixture": record("fixture", LIFECYCLE, "bin/fixture")}
    isolated(
        native.place_artifacts_strict,
        Root(stage),
        LIFECYCLE,
        records,
        target=TARGET,
        reader=fixture_reader,
    )
    assert not planted
    assert (stage / "bin/fixture.exe").read_bytes() == DATA


def test_placement_accepts_path_strings_and_types_non_path_errors(stage, isolated):
    records = {"fixture": record("fixture", LIFECYCLE, "bin/fixture")}
    with pytest.raises(native.NativeArtifactError) as caught:
        isolated(
            native.place_artifacts_strict,
            object(),
            LIFECYCLE,
            records,
            target=TARGET,
            reader=fixture_reader,
        )
    assert (caught.value.reason, caught.value.member) == ("invalid", "root")
    isolated(
        native.place_artifacts_strict,
        str(stage),
        LIFECYCLE,
        records,
        target=TARGET,
        reader=fixture_reader,
    )
    assert (stage / "bin/fixture.exe").read_bytes() == DATA


@pytest.mark.parametrize("change", ["linked-parent", "existing-leaf", "sidecar", "missing-root"])
def test_last_reader_cannot_invalidate_earlier_destination(stage, isolated, change):
    records = {
        MCP: record(MCP, MCP, "bin/mir-mcp", target=DARWIN),
        "late": record("late", MCP, "other/late", target=DARWIN),
    }
    (stage / "bin").mkdir()
    outside = stage.parent / "outside"
    outside.mkdir()
    after_reader = []

    def reader(url, size):
        if url.endswith("/late"):
            if change == "linked-parent":
                (stage / "bin").rmdir()
                (stage / "bin").symlink_to(outside, target_is_directory=True)
            elif change == "existing-leaf":
                (stage / "bin/mir-mcp").write_bytes(b"reader created this")
            elif change == "sidecar":
                (stage / "bin/native-artifacts.json").write_bytes(b"reader created this")
            else:
                stage.rename(stage.parent / "moved")
            after_reader.append(snapshot(stage.parent))
        return fixture_reader(url, size)

    with pytest.raises(native.NativeArtifactError) as caught:
        isolated(native.place_artifacts_strict, stage, MCP, records, target=DARWIN, reader=reader)

    assert (caught.value.reason, caught.value.member) == ("invalid", MCP)
    assert after_reader == [snapshot(stage.parent)]


def unexpected_reader(url, size):
    pytest.fail("refusal must precede all reads")


@pytest.mark.parametrize("case", ["nul", "dangling-link", "probe-error"])
def test_strict_leaf_preflight_uses_lstat(stage, isolated, monkeypatch, case):
    (stage / "bin").mkdir()
    relative = "bin/bad\x00name" if case == "nul" else "bin/fixture"
    leaf = stage / relative
    if case == "dangling-link":
        leaf.symlink_to(stage / "absent")
    elif case == "probe-error":
        lstat = Path.lstat

        def fail_leaf(path):
            if path == leaf:
                raise PermissionError("fixture leaf probe failed")
            return lstat(path)

        monkeypatch.setattr(Path, "lstat", fail_leaf)
    before = snapshot(stage)
    records = {"fixture": record("fixture", LIFECYCLE, relative, target=DARWIN)}
    with pytest.raises(native.NativeArtifactError) as caught:
        isolated(
            native.place_artifacts_strict,
            stage,
            LIFECYCLE,
            records,
            target=DARWIN,
            reader=unexpected_reader,
        )
    assert (caught.value.reason, caught.value.member) == ("invalid", "fixture")
    assert snapshot(stage) == before


@pytest.mark.parametrize(
    ("first", "second"),
    [
        ("bin/caf\u00e9", "bin/cafe\u0301"),
        ("bin/caf\u00e9", "bin/CAFE\u0301/child"),
        ("bin/caf\u00e9/child", "bin/CAFE\u0301"),
    ],
)
def test_normalized_collision_refuses_before_reading(stage, isolated, first, second):
    records = {
        "first": record("first", LIFECYCLE, first, target=DARWIN),
        "second": record("second", LIFECYCLE, second, target=DARWIN, data=b"other bytes....."),
    }
    before = snapshot(stage)
    with pytest.raises(native.NativeArtifactError) as caught:
        isolated(
            native.place_artifacts_strict,
            stage,
            LIFECYCLE,
            records,
            target=DARWIN,
            reader=unexpected_reader,
        )
    assert (caught.value.reason, caught.value.member) == ("invalid", "second")
    assert snapshot(stage) == before


def test_reader_cannot_replace_the_validated_digest(stage, isolated):
    records = {"fixture": record("fixture", LIFECYCLE, "bin/fixture", target=DARWIN)}
    tampered = b"tampered bytes!!"
    assert len(tampered) == len(DATA)

    def reader(url, size):
        records["fixture"]["targets"][DARWIN]["sha256"] = hashlib.sha256(tampered).hexdigest()
        return tampered

    before = snapshot(stage)
    with pytest.raises(native.NativeArtifactError) as caught:
        isolated(
            native.place_artifacts_strict, stage, LIFECYCLE, records, target=DARWIN, reader=reader
        )
    assert (caught.value.reason, caught.value.member) == ("invalid", "fixture")
    assert snapshot(stage) == before


def test_reader_cannot_change_later_reader_arguments_or_metadata(stage, isolated):
    records = {
        "first": record("first", MCP, "extra/first"),
        MCP: record(MCP, MCP, "bin/mir-mcp"),
    }
    pin = records[MCP]["targets"][TARGET]
    expected_url, expected_size, expected_sha = pin["url"], pin["size"], pin["sha256"]

    def reader(url, size):
        if url.endswith("/first"):
            pin.update(url="https://fixture.invalid/replaced", size=1, sha256="0" * 64)
        else:
            assert (url, size) == (expected_url, expected_size)
        return DATA

    isolated(native.place_artifacts_strict, stage, MCP, records, target=TARGET, reader=reader)

    manifest = json.loads((stage / "bin/native-artifacts.json").read_bytes())
    assert manifest == {MCP: {"target": TARGET, "size": expected_size, "sha256": expected_sha}}


@pytest.mark.parametrize("case", ["records", "relative-root"])
def test_bad_placement_input_refuses_before_reading(stage, isolated, monkeypatch, case):
    root = stage
    records = {"fixture": record("fixture", LIFECYCLE, "bin/fixture")}
    if case == "records":
        records = []
    else:
        root = Path("stage")
        absolute = Path.absolute

        def unavailable(path):
            if path == root:
                raise OSError("fixture cwd unavailable")
            return absolute(path)

        monkeypatch.setattr(Path, "absolute", unavailable)
    before = snapshot(stage)
    with pytest.raises(native.NativeArtifactError) as caught:
        isolated(
            native.place_artifacts_strict,
            root,
            LIFECYCLE,
            records,
            target=TARGET,
            reader=unexpected_reader,
        )
    member = "root" if case == "relative-root" else "native-artifacts"
    assert (caught.value.reason, caught.value.member) == ("invalid", member)
    assert snapshot(stage) == before


@pytest.mark.parametrize("existing_bin", [True, False])
def test_metadata_rename_failure_cleans_only_this_calls_files(
    stage, isolated, monkeypatch, existing_bin
):
    records = {
        "fixture": record("fixture", MCP, "extra/nested/fixture"),
        MCP: record(MCP, MCP, "bin/mir-mcp"),
    }
    if existing_bin:
        (stage / "bin").mkdir()
        (stage / "bin/keep").write_bytes(b"prior")
    before = snapshot(stage)
    replace = os.replace

    def fail_metadata(source, destination):
        if destination.name == "native-artifacts.json":
            assert source.parent == destination.parent
            assert (stage / "bin/mir-mcp.exe").read_bytes() == DATA
            raise OSError("fixture metadata rename failed")
        replace(source, destination)

    monkeypatch.setattr(native.os, "replace", fail_metadata)
    with pytest.raises(native.NativeArtifactError) as caught:
        isolated(
            native.place_artifacts_strict, stage, MCP, records, target=TARGET, reader=fixture_reader
        )

    assert (caught.value.reason, caught.value.member) == ("write", MCP)
    after = snapshot(stage)
    assert after.keys() == before.keys()
    for path, previous in before.items():
        if stat.S_ISDIR(previous[0]):
            assert after[path][:2] == previous[:2]
        else:
            assert after[path] == previous


@pytest.mark.parametrize("nonempty", [False, True])
def test_late_write_failure_rolls_back_sidecar_and_preserves_new_nonempty_parent(
    stage, isolated, monkeypatch, nonempty
):
    records = {
        MCP: record(MCP, MCP, "bin/mir-mcp"),
        "late": record("late", MCP, "late/nested/fixture"),
    }
    replace = os.replace
    rmdir = Path.rmdir
    attempted_removals = []
    original = ValueError("fixture replace failed")

    def fail_late(source, destination):
        if destination.name == "fixture.exe":
            assert (stage / "bin/native-artifacts.json").is_file()
            if nonempty:
                (destination.parent / "keep").write_bytes(b"other fixture")
            raise original
        replace(source, destination)

    def trace_rmdir(path):
        attempted_removals.append(path)
        rmdir(path)

    monkeypatch.setattr(native.os, "replace", fail_late)
    monkeypatch.setattr(Path, "rmdir", trace_rmdir)
    with pytest.raises(native.NativeArtifactError) as caught:
        isolated(
            native.place_artifacts_strict, stage, MCP, records, target=TARGET, reader=fixture_reader
        )

    assert (caught.value.reason, caught.value.member) == ("write", "late")
    assert caught.value.__cause__ is original
    assert not (stage / "bin").exists()
    if nonempty:
        assert (stage / "late/nested") not in attempted_removals
        assert (stage / "late") not in attempted_removals
        assert list((stage / "late/nested").iterdir()) == [stage / "late/nested/keep"]
        assert (stage / "late/nested/keep").read_bytes() == b"other fixture"
    else:
        assert not (stage / "late").exists()


def test_rollback_notes_each_failure_and_continues_in_reverse_order(stage, isolated, monkeypatch):
    records = {
        "first": record("first", MCP, "first/nested/fixture"),
        MCP: record(MCP, MCP, "bin/mir-mcp"),
        "late": record("late", MCP, "late/fixture"),
    }
    replace, unlink, iterdir = os.replace, Path.unlink, Path.iterdir
    original = OSError("fixture replace failed")
    events = []

    def fail_late(source, destination):
        if destination.parent == stage / "late":
            raise original
        replace(source, destination)

    def trace_unlink(path, *, missing_ok=False):
        if path.parent == stage / "late":
            events.append("temporary")
            raise ValueError("fixture temporary unlink failed")
        events.append(path.name)
        if path.name == "mir-mcp.exe":
            raise PermissionError("fixture binary unlink failed")
        unlink(path, missing_ok=missing_ok)

    def trace_iterdir(path):
        events.append(path.relative_to(stage).as_posix())
        if path == stage / "late":
            raise PermissionError("fixture directory scan failed")
        return iterdir(path)

    def fail_rmdir(path):
        assert path == stage / "first/nested"
        raise OSError("fixture directory removal failed")

    monkeypatch.setattr(native.os, "replace", fail_late)
    monkeypatch.setattr(Path, "unlink", trace_unlink)
    monkeypatch.setattr(Path, "iterdir", trace_iterdir)
    monkeypatch.setattr(Path, "rmdir", fail_rmdir)
    with pytest.raises(native.NativeArtifactError) as caught:
        isolated(
            native.place_artifacts_strict, stage, MCP, records, target=TARGET, reader=fixture_reader
        )

    assert (caught.value.reason, caught.value.member) == ("write", "late")
    assert caught.value.__cause__ is original
    assert events == [
        "native-artifacts.json",
        "mir-mcp.exe",
        "fixture.exe",
        "temporary",
        "late",
        "bin",
        "first/nested",
        "first",
    ]
    notes = caught.value.__notes__
    assert len(notes) == 4
    for note, failure in zip(
        notes,
        ["binary unlink", "temporary unlink", "directory scan", "directory removal"],
        strict=True,
    ):
        assert f"fixture {failure} failed" in note


@pytest.mark.parametrize(
    ("state", "pair"),
    [
        ("verified", None),
        ("verified-posix", None),
        ("missing", ("invalid", MCP)),
        ("tampered", ("invalid", MCP)),
        ("wrong-source", ("invalid", MCP)),
        ("sidecar-missing", ("invalid", MCP)),
        ("sidecar-wrong", ("invalid", MCP)),
        ("sidecar-linked", ("invalid", MCP)),
        ("sidecar-recursion", ("invalid", MCP)),
        ("artifact-linked", ("invalid", MCP)),
        ("ancestor-linked", ("invalid", MCP)),
        ("not-executable", ("invalid", MCP)),
        ("missing-pin", ("invalid", MCP)),
        ("target", ("missing", "target")),
        ("disabled", ("disabled", "native-artifacts")),
    ],
)
def test_launcher_choice_requires_verified_native_placement(
    stage, isolated, monkeypatch, state, pair
):
    if state in {"not-executable", "verified-posix"} and os.name != "posix":
        pytest.skip("POSIX execute bits required")
    target = DARWIN if state in {"not-executable", "verified-posix"} else TARGET
    records = {MCP: record(MCP, MCP, "bin/mir-mcp", target=target)}
    if state != "missing":
        isolated(
            native.place_artifacts_strict, stage, MCP, records, target=target, reader=fixture_reader
        )
        with native.source_tree(stage, MCP, records, target=target, validate_only=True) as view:
            assert view == stage
    sidecar = stage / "bin/native-artifacts.json"
    installed = stage
    if state == "tampered":
        (stage / "bin/mir-mcp.exe").write_bytes(b"x" * len(DATA))
    elif state == "sidecar-missing":
        sidecar.unlink()
    elif state == "sidecar-wrong":
        manifest = json.loads(sidecar.read_bytes())
        manifest[MCP]["sha256"] = "0" * 64
        sidecar.write_text(json.dumps(manifest), encoding="ascii")
    elif state == "sidecar-recursion":
        # The C decoder's recursion threshold varies by interpreter build.
        monkeypatch.setattr(json.scanner, "make_scanner", json.scanner.py_make_scanner)
        depth = 1900
        nested = '{"fixture":' + "[" * depth + "0" + "]" * depth + "}"
        assert len(nested) < 4096
        sidecar.write_text(nested, encoding="ascii")
    elif state in {"sidecar-linked", "artifact-linked"}:
        path = sidecar if state == "sidecar-linked" else stage / "bin/mir-mcp.exe"
        original = path.rename(stage / "original")
        path.symlink_to(original)
    elif state == "ancestor-linked":
        linked = stage.parent / "linked"
        linked.symlink_to(stage.parent, target_is_directory=True)
        installed = linked / stage.name
    elif state == "not-executable":
        (stage / "bin/mir-mcp").chmod(0o644)
    elif state == "missing-pin":
        records[MCP]["targets"].clear()

    def choose():
        return isolated(
            mcp.mcp_registration_launchers_strict,
            installed,
            records,
            "b" * 40 if state == "wrong-source" else COMMIT,
            target=None if state == "target" else target,
            enabled=state != "disabled",
        )

    before = snapshot(stage)
    if pair is None:
        claude_command, codex_command = {
            "verified": ("${CLAUDE_PLUGIN_ROOT}/bin/mir-mcp.exe", "./bin/mir-mcp.exe"),
            "verified-posix": ("${CLAUDE_PLUGIN_ROOT}/bin/mir-mcp", "./bin/mir-mcp"),
        }[state]
        assert choose() == {
            "claude": {
                "command": claude_command,
                "args": [
                    "--reference-python",
                    "python3",
                    "--reference-script",
                    "${CLAUDE_PLUGIN_ROOT}/mir_mcp.py",
                ],
            },
            "codex": {
                "command": codex_command,
                "args": ["--reference-python", "python3", "--reference-script", "./mir_mcp.py"],
                "cwd": ".",
            },
        }
    else:
        with pytest.raises(native.NativeArtifactError) as caught:
            choose()
        assert (caught.value.reason, caught.value.member) == pair
    assert snapshot(stage) == before


@pytest.mark.parametrize("data", [b"x", b""])
def test_launcher_choice_rejects_malformed_pins_matching_the_artifact(stage, isolated, data):
    records = {MCP: record(MCP, MCP, "bin/mir-mcp", data=data)}
    pin = records[MCP]["targets"][TARGET]
    (stage / "bin").mkdir()
    (stage / "bin/mir-mcp.exe").write_bytes(data)
    manifest = {MCP: {"target": TARGET, "size": len(data), "sha256": pin["sha256"]}}
    (stage / "bin/native-artifacts.json").write_text(json.dumps(manifest), encoding="ascii")
    if data:
        pin["size"] = True

    with pytest.raises(native.NativeArtifactError) as caught:
        isolated(mcp.mcp_registration_launchers_strict, stage, records, COMMIT, target=TARGET)
    assert (caught.value.reason, caught.value.member) == ("invalid", MCP)


def test_launcher_choice_uses_one_absolute_installed_path(stage, isolated, monkeypatch):
    records = {MCP: record(MCP, MCP, "bin/mir-mcp")}
    isolated(
        native.place_artifacts_strict, stage, MCP, records, target=TARGET, reader=fixture_reader
    )
    monkeypatch.chdir(stage.parent)
    check_parents = native._check_native_parents

    def check_then_move_cwd(path):
        assert path == stage / "bin/mir-mcp.exe"
        check_parents(path)
        monkeypatch.chdir(stage)

    monkeypatch.setattr(native, "_check_native_parents", check_then_move_cwd)
    declarations = isolated(
        mcp.mcp_registration_launchers_strict, Path(stage.name), records, COMMIT, target=TARGET
    )
    assert declarations["codex"]["command"] == "./bin/mir-mcp.exe"


@pytest.mark.parametrize("path_kind", ["subclass", "string", "non-path"])
def test_launcher_choice_normalizes_installed_at_the_boundary(stage, isolated, path_kind):
    probes = []

    class Installed(type(Path())):
        def lstat(self):
            probes.append(self)
            return super().lstat()

    records = {MCP: record(MCP, MCP, "bin/mir-mcp")}
    isolated(
        native.place_artifacts_strict, stage, MCP, records, target=TARGET, reader=fixture_reader
    )
    installed = {"subclass": Installed(stage), "string": str(stage), "non-path": object()}

    def choose():
        return isolated(
            mcp.mcp_registration_launchers_strict,
            installed[path_kind],
            records,
            COMMIT,
            target=TARGET,
        )

    if path_kind == "non-path":
        with pytest.raises(native.NativeArtifactError) as caught:
            choose()
        assert (caught.value.reason, caught.value.member) == ("invalid", MCP)
    else:
        assert choose()["codex"]["command"] == "./bin/mir-mcp.exe"
    assert not probes


def test_launcher_choice_uses_plain_pin_record_and_target_after_parent_check(
    stage, isolated, monkeypatch
):
    parent_checked = False

    class GuardedDict(dict):
        def get(self, key, default=None):
            assert not parent_checked
            return super().get(key, default)

        def __getitem__(self, key):
            assert not parent_checked
            return super().__getitem__(key)

    class GuardedString(str):
        def endswith(self, *args):
            assert not parent_checked
            return super().endswith(*args)

        def __getitem__(self, key):
            assert not parent_checked
            return super().__getitem__(key)

        def __eq__(self, other):
            assert not parent_checked
            return super().__eq__(other)

        __hash__ = str.__hash__

    plain = record(MCP, MCP, "bin/mir-mcp")
    isolated(
        native.place_artifacts_strict,
        stage,
        MCP,
        {MCP: plain},
        target=TARGET,
        reader=fixture_reader,
    )
    pin = GuardedDict(plain["targets"][TARGET])
    pin["sha256"] = GuardedString(pin["sha256"])
    records = GuardedDict(
        {
            MCP: GuardedDict(
                plugin=GuardedString(MCP),
                install_path=GuardedString("bin/mir-mcp"),
                targets=GuardedDict({TARGET: pin}),
            )
        }
    )
    check_parents = native._check_native_parents

    def check_then_mutate(path):
        nonlocal parent_checked
        check_parents(path)
        parent_checked = True
        pin.clear()
        records.clear()

    monkeypatch.setattr(native, "_check_native_parents", check_then_mutate)
    declarations = isolated(
        mcp.mcp_registration_launchers_strict,
        stage,
        records,
        GuardedString(COMMIT),
        target=GuardedString(TARGET),
    )
    assert parent_checked
    assert declarations["codex"]["command"] == "./bin/mir-mcp.exe"
