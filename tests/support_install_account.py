"""A release in a folder, a throwaway home and stand-ins for both clients.

For the tests of `scripts/install-account.sh`: one file for every system, one for Windows.
"""

from __future__ import annotations

import contextlib
import json
import os
import shutil
import subprocess
import sys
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
refuse = home / "refuse"
if refuse.is_file() and any(words in " ".join([tool, *args]) for words in refuse.read_text().splitlines()):
    sys.exit("No space left on device")
def save():
    file.parent.mkdir(parents=True, exist_ok=True)
    file.write_text(json.dumps(state))
    if tool == "codex":
        source = ("\\\\?\\" if os.name == "nt" else "") + str(state["source"])  # the form of a resolved path
        text = f'[marketplaces.mir-yoke]\nsource_type = "local"\nsource = {json.dumps(source)}\n' if state["source"] else ""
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
EXE = ".exe" if WINDOWS else ""
# On Windows the first `bash` is WSL. That of Git lies beside its `cmd/git.exe`.
BASH = str(Path(shutil.which("git")).parents[1] / "bin/bash.exe") if WINDOWS else "/bin/bash"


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

    def back(self, release: Path) -> subprocess.CompletedProcess[str]:
        """Shows what goes, takes the value and agrees to it."""
        shown = self.run(release, "back")
        assert shown.returncode == 3, shown.stderr
        return self.run(release, "back", "--agreed", shown.stdout.split()[-1])

    def refuse(self, *commands: str) -> None:
        """From now on the clients fail with these commands, or with none."""
        (self.home / "refuse").write_text("\n".join(commands))
        if not commands:
            (self.home / "refuse").unlink()

    def linked(self) -> bool:
        """Does a shell of this account find the console?"""
        if not WINDOWS:
            return (self.home / ".local/bin/mir").is_symlink()
        import winreg

        try:
            with winreg.OpenKey(winreg.HKEY_CURRENT_USER, r"Software\mir-yoke-trial") as key:
                return "mir-lifecycle-hooks" in winreg.QueryValueEx(key, "Path")[0]
        except FileNotFoundError:
            return False

    def files(self) -> dict[str, str]:
        found = {}
        for path in sorted(self.home.rglob("*")):
            name = path.relative_to(self.home).as_posix()
            if name.startswith("AppData/Local/Microsoft/Windows/PowerShell/"):
                continue  # what PowerShell keeps for its own next start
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
