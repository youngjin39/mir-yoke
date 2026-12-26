"""Recorder for the port of the account installer (`mir capability`) to Rust.

It runs the program in throwaway homes against a local Git repository and stand-ins for `claude` and
`codex`, and writes what went in and what came out. The case files outlive the Python program: one
Rust runner reads them later. This tool leaves with the Python program.

    python record.py record --scratch DIR            write the case files
    python record.py check  --scratch DIR            record again and compare the bytes
    python record.py check  --scratch DIR --program MIR   compare another console with them
"""

from __future__ import annotations

import argparse
import base64
import contextlib
import difflib
import hashlib
import json
import os
import re
import shutil
import stat
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from cases import CASES, STATES
from provider import LIVING, PLATFORM, ROOT, TARGET, URL, revisions, tree_digest

HERE = Path(__file__).resolve().parent
OUTPUT = HERE / "cases"
MARKER = "cap/.capability-generation.json"
# Not part of a recorded tree: the tools of a case, its remote, its log and the marker, whose
# content is inode numbers (the case names its recipe instead).
UNRECORDED = {"bin", "source.git", "calls.log", "faults", MARKER}
TIME = re.compile(r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?\+00:00")
RANDOM = [
    (re.compile(r"mir-capability-check-\w{8}"), "mir-capability-check-<random>"),
    (re.compile(r"/apply-\w{8}"), "/apply-<random>"),
    (re.compile(r"\.active\.stale-[0-9a-f]{16}"), ".active.stale-<random>"),
    (re.compile(r"\btmp[a-z0-9_]{8}\b"), "tmp<random>"),
]
IDENTITY = {
    f"GIT_{who}_{key}": value
    for who in ("AUTHOR", "COMMITTER")
    for key, value in (
        ("NAME", "Fixture"),
        ("EMAIL", "fixture@example.invalid"),
        ("DATE", "2026-01-01T00:00:00+0000"),
    )
}


def dumped(value: object) -> str:
    return json.dumps(value, indent=2, sort_keys=True) + "\n"


class Remote:
    """One bare repository with every revision; a case gets a copy whose `main` is its revision."""

    def __init__(self, scratch: Path) -> None:
        self.git = f"{self._plain('git', '--exec-path')}/git"
        self.home = scratch / "remote"
        self.commits: dict[str, str] = {}
        self.sources: dict[bytes, list[str]] = {}
        self.changes = revisions()
        for name, files in self.changes.items():
            tree = scratch / "revision" / name
            merged = {**self.changes["A"], **files}
            for path, body in merged.items():
                if body is None:
                    continue
                mode, body = body if isinstance(body, tuple) else ("100644", body)
                target = tree / path
                target.parent.mkdir(parents=True, exist_ok=True)
                if mode == "120000":
                    target.symlink_to(body)
                    continue
                target.write_text(body, encoding="utf-8")
                target.chmod(0o755 if mode == "100755" else 0o644)
                self.sources.setdefault(body.encode(), []).append(f"{name}:{path}")
            for args in (["init", "--quiet"], ["add", "--all"], ["commit", "--quiet", "-m", name]):
                self._run(tree, *args)
            self.commits[name] = self._run(tree, "rev-parse", "HEAD").strip()
            if name == "A":
                self._run(scratch, "init", "--quiet", "--bare", str(self.home))
            self._run(self.home, "fetch", "--quiet", str(tree), f"HEAD:refs/heads/{name}")

    @staticmethod
    def _plain(*args: str) -> str:
        return subprocess.run(args, check=True, capture_output=True, text=True).stdout.strip()

    def _run(self, cwd: Path, *args: str) -> str:
        environment = {
            "PATH": "/usr/bin:/bin",
            "HOME": str(cwd),
            "GIT_CONFIG_NOSYSTEM": "1",
            "GIT_CONFIG_GLOBAL": os.devnull,
            **IDENTITY,
        }
        return subprocess.run(
            [self.git, *args], cwd=cwd, env=environment, check=True, capture_output=True, text=True
        ).stdout

    def place(self, root: Path, revision: str) -> None:
        shutil.copytree(self.home, root / "source.git")
        head = root / "source.git/refs/heads/main"
        head.write_text(self.commits[revision] + "\n", encoding="utf-8")

    def tokens(self) -> dict[str, str]:
        """What differs between hosts or follows the living hook table, and its fixed name."""
        lifecycle = "plugins/mir-lifecycle-hooks"
        values = {self.commits[name]: f"<commit:{name}>" for name in ("hooks", "native")}
        values[tree_digest({**self.changes["A"], **self.changes["hooks"]}, lifecycle)] = (
            "<digest:hooks>"
        )
        return values | {
            TARGET: "<target>",
            f'"platform": "{PLATFORM}"': '"platform": "<platform>"',
        }

    def record(self) -> dict:
        def entry(path, body):
            if path in LIVING:
                return {"from": path}
            if body is None or isinstance(body, str):
                return body and body.replace(TARGET, "<target>")
            return {"mode": body[0], "text": body[1]}

        return {
            "address": URL,
            "commits": {k: v for k, v in self.commits.items() if k not in ("hooks", "native")},
            "identity": IDENTITY,
            "revisions": {
                name: {path: entry(path, body) for path, body in sorted(files.items())}
                for name, files in self.changes.items()
            },
        }


class Tree:
    """A file tree as data: `dir 755`, `link <target>`, or a file with its mode and content."""

    def __init__(self, remote: Remote) -> None:
        self.remote = remote

    def expand(self, text: str, root: Path) -> str:
        for value, token in self.remote.tokens().items():
            text = text.replace(token, value)
        return text.replace("<root>", str(root))

    def read(self, root: Path, clean) -> dict[str, object]:
        entries: dict[str, object] = {}
        for path in sorted(root.rglob("*")):
            relative = path.relative_to(root).as_posix()
            if relative.split("/")[0] in UNRECORDED or relative in UNRECORDED:
                continue
            info = path.lstat()
            mode = f"{stat.S_IMODE(info.st_mode):o}"
            name = clean(relative)
            if stat.S_ISLNK(info.st_mode):
                entries[name] = "link " + clean(os.readlink(path))
            elif stat.S_ISDIR(info.st_mode):
                entries[name] = "dir " + mode
            elif not os.access(
                path, os.R_OK
            ):  # The program leaves such a file after a failed removal.
                entries[name] = {"mode": mode, "text": None}
            else:
                entries[name] = self.content(relative, mode, path.read_bytes(), clean)
        return entries

    def content(self, relative: str, mode: str, data: bytes, clean) -> object:
        names = self.remote.sources.get(data)
        if names:
            tail = [name for name in names if relative.endswith(name.split(":", 1)[1])]
            return f"file {mode} {min(tail or names)}"
        try:
            body = clean(data.decode("utf-8"))
        except UnicodeDecodeError:
            return {"mode": mode, "base64": base64.b64encode(data).decode()}
        try:
            value = json.loads(body)
        except ValueError:
            return {"mode": mode, "text": body}
        return (
            {"mode": mode, "json": value} if dumped(value) == body else {"mode": mode, "text": body}
        )

    def write(self, root: Path, entries: dict[str, object]) -> None:
        late = []
        for relative, entry in sorted(entries.items()):
            path = root / relative
            path.parent.mkdir(parents=True, exist_ok=True)
            if isinstance(entry, str) and entry.startswith("link "):
                path.symlink_to(self.expand(entry[5:], root))
                continue
            if isinstance(entry, str) and entry.startswith("dir "):
                path.mkdir(exist_ok=True)
                late.append((path, int(entry[4:], 8)))
                continue
            if isinstance(entry, str):
                _, mode, name = entry.split(" ", 2)
                revision, source = name.split(":", 1)
                data = self.remote.changes[revision][source].encode()
            else:
                mode = entry["mode"]
                if "base64" in entry:
                    data = base64.b64decode(entry["base64"])
                else:
                    body = dumped(entry["json"]) if "json" in entry else entry["text"]
                    data = self.expand(body, root).encode()
            path.write_bytes(data)
            path.chmod(int(mode, 8))
        for path, mode in reversed(late):
            path.chmod(mode)


def difference(before: dict, after: dict) -> dict:
    return {
        path: after.get(path)
        for path in sorted(before.keys() | after.keys())
        if before.get(path) != after.get(path)
    }


def applied(tree: dict, changes: dict) -> dict:
    return {path: entry for path, entry in {**tree, **changes}.items() if entry is not None}


def write_marker(cap: Path, generation: str | dict) -> None:
    """The generation record of a guarded writer; it names this home by its inode.

    A case may change it: `mode`, a second name (`linked`), and one text in place of another.
    """
    change = generation if isinstance(generation, dict) else {"phase": generation}
    phase = change["phase"]

    def identity(path: Path) -> dict | None:
        return (
            {"device": path.stat().st_dev, "inode": path.stat().st_ino} if path.exists() else None
        )

    def digest(name: str) -> str | None:
        path = cap / name
        return hashlib.sha256(path.read_bytes()).hexdigest() if path.exists() else None

    record = {"schema_version": 1, "home": identity(cap), "epoch": "a" * 32}
    if phase in ("stable", "stable-drift"):
        pins = {
            "active": identity(cap / "active"),
            "receipt_sha256": digest("active.json"),
            "registry_sha256": digest("consumers.json"),
            "ledger_sha256": digest("consumer-bindings.json"),
        }
        if phase == "stable-drift":
            pins["receipt_sha256"] = "0" * 64
        record |= {"phase": "stable", "pins": pins}
    else:
        record |= {
            "phase": phase,
            "prior_epoch": "b" * 32,
            "guard": identity(cap),
            "owner": {"pid": 1, "instance_id": "c" * 32},
        }
    marker = cap / Path(MARKER).name
    body = json.dumps(record, separators=(",", ":"))
    if "replace" in change:
        old, new = change["replace"]
        assert body.count(old) == 1, old
        body = body.replace(old, new)
    marker.write_text(body, encoding="utf-8")
    marker.chmod(int(change.get("mode", "600"), 8))
    if change.get("linked"):
        (cap.parent / "bin/marker").hardlink_to(marker)


class Cleaner:
    """Replaces the root, random names, new times and bindings; equal values keep one token."""

    def __init__(self, root: Path, fixed: dict[str, str], known: str = "") -> None:
        self.known = known
        self.tokens = {str(root): "<root>", **fixed}

    def learn(self, kind: str, values) -> None:
        for value in values:
            if value not in self.known and value not in self.tokens:
                number = 1 + sum(token.startswith(f"<{kind}:") for token in self.tokens.values())
                self.tokens[value] = f"<{kind}:{number}>"

    def learn_documents(self, root: Path, lock: Path) -> None:
        for document in (lock, root / "cap/active.json"):
            if document.is_file():
                self.learn("time", TIME.findall(document.read_text(encoding="utf-8")))
        ledger = root / "cap/consumer-bindings.json"
        with contextlib.suppress(OSError, ValueError, AttributeError):  # A damaged ledger has none.
            held = json.loads(ledger.read_text(encoding="utf-8"))["consumers"]
            self.learn("binding", [value for value in held.values() if len(value) == 64])
        registry = root / "cap/consumers.json"  # A stop between the two leaves it only there.
        with contextlib.suppress(OSError, ValueError, AttributeError, TypeError, KeyError):
            held = json.loads(registry.read_text(encoding="utf-8"))["consumers"].values()
            found = [row.get("binding") for row in held if isinstance(row, dict)]
            self.learn("binding", [one for one in found if isinstance(one, str) and len(one) == 64])

    def __call__(self, text: str) -> str:
        for pattern, name in RANDOM:
            text = pattern.sub(name, text)
        for value, token in self.tokens.items():
            text = text.replace(value, token)
        return text


def printed(text: str) -> object:
    """The one JSON document of standard output as data, with the form it was printed in."""
    try:
        value = json.loads(text)
    except ValueError:
        return text
    for form, body in (
        ("compact", json.dumps(value, sort_keys=True, separators=(",", ":")) + "\n"),
        ("indented", dumped(value)),
    ):
        if body == text:
            return {"form": form, "json": value}
    return text


class Recorder:
    def __init__(self, scratch: Path, program: list[str]) -> None:
        self.scratch, self.program = scratch, program
        self.remote = Remote(scratch)
        self.tree = Tree(self.remote)
        self.states: dict[str, dict] = {}

    def environment(self, root: Path, extra: dict[str, str | None]) -> dict[str, str]:
        value = {
            "HOME": str(root / "user"),
            "CODEX_HOME": str(root / "codex"),
            "CLAUDE_CONFIG_DIR": str(root / "user/.claude"),
            "MIR_CAPABILITY_HOME": str(root / "cap"),
            # The program finds the account record without HOME, so a case always names its own.
            "MIR_LOCAL_SOURCE": str(root / "local-source.json"),
            "TMPDIR": str(root / "tmp"),
            "PATH": f"{root / 'bin'}:/usr/bin:/bin",
            "LANG": "C.UTF-8",
            "HTTPS_PROXY": "http://127.0.0.1:9",
            "HTTP_PROXY": "http://127.0.0.1:9",
            "PYTHONPATH": str(ROOT / "src"),
            "PYTHONDONTWRITEBYTECODE": "1",
            "MIR_CASE_ROOT": str(root),
            "MIR_CASE_GIT": self.remote.git,
        }
        for name in ("HOME", "CODEX_HOME", "CLAUDE_CONFIG_DIR", "MIR_CAPABILITY_HOME", "TMPDIR"):
            if not Path(value[name]).is_relative_to(self.scratch):
                raise SystemExit(f"{name} is outside the scratch folder")
        for name, text in extra.items():
            value.pop(name, None)
            if text is not None:
                value[name] = self.tree.expand(text, root)
        return value

    def run(self, case: dict) -> dict:
        root = self.scratch / "run" / case["name"].replace("/", "-")
        root.mkdir(parents=True)
        before = self.states[case["state"]]
        self.tree.write(root, before)
        if "edit" in case:
            case["edit"](root)
        (root / "bin").mkdir()
        for name in ("git", "claude", "codex"):
            if name not in case.get("without", ()):
                source = HERE / ("git.sh" if name == "git" else "runtime.sh")
                shutil.copy(source, root / "bin" / name)
                (root / "bin" / name).chmod(0o755)
        self.remote.place(root, case.get("remote", "A"))
        (root / "calls.log").touch()
        if case.get("faults"):
            (root / "faults").write_text(
                "".join(f"{self.tree.expand(fault, root)}\n" for fault in case["faults"]),
                encoding="utf-8",
            )
        if "generation" in case:
            write_marker(root / "cap", case["generation"])
            marker = (root / MARKER).read_bytes()
        plain = Cleaner(root, self.remote.tokens())
        start = self.tree.read(root, plain)

        def program(argv: list[str], words: list[str], more: dict[str, str]):
            return subprocess.run(
                [*words, "capability", *(self.tree.expand(word, root) for word in argv)],
                cwd=root / case.get("cwd", "project"),
                env=self.environment(root, {**case.get("env", {}), **more}),
                stdin=subprocess.DEVNULL,
                capture_output=True,
                check=False,
                timeout=120,
            )

        if "stops" in case:
            words = [sys.executable, str(HERE / "stops.py")]
            done = program(case["argv"], words, {"MIR_CASE_STOPS": " ".join(case["stops"])})
        elif case["name"].startswith("bootstrap/"):
            done = program(case["argv"], [sys.executable, str(HERE / "bootstrap.py")], {})
        else:
            done = program(case["argv"], self.program, {})
        out, err = done.stdout.decode(), done.stderr.decode()
        if "generation" in case and (root / MARKER).read_bytes() != marker:
            raise SystemExit(f"{case['name']}: the generation record changed")
        clean = Cleaner(root, self.remote.tokens(), json.dumps(start))
        lock = root / case.get("cwd", "project") / ".mir/capability-lock.json"
        clean.learn("time", TIME.findall(out))
        clean.learn_documents(root, lock)
        if err.startswith("Traceback "):
            err = f"<traceback>\n{err.splitlines()[-1]}\n"
        calls = [
            clean(line).split("\t")
            for line in (root / "calls.log").read_text(encoding="utf-8").splitlines()
        ]
        if case.get("polls"):  # A bounded wait: how often it asked is time, what it asked is not.
            calls = [json.loads(one) for one in dict.fromkeys(map(json.dumps, calls))]
        changes = difference(start, self.tree.read(root, clean))
        out, err = clean(out), clean(err)
        then = []
        for step in case.get("then", ()):  # What the operator does by hand, or the next command.
            if isinstance(step, str):
                subprocess.run(["/bin/sh", "-ec", step], cwd=root, check=True)
                continue
            again = program(step, self.program, {})
            then.append({"exit": again.returncode, "stderr": clean(again.stderr.decode())})
        if then:
            clean = Cleaner(root, self.remote.tokens(), json.dumps(start))
            clean.learn_documents(root, lock)
            then.append({"changes": difference(start, self.tree.read(root, clean))})
        # Which entries a failed removal took depends on the folder order. What a hard stop leaves
        # of a temporary folder is not looked at either.
        partly = case.get("partly", [])
        partly = tuple(f"{path}/" for path in ([partly] if isinstance(partly, str) else partly))
        for found in (changes, *(step["changes"] for step in then[-1:])):
            for path in [path for path in found if path.startswith(partly)]:
                del found[path]
        record = {
            key: case[key]
            for key in (
                "name",
                "pinned_by",
                "state",
                "remote",
                "without",
                "faults",
                "env",
                "cwd",
                "generation",
                "polls",
                "partly",
                "stops",
                "then",
                "argv",
            )
            if key in case
        }
        record |= {
            "remote": case.get("remote", "A"),
            "edit": difference(before, start),
            "exit": done.returncode,
            "stdout": printed(out),
            "stderr": err,
            "calls": calls,
            "changes": changes,
        }
        if then:
            record["afterwards"] = then
        for path in root.rglob("*"):
            if path.is_dir() and not path.is_symlink():
                path.chmod(0o755)
        shutil.rmtree(root)
        return record

    def build(self) -> dict[str, dict]:
        """Each state is the outcome of the case that ends in it, with fixed times and bindings."""
        by_name = {case["name"]: case for case in CASES}
        described = {}
        for step, (name, state) in enumerate(STATES.items(), 1):
            if "tree" in state:
                root = self.scratch / "run" / f"state-{name}"
                root.mkdir(parents=True)
                state["tree"](root)
                self.states[name] = self.tree.read(root, Cleaner(root, self.remote.tokens()))
                described[name] = {"tree": self.states[name]}
                shutil.rmtree(root)
                continue
            case = by_name[state["after"]]
            outcome = self.run(case)
            text = json.dumps({**outcome["edit"], **outcome["changes"]})
            for number in range(1, 10):
                text = text.replace(f"<time:{number}>", f"2026-01-{step:02}T00:00:0{number}+00:00")
                text = text.replace(f"<binding:{number}>", f"{step:02x}{number:02x}" * 16)
            changes = json.loads(text)
            self.states[name] = applied(self.states[case["state"]], changes)
            described[name] = {"state": case["state"], "after": state["after"], "changes": changes}
        return described

    def record(self, wanted: str | None) -> dict[str, object]:
        files: dict[str, object] = {
            "provider.json": self.remote.record(),
            "states.json": self.build(),
        }
        chosen = [case for case in CASES if not wanted or re.search(wanted, case["name"])]
        with ThreadPoolExecutor(4) as pool:
            for record in pool.map(self.run, chosen):
                family, _, record["name"] = record["name"].partition("/")
                files.setdefault(f"{family}.json", []).append(record)
        return files


def main() -> int:
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawTextHelpFormatter
    )
    parser.add_argument("mode", choices=("record", "check"))
    parser.add_argument(
        "--scratch", type=Path, required=True, help="an absent folder for the throwaway homes"
    )
    parser.add_argument("--only", help="a pattern for the case names (check only)")
    parser.add_argument(
        "--program", help="another console to compare with the case files (check only)"
    )
    options = parser.parse_args()
    if options.mode == "record" and (options.only or options.program):
        parser.error("a recording takes every case from the Python program")
    options.scratch.mkdir(parents=True)
    os.umask(0o022)
    program = [options.program] if options.program else [sys.executable, str(HERE / "python.py")]
    files = Recorder(options.scratch.resolve(), program).record(options.only)
    differing = 0
    for name, value in files.items():
        path = OUTPUT / name
        if options.mode == "record":
            OUTPUT.mkdir(exist_ok=True)
            path.write_text(json.dumps(value, indent=1, ensure_ascii=True) + "\n", encoding="utf-8")
            continue
        held = json.loads(path.read_text(encoding="utf-8"))
        pairs = [(name, held, value)]
        if isinstance(value, list):
            old = {case["name"]: case for case in held}
            pairs = [(f"{name[:-5]}/{case['name']}", old.get(case["name"]), case) for case in value]
        for label, left, right in pairs:
            a, b = (json.dumps(side, indent=1).splitlines() for side in (left, right))
            if a != b:
                differing += 1
                print(f"DIFFERS {label}")
                print(
                    "\n".join(
                        list(difflib.unified_diff(a, b, "recorded", "now", lineterm="", n=1))[:40]
                    )
                )
    count = sum(len(value) for value in files.values() if isinstance(value, list))
    print(f"{options.mode}: {count} cases, {differing} differ")
    shutil.rmtree(options.scratch)
    return 1 if differing else 0


if __name__ == "__main__":
    raise SystemExit(main())
