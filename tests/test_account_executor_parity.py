"""Compare both native query entry points with identical bytes and job data."""

import hashlib
import json
import os
import shutil
import sqlite3
import subprocess
import sys
from pathlib import Path

import pytest
from support_executor_status import database as database
from support_executor_status import install_package

CRATE = Path(__file__).resolve().parents[1] / "native/handoff-packet"
PLUGIN = "mir-lifecycle-hooks"


@pytest.fixture(scope="module")
def debug_binaries():
    if shutil.which("cargo") is None:
        pytest.skip("cargo unavailable")
    environment = dict(
        os.environ, CARGO_BUILD_JOBS=os.environ.get("CARGO_BUILD_JOBS", "4"),
        CARGO_TARGET_DIR=str(CRATE / "target"),
    )
    command = ["cargo", "build", "--offline", "--locked", "--bin", "mir", "--bin", "executor-query"]
    subprocess.run(command, cwd=CRATE, env=environment, check=True)
    return CRATE / "target/debug"


@pytest.mark.skipif(os.name != "posix", reason="account console uses Unix file resolution")
@pytest.mark.parametrize("action", ["status", "result", "cancel"])
def test_account_executor_matches_project_pin(
    tmp_path, database, debug_binaries, action,  # noqa: F811
):
    root = tmp_path.resolve()
    home = root / "capabilities"
    project = root / "project"
    scratch_home = root / "session"
    scratch_tmp = root / "tmp"
    routing = root / "routing.json"
    bin_dir = home / "active/plugins" / PLUGIN / "bin"
    for directory in (bin_dir, project / ".git", project / "tasks", scratch_home, scratch_tmp):
        directory.mkdir(parents=True)
    routing.write_text("{}", encoding="ascii")
    environment = {
        "MIR_CAPABILITY_HOME": str(home),
        "HOME": str(scratch_home),
        "TMPDIR": str(scratch_tmp),
        "PATH": "/usr/bin:/bin",
        "MIR_SUB_AGENT_POLICY": str(routing),
        "PYTHONIOENCODING": "utf-8:strict",
        "PYTHONDONTWRITEBYTECODE": "1",
    }

    cpu = os.uname().machine
    arch = "aarch64" if cpu == "arm64" else cpu
    platform = "apple-darwin" if sys.platform == "darwin" else "unknown-linux-gnu"
    triple = f"{arch}-{platform}"
    artifacts = {}
    for name in ("mir", "executor-query"):
        binary = bin_dir / name
        shutil.copy2(debug_binaries / name, binary)
        content = binary.read_bytes()
        row = {"size": len(content), "sha256": hashlib.sha256(content).hexdigest()}
        artifacts[name] = {
            "plugin": PLUGIN, "install_path": f"bin/{name}", "targets": {triple: row},
        }
    (home / "active.json").write_text(json.dumps({
        "schema_version": 2,
        "commit": "a" * 40,
        "materialized_root": str(home / "active"),
        "native_artifacts": artifacts,
    }), encoding="ascii")

    seed = root / "seed.db"
    shutil.copyfile(database, seed)
    with sqlite3.connect(seed) as db:
        db.execute(
            "UPDATE jobs SET status='completed', exit_code=17, stdout='sample stdout',"
            " stderr='sample stderr', duration_seconds=1.5, completed_at='2026-01-02'"
        )
        if action == "cancel":
            db.execute("UPDATE jobs SET status='running', completed_at=NULL")
    db_path = project / "tasks/jobs.db"
    shutil.copyfile(seed, db_path)
    args = [action, "--job-id", "fixture"]

    def capture(command):
        result = subprocess.run(command, cwd=project, env=environment, capture_output=True,
                                check=False)
        return result.stdout, result.stderr, result.returncode

    account = capture([str(bin_dir / "mir"), "executor", *args])
    account_database = db_path.read_bytes() if action == "cancel" else None
    shutil.copyfile(seed, db_path)
    install_package(project, bin_dir / "executor-query")
    pinned = capture([sys.executable, "-s", "-m", "tools.mir_executor", *args])
    assert account == pinned
    assert account[2] == 0, account
    if action == "result":
        for detail in (b"sample stdout", b"sample stderr", b"17"):
            assert detail in account[0]
    if action == "cancel":
        assert db_path.read_bytes() == account_database
        with sqlite3.connect(db_path) as db:
            assert db.execute("SELECT cancel_requested FROM jobs").fetchone() == (1,)
