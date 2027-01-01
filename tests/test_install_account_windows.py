"""`scripts/install-account.sh` in the Bash of Git for Windows: what only Windows has.

The steps that all systems share are in test_install_account.py, which runs there, too. No test
touches the PATH of the account: `--trial` writes a key of its own.
"""

from __future__ import annotations

import json
import os
import subprocess
import sys
import time

import pytest

if sys.platform != "win32":
    pytest.skip("the registry and the consoles of Windows", allow_module_level=True)

import winreg

from support_install_account import BASH, ROOT, Person, forget_the_trial, publish
from support_install_account import person as person
from support_install_account import release as release

KEY = r"Software\mir-yoke-trial"
FOLDER = r"C:\some folder\bin"
TEXT, EXPANDED = winreg.REG_SZ, winreg.REG_EXPAND_SZ
# Has a console of its own, starts the command there, and strikes Ctrl-C when the file is there. An
# event reaches every program of that window. As a key only Git Bash sees it, and `mir` finishes.
STRIKES = r"""
import ctypes, json, subprocess, sys, time
from pathlib import Path
command, told, held = json.loads(sys.argv[1]), sys.argv[2], Path(sys.argv[3])
kernel = ctypes.WinDLL("kernel32", use_last_error=True)
class Key(ctypes.Structure):  # an INPUT_RECORD
    _fields_ = [("kind", ctypes.c_uint), ("down", ctypes.c_int)] + [
        (name, ctypes.c_ushort) for name in ("repeat", "code", "scan", "letter")
    ] + [("state", ctypes.c_uint)]
def strike():
    if sys.argv[4] == "event":
        return kernel.GenerateConsoleCtrlEvent(0, 0)
    import msvcrt
    keys = (Key * 2)(*(Key(1, down, 1, 0x43, 0x2E, 3, 8) for down in (1, 0)))
    with open("CONIN$", "r+b", buffering=0) as console:
        place = ctypes.c_void_p(msvcrt.get_osfhandle(console.fileno()))
        return kernel.WriteConsoleInputW(place, keys, 2, ctypes.byref(ctypes.c_uint()))
kernel.SetConsoleCtrlHandler(None, False)
with open(told, "wb") as out, open("CONIN$") as console:
    child = subprocess.Popen(command, stdin=console, stdout=out, stderr=out)
    handler = ctypes.WINFUNCTYPE(ctypes.c_int, ctypes.c_uint)(lambda event: 1)
    kernel.SetConsoleCtrlHandler(handler, True)
    while not held.exists() and child.poll() is None:
        time.sleep(0.05)
    if not strike():
        sys.exit(f"no Ctrl-C was sent: {ctypes.get_last_error()}")
    time.sleep(0.5)
    (held.parent / "go").touch()
    sys.exit(child.wait())
"""


def path_value():
    """The value and its kind, or nothing."""
    try:
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, KEY) as key:
            return winreg.QueryValueEx(key, "Path")
    except FileNotFoundError:
        return None


def set_path(value, kind) -> None:
    with winreg.CreateKey(winreg.HKEY_CURRENT_USER, KEY) as key:
        winreg.SetValueEx(key, "Path", 0, kind, value)


@pytest.fixture
def entry():
    """The part of the script that writes the PATH, with its status."""
    text = (ROOT / "scripts/install-account.sh").read_text(encoding="utf-8")
    start = text.index("  powershell() {")
    call = text[start : text.index("\n", start)]
    part = text[text.index("  IFS= read -r -d '' ENTRY") : text.index("  link() { entry add")]

    def run(verb: str, folder: str = FOLDER) -> int:
        script = f"TRIAL=1 LINK='{folder}'\n{call}\n{part}\nentry {verb}"
        environment = os.environ | {"MIR_TEST_PLACE": r"C:\some folder"}
        done = subprocess.run([BASH, "-us"], input=script.encode(), env=environment, check=False)
        return done.returncode

    forget_the_trial()
    yield run
    forget_the_trial()


@pytest.mark.parametrize("before", [
    None, (r"C:\a", TEXT), ("C:\\a;", TEXT), (r"%USERPROFILE%\bin;;C:\b", EXPANDED),
])
def test_the_entry_comes_last_keeps_the_kind_and_goes_again(entry, before):
    if before:
        set_path(*before)
    assert entry("add") == 0
    wanted = (f"{before[0]};{FOLDER}", before[1]) if before else (FOLDER, TEXT)
    assert path_value() == wanted
    assert entry("add") == 0
    assert path_value() == wanted
    assert entry("remove") == 0
    assert path_value() == before


@pytest.mark.parametrize(("before", "status"), [
    ((r"c:\SOME folder\BIN" + "\\;C:\\a", TEXT), 0),  # there already, in another spelling
    ((r"%MIR_TEST_PLACE%\bin", EXPANDED), 0),
    ((8, winreg.REG_DWORD), 4),
    (("C:\\" + "x" * 8180, TEXT), 4),
])
def test_a_value_that_has_it_or_cannot_take_it_stays(entry, before, status):
    set_path(*before)
    assert entry("add") == status
    assert path_value() == before


@pytest.mark.parametrize("folder", [r"C:\a;b", r"C:\100%\bin"])
def test_a_folder_that_no_entry_can_name_is_not_added(entry, folder):
    assert entry("add", folder) == 4
    assert path_value() is None


@pytest.mark.parametrize("home", ["home", "\ud55c \uae00 & (b)"])
def test_the_installation_tells_what_becomes_visible(tmp_path, release, home):
    forget_the_trial()
    person = Person(tmp_path, home)
    before = (r"%USERPROFILE%\bin;C:\b;", EXPANDED)
    set_path(*before)
    other = person.tools / "mir.cmd"
    other.write_text("@echo other\n")
    shown = person.run(release, "--from", release)
    assert shown.returncode == 3, shown.stderr
    assert f"on Windows, home {person.home.as_posix()}" in shown.stdout.splitlines()[0]
    assert "These commands are found then: mir-init mir " in shown.stdout
    assert path_value() == before
    done = person.install(release)
    assert done.returncode == 0, done.stderr
    assert path_value() == (f"{before[0]};{person.programs}", EXPANDED)
    assert f"But `mir` is another program there: {other}" in done.stdout
    assert "usage: mir" in person.console("--help")
    asked = person.run(release, "back")
    gone = person.run(release, "back", "--agreed", asked.stdout.split()[-1])
    assert gone.returncode == 0, gone.stderr
    assert path_value() == before
    forget_the_trial()


def test_a_trial_that_has_only_another_home_is_refused(person, release):
    """HOME is a throwaway folder, but the programs take USERPROFILE, the home of the account.
    There is no `--agreed`, so nothing would be written without the refusal either."""
    profile = os.environ["USERPROFILE"]
    for spelled in (profile, profile.replace("\\", "/") + "/"):
        person.environment |= {"HOME": str(person.home), "USERPROFILE": spelled}
        done = person.run(release, "--from", release)
        assert done.returncode == 1 and "a trial needs a USERPROFILE of its own" in done.stderr
    assert list(person.files()) == [".claude/settings.json"]


def test_a_trial_keeps_codex_in_its_home(person, release):
    """Codex asks Windows for the home and does not see USERPROFILE: each start names the place."""
    told = person.home.parent / "told"
    shell, script = person.tools / "codex", person.tools / "codex.cmd"
    line = f'echo "$CODEX_HOME" >>"{told.as_posix()}"'
    shell.write_text(shell.read_text().replace("\nexec", f"\n{line}\nexec"), newline="\n")
    script.write_text(f'@echo %CODEX_HOME%>>"{told}"\n{script.read_text()}')
    done = person.install(release)
    assert done.returncode == 0, done.stderr
    assert set(told.read_text().splitlines()) == {f"{person.home.as_posix()}/.codex"}


def test_a_running_program_stops_neither_an_update_nor_the_way_back(person, release):
    more = ("handoff-packet",)  # it waits for its input
    first = publish(release.parent, "v9.5.0", more=more)
    second = publish(release.parent, "v9.6.0", more=more)
    program = person.programs / "handoff-packet.exe"
    running = []

    def start(**options):
        running.append(subprocess.Popen([program], stdin=subprocess.PIPE, **options))

    try:
        assert person.install(first).returncode == 0
        start()
        done = person.install(second)
        assert done.returncode == 0, done.stderr
        assert running[0].poll() is None
        start(cwd=person.programs)  # nobody moves the working folder of a program
        asked = person.run(second, "back")
        words = ("back", "--agreed", asked.stdout.split()[-1])
        stopped = person.run(second, *words)
        assert stopped.returncode == 1 and "Close both clients" in stopped.stderr
        assert program.is_file() and person.linked()
        running.pop().communicate()
        start()
        gone = person.run(second, *words)
        assert gone.returncode == 0, gone.stderr
        assert running[-1].poll() is None
        assert not person.programs.parents[2].exists()
        assert not (person.home / ".local/share/mir-yoke/account").exists()
    finally:
        for one in running:
            one.communicate()


@pytest.mark.parametrize("how", ["event", "key", "kill"])
def test_a_stop_in_the_middle_leaves_nothing_half_done(person, release, how):
    value = person.run(release, "v9.0.0", "--from", release).stdout.split()[-1]
    (person.home / "hold").write_text("mir-content")
    held, told = person.home / "held", person.home.parent / "told"
    command = person.command(release, "v9.0.0", "--from", release, "--agreed", value)
    command = [os.fspath(word) for word in command]
    share = person.home / ".local/share/mir-yoke"
    if how == "kill":
        with told.open("wb") as out:
            running = subprocess.Popen(
                command, env=person.environment, stdin=subprocess.DEVNULL, stdout=out, stderr=out,
            )  # fmt: skip
        while not held.exists():
            assert running.poll() is None, told.read_text(encoding="utf-8")
        end = ["taskkill", "/f", "/t", "/pid", str(running.pid)]
        subprocess.run(end, check=True, capture_output=True)
        (person.home / "go").touch()
        running.wait(timeout=60)
        lock = share / "capabilities/.apply.lock"
        waits = person.run(release, "--from", release)
        assert waits.returncode == 1 and "less than five minutes ago" in waits.stderr
        os.utime(lock, (time.time() - 900,) * 2)
    else:
        strikes = [sys.executable, "-I", "-c", STRIKES, json.dumps(command), told, held, how]
        ended = subprocess.run(
            strikes, env=person.environment, creationflags=subprocess.CREATE_NEW_CONSOLE,
            timeout=120, check=False,
        )  # fmt: skip
        text = told.read_text(encoding="utf-8")
        if how == "key":  # the status that Bash reports is 130, and yet everything is there
            assert ended.returncode == 0 and "so nothing is taken back" in text, text
            assert "Installed: Mir Yoke v9.0.0" in text
            assert "usage: mir" in person.console("--help")
            return
        assert ended.returncode == 1 and "Nothing of Mir Yoke is installed now" in text, text
        assert not (share / "account").exists()
        assert not (share / "capabilities/active").exists()
    assert path_value() is None

    done = person.install(release)
    assert done.returncode == 0, done.stderr
    assert ("cut off" in done.stdout) == (how == "kill")
    assert "usage: mir" in person.console("--help")
    assert not (share / "capabilities/.apply.lock").exists()


def test_the_policy_for_scripts_does_not_matter(person, release):
    """As a person starts it from Windows PowerShell."""
    words = " ".join(f"'{word}'" for word in person.command(release, "--from", release))
    done = subprocess.run(
        ["powershell.exe", "-NoProfile", "-ExecutionPolicy", "Restricted", "-Command",
         f"& {words}; exit $LASTEXITCODE"],
        env=person.environment, stdin=subprocess.DEVNULL, capture_output=True, check=False,
    )  # fmt: skip
    assert done.returncode == 3, done.stderr
    assert b"Nothing was written." in done.stdout
