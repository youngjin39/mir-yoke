"""An account with Mir Yoke 0.15.0, made by the code of that commit.

The manager of 0.15.0 is a Python program. It runs here in a process of its own, from the files of
that commit, against the clients on the PATH. Only its two ways to the network are replaced: the
source comes from the history of this repository, and the programs from a folder, or not at all.
"""

from __future__ import annotations

import io
import json
import os
import re
import shutil
import signal
import subprocess
import sys
import tarfile
from pathlib import Path

from support_install_account import BASH, WINDOWS, Person

ROOT = Path(__file__).resolve().parents[1]
COMMIT = "3f7e89945f3d83c4ecfa688805c4a5b645acd588"
# What the profile `code_app` with --mcp has.
PACKAGES = ("mir-code", "mir-core", "mir-lifecycle-hooks", "mir-mcp")
HOOKS = ("project-hooks", "handoff-packet", "guard-launcher", "runtime-continuity")
STALE = ".active.stale-0123456789abcdef"

# Each question to a client and its answer go to a file, and what the manager found in the answers:
# its own message names neither the client nor the reason.
DRIVER = r"""
import json, os, shutil, subprocess, sys, time
from pathlib import Path
tree, programs, commit = Path(sys.argv[1]), sys.argv[2], sys.argv[3]
sys.path.insert(0, str(tree / "src"))
from mir.core.capabilities import manager, native
def export(self, url, ref, commit, paths, destination, **more):
    destination.mkdir(parents=True)
    for path in paths:
        (destination / path).parent.mkdir(parents=True, exist_ok=True)
        copy = shutil.copytree if (tree / path).is_dir() else shutil.copy2
        copy(tree / path, destination / path)
manager.GitClient.resolve = lambda self, url, ref: commit
manager.GitClient.export = export
if programs != "network":
    native._read = lambda url, size: Path(programs, url.rsplit("/", 1)[1]).read_bytes()
def tell(**row):
    with open(os.environ["MIR_EARLIER_TRACE"], "a", encoding="utf-8") as file:
        file.write(json.dumps(row) + "\n")
plain, verify = subprocess.run, manager.CapabilityManager._install_and_verify
def run(words, **more):
    if Path(str(words[0])).stem.lower() not in ("claude", "codex"):
        return plain(words, **more)
    tell(asked=[str(word) for word in words], cwd=str(more.get("cwd")))
    began = time.monotonic()
    done = plain(words, **more)
    took = round(time.monotonic() - began, 1)
    tell(status=done.returncode, seconds=took, stdout=done.stdout, stderr=done.stderr)
    return done
def verified(self, *words):
    found = verify(self, *words)
    file = Path(self.codex_home, "config.toml")
    read = f"{file}, there: {file.is_file()}"
    tell(registration=found["status"], evidence=found.get("evidence"), read=read)
    return found
subprocess.run, manager.CapabilityManager._install_and_verify = run, verified
from mir.cli.capability import main
sys.exit(main(sys.argv[4:]))
"""


def bounded(words: list, limit: int = 180, **options) -> subprocess.CompletedProcess[str]:
    """A program that may never end: what it said until then, and the status 124."""
    options |= {} if WINDOWS else {"start_new_session": True}
    with subprocess.Popen(
        words, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        encoding="utf-8", errors="replace", **options,
    ) as program:  # fmt: skip
        try:
            out, err = program.communicate(timeout=limit)
            code = program.returncode
        except subprocess.TimeoutExpired:
            if WINDOWS:  # the client is a child of its `.cmd` and keeps the pipes open
                kill = ["taskkill", "/F", "/T", "/PID", str(program.pid)]
                subprocess.run(kill, capture_output=True, check=False)
            else:
                os.killpg(program.pid, signal.SIGKILL)
            out, err = program.communicate()
            code, err = 124, f"{err}\nno end within {limit} seconds"
    return subprocess.CompletedProcess(words, code, out, err)


def short(text: str) -> str:
    """An answer without the rows of other marketplaces, of which Codex has thousands."""

    def ours(value: object) -> object:
        if not isinstance(value, list):
            return value
        rows = [row for row in value if "mir-yoke" in json.dumps(row)]
        left = len(value) - len(rows)
        return [*rows, f"and {left} without mir-yoke"] if left else rows

    try:
        value = json.loads(text)
    except ValueError:
        pass
    else:
        named = isinstance(value, dict)
        value = {name: ours(value[name]) for name in value} if named else ours(value)
        text = json.dumps(value, ensure_ascii=False)
    return text if len(text) < 8000 else f"{text[:6000]}\n ... \n{text[-2000:]}"


def archive(revision: str, folder: Path, *paths: str, strip: str = "") -> Path:
    """Files of an earlier commit. A checkout without the history fails here and is not skipped."""
    data = subprocess.run(
        ["git", "-c", "core.autocrlf=false", "archive", revision, *paths], cwd=ROOT,
        capture_output=True, check=False,
    )  # fmt: skip
    assert data.returncode == 0, f"this needs the whole history of the repository: {data.stderr}"
    folder.mkdir(parents=True, exist_ok=True)
    with tarfile.open(fileobj=io.BytesIO(data.stdout)) as bundle:
        for member in bundle.getmembers():
            member.name = member.name.removeprefix(strip).strip("/")
            if member.name:
                bundle.extract(member, folder, filter="data")
    return folder


class Earlier:
    """The account of `person` with 0.15.0 in both clients, and the projects enrolled there."""

    def __init__(self, person, tree: Path, *, programs: str = ""):
        self.person, self.tree, self.programs = person, tree, programs
        self.python = os.environ.get("MIR_EARLIER_PYTHON", sys.executable)
        local = person.home / "AppData/Local"
        self.told = person.home.parent / "trace.jsonl"
        self.environment = person.environment | {
            "MIR_TEST_ASKS_ALL": "1",
            "PYTHONUTF8": "1", "PYTHONDONTWRITEBYTECODE": "1", "MIR_EARLIER_TRACE": str(self.told),
        }  # fmt: skip
        if sys.platform == "win32":
            self.environment["LOCALAPPDATA"] = str(local)
            self.home = local / "Mir/capabilities"
        elif sys.platform == "darwin":
            self.home = person.home / "Library/Caches/mir/capabilities"
        else:
            self.home = person.home / ".cache/mir/capabilities"
        if not programs:
            self.environment["MIR_CAPABILITY_NATIVE_ARTIFACTS"] = "0"

    def run(self, *words) -> subprocess.CompletedProcess[str]:
        driver = self.person.home.parent / "driver.py"
        driver.write_text(DRIVER)
        self.told.unlink(missing_ok=True)
        return bounded(
            [self.python, driver, self.tree, self.programs, COMMIT, *words, "--json"],
            limit=300, env=self.environment, cwd=self.person.home,
        )  # fmt: skip

    def trace(self) -> str:
        """What the last command asked the clients, their answers, and what it found in them."""
        if not self.told.exists():
            return "it asked no client"
        lines = []
        for row in map(json.loads, self.told.read_text(encoding="utf-8").splitlines()):
            if "asked" in row:
                lines.append(f"$ {' '.join(row['asked'])}   in {row['cwd']}")
            elif "status" in row:
                lines.append(f"  -> {row['status']} after {row['seconds']} s")
                lines += [f"     {short(row[one])}" for one in ("stdout", "stderr") if row[one]]
            else:
                lines.append(f"the manager found: {json.dumps(row, indent=1)}")
        return "\n".join(lines)

    def mir(self, *words) -> dict:
        done = self.run(*words)
        assert done.returncode == 0, f"{done.stderr}\n{self.trace()}"
        return json.loads(done.stdout)

    def enroll(self, project: Path) -> dict:
        """What a person did with 0.15.0: a configuration, the approval of two packages, `sync`."""
        config = project / "config"
        config.mkdir(parents=True, exist_ok=True)
        source = self.tree / "config/capability-sources.json"
        (config / source.name).write_bytes(source.read_bytes())
        for text in ("CLAUDE.md", "AGENTS.md", ".codex/config.toml"):
            (project / text).parent.mkdir(exist_ok=True)
            (project / text).touch()
        for text in ("config/project-hooks.json", ".claude/settings.json", ".codex/hooks.json"):
            (project / text).parent.mkdir(exist_ok=True)
            if not (project / text).exists():
                (project / text).write_text("{}\n")
        for folder in (".ai-harness", "tasks", ".claude/agents", "scripts"):
            (project / folder).mkdir(parents=True, exist_ok=True)
        (project / "scripts/generate_codex_derivatives.sh").write_text("#!/bin/sh\n", newline="\n")
        code = "import sys; sys.path.insert(0, sys.argv[1] + '/src')\n"
        code += "from mir.core.capabilities.manager import _tree_digest\nfrom pathlib import Path\n"
        code += "for name in sys.argv[2:]: print(_tree_digest(Path(sys.argv[1], 'plugins', name)))"
        names = ("mir-lifecycle-hooks", "mir-mcp")
        digests = subprocess.check_output(
            [self.python, "-c", code, self.tree, *names], env=self.environment, text=True
        )
        approved = dict(zip(names, digests.split(), strict=True))
        (config / "capability-acknowledgements.local.json").write_text(
            json.dumps({"active_package_digest_acknowledgements": approved})
        )
        words = ("sync", "--profile", "code_app", "--mcp", "--apply")
        done = self.mir(*words, "--project-root", project)
        assert done["applied"], done
        return done

    def leave_behind(self) -> None:
        """An update of 0.15.0 on Windows can leave its folder of before."""
        (self.home / STALE).mkdir()
        (self.home / STALE / "left").write_text("by an earlier update\n")
        (self.home / "tmp").mkdir(exist_ok=True)


def client(person, *words) -> object:
    """Asks a client as a person at a prompt."""
    program = shutil.which(words[0], path=person.environment["PATH"])
    environment = person.environment | {"MIR_TEST_ASKS_ALL": "1"}
    done = bounded([program, *words[1:], "--json"], env=environment, cwd=person.home)
    assert done.returncode == 0, done.stderr
    return json.loads(done.stdout)


def registered(person) -> dict:
    """What the two clients say of their packages and marketplaces."""
    lists = {"packages": ("plugin", "list"), "markets": ("plugin", "marketplace", "list")}
    return {
        f"{name} {what}": client(person, name, *words)
        for name in ("claude", "codex")
        for what, words in lists.items()
    }


KIT = r"""
import subprocess, sys, types
from pathlib import Path
import test_project_agent_kit_release_evidence as kit
write = Path.write_text
Path.write_text = lambda self, text, **more: write(self, text, **{"newline": "\n"} | more)
def run(words, **options):
    words = [str(word) for word in words]
    if any(word.endswith("render-hook-configs.py") for word in words):
        at = next(i for i, word in enumerate(words) if word.endswith("render-hook-configs.py"))
        words = [sys.executable, *words[at:]]
    elif words[0] != "git":  # the memory of the project, by a package of the network
        return subprocess.CompletedProcess(words, 0, "", "")
    elif "commit" in words:
        words = ["git", "-c", "core.hooksPath=/dev/null", *words[words.index("commit"):]]
    return subprocess.run(words, **options)
kit.subprocess = types.SimpleNamespace(run=run, CompletedProcess=subprocess.CompletedProcess)
kit._build_valid_target(Path(sys.argv[1]), **({"version": 5} if sys.argv[2:] else {}))
"""


def kit(revision: str, project: Path, tree: Path, *, central: bool = False) -> None:
    """A Kit project, made by the builder that this version had for its own tests."""
    archive(revision, tree)
    environment = os.environ | {"PYTHONPATH": os.pathsep.join(("tests", "src", "."))}
    environment |= {f"GIT_{who}_{what}": "t@example.invalid" for who in ("AUTHOR", "COMMITTER")
                    for what in ("NAME", "EMAIL")}  # fmt: skip
    commit(tree)
    subprocess.run(
        [sys.executable, "-X", "utf8", "-c", KIT, project, *(["central"] if central else [])],
        cwd=tree, env=environment, check=True, capture_output=True,
    )  # fmt: skip


def commit(folder: Path) -> None:
    """In a repository whose settings stay, because later commands work in it, too."""
    git = ["git", "-C", folder]
    settings = {
        "user.name": "t", "user.email": "t@example.invalid", "core.autocrlf": "false",
        "core.longpaths": "true", "core.hooksPath": "/dev/null",
    }  # fmt: skip
    for words in (
        ["init", "-q"], *(["config", *one] for one in settings.items()),
        ["add", "-Af"], ["commit", "-qm", "as it was", "--allow-empty"],
    ):  # fmt: skip
        subprocess.run([*git, *words], check=True, capture_output=True)


def replace(person: Person, release: Path, *words) -> subprocess.CompletedProcess[str]:
    words = ("--from", release, "--replace", *words)
    shown = person.run(release, *words)
    assert shown.returncode == 3, shown.stderr
    return person.run(release, *words, "--agreed", shown.stdout.split()[-1])


def pointer(person: Person) -> Path:
    return person.home / ".local/state/mir/capability-home"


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


def clean(project: Path) -> None:
    for words in (["checkout", "-q", "--", "."], ["clean", "-fdxq"]):
        subprocess.run(["git", "-C", project, *words], check=True, capture_output=True)


def installed(person: Person, tool: str) -> Path:
    rows = client(person, tool, "plugin", "list")
    rows = rows if tool == "claude" else rows["installed"]
    row = next(row for row in rows if "hooks" in (row.get("id") or row["pluginId"]))
    cache = person.home / f".{tool}/plugins/cache/mir-yoke/mir-lifecycle-hooks" / row["version"]
    return Path(row.get("installPath") or cache)


def refusals(tool, hooks: dict, plugin: Path, project: Path, person) -> list[tuple]:
    """Every hook that ends with an error or refuses. A tool call comes first: a session that is
    open since before the replacement does not start again."""
    found = []
    for event, subject, said in sorted(events(project), key=lambda one: one[0] != "PreToolUse"):
        for hook in matching(hooks, event, subject):
            said = said | {"hook_event_name": event}
            code, out, err = start(tool, hook, plugin, project, said, person)
            if code or re.search(r'"(permissionDecision|decision)": *"(deny|block)"', out):
                found.append((tool, project.name, event, subject, hook, code, out, err))
    clean(project)
    return found
