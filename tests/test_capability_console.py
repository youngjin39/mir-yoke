"""`mir capability` of the package starts the console that the package pins (cli/_console.py)."""

from __future__ import annotations

import json
import os
import shutil
import signal
import struct
import subprocess
import sys
import time
from hashlib import sha256
from pathlib import Path

import httpx
import pytest
from e02a_binary import build_binary

from mir.cli import _console, capability
from mir.core.capabilities import native
from mir.core.capabilities.manager import _tree_digest
from mir.core.capabilities.native import host_target

ROOT = Path(__file__).resolve().parents[1]
PACKAGES = sorted(path for path in (ROOT / "plugins").iterdir() if path.is_dir())
URL = "https://example.invalid/releases/native-aaaaaaaaaaaa/mir"
RUN = (
    "import sys; from pathlib import Path; from mir.cli import _console;"
    "from mir.cli.__main__ import main;"
)
TARGETS = (
    "aarch64-apple-darwin", "x86_64-apple-darwin",
    "aarch64-unknown-linux-gnu", "x86_64-unknown-linux-gnu", "x86_64-pc-windows-msvc",
)

pytestmark = pytest.mark.skipif(sys.platform == "win32", reason="written for the other systems")


def pin(data: bytes, **changes) -> dict:
    return {"url": URL, "sha256": sha256(data).hexdigest(), "size": len(data)} | changes


def pins(path: Path, entry, *, target=None, installer=True) -> Path:
    document = {"source_commit": "a" * 40, "targets": {target or host_target(): entry}}
    if installer is not None:
        document["installer"] = installer
    path.write_text(json.dumps(document))
    return path


def header(target: str, program=True) -> bytes:
    arm = target.startswith("aarch64")
    if "linux" in target:
        kind, processor = 3 if program else 1, 183 if arm else 62
        return struct.pack("<4s12B2H", b"\x7fELF", 2, 1, 1, *[0] * 9, kind, processor)
    if "windows" in target:
        flags = 0x22 if program else 0x2022
        return struct.pack("<2s58xI4sH16xHH", b"MZ", 64, b"PE\0\0", 0x8664, flags, 0x20B)
    return struct.pack("<4I", 0xFEEDFACF, 0x0100000C if arm else 0x01000007, 0, 2 if program else 1)


@pytest.fixture
def home(tmp_path, monkeypatch):
    """An account of its own, from which no download leads out."""
    home = tmp_path / "home"
    home.mkdir()
    for name in ("XDG_CACHE_HOME", "MIR_CAPABILITY_HOME", "CODEX_HOME"):
        monkeypatch.delenv(name, raising=False)
    for name, value in {
        "HOME": home, "MIR_LOCAL_SOURCE": home / "none", "PYTHONPATH": ROOT / "src",
        "HTTPS_PROXY": "http://127.0.0.1:1", "https_proxy": "http://127.0.0.1:1",
    }.items():
        monkeypatch.setenv(name, str(value))
    return home


@pytest.fixture
def no_python(monkeypatch):
    def installer(argv):
        pytest.fail(f"the installer in Python was started: {argv}")

    monkeypatch.setattr(capability, "main", installer)


def mir(code: str, *words, **options) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [sys.executable, "-c", f"{RUN}{code}; raise SystemExit(main())", *map(str, words)],
        capture_output=True, text=True, timeout=60, check=False, **options,
    )


@pytest.mark.parametrize("without", ["file", "field", "target"])
def test_a_computer_without_a_pin_keeps_the_installer_in_python(
    tmp_path, home, monkeypatch, without
):
    path = tmp_path / "pins.json"
    if without != "file":
        pins(path, pin(b"x"), installer=None if without == "field" else True,
             target="sparc-sun-solaris" if without == "target" else None)
    monkeypatch.setattr(_console, "_PINS", (path,))
    seen = []
    monkeypatch.setattr(capability, "main", lambda argv: seen.append(argv) or 7)
    assert _console.main(["status", "--json"]) == 7
    assert seen == [["status", "--json"]]
    assert not list(home.iterdir())


def test_a_linux_with_musl_keeps_the_installer_in_python(tmp_path, home, monkeypatch):
    path = pins(tmp_path / "pins.json", pin(b"x"), target="x86_64-unknown-linux-gnu")
    monkeypatch.setattr(_console, "_PINS", (path,))
    monkeypatch.setattr(native.platform, "system", lambda: "Linux")
    monkeypatch.setattr(native.platform, "machine", lambda: "x86_64")
    monkeypatch.setattr(native, "_has_glibc", lambda: False)
    monkeypatch.setattr(capability, "main", lambda argv: 7)
    assert _console.main(["status"]) == 7
    monkeypatch.setattr(native, "_has_glibc", lambda: True)
    monkeypatch.setattr(_console, "_fetch", lambda pin: b"x")
    with pytest.raises(SystemExit):  # With glibc the pin counts.
        _console.main(["status"])


@pytest.mark.parametrize("changes", [
    {"url": "http://example.invalid/mir"}, {"url": "https://user@example.invalid/mir"},
    {"url": None}, {"sha256": "A" * 64}, {"sha256": "a" * 63}, {"size": 0}, {"size": True},
    {"size": 2**31},
])
def test_a_pin_that_is_not_valid_is_an_error(
    tmp_path, home, monkeypatch, capsys, no_python, changes
):
    path = pins(tmp_path / "pins.json", pin(b"x", **changes))
    monkeypatch.setattr(_console, "_PINS", (path,))
    monkeypatch.setattr(_console, "_fetch", lambda pin: pytest.fail("it was fetched"))
    with pytest.raises(SystemExit) as stopped:
        _console.main(["status"])
    assert stopped.value.code == 1
    told = f"ERROR: pinned native Mir CLI: the pin for {host_target()} is not valid\n"
    assert capsys.readouterr() == ("", told)


@pytest.mark.parametrize("body", ["{", "[]", '{"installer": true}'])
def test_a_pin_file_that_cannot_be_read_is_an_error(
    tmp_path, home, monkeypatch, capsys, no_python, body
):
    path = tmp_path / "pins.json"
    path.write_text(body)
    monkeypatch.setattr(_console, "_PINS", (path,))
    with pytest.raises(SystemExit) as stopped:
        _console.main(["status"])
    assert stopped.value.code == 1
    assert len(capsys.readouterr().err.splitlines()) == 1


@pytest.mark.parametrize("target", TARGETS)
def test_the_bytes_are_the_pinned_program_of_this_computer(target):
    data = header(target)
    _console._check(data, target, pin(data))
    for wrong, reason in (
        (pin(data, size=len(data) + 1), "size mismatch"),
        (pin(data, sha256="0" * 64), "SHA-256 mismatch"),
    ):
        with pytest.raises(ValueError, match=reason):
            _console._check(data, target, wrong)
    others = [header(other) for other in TARGETS if other != target]
    for other in (*others, header(target, False), header(target)[:15], b"#!/bin/sh\nexit 0\n" * 2):
        with pytest.raises(ValueError, match=f"not a program for {target}"):
            _console._check(other, target, pin(other))
    # A pin for a system that nobody tried yet is not a way around the check.
    with pytest.raises(ValueError, match="not a program for aarch64-pc-windows-msvc"):
        _console._check(data, "aarch64-pc-windows-msvc", pin(data))


def test_the_pinned_console_runs_from_the_local_copy_and_is_kept(tmp_path, home, monkeypatch):
    store = tmp_path / "store"
    store.mkdir()
    shutil.copy2(build_binary("mir"), store / "mir")
    data = (store / "mir").read_bytes()
    record = tmp_path / "local-source.json"
    record.write_text(json.dumps({
        "schema_version": 1, "copies": {URL.removesuffix("mir"): str(store)},
    }))
    record.chmod(0o600)
    # The console of another release in the account is not asked.
    other = home / "capabilities/active/plugins/mir-lifecycle-hooks/bin/mir"
    other.parent.mkdir(parents=True)
    other.write_text("#!/bin/sh\necho other\n")
    other.chmod(0o755)
    pointer = home / ".local/state/mir/capability-home"
    pointer.parent.mkdir(parents=True, mode=0o700)
    pointer.write_text(f"{home}/capabilities\n")
    code = f"_console._PINS = (Path({str(pins(tmp_path / 'pins.json', pin(data)))!r}),)"

    absent = mir(code, "capability", "digest", PACKAGES[0])
    assert (absent.returncode, absent.stdout) == (1, "")
    assert absent.stderr.startswith("ERROR: pinned native Mir CLI: ")
    assert len(absent.stderr.splitlines()) == 1

    monkeypatch.setenv("MIR_LOCAL_SOURCE", str(record))
    for package in PACKAGES:
        done = mir(code, "capability", "digest", package)
        assert (done.returncode, done.stderr) == (0, "")
        assert done.stdout == f"{_tree_digest(package)}\n"
    assert "digest" in mir(code, "capability", "--help").stdout
    (kept,) = (path for path in home.rglob("mir/console/*/mir"))
    assert kept.read_bytes() == data and kept.stat().st_mode & 0o777 == 0o755
    assert [path.name for path in kept.parent.iterdir()] == ["mir"]

    monkeypatch.setenv("MIR_LOCAL_SOURCE", str(home / "none"))
    assert mir(code, "capability", "digest", PACKAGES[0]).returncode == 0
    for damage in (data[:-1], bytes(len(data))):  # Checked at every start, and never started.
        kept.unlink()
        kept.write_bytes(damage)
        kept.chmod(0o755)
        assert mir(code, "capability", "digest", PACKAGES[0]).stderr == absent.stderr
    monkeypatch.setenv("MIR_LOCAL_SOURCE", str(record))
    assert mir(code, "capability", "digest", PACKAGES[0]).returncode == 0
    assert kept.read_bytes() == data


@pytest.mark.parametrize("damage", ["short", "long", "other"])
def test_a_local_copy_with_other_bytes_is_not_started(tmp_path, home, monkeypatch, damage):
    data = header(host_target())
    store = tmp_path / "mir"
    wrong = {"short": data[:-1], "long": data + b"x", "other": data[:-1] + b"x"}[damage]
    store.write_bytes(wrong)
    record = tmp_path / "local-source.json"
    record.write_text(json.dumps({"schema_version": 1, "copies": {URL: str(store)}}))
    record.chmod(0o600)
    monkeypatch.setenv("MIR_LOCAL_SOURCE", str(record))
    code = f"_console._PINS = (Path({str(pins(tmp_path / 'pins.json', pin(data)))!r}),)"
    done = mir(code, "capability", "status")
    reason = "SHA-256" if damage == "other" else "size"
    assert done.returncode == 1
    assert done.stderr == f"ERROR: pinned native Mir CLI: {reason} mismatch\n"
    assert not list(home.rglob("mir"))


def program(tmp_path: Path, body: str) -> str:
    path = tmp_path / "console"
    path.write_text(f"#!/bin/sh\n{body}")
    path.chmod(0o755)
    return f"_console._program = lambda: Path({str(path)!r})"


def test_the_console_takes_the_place_of_the_interpreter(tmp_path, home):
    code = program(tmp_path, 'echo "$$" "$#" "$@"; cat; echo told >&2; exit 7\n')
    command = [sys.executable, "-c", f"{RUN}{code}; raise SystemExit(main())"]
    with subprocess.Popen(
        [*command, "capability", "sync", "a b", os.fsdecode(b"raw-\xff"), ""],
        stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
    ) as child:
        out, err = child.communicate(b"typed", timeout=30)
        assert out == b"%d 5 capability sync a b raw-\xff \ntyped" % child.pid
    assert (child.returncode, err) == (7, b"told\n")


@pytest.mark.parametrize("name", ["INT", "TERM", "PIPE"])
def test_a_signal_ends_the_console_as_it_would_without_the_entry(tmp_path, home, name):
    done = mir(program(tmp_path, f"kill -{name} $$; echo went on\n"), "capability", "status")
    assert (done.returncode, done.stdout) == (-getattr(signal, f"SIG{name}"), "")


@pytest.mark.parametrize("errors", [True, False])
def test_the_bootstrap_gets_code_and_words(tmp_path, home, errors):
    code = program(tmp_path, 'echo "$@"; echo told >&2; exit 3\n')
    done = mir(f"{code}; print(_console.captured(['sync'], errors={errors})); sys.exit()")
    seen = "capability sync\ntold\n" if errors else "capability sync\n"
    assert done.stdout == f"{(3, seen)!r}\n"
    assert done.stderr == ("" if errors else "told\n")


def test_the_bootstrap_waits_for_the_undo_after_an_interrupt(tmp_path, home):
    # Longer than the quarter of a second that `subprocess.run` gives a child by itself.
    undo = "trap 'sleep 1; touch undone; trap - INT; kill -INT $$' INT\ntouch started\n"
    code = program(tmp_path, f"{undo}while :; do sleep 0.05; done\n")
    code += "; print(_console.captured(['sync'], errors=True))"
    with subprocess.Popen(
        [sys.executable, "-c", RUN + code], cwd=tmp_path, start_new_session=True,
        stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
        preexec_fn=lambda: signal.signal(signal.SIGINT, signal.default_int_handler),
    ) as child:
        end = time.monotonic() + 30
        while not (tmp_path / "started").exists() and time.monotonic() < end:
            time.sleep(0.02)
        os.killpg(child.pid, signal.SIGINT)
        out, err = child.communicate(timeout=30)
    assert (tmp_path / "undone").exists()
    assert child.returncode == -signal.SIGINT and out == ""
    assert err.rstrip().endswith("KeyboardInterrupt")


@pytest.mark.parametrize(("answers", "reason"), [
    ([(200, b"data")], None),
    ([(302, "https://other.invalid/mir"), (200, b"data")], None),
    ([(302, "http://other.invalid/mir")], "left HTTPS"),
    ([(200, b"data and more")], "size mismatch"),
    ([(404, b"")], "404"),
])
def test_a_download_stays_on_https_and_within_its_size(home, monkeypatch, answers, reason):
    left = iter(answers)

    def handle(self, request):
        assert request.url.scheme == "https"
        status, body = next(left)
        if status == 302:
            return httpx.Response(status, headers={"location": body})
        return httpx.Response(status, content=body)

    monkeypatch.setattr(httpx.HTTPTransport, "handle_request", handle)
    if reason is None:
        assert _console._fetch(pin(b"data")) == b"data"
        return
    with pytest.raises(ValueError, match=reason):
        _console._fetch(pin(b"data"))


def test_a_download_has_an_end(home, monkeypatch):
    answer = httpx.Response(200, content=b"data")
    monkeypatch.setattr(httpx.HTTPTransport, "handle_request", lambda *_: answer)
    monkeypatch.setattr(_console, "_SECONDS", -1)
    with pytest.raises(ValueError, match="no whole download"):
        _console._fetch(pin(b"data"))


def test_a_console_that_cannot_start_is_one_line(tmp_path, home):
    done = mir(f"_console._program = lambda: Path({str(tmp_path / 'gone')!r})", "capability")
    assert (done.returncode, done.stdout) == (1, "")
    assert done.stderr.startswith("ERROR: pinned native Mir CLI: [Errno 2] ")
    assert len(done.stderr.splitlines()) == 1


@pytest.mark.parametrize("refused", ["link", "program", "absent"])
def test_digest_says_the_same_in_both_programs(tmp_path, home, refused):
    folder = tmp_path / "package"
    shutil.copytree(PACKAGES[0], folder)
    (folder / "__pycache__").mkdir()
    (folder / "__pycache__/x.pyc").write_bytes(b"x")
    python = "_console._program = lambda: None"
    native = f"_console._program = lambda: Path({str(build_binary('mir'))!r})"
    words = ("capability", "digest", folder)
    ready = [mir(code, *words) for code in (python, native)]
    assert [(one.returncode, one.stdout, one.stderr) for one in ready] == [
        (0, f"{_tree_digest(PACKAGES[0])}\n", "")] * 2
    if refused == "link":
        (folder / "link").symlink_to("x")
    elif refused == "program":
        (folder / "run").write_text("x")
        (folder / "run").chmod(0o755)
    else:
        shutil.rmtree(folder)
    old, new = (mir(code, *words) for code in (python, native))
    assert (old.returncode, old.stdout) == (1, "")
    assert old.stderr.startswith("ERROR: capability tree ")
    assert (new.returncode, new.stdout, new.stderr) == (1, "", old.stderr)


@pytest.mark.parametrize("words", [
    ["-h"], ["x", "--help"], [], ["x", "y"], ["x", "--json"], ["x", "y", "--json"],
])
def test_digest_reads_its_words_the_same_in_both_programs(home, monkeypatch, words):
    monkeypatch.setenv("COLUMNS", "80")
    monkeypatch.setenv("NO_COLOR", "1")
    old, new = (
        mir(code, "capability", "digest", *words)
        for code in ("_console._program = lambda: None",
                     f"_console._program = lambda: Path({str(build_binary('mir'))!r})")
    )
    assert (new.returncode, new.stdout, new.stderr) == (old.returncode, old.stdout, old.stderr)
    assert new.returncode == (0 if words and words[-1] in ("-h", "--help") else 2)
