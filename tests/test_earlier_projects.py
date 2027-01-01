"""Projects of earlier versions, while the account has this one already.

A person converts one project after the other, and works in all of them meanwhile. So in every state
that an earlier version left, each hook starts as both clients start it: nothing is refused, no job
runs twice, and what the project has of its own answers as it did before.
"""

from __future__ import annotations

import json
import re
import shlex
import subprocess
from pathlib import Path

import pytest
from support_earlier_install import (
    COMMIT,
    HOOKS,
    Earlier,
    archive,
    clean,
    commit,
    events,
    installed,
    kit,
    matching,
    refusals,
    start,
)
from support_install_account import BASH, WINDOWS, Person, forget_the_trial, publish

COPIES = {
    "0.8.0": "26cf2a482a407681bc0e81bd1c37356c501c5ab5",
    "0.10.8": "07e354dad3478a33ae245befd9e973f9cb47b0ac",
    "0.13.46": "3bfa152fb3d856c21c89eb1455d3efb5a671eea4",
    "0.15.0": COMMIT,
}
# What Git for Windows makes of a project at its defaults: every text has CR LF, if no rule of the
# project says otherwise.
CLONES = ("copy of 0.10.8", "starter of 0.13.46", "kit of 0.13.46", "kit of 0.15.0")
STATES = (
    *(f"copy of {version}" for version in COPIES),
    "starter of 0.13.46", "starter of 0.15.0", "kit of 0.13.46", "kit of 0.15.0",
    "central kit of 0.15.0", "enrolled",
    *(f"clone, {state}" for state in CLONES if WINDOWS),
)  # fmt: skip


def make(state: str, project: Path, earlier: Earlier) -> None:
    if state.startswith("clone, "):
        make(state.removeprefix("clone, "), project, earlier)
        git = ["git", "-C", project]
        subprocess.run([*git, "config", "core.autocrlf", "true"], check=True)
        subprocess.run([*git, "rm", "-rqf", "."], check=True)
        subprocess.run([*git, "reset", "-q", "--hard"], check=True)
        assert b"\r\n" in (project / "CLAUDE.md").read_bytes()
        return
    version = state.split()[-1]
    if state == "enrolled":  # as 0.15.0 leaves a copy of its own files that it manages
        archive(COMMIT, project)
        (project / ".mir/capability-lock.json").unlink()
        earlier.enroll(project)
    elif state.startswith("copy"):
        archive(COPIES[version], project)
    elif state.startswith("starter"):
        archive(COPIES[version], project, "starter", strip="starter/")
    else:
        project.mkdir()
        tree = project.parent / f"{project.name} source"
        kit(COPIES[version], project, tree, central=state.startswith("central"))
    commit(project)


def own_hooks(project: Path, tool: str) -> dict:
    path = project / (".claude/settings.json" if tool == "claude" else ".codex/hooks.json")
    return json.loads(path.read_text(encoding="utf-8")).get("hooks", {}) if path.is_file() else {}


def answers(project: Path, person: Person) -> list[tuple]:
    """What the hooks of the project itself say, without what differs from one time to the next.
    Codex on Windows hands them to the first `bash` on the PATH, which no installation changes."""
    found = []
    for tool in ("claude",) if WINDOWS else ("claude", "codex"):
        for event, subject, said in events(project):
            for hook in matching(own_hooks(project, tool), event, subject):
                said = said | {"hook_event_name": event}
                code, out, err = start(tool, hook, None, project, said, person)
                out, err = (re.sub(r"[0-9a-f]*\d[0-9a-f:.TZ+-]*", "#", text) for text in (out, err))
                found.append((tool, event, subject, hook["command"][-40:], code, out, err))
    clean(project)
    return found


def changed(project: Path) -> str:
    words = ["git", "-C", project, "status", "--short", "--ignored", "-uall"]
    return subprocess.check_output(words, text=True)


@pytest.fixture(scope="module")
def account(tmp_path_factory):
    """0.15.0 with one enrolled project, every state beside it, and then the replacement."""
    forget_the_trial()
    folder = tmp_path_factory.mktemp("account")
    release = publish(folder, "v9.0.0", more=HOOKS)
    person = Person(folder)
    earlier = Earlier(person, archive(COMMIT, folder / "tree"))
    projects = {state: folder / "Work" / state for state in STATES}
    for state, project in projects.items():
        project.parent.mkdir(exist_ok=True)
        make(state, project, earlier)
    before = {state: answers(project, person) for state, project in projects.items()}
    words = ("--from", release, "--replace")
    value = person.run(release, *words).stdout.split()[-1]
    done = person.run(release, *words, "--agreed", value)
    assert done.returncode == 0, done.stderr
    if not WINDOWS:  # a throwaway home gets no pointer there
        person.environment["MIR_CAPABILITY_HOME"] = str(person.programs.parents[3])
    yield person, projects, before
    forget_the_trial()


@pytest.mark.parametrize("state", STATES)
def test_the_hooks_of_the_account_leave_an_earlier_project_alone(account, state):
    person, projects, before = account
    project = projects[state]
    central = state.startswith("central")
    wrong, spoke = [], []
    for tool in ("claude", "codex"):
        plugin = installed(person, tool)
        hooks = json.loads((plugin / "hooks/hooks.json").read_text(encoding="utf-8"))["hooks"]
        for event, subject, said in events(project):
            said = said | {"hook_event_name": event}
            for hook in matching(hooks, event, subject):
                code, out, err = start(tool, hook, plugin, project, said, person)
                name = re.findall(r"/bin/([\w-]+)\"(?: plugin)?( [\w-]+)?", hook["command"])[-1]
                name = "".join(name)
                if code or err:
                    wrong.append((tool, event, subject, name, code, out, err))
                if out:
                    spoke.append((tool, event, subject, name))
    assert not wrong, wrong
    if central:  # its jobs come from the account since 0.15.0, and it registers none of its own
        assert not own_hooks(project, "claude") and not own_hooks(project, "codex")
        assert any("compact-resume" in name for *_, name in spoke), spoke
    else:
        start_only = {(event, name) for _, event, _, name in spoke}
        assert start_only == {("SessionStart", "runtime-continuity")}, spoke
        assert changed(project) == ""
    clean(project)
    assert answers(project, person) == before[state]


@pytest.mark.parametrize("state", STATES)
def test_a_session_that_stays_open_refuses_nothing_in_claude(account, state):
    """It has the hooks of 0.15.0, whose programs left with the package. Or it has loaded the new
    ones, without a start of the session."""
    person, projects, _ = account
    project, tree = projects[state], person.home.parent / "tree"
    said = (tree / "plugins/mir-lifecycle-hooks/hooks/hooks.json").read_text(encoding="utf-8")
    gone = person.home / ".claude/plugins/cache/mir-yoke/mir-lifecycle-hooks/0.15.0"
    assert not gone.exists()
    assert not refusals("claude", json.loads(said)["hooks"], gone, project, person)
    if not state.startswith("central"):  # that one has no receipt here before a session starts
        plugin = installed(person, "claude")
        new = json.loads((plugin / "hooks/hooks.json").read_text(encoding="utf-8"))["hooks"]
        assert not refusals("claude", new, plugin, project, person)


@pytest.mark.skipif(not WINDOWS, reason="the home as Windows names it")
def test_the_wrapper_asks_for_the_home_of_the_account(account):
    """Whatever USERPROFILE and HOME say. The pointer of a real installation lies there."""
    person, *_ = account
    words = [BASH, "-c", "command -p cygpath -w -F 40"]
    said = subprocess.check_output(words, env=person.environment, text=True)
    assert Path(said.strip()) == Path.home()


@pytest.mark.parametrize("state", STATES)
def test_the_console_says_how_an_earlier_project_goes_on(account, state):
    """And following its answer converts the project. A copy of the whole repository has generated
    files and references that only a person can sort out: there the guide names each of them."""
    person, projects, _ = account
    project = projects[state]

    def console(*words) -> str:
        program = person.programs / ("mir.exe" if WINDOWS else "mir")
        done = subprocess.run(
            [program, "init", *words], env=person.environment, capture_output=True,
            encoding="utf-8", check=False,
        )  # fmt: skip
        assert done.returncode == 0, done.stdout + done.stderr
        return done.stdout + done.stderr

    guide, plan = console("guide", project), console("plan", project)
    assert "Case 3 of 3" in guide and "\nNext\n" in guide, guide
    if "conversion: refused" in plan:
        assert re.match("(clone, )?copy|enrolled", state), plan
        # As a shell reads it: the path has quotes only where it needs them.
        commands = [shlex.split(line) for line in re.findall(r"^ *(mir init .*)$", guide, re.M)]
        assert ["mir", "init", "plan", str(project), "--renew"] in commands, guide
        if "--renew leaves these to you" in guide:
            assert "registration-generated:\n    - .codex/hooks.json" in guide, guide
            assert "reference:\n    - scripts/verify_project_agent_kit_evidence.py" in guide, guide
            (project / ".codex/hooks.json").write_text("{}\n")  # by its generator
            (project / "scripts/verify_project_agent_kit_evidence.py").unlink()
            commit(project)
        value = re.search(r"^renew-plan: (\w+)$", console("plan", project, "--renew"), re.M)
        assert value, console("plan", project, "--renew")
        console("apply", project, "--renew", "--renew-plan", value[1])
    elif "conversion: convertible" in plan:
        console("apply", project)
    assert "conversion: converted" in console("plan", project)
    commit(project)
    for tool in ("claude", "codex"):
        plugin = installed(person, tool)
        hooks = json.loads((plugin / "hooks/hooks.json").read_text(encoding="utf-8"))["hooks"]
        for event, subject, said in events(project):
            said = said | {"hook_event_name": event}
            for hook in matching(hooks, event, subject) + matching(
                own_hooks(project, tool), event, subject
            ):
                code, _, err = start(tool, hook, plugin, project, said, person)
                assert code == 0, (tool, event, subject, hook["command"], err)
    wrapper = project / "scripts/mir.sh"
    if wrapper.is_file():
        if WINDOWS:  # it asks Windows itself for the home, which is never the throwaway one
            asks = "command -p cygpath -u -F 40\n"
            text = wrapper.read_bytes().decode()
            assert text.count(asks) == 1 and "\r" not in text
            text = text.replace(asks, 'command -p cygpath -u "$USERPROFILE"\n')
            wrapper.write_bytes(text.encode())
        said = subprocess.run(
            [BASH, wrapper, "--help"], env=person.environment, capture_output=True, text=True,
        )  # fmt: skip
        assert "usage: mir" in said.stdout, said
    clean(project)
