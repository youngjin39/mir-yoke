"""The replacement of 0.15.0 with the real Claude Code and the real Codex, without any sign-in.

Runs only where MIR_REAL_CLIENTS names the folder in which npm put both, in throwaway homes: the job
"an earlier installation" of .github/workflows/windows.yml. It prints the answers of the clients, by
which the stand-ins of the other tests are corrected.
"""

from __future__ import annotations

import json
import os
import shutil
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
    commit,
    installed,
    pointer,
    refusals,
    registered,
    replace,
)
from support_install_account import WINDOWS, Person, forget_the_trial, publish

CLIENTS = os.environ.get("MIR_REAL_CLIENTS")
if not CLIENTS:
    pytest.skip("needs both real clients: MIR_REAL_CLIENTS", allow_module_level=True)

EXE = ".exe" if WINDOWS else ""


class Real(Person):
    """The stand-ins go; what npm installed takes their place on the PATH."""

    def __init__(self, folder: Path):
        super().__init__(folder)
        for name in list(self.tools.iterdir()):
            name.unlink()
        node = Path(shutil.which("node")).parent
        path = os.pathsep.join((CLIENTS, str(node)))
        self.environment["PATH"] = os.pathsep.join(
            (str(self.tools), path, self.environment["PATH"])
        )
        self.environment |= {
            "DISABLE_AUTOUPDATER": "1", "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1",
        }  # fmt: skip
        del self.environment["HTTPS_PROXY"]  # 0.15.0 fetches its published programs
        if WINDOWS:
            for name, place in (("LOCALAPPDATA", "Local"), ("APPDATA", "Roaming")):
                self.environment[name] = str(self.home / "AppData" / place)
                Path(self.environment[name]).mkdir(parents=True)

    def ask(self, *words, cwd: Path | None = None) -> str:
        program = shutil.which(words[0], path=self.environment["PATH"])
        done = subprocess.run(
            [program, *words[1:]], env=self.environment, cwd=cwd or self.home,
            capture_output=True, encoding="utf-8", check=False,
        )  # fmt: skip
        print("$", *words, "->", done.returncode, done.stdout, done.stderr)
        assert done.returncode == 0, (words, done.stdout, done.stderr)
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


@pytest.fixture(scope="module")
def account(tmp_path_factory):
    forget_the_trial()
    folder = tmp_path_factory.mktemp("real")
    person = Real(folder)
    # Newer builds of the published programs; the code is the one of the commit.
    earlier = Earlier(person, archive(COMMIT, folder / "tree"), programs="network")
    release = publish(folder, "v9.0.0", more=HOOKS)
    print(person.ask("claude", "--version"), person.ask("codex", "--version"))
    one, two = person.home / "Work/One Project", person.home / "Work/two"
    earlier.enroll(one)
    earlier.enroll(two)
    earlier.leave_behind()
    commit(one)
    converted = archive(COMMIT, person.home / "Work/converted", "starter", strip="starter/")
    commit(converted)
    old = installed(person, "claude") / f"bin/mir-init{EXE}"
    environment = person.environment | {"MIR_CAPABILITY_HOME": str(earlier.home)}
    done = subprocess.run(
        [old, "apply", converted], env=environment, capture_output=True, text=True, check=False,
    )  # fmt: skip
    assert "receipt: issued" in done.stdout, done
    commit(converted)
    yield person, earlier, release, one, two, converted
    forget_the_trial()


def said(person: Person) -> dict:
    """Without the times, and without what belongs to another marketplace."""
    found = registered(person)
    print(json.dumps(found, indent=1))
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
    person, earlier, release, one, two, converted = account
    person.ask("claude", "plugin", "install", "mir-core@mir-yoke", "--scope", "project", cwd=two)
    before, files = said(person), kept(person, earlier)
    assert [row["name"] for row in before["claude markets"]] == ["mir-yoke"]
    scoped = [row for row in before["claude packages"] if row.get("scope") == "project"]
    assert len(before["claude packages"]) == len(PACKAGES) + len(scoped), before["claude packages"]
    assert len(before["codex packages"]) == len(PACKAGES), before["codex packages"]
    assert any(STALE in name for name in files)
    hooks = json.loads(
        (earlier.tree / "plugins/mir-lifecycle-hooks/hooks/hooks.json").read_text(encoding="utf-8")
    )["hooks"]
    old = installed(person, "claude")

    refused = person.run(release, "--from", release)
    assert refused.returncode == 1 and "--replace" in refused.stderr
    shown = person.run(release, "--from", release, "--replace")
    print(shown.stdout, shown.stderr)
    assert shown.returncode == 3 and "mir-core 0.15.0" in shown.stdout
    assert str(one).lower() in shown.stdout.lower()

    # A failure in the middle: both clients have the earlier packages again.
    person.codex_refuses("plugin add mir-content")
    failed = replace(person, release)
    for name in list(person.tools.iterdir()):
        name.unlink()
    print(failed.stdout[-500:], failed.stderr)
    assert failed.returncode == 1 and "is in force again" in failed.stderr
    assert said(person) == before and kept(person, earlier) == files
    assert not pointer(person).exists()

    done = replace(person, release)
    print(done.stdout[-500:], done.stderr)
    assert done.returncode == 0
    now = said(person)
    for tool in ("claude", "codex"):
        rows = [row for row in now[f"{tool} packages"] if row.get("scope") != "project"]
        assert len(rows) == 5 and "0.15.0" not in json.dumps(rows), rows
    assert kept(person, earlier) == files  # above all: nothing in the earlier folder is gone

    # What goes wrong from here on is told after the way back, so that one run shows both.
    wrong = []
    sync = ("sync", "--profile", "code_app", "--mcp", "--apply", "--project-root", one)
    stays = earlier.run(*sync)
    print("the manager of before:", stays.returncode, stays.stderr)
    if stays.returncode == 0 or said(person) != now or kept(person, earlier) != files:
        wrong.append(("the manager of before did something", stays))
    if not WINDOWS:
        person.environment["MIR_CAPABILITY_HOME"] = str(person.programs.parents[3])
    print("the packages of before are still in the cache of Claude Code:", old.exists())
    for project in (converted, one):  # the receipt is still the one of 0.15.0
        wrong += refusals("claude", hooks, old, project, person)  # a session that stayed open
        for tool in ("claude", "codex"):
            plugin = installed(person, tool)
            new = json.loads((plugin / "hooks/hooks.json").read_text(encoding="utf-8"))["hooks"]
            wrong += refusals(tool, new, plugin, project, person)
    person.environment.pop("MIR_CAPABILITY_HOME", None)

    gone = person.back(release)
    print(gone.stdout[-500:], gone.stderr)
    assert gone.returncode == 0
    assert said(person) == before and kept(person, earlier) == files
    assert not pointer(person).exists()
    checked = earlier.mir("status", "--project-root", one)
    assert checked["active_integrity"] is True, checked
    assert not wrong, wrong
    assert len(scoped) == 1, "this Claude Code does not list a package of one project"


def test_a_checkout_as_the_marketplace(account, tmp_path):
    person, _, release, *_ = account
    # The managed one goes first, as a person would take it out.
    checkout = archive(COMMIT, tmp_path / "check out")
    for tool, gone, new in (("claude", "uninstall", "install"), ("codex", "remove", "add")):
        for name in PACKAGES:
            person.ask(tool, "plugin", gone, f"{name}@mir-yoke")
        person.ask(tool, "plugin", "marketplace", "remove", "mir-yoke")
        person.ask(tool, "plugin", "marketplace", "add", str(checkout))
        person.ask(tool, "plugin", new, "mir-core@mir-yoke")
    before = said(person)
    assert replace(person, release).returncode == 0
    gone = person.back(release)
    assert gone.returncode == 0, gone.stderr
    assert said(person) == before
