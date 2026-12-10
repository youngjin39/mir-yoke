"""Fixture-only coverage for the constructor's provider lookup while its home is publishing."""

import json
import os
from types import SimpleNamespace

import pytest
from test_capability_generation import legacy_apply as legacy_apply
from test_capability_reader_consistency import (
    GUARD,
    REAL_REPLACE,
    assert_spy_live,
    busy,
    mark,
    stamp,
)
from test_capability_reader_consistency import forbid as forbid
from test_capability_reader_consistency import reader as reader

from mir.cli import capability as capability_cli
from mir.core.capabilities import manager

SOURCE = "config/capability-sources.json"


@pytest.fixture
def locator(reader, tmp_path, monkeypatch):
    """A Codex record naming the fixture home; class-level clock so every constructor uses it."""
    home = reader.home
    monkeypatch.delenv("MIR_CAPABILITY_HOME", raising=False)
    monkeypatch.setenv("HOME", str(tmp_path / "fallback-user"))
    codex = tmp_path / "codex"
    codex.mkdir(exist_ok=True)
    record = f'[marketplaces.mir-yoke]\nsource_type = "local"\nsource = "{home.active_path}"\n'
    (codex / "config.toml").write_text(record)
    monkeypatch.setenv("CODEX_HOME", str(codex))
    clock = reader.clock
    for name, value in (("_reader_clock", clock.monotonic), ("_reader_sleep", clock.sleep)):
        monkeypatch.setattr(manager.CapabilityManager, name, staticmethod(value))
    arguments = vars(reader.build())["_init_args"] | {"capability_home": None}
    del reader.built[:]
    active, previous = home.active_path, home.active_path.with_name(".active.previous")

    def away():
        reader.writer.begin()
        REAL_REPLACE(active, previous)

    def back():
        REAL_REPLACE(previous, active)
        reader.writer.end()

    def provider_only():
        """Without a project config the provider's own active config is the only right one."""
        REAL_REPLACE(home.project_root / SOURCE, tmp_path / "project-config.json")

    def build(**changes):
        return reader.Reader(**(arguments | changes))

    return SimpleNamespace(
        home=home, reader=reader, away=away, back=back, build=build, provider_only=provider_only
    )


def located(made):
    busy_flag = getattr(made, "_reader_busy", None)  # Absent on the base: reported as None.
    return made.capability_home, made.config_path, made.provider_only, busy_flag


def test_provider_lookup_quiescent_baseline(locator, forbid):
    """Positive control: the record locates the fixture home and its active provider config."""
    home = locator.home
    locator.provider_only()
    made = locator.build()
    provider = (home.capability_home, home.active_path / SOURCE, True, None)
    assert located(made) == provider and locator.reader.clock.sleeps == []
    assert_spy_live(forbid, home.capability_home)


@pytest.mark.parametrize("swap", ["between-renames", "rename-during-lookup", "receipt-mid-write"])
def test_provider_lookup_retries_active_rename_without_bundled_fallback(
    locator, forbid, monkeypatch, swap
):
    home, clock = locator.home, locator.reader.clock
    locator.provider_only()
    receipt = home.active_receipt_path.read_bytes()
    if swap == "between-renames":
        locator.away()
        clock.after.append(locator.back)
    elif swap == "rename-during-lookup":
        lookup, calls = manager._codex_provider_home, []

        def racing(codex_home, **kwargs):
            calls.append(kwargs)
            if len(calls) == 2:  # The writer starts after the probe saw a quiescent home.
                locator.away()
                clock.after.append(locator.back)
            return lookup(codex_home, **kwargs)

        monkeypatch.setattr(manager, "_codex_provider_home", racing)
    else:
        locator.reader.writer.begin()
        locator.reader.writer.edit(
            home.active_receipt_path, lambda value: value.update(source_url="https://x.invalid")
        )

        def settle():
            home.active_receipt_path.write_bytes(receipt)
            locator.reader.writer.end()

        clock.after.append(settle)
    made = locator.build()
    assert located(made) == (home.capability_home, home.active_path / SOURCE, True, None)
    assert len(clock.sleeps) == 1 and clock.after == []
    assert home.active_receipt_path.read_bytes() == receipt
    assert_spy_live(forbid, home.capability_home)


@pytest.mark.parametrize("operation", ["check", "sync", "update"])
@pytest.mark.parametrize("phase", ["busy", "interrupted"])
def test_provider_lookup_busy_after_bound_is_neutral_in_both_cli_paths(
    locator, forbid, capsys, operation, phase
):
    """Python CLI and the bridge's initialize-then-call path: a neutral result, exit 0."""
    home, reader = locator.home, locator.reader
    locator.away()
    if phase == "interrupted":
        mark(home, "interrupted")
    before = stamp(home.capability_home)
    argv = [operation, "--project-root", str(home.project_root), "--json"]
    assert capability_cli.main(argv) == 0
    out, err = capsys.readouterr()
    assert err == "" and json.loads(out) == busy(operation, phase) | {"changed_paths": []}
    waited = pytest.approx(2.0) if phase == "busy" else 0
    assert sum(reader.clock.sleeps) == waited and reader.bodies == []

    del reader.clock.sleeps[:]
    made = locator.build()  # The bridge's initialize: the constructor returns; it never raises.
    assert located(made) == (home.capability_home, made.config_path, False, phase)
    assert made.config_path == home.project_root / SOURCE
    assert getattr(made, operation)() == busy(operation, phase)
    assert sum(reader.clock.sleeps) == waited and reader.bodies == []
    assert stamp(home.capability_home) == before
    assert_spy_live(forbid, home.capability_home)


def test_busy_constructed_manager_refuses_apply_after_guard_release(locator, forbid):
    home, reader = locator.home, locator.reader
    locator.away()
    made = locator.build()
    assert located(made)[3] == "busy" and sum(reader.clock.sleeps) == pytest.approx(2.0)
    locator.back()  # The writer finished: the guard is gone and the home is quiescent again.
    assert not (home.capability_home / GUARD).exists()
    before = stamp(home.capability_home), stamp(home.project_root)
    for apply in (
        lambda: made.sync(apply=True),
        lambda: made.update(apply=True),
        lambda: made.attest("claude-code", [], apply=True),
        lambda: made.finalize(apply=True),
    ):
        with pytest.raises(manager.CapabilityError) as caught:
            apply()
        assert (caught.value.reason, caught.value.member) == ("busy", "generation")
    del reader.bodies[:]  # The apply calls entered _execute; only the preview must not.
    assert made.check() == busy("check") and reader.bodies == []
    assert (stamp(home.capability_home), stamp(home.project_root)) == before
    assert_spy_live(forbid, home.capability_home)


@pytest.mark.parametrize("state", ["receipt-tampered", "active-missing", "stable-marker"])
def test_provider_lookup_quiescent_invalid_source_still_refuses(
    locator, forbid, monkeypatch, state
):
    """No guard and no busy marker: one lookup, the base outcome, no wait."""
    home, clock = locator.home, locator.reader.clock
    locator.provider_only()
    if state == "receipt-tampered":
        locator.reader.writer.edit(
            home.active_receipt_path, lambda value: value.update(source_url="https://x.invalid")
        )
    elif state == "active-missing":
        REAL_REPLACE(home.active_path, home.active_path.with_name(".active.previous"))
    else:
        mark(home, "stable")

    def outcome():
        try:
            return located(locator.build())
        except manager.CapabilityError as exc:
            return str(exc)

    with monkeypatch.context() as patch:
        patch.setattr(manager, "_generation_supported", lambda: False)
        control = outcome()
    assert outcome() == control and clock.sleeps == []
    if state == "receipt-tampered":
        assert control == "configured Codex provider is invalid"
    elif state == "active-missing":
        assert control[0] != home.capability_home and control[3] is None
    else:
        assert control == (home.capability_home, home.active_path / SOURCE, True, None)
    assert_spy_live(forbid, home.capability_home)


@pytest.mark.parametrize("explicit", ["argument", "environment"])
def test_explicit_capability_home_skips_publishing_probe(locator, forbid, monkeypatch, explicit):
    home, reader = locator.home, locator.reader
    reader.writer.begin()

    def probe(path):
        raise AssertionError(f"explicit home probed: {path}")

    monkeypatch.setattr(manager, "_home_publishing", probe)
    if explicit == "argument":
        made = locator.build(capability_home=home.capability_home)
    else:
        monkeypatch.setenv("MIR_CAPABILITY_HOME", str(home.capability_home))
        made = locator.build()
    assert located(made) == (home.capability_home, home.project_root / SOURCE, False, None)
    assert reader.clock.sleeps == []
    assert made.check() == busy("check")  # The bracket still sees the guard.
    assert_spy_live(forbid, home.capability_home)


def test_home_publishing_probe_reads_by_descriptor_and_never_follows_a_link(
    locator, forbid, monkeypatch
):
    home = locator.home
    root = home.capability_home
    link = root.with_name("linked-home")
    link.symlink_to(root, target_is_directory=True)
    assert manager._home_publishing(root) is None
    mark(home, "stable")
    assert manager._home_publishing(root) is None
    locator.reader.writer.begin()
    assert manager._home_publishing(root) == "busy"
    assert manager._home_publishing(link) is None
    mark(home, "interrupted")
    os.rmdir(root / GUARD)
    assert manager._home_publishing(root) == "interrupted"
    assert manager._home_publishing(link) is None
    assert manager._home_publishing(root.with_name("absent-home")) is None
    with monkeypatch.context() as patch:
        patch.setattr(manager, "_generation_supported", lambda: False)
        assert manager._home_publishing(root) is None

    def interrupt(*args, **kwargs):
        raise KeyboardInterrupt

    with monkeypatch.context() as patch:
        patch.setattr(manager, "_generation_supported", lambda: True)
        patch.setattr(os, "open", interrupt)
        with pytest.raises(KeyboardInterrupt):
            manager._home_publishing(root)
    assert_spy_live(forbid, root)


def test_preview_rebuild_waits_on_the_publishing_home_then_reads(locator, forbid):
    """A bracket retry rebuilds through the constructor wait, never through a fallback home."""
    home, reader = locator.home, locator.reader
    made = locator.build()
    reader.git.during.append(locator.away)
    reader.clock.after.extend([lambda: None, locator.back])
    assert made.check() == reader.control("check")
    assert {built.capability_home for built in reader.built} == {home.capability_home}
    assert len(reader.built) == 2 and len(reader.clock.sleeps) == 2
    assert_spy_live(forbid, home.capability_home)


def test_preview_busy_rebuilt_reader_is_never_accepted(locator, forbid, monkeypatch):
    """A rebuild that timed out stays busy even when the guard is gone at its observation."""
    home, reader = locator.home, locator.reader
    observe = manager.CapabilityManager._generation_observe

    def release_then_observe(self):
        if self._reader_busy and (home.capability_home / GUARD).exists():
            locator.back()
        return observe(self)

    monkeypatch.setattr(reader.Reader, "_generation_observe", release_then_observe)
    made = locator.build()
    reader.git.during.append(locator.away)
    assert made.check() == busy("check")
    assert [built._reader_busy for built in reader.built] == [None, "busy"]
    assert sum(reader.clock.sleeps) == pytest.approx(2.01)  # Outer 10 ms plus the rebuild's bound.
    # The busy rebuild's body refuses at its home check; that refusal is never surfaced.
    assert not (home.capability_home / GUARD).exists() and len(reader.bodies) == 2
    assert_spy_live(forbid, home.capability_home)
