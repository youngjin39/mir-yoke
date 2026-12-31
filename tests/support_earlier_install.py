"""An account with Mir Yoke 0.15.0, made by the code of that commit.

The manager of 0.15.0 is a Python program. It runs here in a process of its own, from the files of
that commit, against the clients on the PATH. Only its two ways to the network are replaced: the
source comes from the history of this repository, and the programs from a folder, or not at all.
"""

from __future__ import annotations

import io
import json
import os
import shutil
import subprocess
import sys
import tarfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
COMMIT = "3f7e89945f3d83c4ecfa688805c4a5b645acd588"
# What the profile `code_app` with --mcp has.
PACKAGES = ("mir-code", "mir-core", "mir-lifecycle-hooks", "mir-mcp")
STALE = ".active.stale-0123456789abcdef"

DRIVER = r"""
import os, shutil, sys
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
from mir.cli.capability import main
sys.exit(main(sys.argv[4:]))
"""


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
        self.environment = person.environment | {"PYTHONUTF8": "1", "PYTHONDONTWRITEBYTECODE": "1"}
        if sys.platform == "win32":
            self.environment["LOCALAPPDATA"] = str(local)
            self.home = local / "Mir/capabilities"
        elif sys.platform == "darwin":
            self.home = person.home / "Library/Caches/mir/capabilities"
        else:
            self.home = person.home / ".cache/mir/capabilities"
        if not programs:
            self.environment["MIR_CAPABILITY_NATIVE_ARTIFACTS"] = "0"

    def mir(self, *words) -> dict:
        driver = self.person.home.parent / "driver.py"
        driver.write_text(DRIVER)
        done = subprocess.run(
            [self.python, driver, self.tree, self.programs, COMMIT, *words, "--json"],
            env=self.environment, cwd=self.person.home, capture_output=True, encoding="utf-8",
        )  # fmt: skip
        assert done.returncode == 0, done.stderr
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
    done = subprocess.run(
        [program, *words[1:], "--json"], env=person.environment, cwd=person.home,
        capture_output=True, encoding="utf-8", check=False,
    )  # fmt: skip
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
