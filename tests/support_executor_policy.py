"""Pinned executor homes, declared policy and snapshots for the executor policy tests."""

from __future__ import annotations

import json
import os
import re
import runpy
import shutil
import sqlite3
import subprocess
import sys
from contextlib import closing
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[1]
CRATE = ROOT / "native/handoff-packet"
TRACE = runpy.run_path(str(ROOT / "tests/support/executor_decline_trace.py"))
decline_trace = TRACE["decline_trace"]
trace_details = TRACE["trace_details"]
SUPPORT = runpy.run_path(str(ROOT / "tests/fixtures/executor_execute_support.py"))
DISPATCH = runpy.run_path(str(ROOT / "tests/fixtures/executor_dispatch_cli_support.py"))


@pytest.fixture(scope="module")
def binary():
    if shutil.which("cargo") is None:
        pytest.skip("cargo unavailable")
    command = ["cargo", "build", "--release", "--locked", "--bin", "executor-query"]
    if os.environ.get("MIR_HANDOFF_CARGO_OFFLINE") == "1":
        command.append("--offline")
    subprocess.run(command, cwd=CRATE, check=True)
    target = Path(os.environ.get("CARGO_TARGET_DIR", "target"))
    if not target.is_absolute():
        target = CRATE / target
    return target / "release" / ("executor-query.exe" if os.name == "nt" else "executor-query")


def pinned_home(binary, tmp_path, case="success"):
    import hashlib

    root = tmp_path / "pinned home"
    launcher = SUPPORT["seed"](root, case)
    destination = root / ".mir/bin" / binary.name
    destination.parent.mkdir(parents=True)
    shutil.copy2(binary, destination)
    (destination.parent / "executor-query.json").write_text(
        json.dumps(
            {
                "path": destination.relative_to(root).as_posix(),
                "sha256": hashlib.sha256(destination.read_bytes()).hexdigest(),
            }
        ),
        encoding="utf-8",
    )
    environment = SUPPORT["environment"](root, case, launcher)
    for key in (
        "MIR_EXECUTOR_IMPL",
        "MIR_EXECUTOR_QUERY_IMPL",
        "MIR_EXECUTOR_EXECUTE_IMPL",
        "MIR_EXECUTOR_CANCEL_IMPL",
        "MIR_EXECUTOR_DISPATCH_IMPL",
        "MIR_EXECUTOR_RESUME_IMPL",
        "MIR_EXECUTOR_SWEEP_IMPL",
        "MIR_NATIVE_HOOKS",
    ):
        environment.pop(key, None)
    return root, launcher, environment


def invoke_pinned(root, environment, arguments, **kwargs):
    return subprocess.run(
        [sys.executable, "-m", "tools.mir_executor", *arguments],
        cwd=root,
        env=environment,
        timeout=60,
        check=False,
        **kwargs,
    )


def refusal_snapshot(root):
    """Include hooks, receipts, database bytes, symlinks and modes."""
    return {
        path.relative_to(root).as_posix(): (
            path.lstat().st_mode,
            os.readlink(path)
            if path.is_symlink()
            else path.read_bytes()
            if path.is_file()
            else None,
        )
        for path in root.rglob("*")
    }


# Finite equivalents of the admission rules of five projects, without
# consumer names, application packages, or a live family registry.
ORACLE = r"""import json
import pathlib
import subprocess
import sys
ROOT = pathlib.Path(__file__).resolve().parents[2]
POLICY = json.loads((ROOT / 'oracle-policy.json').read_text(encoding='utf-8'))
def fail(failure, values):
    message = failure['message'].format(**values)
    if failure.get('stderr'):
        print(failure['stderr'].format(**values), file=sys.stderr, end='')
    kind = failure['kind']
    if kind == 'SystemExit':
        raise SystemExit(int(message))
    raise {'ValueError': ValueError, 'ImportError': ImportError,
           'ModuleNotFoundError': ModuleNotFoundError}[kind](message)
def git_root(root):
    result = subprocess.run(['git', '-C', str(root), 'rev-parse', '--show-toplevel'],
                            capture_output=True, text=True, check=False)
    return pathlib.Path(result.stdout.strip()).resolve() if result.returncode == 0 else None
def evaluate(args, target, authorization=False):
    family = getattr(args, 'family', None)
    requested = pathlib.Path(target).resolve()
    cwd = pathlib.Path.cwd().resolve()
    values = dict(family=family, family_repr=repr(family), cwd=str(cwd),
                  config_root=str(ROOT), requested_root=str(requested))
    policy = POLICY
    rule = policy.get('family')
    if family is not None and rule:
        if rule['mode'] == 'reject':
            fail(rule['failure'], values)
        normalized = family
        if rule.get('normalization') == 'lower_underscores':
            normalized = normalized.lower().replace('_', '-')
        elif rule.get('normalization') == 'strip_lower':
            normalized = normalized.strip().lower()
        aliases = rule['aliases']
        values.update(normalized_repr=repr(normalized), known=', '.join(sorted(aliases)))
        if 'unavailable' in rule:
            fail(rule['unavailable'], values)
        if normalized not in aliases:
            key_error = rule.get('unknown_key_error', '{normalized_repr}').format(**values)
            values['key_error'] = str(KeyError(key_error))
            fail(rule['unknown'], values)
        family_root = pathlib.Path(aliases[normalized])
        if not family_root.is_absolute():
            family_root = ROOT / family_root
        family_root = family_root.resolve()
        values['family_root'] = str(family_root)
        if rule['mode'] == 'require_current':
            if family_root != requested:
                fail(rule['root_conflict'], values)
        else:
            if 'root_conflict' in rule and requested not in (cwd, family_root):
                fail(rule['root_conflict'], values)
            if not authorization:
                args.repo_root = family_root
    if 'repository_local' in policy:
        target_root = git_root(requested)
        if target_root is not None and (git_root(cwd) != target_root or requested != target_root):
            fail(policy['repository_local'], values)
def pre_execute(args, repo_root):
    evaluate(args, args.repo_root)
"""

UNKNOWN = {"kind": "ValueError", "message": "Unknown family {family_repr}; known: {known}."}


def configure(root, policy, bridge):
    path = root / "config/mir-executor.local.json"
    path.parent.mkdir(exist_ok=True)
    path.write_text(
        json.dumps({} if bridge else {"native_policy": {"version": 1, "target_admission": policy}}),
        encoding="utf-8",
    )
    local = root / "tools/mir_executor/local.py"
    if bridge:
        (root / "oracle-policy.json").write_text(json.dumps(policy), encoding="utf-8")
        local.write_text(
            ORACLE
            + (
                "\ndef authorize_target(home_root, target_root, args):\n"
                "    evaluate(args, target_root, authorization=True)\n"
                if policy.get("authorize_target")
                else ""
            ),
            encoding="utf-8",
        )
    else:
        local.unlink(missing_ok=True)


def invoke(binary, root, environment, arguments, *, cwd=None):
    environment = environment.copy()
    environment["MIR_EXECUTOR_PYTHON"] = sys.executable
    return subprocess.run(
        [str(binary), "--home-root", str(root), *arguments],
        cwd=cwd or root,
        env=environment,
        capture_output=True,
        timeout=45,
        check=False,
    )


def stream_bytes(value, root, launcher):
    # Mask only fixture identity and nondeterministic runtime values. Preserve
    # every other byte, including CRLF and trailing whitespace.
    for path, token in ((launcher, b"<codex>"), (root, b"<root>")):
        value = value.replace(repr(str(path))[1:-1].encode(), token)
        value = value.replace(str(path).encode(), token)
    value = re.sub(rb"duration=\d+\.\d+s", b"duration=<duration>s", value)
    return re.sub(rb"(?<=\[BACKGROUND\] job_id=)[0-9a-f]{32}", b"<job-id>", value)


GENERATOR = runpy.run_path(
    str(
        Path(__file__).resolve().parents[1]
        / "native/handoff-packet/tests/fixtures/generate_executor_hub_profile.py"
    )
)


def snapshot(root, launcher, result, dispatch):
    if dispatch:
        value = DISPATCH["snapshot"](root, result)
        value.pop("git_status")
    else:
        value = SUPPORT["snapshot"](root, launcher, result)
    for stream in ("stdout", "stderr"):
        normalized = stream_bytes(getattr(result, stream), root, launcher)
        if dispatch:
            normalized = re.sub(rb"""mir-wt-[^/\\\s"']+""", b"mir-wt-<temp>", normalized)
            normalized = re.sub(rb"\b[0-9a-f]{32}\b", b"<id>", normalized)
        value[stream + "_bytes"] = normalized
    return value


def jobs(root):
    if not (root / "tasks/jobs.db").exists():
        return []
    with sqlite3.connect(root / "tasks/jobs.db") as connection:
        connection.row_factory = sqlite3.Row
        return [dict(row) for row in connection.execute("SELECT * FROM jobs")]


def seed_agent(root, case):
    launcher, environment, arguments = DISPATCH["seed"](root, "success", SUPPORT)
    for flag in ("--model", "--reasoning-effort"):
        offset = arguments.index(flag)
        del arguments[offset : offset + 2]
    (root / "offline-policy.json").write_text(
        json.dumps(
            {
                "mode": "force_codex" if case == "forced_backend" else "select",
                "routing": {"default": {"model": "policy-model", "reasoning_effort": "medium"}},
            }
        ),
        encoding="utf-8",
    )
    agent = "offline-agent"
    definition = root / ".claude" / "agents" / f"{agent}.md"
    definition.parent.mkdir(parents=True)
    backend = "claude" if case in ("claude", "forced_backend") else "codex"
    definition.write_text(
        "---\nexecution_backend: "
        + backend
        + "\nmodel: agent-model\neffort: high\n"
        + ('disallowedTools: "Write,\n  Edit"\n' if case in ("read_only", "hook_read_only") else "")
        + "---\nOffline agent instructions.\n",
        encoding="utf-8",
    )
    (root / "brief.json").write_text(
        json.dumps({"expanded_goal": "offline fixture", "target_agent": agent}), encoding="utf-8"
    )
    if case == "missing":
        definition.unlink()
    elif case == "malformed_frontmatter":
        definition.write_text("Missing frontmatter.\n", encoding="utf-8")
    elif case in ("dynamic", "hook_read_only"):
        # Validation overrides the brief; the local route overrides the definition.
        (root / "brief.json").write_text(
            json.dumps({"expanded_goal": "offline fixture", "target_agent": "unused-agent"}),
            encoding="utf-8",
        )
        with (root / "tools" / "mir_executor" / "local.py").open("a", encoding="utf-8") as stream:
            stream.write(
                "\ndef validate_brief(*args):\n"
                "    return {'target_agent': 'offline-agent'}\n"
                "def resolve_agent_route(root, name):\n"
                "    from tools.mir_executor.dispatch import AgentRoute\n"
                "    assert name == 'offline-agent'\n"
                "    return AgentRoute(name, 'codex', 'hook-model', 'low',\n"
                "                      'offline-route', 'offline-digest',\n"
                "                      'Offline hook instructions.', 'workspace-write')\n"
            )
    elif case == "opaque_brief":
        with (root / "tools" / "mir_executor" / "local.py").open("a", encoding="utf-8") as stream:
            stream.write(
                "\nfrom types import SimpleNamespace\n"
                "VALIDATED = SimpleNamespace(target_agent='offline-agent')\n"
                "def validate_brief(*args):\n"
                "    return VALIDATED\n"
                "def render_brief(value, root):\n"
                "    assert value is VALIDATED\n"
                "    record('rendered_opaque_brief')\n"
                "    return 'Rendered offline brief.'\n"
            )
        (root / "brief.json").write_text(
            json.dumps({"expanded_goal": "offline fixture", "target_agent": "unused-agent"}),
            encoding="utf-8",
        )
    elif case == "invalid_hook":
        with (root / "tools" / "mir_executor" / "local.py").open("a", encoding="utf-8") as stream:
            stream.write(
                "\ndef resolve_agent_route(root, name):\n"
                "    return {'execution_backend': 'codex'}\n"
            )
    elif case == "hook_policy_update":
        with (root / "tools" / "mir_executor" / "local.py").open("a", encoding="utf-8") as stream:
            stream.write(
                "\ndef resolve_agent_route(root, name):\n"
                "    policy = root / 'offline-policy.json'\n"
                "    value = json.loads(policy.read_text(encoding='utf-8'))\n"
                "    value['routing']['default']['model'] = 'policy-after-hook'\n"
                "    policy.write_text(json.dumps(value), encoding='utf-8')\n"
                "    return None\n"
            )
    elif case in ("generated_read_only", "invalid_sandbox"):
        generated = root / ".codex" / "agents" / f"{agent}.toml"
        generated.parent.mkdir(parents=True)
        generated.write_text(
            'developer_instructions = "Generated offline instructions."\n'
            'sandbox_mode = "'
            + ("read-only" if case == "generated_read_only" else "invalid-mode")
            + '"\n',
            encoding="utf-8",
        )
    elif case == "command_precedence":
        arguments += ["--model", "command-model", "--reasoning-effort", "low"]

    server = DISPATCH["SERVER"].replace(
        "method = request.get('method')",
        "method = request.get('method')\n"
        "    with (root / 'provider-requests').open('a') as stream:\n"
        "        stream.write(json.dumps(request) + '\\n')",
    )
    (root / "server.py").write_text(server, encoding="utf-8")
    if launcher.suffix != ".cmd":
        launcher.write_text("#!/usr/bin/env python3\n" + server, encoding="utf-8")
    if case == "claude":
        # Reuse the portable launcher setup, then record the actual adapter argv.
        import sys

        source = (
            DISPATCH["CLAUDE_SERVER"]
            .replace("import os", "import os\nimport json\nimport sys")
            .replace(
                "Path('code.txt').write_text",
                "(root / 'provider-arguments').write_text(json.dumps(sys.argv[1:]))\n"
                "Path('code.txt').write_text",
            )
        )
        provider = root / "claude-server.py"
        provider.write_text(source, encoding="utf-8")
        command = root / ("fake-claude.cmd" if os.name == "nt" else "fake-claude")
        command.write_text(
            f'@"{sys.executable}" "{provider}" %*\n'
            if os.name == "nt"
            else "#!/usr/bin/env python3\n" + source,
            encoding="utf-8",
        )
        command.chmod(0o755)
        environment["CLAUDE_BIN"] = str(command)
    if case == "resume":
        arguments = DISPATCH["resume"](root, "current")
        with closing(sqlite3.connect(root / "tasks" / "jobs.db")) as connection, connection:
            options = json.loads(
                connection.execute("SELECT dispatch_options_json FROM jobs").fetchone()[0]
            )
            options["model"] = "saved-model"
            options["reasoning_effort"] = "low"
            connection.execute(
                "UPDATE jobs SET dispatch_options_json=?, target_agent=?, agent_definition_path=?",
                (
                    json.dumps(options),
                    "previous-agent",
                    str(Path(".claude") / "agents" / "previous-agent.md"),
                ),
            )
    return environment, arguments
