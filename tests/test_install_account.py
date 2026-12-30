"""`scripts/install-account.sh` with a release from a folder and the built console.

Stand-ins for both clients keep what `plugin` commands would register. No client, no network and
no home of a person takes part.
"""

from __future__ import annotations

import contextlib
import json
import os
import shutil
import signal
import subprocess
import sys
import time
from datetime import UTC, datetime
from hashlib import sha256
from pathlib import Path

import pytest
from e02a_binary import build_binary

from mir.core.capabilities.native import host_target

ROOT = Path(__file__).resolve().parents[1]
TARGET = host_target()
ARCHIVE = f"mir-yoke-{TARGET}.tar.gz"
NATIVE = "native-aaaaaaaaaaaa"
SOURCES = (
    ".agents/plugins", ".claude-plugin", ".claude/commands", ".mir/capability-lock.json",
    "config/capability-sources.json", "config/repo-kinds", "plugins",
    "scripts/build-release-archive.sh", "scripts/install-account.sh",
)  # fmt: skip
CLIENT = r"""
import json, os, re, shutil, sys, time
from pathlib import Path
tool, args, home = sys.argv[1], sys.argv[2:], Path(os.environ["HOME"])
own = home / ("." + tool)
file = own / "plugins" / "state.json"
state = json.loads(file.read_text()) if file.is_file() else {"source": None, "plugins": {}}
hold = home / "hold"
if hold.is_file() and hold.read_text() in " ".join(args):
    hold.rename(home / "held")
    while not (home / "go").exists():
        time.sleep(0.05)
def save():
    file.parent.mkdir(parents=True, exist_ok=True)
    file.write_text(json.dumps(state))
    if tool == "codex":
        text = f'[marketplaces.mir-yoke]\nsource_type = "local"\nsource = {json.dumps(state["source"])}\n' if state["source"] else ""
        text += "".join(f'[plugins."{name}@mir-yoke"]\nenabled = true\n' for name in state["plugins"])
        (own / "config.toml").write_text(text)
name = args[2].split("@")[0]
if args[1:3] == ["marketplace", "add"]:
    state["source"] = args[3]
elif args[1:3] == ["marketplace", "remove"]:
    state.update(source=None, plugins={})
elif args[1] in ("install", "add"):
    source = Path(state["source"], "plugins", name)
    version = json.loads((source / f".{tool}-plugin/plugin.json").read_text())["version"]
    cache = own / "plugins/cache/mir-yoke" / name / version
    shutil.rmtree(cache, ignore_errors=True)
    shutil.copytree(source, cache)
    state["plugins"][name] = {"version": version, "installPath": str(cache)}
elif args[1] in ("uninstall", "remove"):
    if name not in state["plugins"]:
        sys.exit("not installed")
    shutil.rmtree(state["plugins"].pop(name)["installPath"])
else:
    rows = [{"id": f"{name}@mir-yoke", "enabled": True, "scope": "user", **row} for name, row in state["plugins"].items()]
    print(json.dumps(rows if tool == "claude" else {"installed": rows}))
    sys.exit()
save()
print("{}")
"""  # noqa: E501

WINDOWS = sys.platform == "win32"
# Other programs in front of those of the system, a signal for a group, a terminal, links.
unix = pytest.mark.skipif(WINDOWS, reason="test_install_account_windows.py has the way of Windows")
EXE = ".exe" if WINDOWS else ""
# On Windows the first `bash` is WSL. That of Git lies beside its `cmd/git.exe`.
BASH = str(Path(shutil.which("git")).parents[1] / "bin/bash.exe") if WINDOWS else "/bin/bash"
DIGEST = "shasum" if sys.platform == "darwin" else "sha256sum"


def publish(
    folder: Path, version: str, *, command: str = "", console: bytes = b"", more: tuple = (),
) -> Path:  # fmt: skip
    """A release folder of the files that a version tag publishes."""
    source, native, out = folder / "source", folder / NATIVE, folder / version
    shutil.rmtree(source, ignore_errors=True)
    for path in SOURCES:
        (source / path).parent.mkdir(parents=True, exist_ok=True)
        copy = shutil.copytree if (ROOT / path).is_dir() else shutil.copy2
        copy(ROOT / path, source / path)
    (source / "VERSION").write_text(version.removeprefix("v") + "\n", newline="\n")
    with (source / ".claude/commands/review-code.md").open("a", newline="\n") as text:
        text.write(command)
    native.mkdir(exist_ok=True)
    pins = {}
    for name in ("mir", "mir-init", *more):
        data = console if console and name == "mir" else build_binary(name).read_bytes()
        file = f"{name}-{TARGET}{EXE}"
        (native / file).write_bytes(data)
        url = f"https://github.com/youngjin39/mir-yoke/releases/download/{NATIVE}/{file}"
        pin = {"url": url, "sha256": sha256(data).hexdigest(), "size": len(data)}
        place = {"plugin": "mir-lifecycle-hooks", "install_path": f"bin/{name}"}
        pins[name] = place | {"targets": {TARGET: pin}}
    lock = json.loads((source / ".mir/capability-lock.json").read_text())
    own = {"source": lock["source"] | {"commit": "a" * 40}, "native_artifacts": pins}
    (source / ".mir/capability-lock.json").write_text(json.dumps(lock | own))
    git = ["git", "-C", source, "-c", "user.name=t", "-c", "user.email=t@example.invalid"]
    for words in (["init", "-q"], ["add", "-Af"], ["commit", "-qm", version]):
        subprocess.run([*git, *words], check=True)
    build = [BASH, source / "scripts/build-release-archive.sh", "HEAD", native, out]
    subprocess.run(build, check=True, capture_output=True)
    return out


def test_the_reader_of_json_gives_values_keys_and_rows(tmp_path):
    """`field` of the script, in awk: neither system has a common tool for JSON."""
    text = (ROOT / "scripts/install-account.sh").read_text(encoding="utf-8")
    reader = text[text.index("JSON='") : text.index("\nFROM=")]
    file = tmp_path / "file.json"
    path = "/h\u00e9 \"q\"/\u20ac\U0001f600"
    rows = {path: [1, {"k": 2}], "back\\slash": None, "last": {"late": 1}}
    data = {
        "consumers": rows, "rows": ["one", "a, {b}: c", {"none": 1}], "flag": True, "nothing": None,
        "text": "two\nlines", "signs": "a\rb\bc\fd\te/", "empty": {}, "commit": "abc",
        "after": {"commit": "other"},
    }
    wanted = {
        "consumers": list(rows), "rows": ["one", "a, {b}: c"], "flag": ["true"], "nothing": [],
        "text": ["two", "lines"], "signs": ["a\rb\bc\fd\te/"], "empty": [], "commit": ["abc"],
        "late": [], "absent": [],
    }
    for form in ({"indent": 2}, {"indent": 2, "ensure_ascii": False}, {}):
        file.write_text(json.dumps(data, **form), encoding="utf-8")
        for key, lines in wanted.items():
            script = f'{reader}\nfield "$1" "$2"'
            done = subprocess.run(
                [BASH, "-euc", script, "-", file, key], capture_output=True, check=True,
            )  # fmt: skip
            assert done.stdout.decode().split("\n") == [*(lines or [""] * (key == "nothing")), ""]
            assert done.stderr == b""


@unix
def test_a_client_of_windows_is_refused_in_wsl():
    """WSL has the programs of Windows on its PATH; nothing here has a folder below /mnt/c."""
    text = (ROOT / "scripts/install-account.sh").read_text()
    look = text[text.index("clients() {") : text.index("\nlisted() {")]
    for place, system, code in (
        ("/mnt/c/tools/bin", "Ubuntu", 1), ("/mnt/data/bin", "Ubuntu", 0), ("/mnt/c/bin", "", 0),
    ):  # fmt: skip
        script = f"""FROM=folder; die() {{ echo "$*"; exit 1; }}
command() {{ [ "$1" = -v ] && echo "{place}/$2"; }}; xcode-select() {{ :; }}
{look}
clients"""
        done = subprocess.run(
            ["/bin/bash", "-euc", script], capture_output=True, text=True,
            env={"PATH": "/usr/bin:/bin", "WSL_DISTRO_NAME": system},
        )  # fmt: skip
        assert (done.returncode, "one of Windows" in done.stdout) == (code, code == 1), done


def forget_the_trial() -> None:
    """What `--trial` writes in place of the PATH of the account."""
    if WINDOWS:
        import winreg

        with contextlib.suppress(FileNotFoundError):
            winreg.DeleteKey(winreg.HKEY_CURRENT_USER, r"Software\mir-yoke-trial")


@pytest.fixture(scope="module")
def release(tmp_path_factory):
    return publish(tmp_path_factory.mktemp("releases"), "v9.0.0")


class Person:
    def __init__(self, folder: Path, home: str = "home"):
        self.home = folder / home
        self.tools = tools = folder / "tools"
        tools.mkdir()
        (folder / "client.py").write_text(CLIENT)
        python = f'"{Path(sys.executable).as_posix()}" -X utf8 -I "{folder.as_posix()}/client.py"'
        for name in ("claude", "codex"):
            (tools / name).write_text(f'#!/bin/sh\nexec {python} {name} "$@"\n', newline="\n")
            (tools / name).chmod(0o755)
            if WINDOWS:  # as npm makes them
                (tools / f"{name}.cmd").write_text(f"@{python} {name} %*\n")
        (self.home / ".claude").mkdir(parents=True)
        (self.home / ".claude/settings.json").write_text('{"model": "mine"}\n')
        self.environment = {
            "HTTPS_PROXY": "http://127.0.0.1:1", "MIR_LOCAL_SOURCE": str(folder / "none"),
        }  # fmt: skip
        if WINDOWS:
            system = Path(os.environ["SystemRoot"], "System32")
            path = (tools, Path(BASH).parents[1] / "cmd", system, system / "WindowsPowerShell/v1.0")
            names = ("SystemRoot", "SystemDrive", "ComSpec", "PATHEXT", "USERNAME", "ProgramFiles")
            self.environment |= {name: os.environ[name] for name in names} | {
                # Nobody may take the HOME of Git Bash for the one of the account.
                "USERPROFILE": str(self.home), "HOME": str(folder / "other"),
                "TEMP": str(folder), "TMP": str(folder), "PATH": ";".join(map(str, path)),
            }  # fmt: skip
        else:
            self.environment |= {
                "HOME": str(self.home), "PATH": f"{self.home}/.local/bin:{tools}:/usr/bin:/bin",
                "TMPDIR": str(folder),
            }  # fmt: skip
        self.programs = self.home / (
            ".local/share/mir-yoke/capabilities/active/plugins/mir-lifecycle-hooks/bin"
        )

    def command(self, release: Path, *words) -> list:
        return [BASH, release / "install.sh", *words, "--trial"]

    def run(self, release: Path, *words) -> subprocess.CompletedProcess[str]:
        """With the umask of Ubuntu, which leaves a new file open to the group."""
        umask = {} if WINDOWS else {"umask": 0o002}
        return subprocess.run(
            self.command(release, *words), env=self.environment, stdin=subprocess.DEVNULL,
            capture_output=True, encoding="utf-8", **umask,
        )  # fmt: skip

    def install(self, release: Path) -> subprocess.CompletedProcess[str]:
        """Shows the plan, takes its value and agrees to it."""
        words = ["--from", release]
        shown = self.run(release, *words)
        assert shown.returncode == 3, shown.stderr
        return self.run(release, *words, "--agreed", shown.stdout.split()[-1])

    def files(self) -> dict[str, str]:
        found = {}
        for path in sorted(self.home.rglob("*")):
            name = path.relative_to(self.home).as_posix()
            if path.is_symlink():
                found[name] = os.readlink(path)
            elif path.is_file() and "mir-yoke/backups/" not in name:
                found[name] = sha256(path.read_bytes()).hexdigest()
        return found

    def console(self, *words) -> str:
        program = self.programs / "mir.exe" if WINDOWS else "mir"
        return subprocess.check_output([program, *words], env=self.environment, text=True)


@pytest.fixture
def person(tmp_path):
    forget_the_trial()
    yield Person(tmp_path)
    forget_the_trial()


def test_a_plan_writes_nothing_a_yes_installs_and_back_leaves_the_home_as_it_was(person, release):
    before = person.files()
    shown = person.run(release, "v9.0.0", "--from", release)
    assert shown.returncode == 3 and "Nothing was written" in shown.stdout
    assert person.files() == before

    done = person.install(release)
    assert done.returncode == 0, done.stderr
    assert "usage: mir" in person.console("--help")
    installed = person.files()
    commands = {f".claude/commands/{path.name}" for path in (ROOT / ".claude/commands").iterdir()}
    assert commands <= set(installed)
    copies = list(person.home.glob(".local/share/mir-yoke/backups/*/settings.json"))
    assert [path.read_text() for path in copies] == ['{"model": "mine"}\n']
    if not WINDOWS:  # keys can be in them; there the home of an account is closed to others
        assert [path.parent.stat().st_mode & 0o777 for path in copies] == [0o700]

    again = person.install(release)
    assert again.returncode == 0, again.stderr
    assert set(person.files()) == set(installed)

    asked = person.run(release, "back")
    assert asked.returncode == 3 and person.files().keys() == installed.keys()
    gone = person.run(release, "back", "--agreed", asked.stdout.split()[-1])
    assert gone.returncode == 0, gone.stderr
    own = ("state.json", "config.toml")  # what the stand-ins keep
    assert {k: v for k, v in person.files().items() if not k.endswith(own)} == before


def approval(person: Person) -> tuple[dict, str]:
    """The record of the yes, and the text of the plan that it was given to."""
    config = person.home / ".local/share/mir-yoke/account/config"
    record = json.loads((config / "capability-approval.local.json").read_text())
    known = json.loads((config / "capability-acknowledgements.local.json").read_text())
    assert record["packages"] == known["active_package_digest_acknowledgements"]
    text = (config / "capability-approval.plan.txt").read_bytes().decode()
    assert sha256(text.encode()).hexdigest() == record["plan_text_sha256"]
    return record, text


def test_the_yes_to_the_plan_is_recorded_as_the_approval_of_both_packages(person, release):
    words = ["v9.0.0", "--from", release]
    shown = person.run(release, *words).stdout
    value = shown.split()[-1]
    start = datetime.now(UTC).replace(microsecond=0)
    assert person.run(release, *words, "--agreed", value).returncode == 0
    record, text = approval(person)
    assert (record["release"], record["plan"]) == ("v9.0.0", value)
    assert record["given"] == "--agreed with the value of the plan"
    assert start <= datetime.fromisoformat(record["at"]) <= datetime.now(UTC)
    assert text in shown and record["commit"] in text
    assert set(record["packages"]) == {"mir-lifecycle-hooks", "mir-mcp"}
    assert all(digest in text for digest in record["packages"].values())

    if WINDOWS:
        return
    # At a terminal the person types it. Anything but yes writes nothing.
    for answer, code in (("y", 1), ("yes", 0)):
        before = person.files()
        ours, theirs = os.openpty()
        os.write(ours, f"{answer}\n".encode())
        done = subprocess.run(
            person.command(release, *words), env=person.environment, stdin=theirs,
            capture_output=True, text=True,
        )  # fmt: skip
        os.close(ours)
        os.close(theirs)
        assert done.returncode == code, done.stderr
        assert (person.files() == before) == (code == 1)
    assert approval(person)[0]["given"] == "yes, typed at the terminal"


def strikes(person: Person, name: str, when: str) -> None:
    """Puts a program before that of the system. Its first call with `when` in it gets Ctrl-C."""
    program = person.home.parent / "tools" / name
    struck = person.home / "struck"
    program.write_text(f"""#!/bin/bash
case "$*" in *{when}*) [ -e "{struck}" ] || {{ : > "{struck}"; kill -INT 0; sleep 0.3; }} ;; esac
PATH=/usr/bin:/bin exec {name} "$@"
""")
    program.chmod(0o755)


# While the console works, a second time during the way back, and while the approval is written.
@unix
@pytest.mark.parametrize(
    "name, when, held",
    [
        (None, "", True),
        ("rm", "mir-yoke/account", True),
        (DIGEST, "plan.txt", False),
    ],
)
def test_an_installation_that_is_stopped_leaves_the_earlier_approval(
    person, release, name, when, held
):
    newer = publish(release.parent, "v9.2.0")
    assert person.install(release).returncode == 0
    before = approval(person)
    value = person.run(newer, "v9.2.0", "--from", newer).stdout.split()[-1]
    if held:
        (person.home / "hold").write_text("mir-content")
    if name:
        strikes(person, name, when)
    running = subprocess.Popen(
        person.command(newer, "v9.2.0", "--from", newer, "--agreed", value),
        env=person.environment, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT, start_new_session=True,
    )  # fmt: skip
    end = time.monotonic() + 60
    while held and not (person.home / "held").exists() and time.monotonic() < end:
        time.sleep(0.05)
    if held:
        os.killpg(running.pid, signal.SIGINT)
    (person.home / "go").touch()
    running.communicate(timeout=60)
    assert running.returncode != 0
    assert (person.home / "struck").exists() == bool(name)
    assert approval(person) == before


@unix
@pytest.mark.parametrize("first", [False, True])
def test_a_stop_after_the_last_file_of_the_console_does_not_go_back(person, release, first):
    newer = publish(release.parent, "v9.2.0")
    if not first:
        assert person.install(release).returncode == 0
    lock = person.home / ".local/share/mir-yoke/account/.mir/capability-lock.json"
    before = lock.read_bytes() if lock.exists() else b""
    value = person.run(newer, "v9.2.0", "--from", newer).stdout.split()[-1]
    running = subprocess.Popen(
        person.command(newer, "v9.2.0", "--from", newer, "--agreed", value),
        env=person.environment, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT, start_new_session=True, text=True,
    )  # fmt: skip
    while running.poll() is None:
        if lock.exists() and lock.read_bytes() != before:
            os.killpg(running.pid, signal.SIGINT)
            break
    told = running.communicate(timeout=60)[0]
    assert running.returncode == 0, told
    assert "Installed: Mir Yoke v9.2.0" in told and "install: not installed" not in told
    assert "had written its last file" in told
    assert approval(person)[0]["release"] == "v9.2.0"
    assert (person.home / ".local/bin/mir").is_symlink()
    done = person.install(newer)
    assert done.returncode == 0, done.stderr


def fails(person: Person, names: tuple, when: str) -> list[Path]:
    """Puts programs before those of the system. Words like `when` make them fail. `cp` empties the
    file first, as it does on a full disk."""
    programs = [person.home.parent / "tools" / name for name in names]
    for program in programs:
        program.write_text(f"""#!/bin/bash
case "$*" in {when})
  [ {program.name} != cp ] || : > "${{!#}}"
  echo "{program.name}: No space left on device" >&2; exit 1 ;;
esac
PATH=/usr/bin:/bin exec {program.name} "$@"
""")
        program.chmod(0o755)
    return programs


@unix
def test_a_way_back_that_fails_keeps_the_only_copy_and_says_where(person, release):
    newer = publish(release.parent, "v9.2.0")
    assert person.install(release).returncode == 0
    before = approval(person)
    account = person.home / ".local/share/mir-yoke/account"
    # The approval cannot be written, and what lies aside cannot come back.
    fails(person, ("cp", "mv"), f"*'/old {account}'|*/capability-approval.plan.txt")
    ended = person.install(newer)
    assert ended.returncode == 1
    kept = Path(ended.stderr.split("What stood there before is in ")[1].split(" ; ")[0])
    assert kept.name == "old", ended.stderr
    shutil.rmtree(account, ignore_errors=True)
    shutil.copytree(kept, account)
    assert approval(person) == before


@unix
def test_what_is_left_after_the_console_is_finished_or_said(person, release):
    newer = publish(release.parent, "v9.3.0", command="\nOne more line.\n")
    # Ctrl-C in the last steps: they take a moment and are done to the end.
    strikes(person, "cp", "/.claude/commands/")
    words = ["--from", release]
    value = person.run(release, *words).stdout.split()[-1]
    ended = subprocess.run(
        person.command(release, *words, "--agreed", value), env=person.environment,
        stdin=subprocess.DEVNULL, start_new_session=True,
    )  # fmt: skip
    assert ended.returncode == 0
    assert (person.home / "struck").exists()
    commands = person.home / ".claude/commands"
    names = sorted(path.name for path in commands.iterdir())
    assert len(names) == 5
    # A failure there: the new release is in force, and the same command finishes the rest.
    changed, old = commands / "review-code.md", (commands / "review-code.md").read_text()
    (commands / names[-1]).unlink()
    (program,) = fails(person, ("cp",), "*/.claude/commands/review-code.md*")
    ended = person.install(newer)
    assert ended.returncode == 1
    assert "Mir Yoke v9.3.0 is in force in both clients" in ended.stderr
    assert "Run this again" in ended.stderr
    assert changed.read_text() == old
    assert sorted(path.name for path in commands.iterdir()) == names[:-1]
    program.unlink()
    ended = person.install(newer)
    assert ended.returncode == 0, ended.stderr
    assert "is in force in both clients" not in ended.stderr and "kept: " not in ended.stdout
    assert sorted(path.name for path in commands.iterdir()) == names
    assert changed.read_text() == old + "\nOne more line.\n"


@unix
def test_a_stop_after_the_last_step_is_no_failure(person, release):
    words = ["--from", release]
    value = person.run(release, *words).stdout.split()[-1]
    strikes(person, "rm", "/mir-yoke.")  # the folder for the work goes last
    ended = subprocess.run(
        person.command(release, *words, "--agreed", value), env=person.environment,
        stdin=subprocess.DEVNULL, capture_output=True, text=True, start_new_session=True,
    )  # fmt: skip
    assert (person.home / "struck").exists()
    assert ended.returncode == 0 and "Installed: Mir Yoke v9.0.0" in ended.stdout, ended.stderr
    assert not list(Path(person.environment["TMPDIR"]).glob("mir-yoke.*"))


@unix
def test_a_command_that_is_a_link_stays_one(person, release):
    newer = publish(release.parent, "v9.3.0", command="\nOne more line.\n")
    assert person.install(release).returncode == 0
    commands, dotfiles = person.home / ".claude/commands", person.home / "dotfiles"
    names = sorted(path.name for path in commands.iterdir())
    (dotfiles / "folder").mkdir(parents=True)
    changed = commands / "review-code.md"
    text = changed.read_text()
    changed.rename(dotfiles / "mine.md")
    (dotfiles / "mine.md").chmod(0o640)
    (dotfiles / "step.md").symlink_to("mine.md")
    changed.symlink_to("../../dotfiles/step.md")
    for name, goal in ((names[0], "gone.md"), (names[1], "folder")):
        (commands / name).unlink()
        (commands / name).symlink_to(dotfiles / goal)
    own = commands / f"{changed.name}.mir-new"
    own.write_text("mine\n")

    done = person.install(newer)
    assert done.returncode == 0, done.stderr
    assert os.readlink(changed) == "../../dotfiles/step.md"
    assert os.readlink(dotfiles / "step.md") == "mine.md"
    assert changed.read_text() == text + "\nOne more line.\n"
    assert (dotfiles / "mine.md").stat().st_mode & 0o777 == 0o640
    for name in names[:2]:
        assert f"kept: {commands / name} is a link that leads to no file" in done.stdout
    assert done.stdout.count("kept: ") == 2
    assert sorted(path.name for path in dotfiles.iterdir()) == ["folder", "mine.md", "step.md"]
    assert not any((dotfiles / "folder").iterdir())
    assert own.read_text() == "mine\n" and len(list(commands.iterdir())) == 6


def without(person: Person, name: str) -> None:
    """The programs of the system but this one."""
    tools = person.home.parent / "tools"
    folders = [Path("/bin"), Path("/usr/bin")]
    programs = {path.name: path for folder in folders for path in folder.iterdir()}
    for program in programs.keys() - {name}:
        if not (tools / program).exists():
            (tools / program).symlink_to(programs[program])
    person.environment["PATH"] = str(tools)


@unix
def test_without_cmp_nothing_is_written(person, release):
    assert person.install(release).returncode == 0
    without(person, "cmp")
    before = person.files()
    for words in (("--from", release), ("back",)):
        done = person.run(release, *words)
        assert done.returncode == 1 and "missing on this computer: cmp" in done.stderr, done
    assert person.files() == before


@unix
def test_a_comparison_that_fails_is_no_answer(person, release):
    """Neither `kept`, nor `finished`: the console was stopped, and nobody knows how far it came."""
    newer = publish(release.parent, "v9.3.0", command="\nOne more line.\n")
    assert person.install(release).returncode == 0
    account = person.home / ".local/share/mir-yoke/account"
    (program,) = fails(person, ("cmp",), "*")
    program.write_text(program.read_text().replace("exit 1", "exit 2"))
    done = person.install(newer)
    assert done.returncode == 1 and "cannot be compared" in done.stderr, done
    assert "Run this again: that finishes it" in done.stderr
    assert "kept: " not in done.stdout and "Installed" not in done.stdout
    here = person.files()
    asked = person.run(newer, "back")
    gone = person.run(newer, "back", "--agreed", asked.stdout.split()[-1])
    assert gone.returncode == 1 and "cannot be compared" in gone.stderr, gone
    assert person.files() == here
    program.unlink()
    assert person.install(newer).returncode == 0

    text = (ROOT / "scripts/install-account.sh").read_text()
    look = text[text.index("finished() {") : text.index("\ninstall_release() {")]
    old = person.home.parent / "old"
    shutil.copytree(account, old)
    script = f"""die() {{ echo "$*" >&2; exit 1; }}; field() {{ echo now; }}
CAP=x ROOT='{account}'; trap 'echo cleared' EXIT
{look}
if finished now '{old}'; then echo yes; else echo no; fi"""

    def ask() -> subprocess.CompletedProcess[str]:
        return subprocess.run(["/bin/bash", "-euc", script], capture_output=True, text=True,
                              env=person.environment)  # fmt: skip

    assert ask().stdout == "no\ncleared\n"
    (old / ".mir/capability-lock.json").write_text("{}")
    assert ask().stdout == "yes\ncleared\n"
    program.write_text("#!/bin/sh\nexit 2\n")
    program.chmod(0o755)
    told = ask()
    assert (told.returncode, told.stdout) == (1, "") and str(old) in told.stderr


@unix
def test_programs_that_do_not_start_are_refused(person, release):
    broken = publish(release.parent, "v9.4.0", console=b"#!/nowhere/ld-musl\n")
    before = person.files()
    done = person.run(broken, "--from", broken)
    assert done.returncode == 1
    assert "the programs of v9.4.0 do not start on this system; nothing was written" in done.stderr
    assert person.files() == before


def damage(folder: Path) -> None:
    data = (folder / ARCHIVE).read_bytes()
    (folder / ARCHIVE).write_bytes(data[: len(data) // 2])


def rename_digest(folder: Path) -> None:
    lines = (folder / "SHA256SUMS").read_text().splitlines()
    (folder / "SHA256SUMS").write_text("".join(f"{'0' * 64}{line[64:]}\n" for line in lines))


def forget_digest(folder: Path) -> None:
    (folder / "SHA256SUMS").write_text("")


@pytest.mark.parametrize(
    ("change", "tag", "told"),
    [
        (damage, "v9.0.0", "is damaged or not of this release"),
        (rename_digest, "v9.0.0", "is damaged or not of this release"),
        (forget_digest, "v9.0.0", "named nowhere"),
        (lambda folder: (folder / ARCHIVE).unlink(), "v9.0.0", f"no {ARCHIVE} in the release"),
        (lambda folder: None, "v9.0.1", "the archive holds release 9.0.0, not v9.0.1"),
    ],
)
def test_a_release_that_is_not_whole_writes_nothing(person, release, tmp_path, change, tag, told):
    folder = shutil.copytree(release, tmp_path / "changed")
    change(folder)
    before = person.files()
    done = person.run(folder, tag, "--from", folder)
    assert done.returncode == 1 and told in done.stderr
    assert person.files() == before


def test_a_yes_to_another_plan_and_a_foreign_home_write_nothing(person, release):
    before = person.files()
    other = person.run(release, "v9.0.0", "--from", release, "--agreed", "1" * 64)
    assert other.returncode == 1 and "not the plan that was agreed to" in other.stderr
    command = person.command(release, "v9.0.0", "--from", release)[:-1]  # without --trial
    foreign = subprocess.run(command, env=person.environment, capture_output=True, encoding="utf-8")
    assert foreign.returncode == 1 and "the home of this account is" in foreign.stderr
    assert person.files() == before


@pytest.mark.parametrize(
    ("file", "text", "told"),
    [
        (".local/state/mir/capability-home", "/elsewhere\n", "an installation in /elsewhere"),
        (".local/share/mir-yoke/capabilities/active.json", "{}", "was installed in another way"),
        (
            ".codex/plugins/state.json",
            '{"source": "/checkout", "plugins": {"mir-core": {"version": "1"}}}',
            "codex has plugins of mir-yoke that came in another way",
        ),
    ],
)
def test_an_installation_made_another_way_is_left_alone(person, release, file, text, told):
    (person.home / file).parent.mkdir(parents=True, exist_ok=True)
    (person.home / file).write_text(text)
    before = person.files()
    done = person.run(release, "v9.0.0", "--from", release)
    assert done.returncode == 1 and told in done.stderr
    assert person.files() == before


@unix
@pytest.mark.parametrize("sign", ["SIGINT", "SIGHUP", "SIGKILL"])
def test_a_stop_in_the_middle_leaves_nothing_half_done(person, release, sign):
    """Ctrl-C is taken back, a closed window changes nothing, the next run clears a kill."""
    sign = getattr(signal, sign)
    value = person.run(release, "v9.0.0", "--from", release).stdout.split()[-1]
    (person.home / "hold").write_text("mir-content")
    command = person.command(release, "v9.0.0", "--from", release, "--agreed", value)
    running = subprocess.Popen(
        command, env=person.environment, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT, start_new_session=True,
    )  # fmt: skip
    end = time.monotonic() + 60
    while not (person.home / "held").exists() and time.monotonic() < end:
        time.sleep(0.05)
    os.killpg(running.pid, sign)
    (person.home / "go").touch()
    running.communicate(timeout=60)
    share = person.home / ".local/share/mir-yoke"
    linked = (person.home / ".local/bin/mir").is_symlink()
    assert (running.returncode == 0) == linked == (sign == signal.SIGHUP)
    if sign == signal.SIGINT:
        assert not (share / "account").exists() and not (share / "capabilities/active").exists()

    done = person.install(release)
    assert done.returncode == 0, done.stderr
    assert ("cut off" in done.stdout) == (sign == signal.SIGKILL)
    assert "usage: mir" in person.console("--help")
    assert not (share / "capabilities/.apply.lock").exists()


def test_a_newer_and_an_older_release_keep_a_command_that_a_person_changed(person, release):
    newer = publish(release.parent, "v9.1.0", command="\nOne more line.\n")
    commands = person.home / ".claude/commands"
    assert person.install(release).returncode == 0
    (commands / "analyze-design.md").write_text("mine\n")
    old = (commands / "review-code.md").read_text()

    done = person.install(newer)
    assert done.returncode == 0, done.stderr
    assert (commands / "review-code.md").read_text() == old + "\nOne more line.\n"
    assert "kept: " in done.stdout and (commands / "analyze-design.md").read_text() == "mine\n"

    done = person.install(release)
    assert done.returncode == 0, done.stderr
    assert (commands / "review-code.md").read_text() == old


def test_the_profile_of_an_owner_is_planned_then_applied(person, release):
    profile = ROOT / "templates/account-profile"
    assert "install a release first" in person.run(release, "profile", profile).stderr
    assert person.install(release).returncode == 0
    before = person.files()
    shown = person.run(release, "profile", profile)
    assert shown.returncode == 3, shown.stderr
    assert person.files() == before
    done = person.run(release, "profile", profile, "--agreed", shown.stdout.split()[-1])
    assert done.returncode == 0, done.stderr
    assert (person.home / ".claude/CLAUDE.md").is_file()
    assert json.loads((person.home / ".claude/settings.json").read_text())["model"] == "mine"
