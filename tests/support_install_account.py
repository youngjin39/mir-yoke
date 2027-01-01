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
tool, args = sys.argv[1], sys.argv[2:]
home = Path(os.environ["USERPROFILE" if os.name == "nt" else "HOME"])
named = os.environ.get({"claude": "CLAUDE_CONFIG_DIR", "codex": "CODEX_HOME"}[tool])
own = Path(named) if named else home / ("." + tool)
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
def plain(path):
    return str(path).removeprefix("\\\\?\\")
def save():
    file.parent.mkdir(parents=True, exist_ok=True)
    file.write_text(json.dumps(state))
    if tool == "codex":
        source = ("\\\\?\\" if os.name == "nt" else "") + str(state["source"])  # the form of a resolved path
        text = f'[marketplaces.mir-yoke]\nsource_type = "local"\nsource = {json.dumps(source)}\n' if state["source"] else ""
        text += "".join(f'[plugins."{name}@mir-yoke"]\nenabled = true\n' for name in state["plugins"])
        (own / "config.toml").write_text(text)
def place():
    source = Path(state["source"], "plugins", name)
    version = json.loads((source / f".{tool}-plugin/plugin.json").read_text(encoding="utf-8"))["version"]
    cache = own / "plugins/cache/mir-yoke" / name / version
    shutil.rmtree(cache, ignore_errors=True)
    shutil.copytree(source, cache)
    return {"version": version, "installPath": str(cache)}
def settings(folder, scope, change):  # what a project has in its own file
    path = Path(folder) / (".claude/settings.local.json" if scope == "local" else ".claude/settings.json")
    data = json.loads(path.read_text()) if path.is_file() else {}
    change(data.setdefault("enabledPlugins", {}))
    path.parent.mkdir(exist_ok=True)
    path.write_text(json.dumps(data, indent=2))
name = args[2].split("@")[0]
scope = args[args.index("--scope") + 1] if "--scope" in args else "user"
project = scope in ("project", "local")
mine = [row for row in state.get("projects", []) if (row["name"], row["projectPath"], row["scope"]) == (name, str(Path.cwd()), scope)]
if args[1:3] == ["marketplace", "add"]:
    new = str(Path(plain(args[3])))
    if state["source"] not in (None, new):
        sys.exit("marketplace 'mir-yoke' is already added from a different source; remove it before adding this source")
    if not Path(new, ".claude-plugin/marketplace.json").is_file():
        sys.exit("no marketplace there")
    state["source"] = new
elif args[1:3] == ["marketplace", "remove"]:
    if not state["source"]:
        sys.exit("marketplace `mir-yoke` is not configured or installed")
    for row in state.get("projects", []):  # the worst that a client could do
        if Path(row["projectPath"]).is_dir():
            settings(row["projectPath"], row["scope"], lambda on: on.pop(f"{row['name']}@mir-yoke", None))
    state = {"source": None, "plugins": {}}
elif args[1:3] == ["marketplace", "list"]:
    source = state["source"] and ("\\\\?\\" if tool == "codex" and os.name == "nt" else "") + state["source"]
    if tool == "claude":
        rows = [{"name": "mir-yoke", "source": "directory", "path": source, "installLocation": source}] if source else []
        print(json.dumps(rows))
    else:
        row = {"name": "mir-yoke", "root": source, "marketplaceSource": {"sourceType": "local", "source": source}}
        print(json.dumps({"marketplaces": [row] if source else []}))
    sys.exit()
elif args[1] in ("install", "add") and project:
    row = {"name": name, "projectPath": str(Path.cwd()), "scope": scope, **place()}
    state["projects"] = [other for other in state.get("projects", []) if other not in mine] + [row]
    settings(Path.cwd(), scope, lambda on: on.update({f"{name}@mir-yoke": True}))
elif args[1] in ("install", "add"):
    state["plugins"][name] = place()
elif args[1:2] + [tool] == ["disable", "claude"]:
    state["plugins"][name]["enabled"] = False
elif args[1] == "update" and project:
    if not mine:
        sys.exit("not installed at scope project")
    mine[0].update(place())
elif args[1] in ("uninstall", "remove"):
    if name not in state["plugins"]:
        sys.exit("not installed")
    shutil.rmtree(state["plugins"].pop(name)["installPath"], ignore_errors=True)
else:
    # Signed in, the real one asks the network here and can wait for ever. 0.15.0 and a person do it.
    if tool == "codex" and "--marketplace" not in args and "MIR_TEST_ASKS_ALL" not in os.environ:
        sys.exit("the whole remote catalogue was asked for")
    if tool == "codex" and "--marketplace" in args and not state["source"]:
        sys.exit("marketplace `mir-yoke` is not configured or installed")
    rows = [{"id": f"{name}@mir-yoke", "enabled": True, "scope": "user", **row} for name, row in state["plugins"].items()]
    rows += [{"enabled": True, **row, "id": f"{row['name']}@mir-yoke"} for row in state.get("projects", [])]
    print(json.dumps(rows if tool == "claude" else {"installed": rows}))
    leaves = home / "leaves"
    if tool == "claude" or not leaves.is_file():
        sys.exit()
    state["plugins"].pop(leaves.read_text())  # somebody removes it right after this answer
    leaves.unlink()
    save()
    sys.exit()
save()
print("{}")
"""  # noqa: E501

WINDOWS = sys.platform == "win32"
EXE = ".exe" if WINDOWS else ""


def git_bash() -> str:
    """On Windows the first `bash` is WSL. That of Git lies above its `cmd/git.exe`, and above the
    `ucrt64/bin/git.exe` or `mingw64/bin/git.exe` that a shell of Git finds first."""
    git = Path(shutil.which("git"))
    found = [folder / "bin/bash.exe" for folder in git.parents]
    return next(str(bash) for bash in found if bash.is_file())


BASH = git_bash() if WINDOWS else "/bin/bash"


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
