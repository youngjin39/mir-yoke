"""Disposable sweep setup and observation, independent of retired sweep algorithms."""

from __future__ import annotations

import hashlib
import json
import os
import sqlite3
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[4]
sys.path.insert(0, str(ROOT))
# The job registry of the former executor writes the rows.
sys.path.append(str(ROOT / "docs/_archive/before-mir-central"))
from tools.mir_executor.jobs import JobRecord, JobRegistry  # noqa: E402

NOW = "2026-07-11T00:03:01+00:00"
OLD = "2026-01-01T00:00:00+00:00"
IDS = [str(i) * 32 for i in range(1, 9)]


def git(repo, *args):
    env = dict(os.environ, GIT_AUTHOR_DATE=OLD, GIT_COMMITTER_DATE=OLD, GIT_OPTIONAL_LOCKS="0")
    # Git for Windows rejects verbatim drive paths; retain UNC/device spellings.
    argv = [str(repo), *args]
    argv = [
        value[4:]
        if value.startswith("\\\\?\\")
        and len(value) >= 7
        and value[4].isascii()
        and value[4].isalpha()
        and value[5:7] == ":\\"
        else value
        for value in argv
    ]
    try:
        return subprocess.check_output(
            ["git", "-C", *argv], stderr=subprocess.PIPE, env=env
        ).decode()
    except subprocess.CalledProcessError as error:
        # Keep the original exception/exit and expose the otherwise lost Git cause.
        sys.stderr.buffer.write(error.stderr)
        sys.stderr.buffer.flush()
        raise


def write(path, text):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8", newline="")


def directory_link(target, outside):
    """Use a real junction when Windows does not grant symlink privilege."""
    try:
        target.symlink_to(outside, target_is_directory=True)
        return False
    except OSError:
        if os.name != "nt":
            raise
        subprocess.run(
            ["cmd", "/c", "mklink", "/J", str(target), str(outside)],
            check=True,
            capture_output=True,
        )
        return True


def setup(home, case):
    home.mkdir(parents=True, exist_ok=True)
    repo = home / "repo"
    repo.mkdir()
    git(repo, "init", "-q", "-b", "main")
    git(repo, "config", "user.name", "Fixture")
    git(repo, "config", "user.email", "fixture@example.invalid")
    git(repo, "config", "core.autocrlf", "false")
    write(repo / "tracked.txt", "initial\n")
    write(repo / ".gitignore", ".mir-dispatch/\n*.ignored\n")
    git(repo, "add", "-A")
    git(repo, "commit", "-qm", "fixture")
    db = home / "jobs.db"
    if case == "missing-db":
        return
    registry = JobRegistry(db)

    def job(
        identity,
        status="running",
        started="2026-07-11T00:00:00+00:00",
        completed=None,
        metadata=None,
    ):
        registry.insert(
            JobRecord(
                job_id=identity,
                change_id="fixture",
                category="unit",
                family=None,
                repo_root=str(repo),
                codex_args=[],
                timeout_seconds=60,
                status=status,
                started_at=started,
                completed_at=completed,
                ai_run_metadata=metadata,
            )
        )

    if case.startswith("run"):
        job("stale")
        job("live", started="2026-07-11T00:02:00+00:00")
        job("bad-time", started="invalid")
        job("boundary", started="2026-07-11T00:00:01+00:00")
        job("finished", status="completed")
        for name in [
            "stale",
            "live",
            "finished",
            "clean",
            "tracked",
            "staged",
            "untracked",
            "ignored",
            "runtime",
            "unique",
            "locked",
        ]:
            wt = home / ("wt-" + name)
            git(repo, "worktree", "add", "-q", "-b", "mir-dispatch/" + name, str(wt), "HEAD")
            if name == "tracked":
                write(wt / "tracked.txt", "dirty\n")
            elif name == "staged":
                write(wt / "staged.txt", "staged\n")
                git(wt, "add", "staged.txt")
            elif name in {"untracked", "ignored"}:
                write(wt / ("cache.ignored" if name == "ignored" else "new.txt"), "dirt\n")
            elif name == "runtime":
                write(wt / ".mir-dispatch/status.json", '{"state":"done"}\n')
            elif name == "unique":
                write(wt / "tracked.txt", "unique\n")
                git(wt, "commit", "-qam", "unique")
            elif name == "locked":
                git(repo, "worktree", "lock", str(wt))
    else:
        job(
            IDS[0],
            status="completed",
            completed=OLD,
            metadata={"dispatch_ids": [IDS[1], "../foreign", 7], "dispatch_id": IDS[2]},
        )
        job(IDS[3], status="running", completed=OLD)
        job(IDS[4], status="failed", completed=NOW)
        job(IDS[5], status="cancelled", completed=None)
        job(IDS[6], status="failed", completed="invalid")
        job("invalid-id", status="completed", completed=OLD)
        for identity in [*IDS, "invalid-id", "owner-file"]:
            write(repo / "tasks/dispatch" / identity / "nested/data.txt", "hello\n")
        if case == "artifact-receipt":
            registry.record_artifact_sweep(IDS[0], str(repo / "tasks/dispatch" / IDS[0]), 1, 6, OLD)
        if case in {"artifact-link", "artifact-root-link"}:
            outside = home / "outside"
            write(outside / "sentinel", "preserve\n")
            target = repo / (
                "tasks/dispatch" if case.endswith("root-link") else "tasks/dispatch/" + IDS[1]
            )
            import shutil

            shutil.rmtree(target)
            if directory_link(target, outside):
                # The Python reference checks is_symlink, not Windows junctions.
                # Native tests assert the stricter reparse-point safety contract.
                write(home / "fixture-junction.json", json.dumps(case))
    registry.close()


def normalize(value, home):
    if isinstance(value, str):
        def plain(path):
            candidate = path.removeprefix("//?/")
            return candidate if candidate[1:3] == ":/" else path

        root = plain(str(home).replace("\\", "/"))
        candidate = plain(value.replace("\\", "/"))
        if candidate == root:
            return "$ROOT"
        if candidate.startswith(root + "/"):
            return "$ROOT" + candidate[len(root):]
        return value
    if isinstance(value, list):
        return [normalize(v, home) for v in value]
    if isinstance(value, dict):
        return {k: normalize(v, home) for k, v in value.items()}
    return value


def snapshot(home, raw=False):
    tree = {}
    for base, dirs, files in os.walk(home, followlinks=False):
        base = Path(base)
        if not raw and ".git" in dirs:
            dirs.remove(".git")
        for name in sorted(dirs + files):
            path = base / name
            rel = path.relative_to(home).as_posix()
            if path.is_symlink():
                tree[rel] = {"link": normalize(os.readlink(path), home)}
            elif path.is_file():
                if not raw and (name == ".git" or name.startswith("jobs.db")):
                    continue
                content = path.read_bytes()
                tree[rel] = hashlib.sha256(content).hexdigest() if raw else content.hex()
            else:
                tree[rel] = {"dir": True}
    if raw:
        return tree
    rows = {}
    db = home / "jobs.db"
    if db.exists():
        conn = sqlite3.connect(f"{db.as_uri()}?mode=ro", uri=True)
        conn.row_factory = sqlite3.Row
        try:
            for table in ["jobs", "artifact_sweeps"]:
                rows[table] = [
                    dict(row) for row in conn.execute(f"SELECT * FROM {table} ORDER BY rowid")
                ]
        finally:
            conn.close()
    refs = git(home / "repo", "for-each-ref", "--format=%(refname) %(objectname)")
    return normalize({"tree": tree, "rows": rows, "refs": refs}, home)



if __name__ == "__main__":
    mode, root, case = sys.argv[1:4]
    home = Path(root).resolve()
    if mode == "link":
        directory_link(home, Path(case).resolve())
        print("null")
    elif mode == "setup":
        setup(home, case)
        print("null")
    elif mode == "snapshot":
        print(json.dumps(snapshot(home, raw=len(sys.argv) > 4)))
    else:
        raise SystemExit("only setup, snapshot and link are supported; expected results are frozen")
