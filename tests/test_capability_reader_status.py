"""Fixture-only coverage for the bounded consistent read around consumer and provider status."""

import inspect
import json
import shutil

import pytest
from test_capability_generation import legacy_apply as legacy_apply
from test_capability_reader_attest import neutral as preview_neutral
from test_capability_reader_consistency import (
    GUARD,
    REAL_MKDIR,
    REAL_REPLACE,
    assert_spy_live,
    busy,
    mark,
    stamp,
)
from test_capability_reader_consistency import forbid as forbid
from test_capability_reader_consistency import reader as reader
from test_capability_reader_locator import SOURCE
from test_capability_reader_locator import locator as locator

from mir.cli import capability as capability_cli
from mir.core.capabilities import manager

STATUS = manager.CapabilityManager.status
FLAGGED = "_bracketed" in inspect.signature(STATUS).parameters  # Absent on the base bytes.
TORN = ("missing-or-tampered", "invalid JSON state file")
READ_ONLY = {"change_evidence": {"status": "not-applicable", "reason": "read-only-operation"}}


@pytest.fixture
def statuses(reader, tmp_path, monkeypatch):
    """The reader fixture with both runtime probes verified and a spy at each status body entry."""
    monkeypatch.setattr(
        manager.CapabilityManager,
        "_probe_runtime",
        lambda self, executable, args, plugins: {"verified": True},
        raising=False,
    )
    reader.entries, reader.during = [], []

    def entry(self, *args, **kwargs):
        if kwargs.get("_bracketed") or not FLAGGED:  # On the base every status call is a body.
            reader.entries.append(self)
            if reader.during:
                reader.during.pop(0)()
        return STATUS(self, *args, **kwargs)

    monkeypatch.setattr(reader.Reader, "status", entry, raising=False)
    arguments = vars(reader.build())["_init_args"]
    del reader.built[:]

    def control():
        """The quiescent base verdict: one flagged status body on a fresh manager."""
        fresh = manager.CapabilityManager(**arguments)
        return STATUS(fresh, **({"_bracketed": True} if FLAGGED else {}))

    def provider_only():
        """Without a project config the manager reads its provider's own active config."""
        REAL_REPLACE(reader.home.project_root / SOURCE, tmp_path / "project-config.json")

    reader.control, reader.provider_only = control, provider_only
    return reader


def neutral(reason="busy", scope="consumer"):
    result = busy("status", reason)
    del result["ready_to_apply"]
    return {**result, "ready": False, "provider_ready": False, "scope": scope}


def renames(state):
    """A writer paused between `active -> .active.previous` and `staged -> active`."""
    home, writer = state.home, state.writer
    active, previous = home.active_path, home.active_path.with_name(".active.previous")
    staged = home.capability_home / "tmp" / "staged"

    def first():
        writer.begin()
        shutil.copytree(active, staged, symlinks=True)
        REAL_REPLACE(active, previous)

    def second():
        REAL_REPLACE(staged, active)
        shutil.rmtree(previous)
        writer.end()

    return first, second


def observing(monkeypatch):
    observed = []
    observe = manager.CapabilityManager._generation_observe

    def spy(self):
        observed.append(observe(self))
        return observed[-1]

    monkeypatch.setattr(manager.CapabilityManager, "_generation_observe", spy)
    return observed


@pytest.mark.parametrize("released", [True, False], ids=["released", "held"])
@pytest.mark.parametrize("scope", ["consumer", "provider"])
@pytest.mark.parametrize("marked", [False, True], ids=["unmarked", "marked"])
def test_reader_status_between_active_renames_never_reports_tamper(
    statuses, forbid, marked, scope, released
):
    if marked:
        statuses.stable()
    if scope == "provider":
        statuses.provider_only()
    first, second = renames(statuses)
    statuses.during.append(first)
    if released:
        statuses.clock.after.append(second)
    made = statuses.build()
    try:
        result = made.status()
    except manager.CapabilityError as exc:
        pytest.fail(f"a torn status read surfaced: {exc}")
    assert not any(torn in json.dumps(result) for torn in TORN)
    assert result.get("active_integrity") is not False, "a torn tree was reported as tampered"
    entries, sleeps = statuses.entries, statuses.clock.sleeps
    assert entries[0] is made
    if released:
        assert result == statuses.control() and result["scope"] == scope
        assert result["active_integrity"] is True and result["provider_ready"] is True
        assert len(entries) == 2 and entries[1] is statuses.built[1] and len(sleeps) == 1
    else:
        assert result == neutral(scope=scope)
        assert sum(sleeps) == pytest.approx(2.0) and 0 < len(sleeps) < 40
    assert_spy_live(forbid, statuses.home.capability_home)


@pytest.mark.parametrize("marked", [False, True], ids=["unmarked", "marked"])
def test_reader_provider_status_retries_marketplace_gap(statuses, forbid, marked):
    """The active tree's marketplace is out of step with the receipt while the guard is held."""
    if marked:
        statuses.stable()
    statuses.provider_only()
    home, writer = statuses.home, statuses.writer
    marketplace = home.active_path / ".agents" / "plugins" / "marketplace.json"
    aside = home.capability_home.parent / "marketplace-aside.json"
    control = statuses.control()
    assert control["scope"] == "provider" and control["provider_ready"] is True

    def gap():
        writer.begin()
        REAL_REPLACE(marketplace, aside)

    def back():
        REAL_REPLACE(aside, marketplace)
        writer.end()

    statuses.during.append(gap)
    statuses.clock.after.append(back)
    made = statuses.build()
    assert made.provider_only
    result = made.status()
    assert result == control, "a provider status read across the marketplace gap was accepted"
    entries = statuses.entries
    assert len(entries) == 2 and entries[0] is made and entries[1] is statuses.built[1]
    assert len(statuses.clock.sleeps) == 1
    assert_spy_live(forbid, home.capability_home)


@pytest.mark.parametrize("as_json", [True, False], ids=["json", "plain"])
@pytest.mark.parametrize("scope", ["consumer", "provider"])
def test_reader_status_busy_is_neutral_in_cli_payload(
    statuses, forbid, monkeypatch, capsys, scope, as_json
):
    home = statuses.home
    if scope == "provider":
        statuses.provider_only()
    REAL_MKDIR(home.capability_home / GUARD, 0o700)
    before = stamp(home.capability_home)
    monkeypatch.setattr(capability_cli, "CapabilityManager", lambda *_, **__: statuses.build())
    argv = ["status", "--project-root", str(home.project_root)] + (["--json"] if as_json else [])
    code = capability_cli.main(argv)
    out, err = capsys.readouterr()
    assert (code, err) == (0, "")
    payload = json.loads(out)  # The plain rendering is indented JSON of the same payload.
    assert payload == neutral(scope=scope) | READ_ONLY
    assert payload["provider_ready"] is False and payload["scope"] == scope
    assert sum(statuses.clock.sleeps) == pytest.approx(2.0)
    assert stamp(home.capability_home) == before
    assert_spy_live(forbid, home.capability_home)


@pytest.mark.parametrize("phase", ["busy", "interrupted"])
@pytest.mark.parametrize("kind", ["consumer", "provider"])
def test_reader_status_on_busy_constructed_manager_is_neutral(
    statuses, locator, forbid, capsys, kind, phase
):
    """Ruling 3: the constructor found the home publishing; status never reads it, never raises."""
    home, clock = locator.home, statuses.clock
    if kind == "provider":
        locator.provider_only()
    accepted = locator.build().status()  # A quiescent, accepted status of this manager kind.
    assert accepted["scope"] == kind and "reason" not in accepted
    del statuses.entries[:], statuses.built[:]
    locator.away()
    if phase == "interrupted":
        mark(home, "interrupted")
    before = stamp(home.capability_home)
    expected = neutral(phase, accepted["scope"])
    assert expected["retryable"] is (phase == "busy")

    argv = ["status", "--project-root", str(home.project_root), "--json"]
    assert capability_cli.main(argv) == 0
    out, err = capsys.readouterr()
    assert err == "" and json.loads(out) == expected | READ_ONLY
    made = locator.build()
    del clock.sleeps[:]
    assert made._reader_busy == phase and made.provider_only is (kind == "provider")
    assert made.status() == expected
    assert stamp(home.capability_home) == before
    if phase == "busy":
        locator.back()  # The writer finished; the manager still never verified its home.
    assert made.status() == expected
    assert statuses.entries == [] and clock.sleeps == []
    with pytest.raises(manager.CapabilityError) as caught:
        made.sync(apply=True)
    assert (caught.value.reason, caught.value.member) == ("busy", "generation")
    assert_spy_live(forbid, home.capability_home)


@pytest.mark.parametrize("scope", ["consumer", "provider"])
@pytest.mark.parametrize("marked", [False, True], ids=["unmarked", "marked"])
def test_reader_status_quiescent_equals_base(statuses, forbid, monkeypatch, marked, scope):
    if marked:
        statuses.stable()
    if scope == "provider":
        statuses.provider_only()
    observed = observing(monkeypatch)
    made = statuses.build()
    config = made.config
    result = made.status()
    assert len(observed) == 2 and observed[0] == observed[1], "status was not bracketed"
    assert observed[0][0] == ("stable" if marked else "unmarked")
    assert statuses.entries == [made] and statuses.built == [made] and made.config is config
    assert statuses.clock.sleeps == []
    assert result == statuses.control() and result["scope"] == scope
    assert_spy_live(forbid, statuses.home.capability_home)


@pytest.mark.parametrize("scope", ["consumer", "provider"])
def test_reader_status_unsupported_platform_is_one_body_call(statuses, monkeypatch, scope):
    """Guard: the base already makes one body call; kills a head that retries on this platform."""
    home = statuses.home
    if scope == "provider":
        statuses.provider_only()
    statuses.stable()
    mark(home, "busy", "b" * 32)
    REAL_MKDIR(home.capability_home / GUARD, 0o700)
    monkeypatch.setattr(manager, "_generation_supported", lambda: False)
    made = statuses.build()
    result = made.status()
    assert statuses.entries == [made] and statuses.clock.sleeps == []
    assert result == statuses.control() and result["scope"] == scope


@pytest.mark.parametrize("phase", ["busy", "interrupted"])
@pytest.mark.parametrize("operation", ["attest", "finalize"])
def test_reader_preview_on_busy_constructed_manager_is_neutral_control(
    locator, forbid, monkeypatch, capsys, operation, phase
):
    """Control for the merged 1C+1E bytes: attest/finalize previews of a busy-built manager."""
    home, bodies = locator.home, []
    body = getattr(manager.CapabilityManager, f"_{operation}")

    def spy(self, *args, **kwargs):
        bodies.append(self)
        return body(self, *args, **kwargs)

    monkeypatch.setattr(manager.CapabilityManager, f"_{operation}", spy)
    locator.away()
    if phase == "interrupted":
        mark(home, "interrupted")
    before = stamp(home.capability_home)
    argv = [operation, "--project-root", str(home.project_root), "--json"]
    argv += ["--runtime", "claude-code"] if operation == "attest" else []
    assert capability_cli.main(argv) == 0
    out, err = capsys.readouterr()
    expected = preview_neutral(operation, phase)
    assert err == "" and json.loads(out) == expected | {"changed_paths": []}
    made = locator.build()
    assert made._reader_busy == phase
    result = made.attest("claude-code", []) if operation == "attest" else made.finalize()
    assert result == expected and bodies == []
    assert stamp(home.capability_home) == before
    assert_spy_live(forbid, home.capability_home)


def test_reader_status_forwards_profile_to_the_bracketed_body(monkeypatch):
    seen = []

    class Body:
        def status(self, profile, *, _bracketed):
            seen.append((profile, _bracketed))
            return {"scope": "consumer"}

    monkeypatch.setattr(
        manager.CapabilityManager, "_consistent_read", lambda self, name, call, key: call(Body())
    )
    made = object.__new__(manager.CapabilityManager)
    assert made.status("fixture-profile") == {"scope": "consumer"}
    assert seen == [("fixture-profile", True)]
