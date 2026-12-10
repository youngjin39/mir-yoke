"""Fixture-only coverage for the bounded consistent read around attest/finalize previews."""

import json
import shutil

import pytest
from test_capability_generation import legacy_apply as legacy_apply
from test_capability_reader_consistency import (
    GUARD,
    REAL_MKDIR,
    assert_spy_live,
    busy,
    mark,
    stamp,
)
from test_capability_reader_consistency import forbid as forbid
from test_capability_reader_consistency import reader as reader

from mir.cli import capability as capability_cli
from mir.core.capabilities import manager

READY = {"attest": "ready_to_attest", "finalize": "ready_to_finalize"}
RUNTIME, SKILLS, MCP = "claude-code", ["mir-core:fixture"], {"mir-core": {}}


def neutral(operation, reason="busy"):
    result = busy(operation, reason)
    del result["ready_to_apply"]
    return {**result, READY[operation]: False}


@pytest.fixture
def previews(reader, monkeypatch):
    """The reader fixture with a synthetic runtime cache standing in for both runtime probes."""
    cache = reader.home.project_root.parent / "codex/plugins/cache/mir-yoke/mir-core/fixture"
    cache.mkdir(parents=True)
    monkeypatch.setenv(manager._SESSION_ENV[RUNTIME][0], "fixture-session")

    def probe(self, executable, args, plugins):
        return {"verified": cache.is_dir(), "fixture": executable}

    def body(name):
        original = getattr(manager.CapabilityManager, name)

        def run(self, *args, **kwargs):
            reader.bodies.append(self)
            if reader.git.during:
                reader.git.during.pop(0)()
            return original(self, *args, **kwargs)

        return run

    monkeypatch.setattr(reader.Reader, "_probe_runtime", probe, raising=False)
    monkeypatch.setattr(reader.Reader, "_attest", body("_attest"), raising=False)
    monkeypatch.setattr(reader.Reader, "_finalize", body("_finalize"), raising=False)

    def control(operation, forwarded=False):
        """The quiescent base verdict: one unbracketed preview body on a fresh manager."""
        made = reader.build()
        mcp, restart = (MCP, True) if forwarded else (None, False)
        try:
            if operation == "attest":
                return manager.CapabilityManager._attest(
                    made, RUNTIME, SKILLS, (), observed_mcp=mcp, apply=False
                )
            return manager.CapabilityManager._finalize(made, apply=False, after_restart=restart)
        finally:
            del reader.bodies[:], reader.built[:]

    reader.cache, reader.control = cache, control
    return reader


def run(made, operation, forwarded=False):
    """The public preview; `forwarded` passes the non-default options a retry must keep."""
    if operation == "attest":
        return made.attest(RUNTIME, SKILLS, observed_mcp=MCP if forwarded else None)
    return made.finalize(after_restart=forwarded)


@pytest.mark.parametrize("marked", [False, True], ids=["unmarked", "marked"])
@pytest.mark.parametrize("operation", ["attest", "finalize"])
def test_reader_attest_finalize_preview_retry_during_cache_refresh(
    previews, forbid, operation, marked
):
    if marked:
        previews.stable()
    writer, cache = previews.writer, previews.cache
    control = previews.control(operation)
    if operation == "attest":
        assert control["runtime_verified"] is True and control["ready_to_attest"] is True
    else:
        assert control["activation"]["status"] == "verified"

    def uninstall():
        writer.begin()
        shutil.rmtree(cache)

    def reinstall():
        cache.mkdir()
        writer.end()

    previews.git.during.append(uninstall)
    previews.clock.after.append(reinstall)
    made = previews.build()
    result = run(made, operation)
    assert result == control, "a preview read during the cache refresh was accepted"
    assert len(previews.bodies) == 2 and previews.bodies[0] is made
    assert previews.bodies[1] is previews.built[1] and len(previews.clock.sleeps) == 1
    assert_spy_live(forbid, previews.home.capability_home)


@pytest.mark.parametrize("marked", [False, True], ids=["unmarked", "marked"])
@pytest.mark.parametrize("operation", ["attest", "finalize"])
def test_reader_attest_finalize_quiescent_preview_matches_base(previews, forbid, operation, marked):
    if marked:
        previews.stable()
    home = previews.home
    control = previews.control(operation, forwarded=True)
    assert control != previews.control(operation)
    before = stamp(home.capability_home)
    made = previews.build()
    assert run(made, operation, forwarded=True) == control
    assert previews.bodies == [made] and previews.built == [made]
    assert previews.clock.sleeps == [] and stamp(home.capability_home) == before

    lock = json.loads(home.lock_path.read_bytes())
    lock["plugins"]["mir-core"]["sha256"] = "0" * 64
    home.lock_path.write_bytes(json.dumps(lock).encode())
    with pytest.raises(manager.CapabilityError) as expected:
        previews.control(operation)
    assert "failed current validation" in str(expected.value)
    made = previews.build()
    with pytest.raises(manager.CapabilityError) as caught:
        run(made, operation)
    assert str(caught.value) == str(expected.value)
    assert previews.bodies == [made] and previews.clock.sleeps == []
    assert_spy_live(forbid, home.capability_home)


@pytest.mark.parametrize("state", ["busy-marker", "guard-held"])
@pytest.mark.parametrize("operation", ["attest", "finalize"])
def test_reader_attest_finalize_busy_after_bound(previews, forbid, operation, state):
    home = previews.home
    if state == "busy-marker":
        previews.stable()
        mark(home, "busy", "b" * 32)
    else:
        REAL_MKDIR(home.capability_home / GUARD, 0o700)
    before = stamp(home.capability_home)
    result = run(previews.build(), operation)
    assert result == neutral(operation)
    assert stamp(home.capability_home) == before
    sleeps = previews.clock.sleeps
    assert sum(sleeps) == pytest.approx(2.0) and 0 < len(sleeps) < 40
    assert len(previews.bodies) == len(previews.built) > 2
    assert_spy_live(forbid, home.capability_home)


@pytest.mark.parametrize("operation", ["attest", "finalize"])
def test_reader_attest_finalize_interrupted_marker_is_distinct(previews, forbid, operation):
    home = previews.home
    previews.stable()
    mark(home, "interrupted", "b" * 32)
    before = stamp(home.capability_home)
    result = run(previews.build(), operation)
    assert result == neutral(operation, "interrupted") != neutral(operation)
    assert result["retryable"] is False
    assert previews.bodies == [] and len(previews.built) == 1 and previews.clock.sleeps == []
    assert stamp(home.capability_home) == before
    assert_spy_live(forbid, home.capability_home)


@pytest.mark.parametrize("operation", ["attest", "finalize"])
def test_reader_attest_finalize_busy_exits_zero_without_stderr(
    previews, monkeypatch, capsys, operation
):
    REAL_MKDIR(previews.home.capability_home / GUARD, 0o700)
    monkeypatch.setattr(capability_cli, "CapabilityManager", lambda *_, **__: previews.build())
    argv = [operation, "--project-root", str(previews.home.project_root), "--json"]
    if operation == "attest":
        argv += ["--runtime", RUNTIME, "--observed-skill", SKILLS[0]]
    code = capability_cli.main(argv)
    captured = capsys.readouterr()
    assert (code, captured.err) == (0, "")
    payload = json.loads(captured.out)
    assert {key: payload[key] for key in neutral(operation)} == neutral(operation)


@pytest.mark.parametrize("operation", ["attest", "finalize"])
def test_reader_attest_apply_path_unchanged(previews, monkeypatch, operation):
    guard, calls = previews.home.capability_home / GUARD, []

    def body(self, *args, **kwargs):
        calls.append((self, args, kwargs, guard.is_dir()))
        return {"applied": operation}

    def unexpected(self):
        pytest.fail("an apply path observed the generation")

    monkeypatch.setattr(previews.Reader, f"_{operation}", body)
    monkeypatch.setattr(manager.CapabilityManager, "_generation_observe", unexpected)
    made = previews.build()
    if operation == "attest":
        result = made.attest(RUNTIME, SKILLS, apply=True)
        expected = ((RUNTIME, SKILLS, ()), {"observed_mcp": None, "apply": True})
    else:
        result = made.finalize(apply=True, after_restart=True)
        expected = ((), {"apply": True, "after_restart": True})
    assert result == {"applied": operation}
    assert calls == [(made, *expected, True)] and previews.built == [made]
    assert not guard.exists()
