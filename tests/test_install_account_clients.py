"""The replacement of 0.15.0 with the real Claude Code and the real Codex, without any sign-in.

Runs only where MIR_REAL_CLIENTS names the folder in which npm put both, in throwaway homes: the job
"the real clients" of .github/workflows/windows.yml. It prints the answers of the clients, by which
the stand-ins of the other tests are corrected. One run shall tell as much as it can: what is wrong
without being in the way of the next step is collected and told at the end.
"""

from __future__ import annotations

import contextlib
import json
import os
import shutil
import stat
import subprocess
from pathlib import Path

import pytest
from support_earlier_install import (
    COMMIT,
    HOOKS,
    PACKAGES,
    STALE,
    Earlier,
    archive,
    bounded,
    commit,
    installed,
    pointer,
    refusals,
    registered,
    replace,
    short,
)
from support_install_account import BASH, WINDOWS, Person, forget_the_trial, publish

CLIENTS = os.environ.get("MIR_REAL_CLIENTS")
if not CLIENTS:
    pytest.skip("needs both real clients: MIR_REAL_CLIENTS", allow_module_level=True)

EXE = ".exe" if WINDOWS else ""
# What every process of Windows has, beside the few variables that the other tests keep.
USUAL = (
    "ALLUSERSPROFILE", "CommonProgramFiles", "CommonProgramFiles(x86)", "CommonProgramW6432",
    "COMPUTERNAME", "NUMBER_OF_PROCESSORS", "OS", "PROCESSOR_ARCHITECTURE", "PROCESSOR_IDENTIFIER",
    "ProgramData", "ProgramFiles(x86)", "ProgramW6432", "PUBLIC", "USERDOMAIN", "windir",
)  # fmt: skip


class Real(Person):
    """The stand-ins leave the PATH; what npm installed takes their place."""

    def __init__(self, folder: Path):
        super().__init__(folder)
        self.stand_ins = folder / "stand-ins"
        self.stand_ins.mkdir()
        for name in list(self.tools.iterdir()):
            name.rename(self.stand_ins / name.name)
        self.without = self.environment["PATH"]
        node = Path(shutil.which("node")).parent
        path = os.pathsep.join((CLIENTS, str(node)))
        self.environment["PATH"] = os.pathsep.join((str(self.tools), path, self.without))
        self.environment |= {
            "DISABLE_AUTOUPDATER": "1", "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1",
        }  # fmt: skip
        del self.environment["HTTPS_PROXY"]  # 0.15.0 fetches its published programs
        self.codex = self.home / ".codex"
        if WINDOWS:
            del self.environment["HOME"]
            for name, place in (("LOCALAPPDATA", "Local"), ("APPDATA", "Roaming")):
                self.environment[name] = str(self.home / "AppData" / place)
                Path(self.environment[name]).mkdir(parents=True)
            self.environment |= {name: os.environ[name] for name in USUAL if name in os.environ}
            self.environment["HOMEDRIVE"] = self.home.drive
            self.environment["HOMEPATH"] = str(self.home)[len(self.home.drive) :]
            # Claude Code takes USERPROFILE. Codex asks Windows (FOLDERID_Profile), which answers
            # with the profile of the account: without this variable it leaves the throwaway home.
            self.codex.mkdir()
            self.environment["CODEX_HOME"] = str(self.codex)

    def run(self, release: Path, *words) -> subprocess.CompletedProcess[str]:
        """The installer knows by itself where the Codex of a trial belongs."""
        environment = {
            name: text for name, text in self.environment.items() if name != "CODEX_HOME"
        }
        return bounded(self.command(release, *words), limit=900, env=environment)

    def ask(self, *words, cwd: Path | None = None, must: bool = True) -> str:
        program = shutil.which(words[0], path=self.environment["PATH"])
        done = bounded([program, *words[1:]], env=self.environment, cwd=cwd or self.home)
        print("$", *words, "->", done.returncode, short(done.stdout), done.stderr)
        assert done.returncode == 0 or not must, (words, done.stdout, done.stderr)
        return done.stdout

    def codex_refuses(self, *words: str) -> None:
        """A disk that is full for one command."""
        real = shutil.which("codex", path=CLIENTS)  # on Windows `codex.cmd`, beside one for a shell
        text = " ".join(words)
        shell = f'#!/bin/sh\ncase "$*" in *"{text}"*) echo "No space left" >&2; exit 1 ;; esac\n'
        shell += f'exec "{Path(real).with_suffix("").as_posix()}" "$@"\n'
        (self.tools / "codex").write_text(shell, newline="\n")
        (self.tools / "codex").chmod(0o755)
        if WINDOWS:
            script = f'@echo off\necho %* | findstr /c:"{text}" >nul && exit /b 1\n"{real}" %*\n'
            (self.tools / "codex.cmd").write_text(script)

    def tell(self) -> None:
        """What both clients list, and the files in which they keep it."""
        print("== what the clients have now")
        for name in ("claude", "codex"):
            self.ask(name, "plugin", "marketplace", "list", "--json", must=False)
            self.ask(name, "plugin", "list", "--json", must=False)
        for name in (
            ".codex/config.toml", ".claude/settings.json", ".claude/plugins/installed_plugins.json",
            ".claude/plugins/known_marketplaces.json",
        ):  # fmt: skip
            file = self.home / name
            text = file.read_text(encoding="utf-8") if file.is_file() else "is not there"
            print(f"== {name}\n{text}")
        places = [self.home, self.home / ".claude", self.codex, self.home.parent / "other"]
        for place in places:
            print(place, sorted(one.name for one in place.iterdir()) if place.is_dir() else "none")


def of_the_account() -> dict[str, object]:
    """The clients of the account that runs this have to stay as they are; only the time is read."""
    home = Path(os.environ["USERPROFILE" if WINDOWS else "HOME"])
    lists = (".claude/plugins/installed_plugins.json", ".claude/plugins/known_marketplaces.json")
    files = {name: home / name for name in (".codex/config.toml", *lists)}
    return {name: file.is_file() and file.stat().st_mtime for name, file in files.items()}


class Wrong(list):
    """What is wrong but stops nothing. It is said at once, because a later stop would hide it."""

    def append(self, one: object) -> None:
        print("== WRONG:", one)
        super().append(one)


def remove(folder: Path) -> None:
    """Also the files that Windows keeps because they are marked as read-only."""

    def again(call, path, _):
        os.chmod(path, stat.S_IRWXU)
        call(path)

    shutil.rmtree(folder, onexc=again)


@contextlib.contextmanager
def telling(person: Real, release: Path | None = None):
    """After a failure: what the clients have, and a way back, so that the next test can begin."""
    try:
        yield
    except BaseException:
        for name in list(person.tools.iterdir()):  # what stands there for a disk that is full
            name.unlink()
        person.tell()
        if release and person.programs.exists():
            shown = person.run(release, "back")
            words = ("back", "--agreed", (shown.stdout.split() or ["none"])[-1])
            gone = person.run(release, *words)
            print("the way back:", gone.returncode, gone.stdout[-500:], gone.stderr)
        raise


def enrolled(folder: Path, tree: Path, *, stand_ins: bool) -> tuple[Real, Earlier]:
    """Two projects with the manager of 0.15.0. Where it cannot work with these clients, it makes
    its folder with the stand-ins, and the clients get the packages out of it by their own commands:
    an account that was made with older clients."""
    folder.mkdir()
    person = Real(folder)
    # Newer builds of the published programs; the code is the one of the commit.
    earlier = Earlier(person, tree, programs="network")
    real = earlier.environment
    if stand_ins:
        path = os.pathsep.join((str(person.stand_ins), person.without))
        earlier.environment = real | {"PATH": path}
    with telling(person):
        for name in ("One Project", "two"):
            earlier.enroll(person.home / "Work" / name)
            print(earlier.trace())
        earlier.environment = real
        if stand_ins:
            for place in (person.home / ".claude/plugins", person.codex):
                remove(place)
            person.codex.mkdir()
            active = str(earlier.home / "active")
            for tool, add, more in (
                ("claude", "install", ("--scope", "user")), ("codex", "add", ("--json",)),
            ):  # fmt: skip
                person.ask(tool, "plugin", "marketplace", "add", active, *more)
                for name in PACKAGES:
                    person.ask(tool, "plugin", add, f"{name}@mir-yoke", *more)
    return person, earlier


@pytest.fixture(scope="module")
def account(tmp_path_factory):
    forget_the_trial()
    folder = tmp_path_factory.mktemp("real")
    before = of_the_account()
    tree = archive(COMMIT, folder / "tree")
    release = publish(folder, "v9.0.0", more=HOOKS)
    wrong = Wrong()
    (folder / "first").mkdir()
    asks = Real(folder / "first")
    with telling(asks):
        for name in ("claude", "codex"):
            print(name, "is", shutil.which(name, path=asks.environment["PATH"]))
            asks.ask(name, "--version")
            asks.ask(name, "plugin", "--help", must=False)
        # The installer runs in a Bash, where npm has another file for each client.
        words = "command -v claude codex node; claude --version; codex --version"
        shell = bounded([BASH, "-c", words], env=asks.environment, cwd=asks.home)
        print("in Bash:", shell.returncode, shell.stdout, shell.stderr)
    try:
        assert not os.environ.get("MIR_REAL_STAND_INS"), "MIR_REAL_STAND_INS asks for it"
        person, earlier = enrolled(folder / "a", tree, stand_ins=False)
        print("== THE SETUP: the manager of 0.15.0 registered its packages with these clients")
    except Exception as error:  # whatever it is, the replacement is tried
        print(f"== the manager of 0.15.0 did not register its packages: {error}")
        person, earlier = enrolled(folder / "b", tree, stand_ins=True)
        print("== THE SETUP: its folder was made with stand-ins, then the clients got the packages")
    with telling(person):
        one, two = person.home / "Work/One Project", person.home / "Work/two"
        earlier.leave_behind()
        commit(one)
        converted = archive(COMMIT, person.home / "Work/converted", "starter", strip="starter/")
        commit(converted)
        old = installed(person, "claude") / f"bin/mir-init{EXE}"
        environment = person.environment | {"MIR_CAPABILITY_HOME": str(earlier.home)}
        done = bounded([old, "apply", converted], env=environment)
        if "receipt: issued" not in done.stdout:
            wrong.append(("the mir-init of 0.15.0 converted no project", done))
        commit(converted)
        longest = max(map(str, person.home.rglob("*")), key=len)
        print("the longest path has", len(longest), "signs:", longest)
    yield person, earlier, release, one, two, converted, wrong
    forget_the_trial()
    now = of_the_account()
    print("the clients of the account itself: before", before, "- after", now)
    assert now == before


def said(person: Person) -> dict:
    """Without the times, and without what belongs to another marketplace."""
    found = registered(person)
    print("\n".join(f"{key}: {short(json.dumps(rows))}" for key, rows in found.items()))
    for key, rows in found.items():
        if isinstance(rows, dict):
            rows = rows.get("installed", rows.get("marketplaces"))
        found[key] = sorted(
            (
                {name: row[name] for name in row if name not in ("installedAt", "lastUpdated")}
                for row in rows
                if "mir-yoke" in json.dumps([row.get(name) for name in ("id", "pluginId", "name")])
            ),
            key=json.dumps,
        )
    return found


def kept(person: Person, earlier: Earlier) -> dict[str, str]:
    """The folder of the earlier manager and every project."""
    ours = (f"{earlier.home.relative_to(person.home).as_posix()}/", "Work/")
    files = person.files()
    return {name: files[name] for name in files if name.startswith(ours) and "/.git/" not in name}


def test_the_real_clients_take_the_new_packages_and_give_the_earlier_ones_back(account):
    person, _, release, *_ = account
    with telling(person, release):
        there_and_back(*account)


def there_and_back(person, earlier, release, one, two, converted, wrong):
    def same(when: str) -> None:
        for what, now, was in (("the lists", said(person), before),
                               ("the files", kept(person, earlier), files)):  # fmt: skip
            names = [name for name in was | now if was.get(name) != now.get(name)]
            if names:
                told = [(name, was.get(name), now.get(name)) for name in names[:20]]
                wrong.append((f"{when}: {what} differ", len(names), told))

    for name, scope in (("mir-core", "project"), ("mir-code", "local")):
        words = ("claude", "plugin", "install", f"{name}@mir-yoke", "--scope", scope)
        person.ask(*words, cwd=two, must=False)
    person.ask("claude", "plugin", "disable", "mir-mcp@mir-yoke", "--scope", "user", must=False)
    own = {path.name: path.read_text("utf-8") for path in (two / ".claude").glob("*.json")}
    print("the settings of the project:", own)
    before, files = said(person), kept(person, earlier)
    assert [row["name"] for row in before["claude markets"]] == ["mir-yoke"]
    scoped = [row for row in before["claude packages"] if row.get("scope") != "user"]
    assert len(before["claude packages"]) == len(PACKAGES) + len(scoped), before["claude packages"]
    assert len(before["codex packages"]) == len(PACKAGES), before["codex packages"]
    if sorted(row["scope"] for row in scoped) != ["local", "project"]:
        wrong.append(("this Claude Code does not list both packages of one project", scoped))
    if [row["id"] for row in before["claude packages"] if not row["enabled"]] == []:
        wrong.append(("this Claude Code does not list a package as switched off", own))
    assert any(STALE in name for name in files)
    hooks = json.loads(
        (earlier.tree / "plugins/mir-lifecycle-hooks/hooks/hooks.json").read_text(encoding="utf-8")
    )["hooks"]
    old = installed(person, "claude")

    refused = person.run(release, "--from", release)
    assert refused.returncode == 1 and "--replace" in refused.stderr, refused
    shown = person.run(release, "--from", release, "--replace")
    print(shown.stdout, shown.stderr)
    assert shown.returncode == 3 and "mir-core 0.15.0" in shown.stdout
    if str(one).lower() not in shown.stdout.lower():
        wrong.append(("the plan does not name the project", str(one)))

    # A failure in the middle: both clients have the earlier packages again.
    person.codex_refuses("plugin add mir-content")
    failed = replace(person, release)
    for name in list(person.tools.iterdir()):
        name.unlink()
    print(failed.stdout[-500:], failed.stderr)
    if failed.returncode != 1 or "is in force again" not in failed.stderr:
        wrong.append(("a failure in the middle", failed))
    same("after a failure in the middle")
    if pointer(person).exists():
        wrong.append(("after a failure in the middle there is a pointer", pointer(person)))

    done = replace(person, release)
    print(done.stdout[-500:], done.stderr)
    assert done.returncode == 0, done
    now, there = said(person), kept(person, earlier)
    for tool in ("claude", "codex"):
        rows = [row for row in now[f"{tool} packages"] if row.get("scope") in (None, "user")]
        if len(rows) != 5 or "0.15.0" in json.dumps(rows):
            wrong.append((f"the new packages of {tool}", rows))
    lost = [name for name in files if there.get(name) != files[name]]
    if lost:  # above all: nothing in the earlier folder is gone
        wrong.append(("the replacement changed files of before", len(lost), lost[:20]))

    sync = ("sync", "--profile", "code_app", "--mcp", "--apply", "--project-root", one)
    stays = earlier.run(*sync)
    print("the manager of before:", stays.returncode, stays.stderr, earlier.trace())
    if stays.returncode == 0 or said(person) != now or kept(person, earlier) != there:
        wrong.append(("the manager of before did something", stays))
    if not WINDOWS:
        person.environment["MIR_CAPABILITY_HOME"] = str(person.programs.parents[3])
    print("the packages of before are still in the cache of Claude Code:", old.exists())
    for project in (converted, one):  # the receipt is still the one of 0.15.0
        found = refusals("claude", hooks, old, project, person)  # a session that stayed open
        for tool in ("claude", "codex"):
            plugin = installed(person, tool)
            new = json.loads((plugin / "hooks/hooks.json").read_text(encoding="utf-8"))["hooks"]
            found += refusals(tool, new, plugin, project, person)
        for refusal in found:
            wrong.append(refusal)
    person.environment.pop("MIR_CAPABILITY_HOME", None)

    # What a person writes into a project since then is theirs.
    for path in (two / ".claude").glob("*.json"):
        data = json.loads(path.read_text("utf-8")) | {"permissions": {"deny": ["Bash(rm *)"]}}
        path.write_text(json.dumps(data, indent=3), "utf-8")
    files |= {name: text for name, text in kept(person, earlier).items() if "two/.claude/" in name}
    gone = person.back(release)
    print(gone.stdout[-500:], gone.stderr)
    assert gone.returncode == 0, gone
    same("after the way back")
    if pointer(person).exists():
        wrong.append(("after the way back there is a pointer", pointer(person)))
    checked = earlier.run("status", "--project-root", one)
    if checked.returncode or json.loads(checked.stdout)["active_integrity"] is not True:
        wrong.append(("the manager of before after the way back", checked, earlier.trace()))
    assert not wrong, "\n\n".join(map(str, wrong))


def test_a_checkout_as_the_marketplace(account, tmp_path):
    person, _, release, *_ = account
    # The managed one goes first, as a person would take it out.
    checkout = archive(COMMIT, tmp_path / "check out")
    with telling(person, release):
        for tool, gone, new in (("claude", "uninstall", "install"), ("codex", "remove", "add")):
            for name in PACKAGES:
                person.ask(tool, "plugin", gone, f"{name}@mir-yoke", must=False)
            person.ask(tool, "plugin", "marketplace", "remove", "mir-yoke", must=False)
            person.ask(tool, "plugin", "marketplace", "add", str(checkout))
            person.ask(tool, "plugin", new, "mir-core@mir-yoke")
        before = said(person)
        done = replace(person, release)
        assert done.returncode == 0, done
        gone = person.back(release)
        assert gone.returncode == 0, gone
        assert said(person) == before
