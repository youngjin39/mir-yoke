"""Shared observable cases invoked by the Rust contract target, without pytest."""

import contextlib
import hashlib
import importlib.util
import io
import json
import os
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
RECEIPT = "mir-yoke-agent-command-receipt.json"


def snapshot(root):
    paths = [root, *root.rglob("*")]
    return {
        str(p.relative_to(root)): (
            p.read_bytes() if p.is_file() else None,
            p.lstat().st_mode,
            p.lstat().st_mtime_ns,
        )
        for p in paths
    }


def check_receipt(home, runtime, ext, selection, command, label):
    """The receipt lists exactly the selected files, each with its target and delivered digest."""
    receipt = json.loads((home / RECEIPT).read_text())
    expected = {f".{runtime}/agents/{n}.{ext}": f"agents/{n}.{ext}" for n in selection}
    if runtime == "claude":
        expected[command] = "commands/review-code.md"
    assert set(receipt["files"]) == set(expected), (label, runtime, "receipt entries", receipt)
    for source, target in expected.items():
        entry = receipt["files"][source]
        assert entry["target"] == target, (label, source, entry)
        digest = hashlib.sha256((home / target).read_bytes()).hexdigest()
        assert entry["sha256"] == digest, (label, source, entry)


def check_route(case_path, base, binary, route):
    case = json.loads(case_path.read_text())
    name = case_path.stem
    q = base / route
    provider = q / "provider"
    homes = [q / "claude", q / "codex"]
    for sub in ("config", ".claude/agents", ".codex/agents", ".claude/commands"):
        (provider / sub).mkdir(parents=True)
    for role in ("keep", "retire"):
        (provider / f".claude/agents/{role}.md").write_text(role + " instructions\n")
        (provider / f".codex/agents/{role}.toml").write_text(f'name = "{role}"\n')
    command = ".claude/commands/review-code.md"
    (provider / command).write_text("Review code.\n")
    cfg = {
        "agents": {"allowlist": [f".claude/agents/{n}.md" for n in ("keep", "retire")]},
        "commands": {"allowlist": {command: {}}},
        "profiles": {"packs": {"test": {"agents": [], "commands": [command]}}},
    }
    config = provider / "config/capability-sources.json"

    def select(roles):
        cfg["profiles"]["packs"]["test"]["agents"] = [f".claude/agents/{n}.md" for n in roles]
        config.write_text(json.dumps(cfg))

    spec = importlib.util.spec_from_file_location(
        "installer", ROOT / "scripts/install_user_runtime_agents.py"
    )
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    module.ROOT, module.CONFIG_PATH = provider, config
    module.source_commit = lambda: "a" * 40
    fake = q / "bin"
    fake.mkdir()
    git = fake / "git"
    git.write_text('#!/bin/sh\nif [ "$3" = rev-parse ]; then echo ' + "a" * 40 + "; fi\n")
    git.chmod(0o755)
    args = ["--claude-home", str(homes[0]), "--codex-home", str(homes[1])]

    def run(apply):
        flags = args + (["--apply"] if apply else [])
        if route == "python":
            out, err = io.StringIO(), io.StringIO()
            with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
                rc = module.windows_main(flags)
            return rc, out.getvalue(), err.getvalue()
        result = subprocess.run(
            [binary, str(provider), *flags],
            capture_output=True,
            text=True,
            env=dict(os.environ, PATH=str(fake) + os.pathsep + os.environ["PATH"]),
            check=False,
        )
        return result.returncode, result.stdout, result.stderr

    select(["keep", "retire"])
    assert run(True)[0] == 0
    for home, ext in zip(homes, ("md", "toml"), strict=True):
        (home / f"agents/unmanaged.{ext}").write_bytes(b"Owner only\n")
        if case["edit"]:
            target = home / f"agents/{case['edit']}.{ext}"
            target.write_bytes(target.read_bytes() + b"# Owner edit\n")
        if name == "no-receipt":
            (home / RECEIPT).unlink()
        if name == "invalid-receipt":
            receipt = json.loads((home / RECEIPT).read_text())
            receipt["files"][f".{'claude' if ext == 'md' else 'codex'}/agents/retire.{ext}"][
                "target"
            ] = "../outside"
            (home / RECEIPT).write_text(json.dumps(receipt))
    select(case["selection"])
    if name == "late-edit":
        if route == "native":
            return  # Rust exercises the native transaction after planning.
        remove = module.remove_stale_file

        def late(identity, item):
            (identity.path / item.target_relative).write_bytes(b"Late owner edit\n")
            remove(identity, item)

        module.remove_stale_file = late
        result = run(True)
        assert result[0] == 2 and case["expected_visible_result"]["error"] in result[2], result
        assert (homes[0] / "agents/keep.md").read_bytes() == b"Late owner edit\n"
        print(name, route, "PASS", flush=True)
        return
    before = [snapshot(h) for h in homes]
    dry = run(False)
    assert before == [snapshot(h) for h in homes], (name, route, "preview mutated tree")
    applied = run(True)
    expected = case["expected_visible_result"]
    assert dry[0] == applied[0] == expected["exit"], (name, route, dry, applied)
    if expected["exit"]:
        assert before == [snapshot(h) for h in homes]
        assert "invalid managed receipt entry" in applied[2]
        print(name, route, "PASS", flush=True)
        return
    for result in (dry, applied):
        report = json.loads(result[1])
        for runtime, home, ext in zip(("claude", "codex"), homes, ("md", "toml"), strict=True):
            assert report["planned_removals"][runtime] == [
                f".{runtime}/agents/{n}.{ext}" for n in expected["removals"]
            ]
            for role in expected["kept"]:
                assert (
                    result[2]
                    .splitlines()
                    .count(f"kept-locally-changed: {home}/agents/{role}.{ext}")
                    == 1
                ), result
    for i, (runtime, home, ext) in enumerate(
        zip(("claude", "codex"), homes, ("md", "toml"), strict=True)
    ):
        receipt = json.loads((home / RECEIPT).read_text())
        check_receipt(home, runtime, ext, case["selection"], command, (name, route))
        for role in ("keep", "retire", "unmanaged"):
            path = f"agents/{role}.{ext}"
            if role in expected["removals"]:
                assert not (home / path).exists()
            else:
                assert (home / path).read_bytes() == before[i][path][0]
            if role in expected["kept"]:
                assert f".{runtime}/{path}" not in receipt["files"]
        if runtime == "claude":
            assert (home / "commands/review-code.md").read_bytes() == b"Review code.\n"
    if name == "second-run":
        before = [snapshot(h) for h in homes]
        second_dry = run(False)
        assert before == [snapshot(h) for h in homes]
        second = run(True)
        for result in (second_dry, second):
            assert result[0] == 0 and "kept-locally-changed" not in result[2], result
            assert json.loads(result[1])["planned_removals"] == {"claude": [], "codex": []}
        for runtime, home, ext in zip(("claude", "codex"), homes, ("md", "toml"), strict=True):
            check_receipt(home, runtime, ext, case["selection"], command, (name, route, "second"))
        for i, home in enumerate(homes):
            assert (home / f"agents/retire.{('md', 'toml')[i]}").read_bytes() == before[i][
                f"agents/retire.{('md', 'toml')[i]}"
            ][0]
    print(name, route, "PASS", flush=True)


if __name__ == "__main__":
    for route in ("python", "native"):
        check_route(Path(sys.argv[1]), Path(sys.argv[2]), sys.argv[3], route)
