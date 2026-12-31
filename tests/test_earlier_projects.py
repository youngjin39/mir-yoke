"""Projects of earlier versions, while the account has this one already.

A person converts one project after the other, and works in all of them meanwhile. So in every state
that an earlier version left, each hook starts as both clients start it: nothing is refused, no job
runs twice, and what the project has of its own answers as it did before.
"""

from __future__ import annotations

import json
import os
import re
import subprocess
from pathlib import Path

import pytest
from support_earlier_install import COMMIT, Earlier, archive, client, commit, kit
from support_install_account import BASH, WINDOWS, Person, forget_the_trial, publish

HOOKS = ("project-hooks", "handoff-packet", "guard-launcher", "runtime-continuity")
COPIES = {"0.8.0": "26cf2a4", "0.10.8": "v0.10.8", "0.13.46": "v0.13.46", "0.15.0": COMMIT}
STATES = (
    *(f"copy of {version}" for version in COPIES),
    "starter of 0.13.46", "starter of 0.15.0", "kit of 0.13.46", "kit of 0.15.0",
    "central kit of 0.15.0", "enrolled",
)  # fmt: skip


def make(state: str, project: Path, earlier: Earlier) -> None:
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


def events(project: Path) -> list[tuple[str, str, dict]]:
    """Name, what a matcher is compared with, and what the client says beside it."""
    page = str(project / "HARNESS.md")
    edit = {"file_path": page, "old_string": "#", "new_string": "##"}
    call = lambda tool, words: {"tool_name": tool, "tool_input": words}  # noqa: E731
    return [
        ("SessionStart", "startup", {"source": "startup"}),
        ("SessionStart", "compact", {"source": "compact"}),
        ("UserPromptSubmit", "", {"prompt": "Please look at the readme."}),
        ("PreToolUse", "Bash", call("Bash", {"command": "git status --short"})),
        ("PreToolUse", "Write", call("Write", {"file_path": f"{page}.txt", "content": "a\n"})),
        ("PreToolUse", "Edit", call("Edit", edit)),
        ("PostToolUse", "Edit", call("Edit", edit) | {"tool_response": {}}),
        ("Stop", "", {"stop_hook_active": False}),
        ("PreCompact", "auto", {"trigger": "auto", "custom_instructions": ""}),
        ("PostCompact", "auto", {"trigger": "auto", "compact_summary": "x"}),
        ("StopFailure", "", {"error": "rate_limit"}),
        ("SessionEnd", "", {"reason": "exit"}),
    ]


def start(tool: str, hook: dict, plugin: Path | None, project: Path, said: dict, person: Person):
    """Codex on Windows starts `commandWindows` with cmd, everything else is Bash."""
    environment = dict(person.environment)
    if tool == "claude":
        environment["CLAUDE_PROJECT_DIR"] = str(project)
    if plugin:
        environment["CLAUDE_PLUGIN_ROOT"] = str(plugin)
        if WINDOWS and tool == "claude":
            environment["CLAUDE_PLUGIN_ROOT"] = plugin.as_posix()
    command: str | list = [BASH, "-c", hook["command"]]
    if WINDOWS and tool == "codex":
        text = hook.get("commandWindows", hook["command"])
        text = text.replace("${CLAUDE_PLUGIN_ROOT}", str(plugin))
        command = f'"{os.environ["ComSpec"]}" /C "{text}"'
    said = {"session_id": "s-1", "cwd": str(project), "transcript_path": None} | said
    done = subprocess.run(
        command, input=json.dumps(said).encode(), cwd=project, env=environment,
        capture_output=True, timeout=120, check=False,
    )  # fmt: skip
    text = lambda out: out.decode("utf-8", "replace").replace("\r\n", "\n")  # noqa: E731
    return done.returncode, text(done.stdout), text(done.stderr)


def matching(hooks: dict, event: str, subject: str) -> list[dict]:
    groups = hooks.get(event, [])
    groups = [one for one in groups if not subject or re.search(one.get("matcher") or "", subject)]
    return [hook for group in groups for hook in group["hooks"]]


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


def clean(project: Path) -> None:
    for words in (["checkout", "-q", "--", "."], ["clean", "-fdxq"]):
        subprocess.run(["git", "-C", project, *words], check=True, capture_output=True)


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


def installed(person: Person, tool: str) -> Path:
    rows = client(person, tool, "plugin", "list")
    rows = rows if tool == "claude" else rows["installed"]
    return next(Path(row["installPath"]) for row in rows if "hooks" in row["id"])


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
        assert state.startswith(("copy", "enrolled")) and f"plan '{project}' --renew" in guide, plan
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
        said = subprocess.run(
            [BASH, wrapper, "--help"], env=person.environment, capture_output=True, text=True,
        )  # fmt: skip
        assert "usage: mir" in said.stdout, said
    clean(project)
