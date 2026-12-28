"""Fixture-only coverage for the bounded consistent read around check/sync/update previews."""

import errno
import json
import os
import shutil

import pytest
from support_capability_generation import legacy_apply as legacy_apply
from support_capability_reader import (
    GUARD,
    REAL_MKDIR,
    REAL_REPLACE,
    assert_spy_live,
    busy,
    mark,
    stamp,
)
from support_capability_reader import forbid as forbid
from support_capability_reader import reader as reader

from mir.cli import capability as capability_cli
from mir.core.capabilities import manager

PREVIEWS = ("check", "sync", "update")


def preview(made, operation):
    return getattr(made, operation)()


def rebind(state, value):
    key = manager._consumer_key(state.home.project_root)

    def registry(document):
        document["consumers"][key]["binding"] = value

    def ledger(document):
        document["consumers"][key] = value

    def lock(document):
        document["consumer_binding"] = value

    return registry, ledger, lock


@pytest.mark.parametrize("marked", [False, True], ids=["unmarked", "marked"])
@pytest.mark.parametrize("operation", PREVIEWS)
def test_reader_preview_retries_registry_ledger_split_during_enrollment(
    reader, forbid, operation, marked
):
    if marked:
        reader.stable()
    home, writer = reader.home, reader.writer
    registry, ledger, lock = rebind(reader, "e" * 64)

    def registry_first():
        writer.begin()
        writer.edit(home.registry_path, registry)

    def ledger_then_lock():
        writer.edit(home.consumer_bindings_path, ledger)
        writer.edit(home.lock_path, lock)
        writer.end()

    reader.git.during.append(registry_first)
    reader.clock.after.append(ledger_then_lock)
    made = reader.build()
    result = preview(made, operation)
    assert result["ready_to_apply"] is True, "a registry/ledger split verdict was accepted"
    assert reader.bodies[0] is made and len(reader.bodies) == 2
    assert result == reader.control(operation)
    assert_spy_live(forbid, home.capability_home)


@pytest.mark.parametrize("marked", [False, True], ids=["unmarked", "marked"])
def test_reader_preview_retries_between_active_renames(reader, forbid, marked):
    if marked:
        reader.stable()
    home, writer = reader.home, reader.writer
    active, previous = home.active_path, home.active_path.with_name(".active.previous")
    staged = home.capability_home / "tmp" / "staged"
    seen = []

    def first_rename():
        writer.begin()
        shutil.copytree(active, staged, symlinks=True)
        REAL_REPLACE(active, previous)
        seen.append(os.path.lexists(active))

    def second_rename():
        REAL_REPLACE(staged, active)
        shutil.rmtree(previous)
        writer.end()

    reader.git.during.append(first_rename)
    reader.clock.after.append(second_rename)
    result = reader.build().check()
    assert_spy_live(forbid, home.capability_home)
    assert seen == [False]
    assert len(reader.bodies) == 2 and reader.bodies[1] is reader.built[1]
    assert result == reader.control("check")


@pytest.mark.parametrize("state", ["busy-marker", "guard-held"])
@pytest.mark.parametrize("operation", PREVIEWS)
def test_reader_busy_after_bound_is_neutral_result(reader, forbid, operation, state):
    home = reader.home
    if state == "busy-marker":
        reader.stable()
        mark(home, "busy", "b" * 32)
    else:
        REAL_MKDIR(home.capability_home / GUARD, 0o700)
    before = stamp(home.capability_home)
    result = preview(reader.build(), operation)
    assert result == busy(operation)
    assert stamp(home.capability_home) == before
    assert_spy_live(forbid, home.capability_home)
    sleeps = reader.clock.sleeps
    assert sum(sleeps) == pytest.approx(2.0) and 0 < len(sleeps) < 40
    assert sleeps[:3] == [0.01, 0.02, 0.04] and max(sleeps) == 0.1


@pytest.mark.parametrize("operation", PREVIEWS)
def test_reader_busy_result_exits_zero_without_stderr(reader, monkeypatch, capsys, operation):
    REAL_MKDIR(reader.home.capability_home / GUARD, 0o700)
    monkeypatch.setattr(capability_cli, "CapabilityManager", lambda *_, **__: reader.build())
    root = str(reader.home.project_root)
    code = capability_cli.main([operation, "--project-root", root, "--json"])
    captured = capsys.readouterr()
    assert (code, captured.err) == (0, "")
    payload = json.loads(captured.out)
    assert {key: payload[key] for key in busy(operation)} == busy(operation)


@pytest.mark.parametrize("marked", [False, True], ids=["unmarked", "marked"])
@pytest.mark.parametrize("operation", PREVIEWS)
def test_reader_quiescent_marketplace_tamper_keeps_real_verdict(
    reader, forbid, monkeypatch, operation, marked
):
    if marked:
        reader.stable()
    home = reader.home
    path = reader.git.source / ".claude-plugin" / "marketplace.json"
    path.write_bytes(path.read_bytes().replace(b"./plugins/mir-core", b"./plugins/mir-kore", 1))
    with pytest.raises(manager.CapabilityError, match="marketplace source drift") as control:
        reader.control(operation)
    observed = []
    observe = manager.CapabilityManager._generation_observe

    def spy(self):
        observed.append(observe(self))
        return observed[-1]

    monkeypatch.setattr(manager.CapabilityManager, "_generation_observe", spy, raising=False)
    made = reader.build()
    with pytest.raises(manager.CapabilityError) as caught:
        preview(made, operation)
    assert str(caught.value) == str(control.value)
    assert reader.bodies == [made] and reader.built == [made] and reader.clock.sleeps == []
    assert len(observed) == 2 and observed[0] == observed[1]
    assert observed[0][0] == ("stable" if marked else "unmarked")
    assert_spy_live(forbid, home.capability_home)


@pytest.mark.parametrize("operation", PREVIEWS)
def test_reader_preview_of_a_lasting_enrollment_split_is_not_ready(reader, operation):
    registry, _, _ = rebind(reader, "e" * 64)
    assert preview(reader.build(), operation)["ready_to_apply"] is True
    reader.writer.edit(reader.home.registry_path, registry)
    result = preview(reader.build(), operation)
    assert result["ready_to_apply"] is False and "reason" not in result
    assert result == reader.control(operation)


def test_reader_unmarked_home_guard_present_retries_then_busy(reader, forbid):
    home = reader.home
    guard = home.capability_home / GUARD
    REAL_MKDIR(guard, 0o700)
    assert reader.build().check() == busy("check")
    assert len(reader.bodies) == len(reader.built) > 2
    assert guard.is_dir()

    del reader.bodies[:], reader.built[:], reader.clock.sleeps[:]
    reader.clock.after.extend([lambda: None, lambda: os.rmdir(guard)])
    result = reader.build().check()
    assert result == reader.control("check") and result["ready_to_apply"] is True
    assert len(reader.bodies) == 3 and len(reader.clock.sleeps) == 2
    assert_spy_live(forbid, home.capability_home)


def test_reader_retry_rebuilds_manager_and_first_attempt_uses_self(reader):
    made = reader.build()
    config = made.config
    assert made.check() == reader.control("check")
    assert reader.bodies == [made] and reader.built[0] is made and made.config is config

    del reader.bodies[:], reader.built[:]
    writer = reader.writer
    reader.git.during.append(writer.begin)
    reader.clock.after.append(writer.end)
    made = reader.build()
    assert made.check() == reader.control("check")
    first, retry = reader.bodies
    assert first is made and retry is not made and type(retry) is reader.Reader
    assert reader.built[:2] == [made, retry]
    for name in ("project_root", "capability_home", "codex_home", "git", "which"):
        assert getattr(retry, name) == getattr(made, name)


@pytest.mark.parametrize("operation", PREVIEWS)
def test_reader_interrupted_marker_is_not_retried(reader, forbid, operation):
    home = reader.home
    reader.stable()
    mark(home, "interrupted", "b" * 32)
    before = stamp(home.capability_home)
    assert preview(reader.build(), operation) == busy(operation, "interrupted")
    assert reader.bodies == [] and len(reader.built) == 1 and reader.clock.sleeps == []
    assert stamp(home.capability_home) == before
    assert_spy_live(forbid, home.capability_home)


@pytest.mark.parametrize("operation", PREVIEWS)
def test_reader_unsupported_platform_is_single_base_call(reader, monkeypatch, operation):
    home = reader.home
    reader.stable()
    mark(home, "busy", "b" * 32)
    REAL_MKDIR(home.capability_home / GUARD, 0o700)
    monkeypatch.setattr(manager, "_generation_supported", lambda: False)
    made = reader.build()
    assert preview(made, operation) == reader.control(operation)
    assert reader.bodies == [made] and reader.clock.sleeps == []


@pytest.mark.parametrize("fault", ["guard-lookup", "empty-registry"])
def test_reader_unobservable_is_one_base_read(reader, forbid, monkeypatch, fault):
    home = reader.home
    if fault == "empty-registry":
        home.registry_path.write_bytes(b"")
        with pytest.raises(manager.CapabilityError, match="invalid JSON state file") as control:
            reader.control("check")
    else:
        control = reader.control("check")
        real_stat = os.stat

        def refuse_guard(path, *args, **kwargs):
            if os.fspath(path) == GUARD:
                raise PermissionError(errno.EACCES, "fixture guard lookup refusal")
            return real_stat(path, *args, **kwargs)

        monkeypatch.setattr(os, "stat", refuse_guard)
    made = reader.build()
    assert made._generation_observe()[0] == "unobservable"
    if fault == "empty-registry":
        with pytest.raises(manager.CapabilityError) as caught:
            made.check()
        assert str(caught.value) == str(control.value)
    else:
        assert made.check() == {**control, "generation": "unobservable"}
    assert reader.bodies == [made] and reader.clock.sleeps == [0.01]
    assert_spy_live(forbid, home.capability_home)


def test_reader_unobservable_with_guard_held_retries_then_busy(reader, forbid):
    """8DR.1M B1: a fault observed while a writer holds the guard is retried, never read."""
    home = reader.home
    guard = home.capability_home / GUARD
    home.consumer_bindings_path.chmod(0o640)
    control = reader.control("check")
    REAL_MKDIR(guard, 0o700)
    made = reader.build()
    assert made._generation_observe() == ("unobservable", None, None, True)
    before = stamp(home.capability_home)
    assert made.check() == busy("check")
    assert sum(reader.clock.sleeps) == pytest.approx(2.0)
    assert len(reader.bodies) == len(reader.built) > 2 and stamp(home.capability_home) == before

    del reader.bodies[:], reader.built[:], reader.clock.sleeps[:]
    reader.clock.after.append(lambda: os.rmdir(guard))
    made = reader.build()
    assert made.check() == {**control, "generation": "unobservable"}
    assert reader.bodies == [made, reader.built[1]] and reader.clock.sleeps == [0.01, 0.02]
    assert_spy_live(forbid, home.capability_home)


@pytest.mark.parametrize("arm", ["transient", "guard-taken"])
def test_reader_guard_free_fault_is_observed_twice_before_a_base_read(reader, forbid, arm):
    """8DR.1M ruling 2: the single base read needs a second guard-free unobservable observation."""
    home = reader.home
    made = reader.build()
    if arm == "transient":
        pins = made._generation_pins

        def torn_once():
            made._generation_pins = pins
            raise manager.CapabilityError("fixture: generation pin changed during read")

        made._generation_pins = torn_once
        assert made.check() == reader.control("check")
        assert reader.bodies == [made] and reader.clock.sleeps == [0.01]
    else:
        home.consumer_bindings_path.chmod(0o640)
        reader.clock.after.append(lambda: REAL_MKDIR(home.capability_home / GUARD, 0o700))
        assert made.check() == busy("check")
        assert sum(reader.clock.sleeps) == pytest.approx(2.0) and len(reader.bodies) > 1
    assert_spy_live(forbid, home.capability_home)


@pytest.mark.parametrize("guard", [False, True], ids=["guard-absent", "guard-present"])
def test_reader_drift_with_guard_absent_is_unmarked_plus_field(reader, forbid, guard):
    home = reader.home
    reader.stable()
    reader.writer.edit(home.registry_path, lambda document: document.update(fixture="drift"))
    if guard:
        REAL_MKDIR(home.capability_home / GUARD, 0o700)
    made = reader.build()
    assert made._generation_observe()[0] == "drift"
    if guard:
        assert made.check() == busy("check")
    else:
        assert made.check() == {**reader.control("check"), "generation": "drift"}
        assert reader.bodies == [made] and reader.clock.sleeps == []
    assert_spy_live(forbid, home.capability_home)


@pytest.mark.parametrize("marked", [False, True], ids=["unmarked", "marked"])
def test_reader_body_error_during_swap_is_retried_not_surfaced(reader, forbid, marked):
    if marked:
        reader.stable()
    home, writer = reader.home, reader.writer
    whole = home.registry_path.read_bytes()

    def torn_registry():
        writer.begin()
        home.registry_path.write_bytes(whole[: len(whole) // 2])

    def restore():
        home.registry_path.write_bytes(whole)
        writer.end()

    reader.git.during.append(torn_registry)
    reader.clock.after.append(restore)
    result = reader.build().check()
    assert result == reader.control("check") and len(reader.bodies) == 2
    assert_spy_live(forbid, home.capability_home)


@pytest.mark.parametrize("operation", ["sync", "update"])
def test_reader_apply_path_is_not_bracketed(reader, monkeypatch, operation):
    REAL_MKDIR(reader.home.capability_home / GUARD, 0o700)
    calls = []

    def body(self, op, **kwargs):
        calls.append((self, op, kwargs))
        return {"applied": op}

    def unexpected(self):
        pytest.fail("an apply path observed the generation")

    monkeypatch.setattr(manager.CapabilityManager, "_execute", body)
    monkeypatch.setattr(manager.CapabilityManager, "_generation_observe", unexpected)
    made = reader.build()
    assert getattr(made, operation)(apply=True) == {"applied": operation}
    expected = {"profile": None, "apply": True, "mcp": None}
    assert calls == [(made, operation, expected)] and reader.built == [made]


def test_reader_retry_constructor_fault_is_retried_then_bounded(reader, forbid):
    writer = reader.writer
    fault = manager.CapabilityError("fixture: configured Codex provider is invalid")
    reader.git.during.append(writer.begin)
    reader.clock.after.extend([lambda: None, writer.end])
    reader.faults.append(fault)
    assert reader.build().check() == reader.control("check")
    assert len(reader.bodies) == 2 and len(reader.clock.sleeps) == 2 and reader.faults == []

    del reader.bodies[:], reader.built[:], reader.clock.sleeps[:]
    REAL_MKDIR(reader.home.capability_home / GUARD, 0o700)
    reader.git.during.append(lambda: reader.faults.extend([fault] * 100))
    assert reader.build().check() == busy("check")
    assert reader.bodies == reader.built[:1] and sum(reader.clock.sleeps) == pytest.approx(2.0)
    assert_spy_live(forbid, reader.home.capability_home)


def test_reader_observe_home_replaced_during_observation_is_unobservable(reader, forbid):
    """8DR.1A recheck: a home replaced after the marker and pin reads is never trusted."""
    made = reader.build()
    root = made._capability_home_anchor
    pins, swapped = made._generation_pins, []

    def replace_home_after_pins():
        value = pins()
        REAL_REPLACE(root, root.with_name("detached-home"))
        os.mkdir(root)
        swapped.append(stamp(root.parent))
        return value

    made._generation_pins = replace_home_after_pins
    assert made._generation_observe() == ("unobservable", None, None, False)
    assert len(swapped) == 1 and stamp(root.parent) == swapped[0]
    assert_spy_live(forbid, root)


def located(reader, monkeypatch):
    """A manager located through a Codex marketplace record, with the fixture clock class-wide."""
    home = reader.home
    for name in ("MIR_CAPABILITY_HOME", "XDG_CACHE_HOME", "LOCALAPPDATA"):
        monkeypatch.delenv(name, raising=False)
    monkeypatch.setenv("HOME", str(home.project_root.parent / "fallback-user"))
    monkeypatch.setattr(reader.Reader, "_reader_clock", staticmethod(reader.clock.monotonic))
    monkeypatch.setattr(reader.Reader, "_reader_sleep", staticmethod(reader.clock.sleep))
    codex = home.project_root.parent / "codex"
    codex.mkdir(exist_ok=True)
    record = f'[marketplaces.mir-yoke]\nsource_type = "local"\nsource = "{home.active_path}"\n'
    (codex / "config.toml").write_text(record)
    arguments = vars(reader.build())["_init_args"] | {"capability_home": None}
    made = reader.Reader(**arguments)
    assert made.capability_home == home.capability_home
    del reader.built[:], reader.bodies[:]
    reader.built.append(made)
    return made


def test_reader_retry_during_rename_never_accepts_a_fallback_home(reader, forbid, monkeypatch):
    """A rebuild whose provider lookup falls back to another home is not a confirmed read."""
    home, writer = reader.home, reader.writer
    active, previous = home.active_path, home.active_path.with_name(".active.previous")

    def first_rename():
        writer.begin()
        REAL_REPLACE(active, previous)

    def second_rename():
        REAL_REPLACE(previous, active)
        writer.end()

    made = located(reader, monkeypatch)
    reader.git.during.append(first_rename)
    reader.clock.after.extend([lambda: None, second_rename])
    result = made.check()
    homes = [built._capability_home_anchor for built in reader.built]
    assert result == reader.control("check") and homes[-1] == home.capability_home
    assert len(reader.clock.sleeps) == 2
    assert_spy_live(forbid, home.capability_home)


@pytest.mark.parametrize("fallback", ["absent", "empty-registry"])
def test_reader_unguarded_rename_never_accepts_a_fallback_home(
    reader, forbid, monkeypatch, fallback
):
    """8DR.1M B2: a rebuild bound to the default home is retried, whatever that home observes."""
    home = reader.home
    active, previous = home.active_path, home.active_path.with_name(".active.previous")
    made = located(reader, monkeypatch)
    default = manager.default_capability_home()
    if fallback == "empty-registry":
        default.mkdir(mode=0o700, parents=True)
        (default / "consumers.json").write_bytes(b"")
    reader.git.during.append(lambda: REAL_REPLACE(active, previous))
    reader.clock.after.extend([lambda: None, lambda: REAL_REPLACE(previous, active)])
    result = made.check()
    homes = [built._capability_home_anchor for built in reader.built]
    assert default.resolve() in homes, "the fixture rebuild did not fall back"
    assert result == reader.control("check") and "generation" not in result
    assert homes[-1] == home.capability_home
    assert_spy_live(forbid, home.capability_home)


@pytest.mark.parametrize("swap", [False, True], ids=["quiescent", "writer-active"])
def test_reader_bound_counts_body_time(reader, forbid, swap):
    """The bound runs from the first attempt; a body slower than the bound is never retried."""

    def slow_body():
        reader.clock.now += 5.0
        if swap:
            reader.writer.begin()

    reader.git.during.append(slow_body)
    result = reader.build().check()
    assert reader.clock.sleeps == [] and len(reader.bodies) == 1
    assert result == (busy("check") if swap else reader.control("check"))
    assert_spy_live(forbid, reader.home.capability_home)
