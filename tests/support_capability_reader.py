"""Reader, writer spies and expected results for the consistent read tests."""

import errno
import json
import os
from types import SimpleNamespace

import pytest
from support_capability import CopyGit
from support_capability_generation import EPOCH, HOME, LEAVES, record, write_record

from mir.core.capabilities import manager

GUARD = ".apply.lock"

REAL_MKDIR, REAL_REPLACE = os.mkdir, os.replace
WRITE_FLAGS = os.O_WRONLY | os.O_RDWR | os.O_CREAT | os.O_TRUNC | os.O_APPEND


def mark(home, phase, epoch=EPOCH):
    identity = dict(zip(HOME, home._capability_home_identity, strict=True))
    value = record(phase) | {"home": identity, "epoch": epoch}
    if phase == "stable":
        value["pins"] = home._generation_pins()
    write_record(home.capability_home / LEAVES[0], json.dumps(value).encode())


class Writer:
    """A synthetic peer writer; it uses the real write functions the reader spy forbids."""

    def __init__(self, home):
        self.home, self.root, self.marked = home, home.capability_home, False
        self.epochs = iter(letter * 32 for letter in "bcdef")

    def begin(self):
        REAL_MKDIR(self.root / GUARD, 0o700)
        if self.marked:
            mark(self.home, "busy", next(self.epochs))

    def end(self):
        if self.marked:
            mark(self.home, "stable", next(self.epochs))
        os.rmdir(self.root / GUARD)

    def edit(self, path, change):
        value = json.loads(path.read_bytes())
        change(value)
        path.write_bytes(json.dumps(value, indent=2).encode())


class WriterGit(CopyGit):
    """Fixture Git; each body's resolve runs the next scripted writer step, if any."""

    def __init__(self, source):
        super().__init__(source)
        self.during = []

    def resolve(self, url, ref):
        if self.during:
            self.during.pop(0)()
        return super().resolve(url, ref)


class Clock:
    def __init__(self):
        self.now, self.sleeps, self.after = 100.0, [], []

    def monotonic(self):
        return self.now

    def sleep(self, seconds):
        self.sleeps.append(seconds)
        self.now += seconds
        if len(self.sleeps) > 100:
            raise AssertionError("fixture clock: retry bound ignored")
        if self.after:
            self.after.pop(0)()


@pytest.fixture
def reader(legacy_apply, tmp_path, monkeypatch):
    home, apply = legacy_apply
    apply()
    checkout = tmp_path / "checkout"
    for index in range(1, 4):
        (checkout / f".claude/agents/fixture-{index}.md").write_bytes(b"# Fixture\n")
    for path in ("config/project-hooks.json", ".claude/settings.json", ".codex/hooks.json"):
        (home.project_root / path).parent.mkdir(parents=True, exist_ok=True)
        (home.project_root / path).write_text("{}\n")
    (home.project_root / ".codex/config.toml").write_text("")
    bodies, built, faults = [], [], []

    class Reader(manager.CapabilityManager):
        def __init__(self, *args, **kwargs):
            if built and faults:
                raise faults.pop(0)
            super().__init__(*args, **kwargs)
            built.append(self)

        def _execute(self, *args, **kwargs):
            bodies.append(self)
            return super()._execute(*args, **kwargs)

    state = SimpleNamespace(
        home=home,
        bodies=bodies,
        built=built,
        clock=Clock(),
        writer=Writer(home),
        git=WriterGit(checkout),
        Reader=Reader,
        faults=faults,
    )

    arguments = dict(
        project_root=home.project_root,
        capability_home=home.capability_home,
        user_home=tmp_path / "user",
        account_home=tmp_path / "account",
        codex_home=tmp_path / "codex",
        which=lambda _: None,
        git=state.git,
    )

    def build():
        made = Reader(**arguments)
        monkeypatch.setattr(made, "_reader_clock", state.clock.monotonic, raising=False)
        monkeypatch.setattr(made, "_reader_sleep", state.clock.sleep, raising=False)
        return made

    def control(operation):
        """The quiescent base verdict: one unbracketed body on a fresh manager."""
        fresh = manager.CapabilityManager(**arguments)
        return manager.CapabilityManager._execute(fresh, operation, profile=None, apply=False)

    def stable():
        state.writer.marked = True
        mark(home, "stable")

    state.build, state.control, state.stable = build, control, stable
    return state


def stamp(home):
    """Every name, identity and byte under the home, for the reader-never-writes evidence."""
    entries = {}
    for path in [home, *home.rglob("*")]:
        info = path.lstat()
        body = path.read_bytes() if path.is_file() and not path.is_symlink() else None
        entries[str(path.relative_to(home))] = (info.st_ino, info.st_mode, info.st_mtime_ns, body)
    return entries


@pytest.fixture
def forbid(monkeypatch):
    """Reader spy: generation replace, any rename, a guard mkdir and an owner/marker write open."""
    attempts = []
    real_open, real_mkdir = os.open, os.mkdir

    def refuse(name):
        def call(*args, **kwargs):
            attempts.append(name)
            raise PermissionError(errno.EPERM, f"fixture forbids {name}")

        return call

    def mkdir(path, *args, **kwargs):
        if os.path.basename(os.fspath(path)) == GUARD:
            return refuse("mkdir")()
        return real_mkdir(path, *args, **kwargs)

    def open_checked(path, flags, *args, **kwargs):
        if flags & WRITE_FLAGS and os.path.basename(os.fspath(path)) in LEAVES:
            return refuse("open")()
        return real_open(path, flags, *args, **kwargs)

    monkeypatch.setattr(manager, "_replace_generation", refuse("_replace_generation"))
    monkeypatch.setattr(os, "replace", refuse("replace"))
    monkeypatch.setattr(os, "rename", refuse("rename"))
    monkeypatch.setattr(os, "mkdir", mkdir)
    monkeypatch.setattr(os, "open", open_checked)
    monkeypatch.setattr(os, "supports_dir_fd", os.supports_dir_fd | {open_checked})
    return attempts


def assert_spy_live(attempts, root):
    """Positive control: every forbidden form trips the same spy, and nothing else did."""
    assert attempts == []
    for call in (
        lambda: manager._replace_generation(0, (0, 0), {}, expected=None, recheck=None),
        lambda: os.replace(root / "a", root / "b"),
        lambda: os.mkdir(root / GUARD),
        lambda: os.open(root / LEAVES[1], os.O_WRONLY | os.O_CREAT, 0o600),
    ):
        with pytest.raises(PermissionError):
            call()
    assert attempts == ["_replace_generation", "replace", "mkdir", "open"]
    attempts.clear()


def busy(operation, reason="busy"):
    return {
        "operation": operation,
        "dry_run": True,
        "ready_to_apply": False,
        "reason": reason,
        "member": "generation",
        "retryable": reason == "busy",
    }


READY = {"attest": "ready_to_attest", "finalize": "ready_to_finalize"}


def neutral(operation, reason="busy"):
    result = busy(operation, reason)
    del result["ready_to_apply"]
    return {**result, READY[operation]: False}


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
