"""Stand-in helper, provider and transactions for the host approval route."""

from __future__ import annotations

import hashlib
import json
import os
import shutil
import stat
import subprocess
import sys
from collections.abc import Iterator
from contextlib import contextmanager
from copy import copy, deepcopy
from dataclasses import replace
from pathlib import Path
from tempfile import TemporaryDirectory
from types import SimpleNamespace
from typing import Any

import pytest

from mir.core.capabilities import manager as module
from mir.core.capabilities.config import (
    _COMMAND_DELIVERY,
    _MCP_COMPONENT_POLICY,
    _PLUGIN_COMPONENT_POLICY,
    _PROJECT_INTEGRATIONS,
    MCP_METADATA,
    MCP_NAME,
    load_capability_config,
    load_consumer_acknowledgements,
)
from mir.core.capabilities.host_approval_client import (
    HostApprovalClient,
    HostApprovalRefusal,
    VerifiedHostApproval,
)
from mir.core.capabilities.manager import CapabilityManager, GitClient

if os.name == "posix":
    import fcntl


FIXTURES = Path(__file__).resolve().parent / "fixtures" / "host-release-approval"
STAND_IN = FIXTURES / "stand-in.py"


def _line(value: object) -> bytes:
    return json.dumps(value, separators=(",", ":")).encode() + b"\n"


def _scenario(
    path: Path,
    request: bytes,
    reply: bytes,
    status: int = 0,
    *,
    structured: bool = False,
    **options: Any,
) -> None:
    if structured:
        request = json.dumps(json.loads(request), sort_keys=True, separators=(",", ":")).encode()
    (path / "scenario.json").write_text(
        json.dumps(
            {
                "request_digest": hashlib.sha256(request).hexdigest(),
                "reply": reply.hex(),
                "exit": status,
                "structured": structured,
                **options,
            }
        )
    )


MODE_REQUEST = _line({"version": 1, "request": {"op": "mode"}})

LEGACY = {
    "result": {"mode": "legacy", "account_home": None, "state_root": None, "capability_home": None}
}


@pytest.fixture
def scenario(monkeypatch: pytest.MonkeyPatch) -> Iterator[Path]:
    # The checkout's tests tree has trusted ancestors and keeps helpers outside system temp.
    with (
        TemporaryDirectory(prefix=".host-approval-", dir=FIXTURES.parent.parent) as work,
        TemporaryDirectory(prefix="ha-", dir="/tmp") as alias_dir,
        monkeypatch.context() as env,
    ):
        path = Path(work)
        helper = path / "stand-in"
        interpreter = Path(alias_dir) / "py"
        interpreter.symlink_to(Path(sys.executable).resolve())
        helper.write_bytes(os.fsencode(f"#!{interpreter} -IS\n") + STAND_IN.read_bytes())
        helper.chmod(0o700)
        env.chdir(path)
        env.setenv("MIR_HOST_APPROVAL_HELPER", os.fspath(helper))
        env.setenv("TEST_UNTRUSTED", "fixture")
        _scenario(path, MODE_REQUEST, _line(LEGACY))
        try:
            yield path
        finally:
            # A test's own monkeypatch saved this context's values as the originals: undo it
            # first, or its teardown writes the fixture's values back after this context restores.
            monkeypatch.undo()


CASES = json.loads((FIXTURES / "preview-cases.json").read_bytes())
ORIGIN = "https://github.com/fixture-lab/fixture-provider.git"
FETCH_ORIGIN = "https://github.com/fixture-lab/fixture-fetch.git"
NEXT_ORIGIN = "https://github.com/fixture-lab/fixture-next.git"
LOCKED, ACTIVE, REMOTE = ("a" * 40, "b" * 40, "c" * 40)
LOCK = ".mir/capability-lock.json"
CONFIG = "config/capability-sources.json"
CORE = "mir-core"
PEER = "fixture-peer"
COMMAND = ".claude/commands/fixture.md"


def put(root, relative, value):
    path = root / relative
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(value) if not isinstance(value, str) else value)
    return path


def provider(root, *, origin=ORIGIN, selected=CORE):
    profiles = ["code_app", "hybrid_pipeline", "infra_runtime", "content_workspace"]
    agents = [f".claude/agents/fixture-{index}.md" for index in range(len(profiles))]
    plugins = {name: {"path": f"plugins/{name}", "skills": [name]} for name in (CORE, PEER)}
    for agent in agents:
        put(root, agent, "# Fixture agent\n")
    for runtime in ("claude", "codex"):
        entries = []
        for name, plugin in plugins.items():
            manifest = {"name": name, "version": "1.0.0"}
            source = f"./{plugin['path']}"
            entry = {"name": name, "source": source, "version": "1.0.0"}
            if runtime == "codex":
                manifest["skills"] = "./skills/"
                entry = {
                    "name": name,
                    "source": {"source": "local", "path": source},
                    "policy": {"installation": "AVAILABLE", "authentication": "ON_INSTALL"},
                }
            put(root, f"{plugin['path']}/.{runtime}-plugin/plugin.json", manifest)
            put(root, f"{plugin['path']}/skills/{name}/SKILL.md", "# Fixture\n")
            entries.append(entry)
        marketplace = ".claude-plugin" if runtime == "claude" else ".agents/plugins"
        put(root, f"{marketplace}/marketplace.json", {"name": "mir-yoke", "plugins": entries})
    put(root, LOCK, {})
    return put(
        root,
        CONFIG,
        {
            "schema_version": 1,
            "source": {"url": origin, "ref": "main"},
            "plugins": plugins,
            "agents": {"allowlist": agents},
            "profiles": {
                "aliases": {"default": profiles[0]},
                "packs": {
                    name: {"plugins": list(dict.fromkeys((CORE, selected))), "agents": [agent]}
                    for name, agent in zip(profiles, agents, strict=True)
                },
            },
            "required_project_paths": ["AGENTS.md"],
            "runtime_support": {
                "supported": ["claude-code", "codex-cli", "codex-desktop"],
                "unsupported": {"codex-ide-extension": "fixture"},
            },
            "policy": {"activation_required_runtimes": ["codex-cli-desktop"]},
        },
    )


def schema4(root, *, hooks=False, malformed_ack=False):
    config = json.loads((root / CONFIG).read_bytes())
    config["schema_version"] = 4
    for metadata in config["plugins"].values():
        metadata["package_kind"] = "skills"
    if hooks:
        config["plugins"][PEER].update(
            package_kind="skills-hooks",
            hooks=["SessionStart", "UserPromptSubmit", "PreToolUse", "Stop"],
        )
        plugin = root / "plugins" / PEER
        put(plugin, "hooks/hooks.json", module._HOOKS_SCHEMA)
        launcher = Path(__file__).resolve().parents[1] / (
            "plugins/mir-lifecycle-hooks/hooks/windows_hook.py"
        )
        shutil.copyfile(launcher, plugin / "hooks/windows_hook.py")
    if malformed_ack:
        config["active_package_digest_acknowledgements"] = {PEER: "bad"}
    config["plugin_component_policy"] = _PLUGIN_COMPONENT_POLICY
    config["project_integrations"] = _PROJECT_INTEGRATIONS
    config["commands"] = {"delivery": _COMMAND_DELIVERY, "allowlist": {COMMAND: f"{CORE}:{CORE}"}}
    config["agents"]["provider_local"] = []
    config["policy"]["activation_required_runtimes"].insert(0, "claude-code")
    for pack in config["profiles"]["packs"].values():
        pack["commands"] = [COMMAND]
    put(root, COMMAND, "# Fixture command\n")
    for required in (
        "config/project-hooks.json",
        ".claude/settings.json",
        ".codex/hooks.json",
        ".codex/config.toml",
    ):
        config["required_project_paths"].append(required)
        put(root, required, "")
    return put(root, CONFIG, config)


def snapshot(root, *, exclude=None):
    entries = {}
    for path in (root, *sorted(root.rglob("*"))):
        if exclude is not None and path.is_relative_to(exclude):
            continue
        info = path.lstat()
        contents = (
            os.readlink(path)
            if path.is_symlink()
            else path.read_bytes()
            if stat.S_ISREG(info.st_mode)
            else None
        )
        entries[path.relative_to(root)] = (
            info.st_mode,
            info.st_ino,
            info.st_mtime_ns,
            info.st_ctime_ns,
            contents,
        )
    return entries


class Preview:
    def __init__(self, root, export_root):
        self.root = root
        self.outside = root.with_name("outside")
        self.outside.mkdir()
        self.sentinel = put(self.outside, "sentinel", "outside export\n")
        self.account = root / "account"
        self.state = self.account / "state"
        self.capability = root / "capability"
        self.project = root / "project"
        self.provider = root / "provider"
        self.next_provider = root / "next-provider"
        self.export_root = export_root
        self.scratch = export_root / "export"
        self.control = root / "control"
        for directory in (self.state, self.capability, self.control, self.project):
            directory.mkdir(parents=True)
        config = provider(self.provider)
        put(self.project, CONFIG, config.read_text())
        put(self.project, "AGENTS.md", "# Fixture\n")
        provider(self.next_provider, origin=NEXT_ORIGIN, selected=PEER)
        self.helper = self.control / "verifier"
        self.helper.write_bytes(b"#!./py -BIS\n" + (FIXTURES / "stand-in.py").read_bytes())
        self.helper.chmod(0o700)
        (self.control / "py").symlink_to(sys.executable)
        self.pin = hashlib.sha256(self.helper.read_bytes()).hexdigest()
        self.fetches = []
        self.resolutions = []
        self.environments = []
        self.after_fetch = lambda: None
        self.fetched = {}
        self.git_executables = []

    def snapshot(self):
        return snapshot(self.root.parent, exclude=self.export_root)

    @contextmanager
    def tempdir(self, *, prefix, dir=None):
        assert prefix == "mir-capability-check-"
        assert dir is None or dir == self.export_root
        self.scratch.mkdir()
        try:
            yield str(self.scratch)
        finally:
            shutil.rmtree(self.scratch)

    def run(self, args, *, cwd, env, **kwargs):
        self.git_executables.append(args[0])
        self.environments.append(env)
        if args[1] == "ls-remote":
            if args[0] == "/usr/bin/git":
                assert cwd == Path("/")
        else:
            assert cwd.is_relative_to(self.scratch)
        if "GIT_TRACE" in env:
            Path(env["GIT_TRACE"]).write_text("trace\n")
        if "GIT_DIR" in env:
            Path(env["GIT_DIR"]).write_text("git dir\n")
        output = ""
        if args[1] == "ls-remote":
            self.resolutions.append(args[3])
            output = f"{REMOTE}\trefs/heads/main\n"
        elif args[1] == "init":
            (cwd / ".git").mkdir()
        elif args[1:3] == ["remote", "add"]:
            assert args[3] == "origin"
        elif args[1:3] == ["remote", "get-url"]:
            assert args[3:] == ["origin"]
            output = f"{FETCH_ORIGIN}\n"
        elif "fetch" in args:
            self.fetched[cwd] = args[-1]
            self.fetches.append(args[-1])
            self.after_fetch()
        elif args[1] == "rev-parse":
            assert args[2:] == ["FETCH_HEAD^{commit}"]
            output = f"{self.fetched[cwd]}\n"
        elif args[1] == "ls-tree" and "-z" in args:
            output = "".join(f"100644 blob x\t{path}\0" for path in args[args.index("--") + 1 :])
        elif "checkout" in args:
            source = self.next_provider if self.fetched[cwd] == REMOTE else self.provider
            for relative in args[args.index("--") + 1 :]:
                src, dst = source / relative, cwd / relative
                dst.parent.mkdir(parents=True, exist_ok=True)
                if src.is_dir():
                    shutil.copytree(src, dst)
                else:
                    shutil.copyfile(src, dst)
        else:
            assert args[1:3] == ["ls-tree", "--name-only"], args
        return subprocess.CompletedProcess(args, 0, output, "")

    def client(self, *, mode="converted", reply="approved", commit=REMOTE, union=(CORE,)):
        def scenario(operation, body, **fields):
            request = {"version": 1, "request": {"op": operation, **fields}}
            frame = json.dumps(request, sort_keys=True, separators=(",", ":")).encode()
            return {
                "structured": True,
                "request_digest": hashlib.sha256(frame).hexdigest(),
                "reply": (json.dumps(body) + "\n").encode().hex(),
                "exit": 2 if body.get("reason") == "invalid_wire" else 0,
                "witness": False,
            }

        def hexpath(path):
            return os.fsencode(path).hex()

        checkout = self.scratch / "checkout"
        mode_body = CASES["mode"].get(
            mode,
            {
                "result": {
                    "mode": "converted",
                    "account_home": hexpath(self.account),
                    "state_root": hexpath(self.state),
                    "capability_home": hexpath(self.capability),
                }
            },
        )
        put(
            self.control,
            "scenario.json",
            {
                "operations": {
                    "mode": scenario("mode", mode_body),
                    "preview": scenario(
                        "preview",
                        CASES["preview"][reply],
                        inputs={
                            "export_tree": hexpath(checkout),
                            "lock_path": hexpath(checkout / LOCK),
                            "actual_origin": FETCH_ORIGIN,
                            "fetched_commit": commit,
                            "registration_union": sorted(union),
                            "plugin_paths": {
                                name: hexpath(f"plugins/{name}") for name in (CORE, PEER)
                            },
                        },
                    ),
                }
            },
        )
        return HostApprovalClient(self.helper, self.pin)

    def manager(self, client=None, **options):
        if client is not None:
            options["host_approval_client"] = client
        return CapabilityManager(self.project, **options)

    def peer_registry(self, *, current=False):
        peer = {
            "commit": ACTIVE,
            "profile": "code_app",
            "plugins": {PEER: "d" * 64},
            "binding": "e" * 64,
        }
        consumers = {str(self.root / "peer"): peer}
        if current:
            consumers[str(self.project)] = {**peer, "commit": LOCKED}
        registry = put(
            self.capability,
            "consumers.json",
            {
                "schema_version": 3,
                "active_commit": ACTIVE,
                "consumers": consumers,
            },
        )
        ledger = put(
            self.capability,
            "consumer-bindings.json",
            {
                "schema_version": 1,
                "consumers": dict.fromkeys(consumers, "e" * 64),
            },
        )
        ledger.chmod(0o600)
        return registry


@contextmanager
def unchanged(work):
    before = work.snapshot()
    try:
        yield
    finally:
        assert work.snapshot() == before, "protected snapshot changed"


def unexpected(*args, **kwargs):
    pytest.fail("unexpected legacy discovery, ACK, or apply call")


@pytest.fixture
def converted_guard(tmp_path, monkeypatch, request):
    export_root = tmp_path / "exports"
    export_root.mkdir()
    work = Preview(tmp_path / "work", export_root)
    if project_name := getattr(request, "param", None):
        project = work.project.with_name(project_name)
        work.project.rename(project)
        work.project = project
    monkeypatch.setenv("HOME", str(work.account))
    for variable in ("CODEX_HOME", "CLAUDE_CONFIG_DIR", "MIR_CAPABILITY_HOME"):
        monkeypatch.delenv(variable, raising=False)
    client = SimpleNamespace(
        mode=lambda: SimpleNamespace(
            mode="converted",
            account_home=os.fsencode(work.account),
            state_root=os.fsencode(work.state),
            capability_home=os.fsencode(work.capability),
        ),
        admit=unexpected,
    )
    monkeypatch.setattr(subprocess, "run", unexpected)
    monkeypatch.setattr(subprocess, "Popen", unexpected)
    manager = work.manager(client)
    return work, manager, client


@pytest.fixture
def converted_plan(converted_guard):
    work, manager, _ = converted_guard
    candidate = replace(
        load_capability_config(schema4(work.next_provider)), source_url=manager.config.source_url
    )
    return work, manager, candidate


def planning_inputs(work, *, schema=2):
    return {
        "registry": {"schema_version": schema, "consumers": {}},
        "bindings": {},
        "project_locks": {str(work.project): None},
        "verified_project_paths": {str(work.project): None},
        "verified_active_trees": {},
    }


def captured_enrollment(config, entry, *, binding=None):
    plugins = {
        name: {"path": config.plugins[name], "sha256": digest}
        for name, digest in entry["plugins"].items()
    }
    lock = {
        "schema_version": 1,
        "source": {"url": config.source_url, "ref": config.source_ref, "commit": entry["commit"]},
        "profile": entry["profile"],
        "plugins": plugins,
        "agents": {
            path: {"project_path": path, "sha256": "a" * 64}
            for path in config.resolve_profile(entry["profile"])[1].agents
        },
        "registration": {"status": "active"},
        "synced_at": "fixture",
    }
    if binding is not None:
        lock.update(schema_version=2, consumer_binding=binding)
        for name, metadata in plugins.items():
            metadata["package_kind"] = config.plugin_kinds[name]
    return json.dumps(lock).encode()


def admission_verdict(work):
    root = work.state.stat()
    return VerifiedHostApproval(
        approval_id="f" * 64,
        _capability_home=os.fsencode(work.capability),
        root_identity={"device": root.st_dev, "inode": root.st_ino},
        exact_tags={
            "refs/tags/fixture": {
                "tag": "fixture",
                "annotated": True,
                "peeled_commit": REMOTE,
                "lightweight_target_type": None,
            }
        },
    )


def admit_captures(work, manager, client, candidate, hashes, captures, **guard):
    lock = work.capability / ".apply.lock"

    def capture():
        assert lock.is_dir()
        return captures

    enter = (
        manager._converted_guarded_admission_with_lease
        if guard
        else manager._converted_guarded_admission
    )
    return enter(
        candidate,
        "code_app",
        [CORE],
        hashes,
        client=client,
        capture=capture,
        export_tree=work.next_provider,
        export_lock=work.next_provider / LOCK,
        export_proof=(FETCH_ORIGIN, REMOTE),
        **guard,
    )


def fixture_plugin_listing(runtime, rows, *, source):
    if runtime == "claude-code":
        builtin = {"id": f"{CORE}@builtin", "version": "1.0.0", "scope": "user", "enabled": True}
        return [builtin, *rows]
    return {
        "installed": [
            {
                "pluginId": f"{row['name']}@{row['marketplaceName']}",
                "installed": True,
                "source": {"source": "local", "path": f"./plugins/{row['name']}"},
                "marketplaceSource": {"sourceType": "local", "source": source},
                **row,
            }
            for row in rows
        ],
        "available": [],
    }


def fixture_marketplace_listing(runtime, source, *, foreign_source=None):
    markets = [
        (name, path)
        for name, path in (("mir-yoke", source), ("other", foreign_source))
        if path is not None
    ]
    if runtime == "claude-code":
        return [
            {"name": name, "source": "local", "path": path, "installLocation": path}
            for name, path in markets
        ]
    return {
        "marketplaces": [
            {
                "name": name,
                "root": path,
                "marketplaceSource": {"sourceType": "local", "source": path},
            }
            for name, path in markets
        ],
    }


def add_fixture_mcp(export, config):
    server = MCP_NAME
    config.update(schema_version=5, plugin_component_policy=_MCP_COMPONENT_POLICY)
    config["plugins"][server] = MCP_METADATA
    put(export, CONFIG, config)
    candidate = load_capability_config(export / CONFIG)
    plugin = export / candidate.plugins[server]
    for relative in MCP_METADATA["files"]:
        put(plugin, relative, "# Fixture\n")
    for runtime, marketplace in zip(("claude", "codex"), module._MARKETPLACE_PATHS, strict=True):
        manifest = {
            "name": server,
            "version": "1.0.0",
            "description": "Fixture server",
            "mcpServers": f"./.mcp.{runtime}.json",
        }
        entry = {"name": server, "source": f"./{candidate.plugins[server]}", "version": "1.0.0"}
        extra = {"type": "stdio"}
        if runtime == "codex":
            manifest.update(
                author={"name": "Fixture"},
                interface={"displayName": "Fixture", "shortDescription": "Fixture"},
            )
            entry = {
                "name": server,
                "source": {"source": "local", "path": entry["source"]},
                "policy": {"installation": "AVAILABLE", "authentication": "ON_INSTALL"},
            }
            extra = {"env_vars": []}
        put(plugin, f".{runtime}-plugin/plugin.json", manifest)
        put(
            plugin,
            f".mcp.{runtime}.json",
            json.dumps(
                {"mcpServers": {server: {**module.MCP_LAUNCHERS[runtime], **extra}}}, indent=2
            )
            + "\n",
        )
        market = json.loads((export / marketplace).read_bytes())
        market["plugins"].append(entry)
        put(export, marketplace, market)
    return candidate


@pytest.fixture
def commit_checkpoint(converted_plan, converted_guard):
    work, manager, candidate = converted_plan
    _, _, client = converted_guard
    work.state.chmod(0o700)
    requests = []

    def admit(inputs):
        requests.append(inputs)
        return admission_verdict(work)

    client.admit = admit
    admission = admit_captures(
        work, manager, client, candidate, {CORE: "a" * 64}, planning_inputs(work)
    )
    published = work.root / "published"
    shutil.copytree(work.next_provider, published)

    def enter(commit):
        return manager._converted_commit(
            admission, candidate, published_root=published, client=commit
        )

    return work, manager, candidate, admission, requests[0], published, enter


@contextmanager
def competing_root_lock(state):
    fd = os.open(state, os.O_RDONLY | os.O_DIRECTORY)
    try:
        yield lambda: fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
    finally:
        os.close(fd)


def standalone_stage(work, manager, admission, candidate, client):
    stage_parent = work.capability / "stage"
    stage_parent.mkdir(exist_ok=True)
    return manager._converted_stage(
        admission,
        candidate,
        export_tree=work.next_provider,
        stage_parent=stage_parent,
        view_parent=work.export_root,
        client=client,
        native_records={},
        target="aarch64-apple-darwin",
        enabled=True,
        reader=unexpected,
        source_commit=REMOTE,
        probe=unexpected,
    )


@pytest.fixture
def prior_checkpoint(converted_plan, converted_guard, monkeypatch):
    work, manager, candidate = converted_plan
    _, _, client = converted_guard
    pending = "e" * 64
    selection = put(work.state, "selection.json", {"approval_id": pending})
    expected_id = "d" * 64
    metadata = {
        "provider": ORIGIN,
        "export_commit": ACTIVE,
        "source_commit": LOCKED,
        "release_kind": "stable",
        "release_tag": "fixture-old",
    }
    calls = []

    def active(approval_id, receipt, tree):
        calls.append((approval_id, receipt, tree))
        if approval_id != expected_id:
            raise HostApprovalRefusal("mismatch", "approval-id")
        if receipt != metadata:
            raise HostApprovalRefusal("mismatch", "fixture-receipt-metadata")
        return VerifiedHostApproval(approval_id=expected_id)

    client.active = active
    for name in (
        "_converted_stage",
        "_converted_registration_plan",
        "_install_and_verify",
        "_rollback_runtime_registration",
        "_consumer_digest_acknowledgements",
        "_read_preview_file",
        "_active_config_path",
    ):
        monkeypatch.setattr(manager, name, unexpected)
    recovery_writers = module._atomic_write_bytes, os.replace
    monkeypatch.setattr(module, "_atomic_write_json", unexpected)
    monkeypatch.setattr(module, "_atomic_write_bytes", unexpected)
    monkeypatch.setattr(module, "load_consumer_acknowledgements", unexpected)
    monkeypatch.setattr(module.os, "replace", unexpected)
    monkeypatch.setattr(module, "warm_artifacts", unexpected)

    def capture(*, empty=False):
        captures = planning_inputs(work, schema=3)
        prior = dict(
            captures,
            host_mode="converted",
            active_exists=False,
            receipt=None,
            active_config=None,
            materialized_plugins={},
            runtime_registration={},
        )
        if empty:
            return prior
        schema4(work.provider)
        shutil.copytree(work.provider, manager.active_path)
        config_path = manager.active_path / CONFIG
        data = config_path.read_bytes()
        config = load_capability_config(config_path)
        materialized = {
            name: module._tree_digest(manager.active_path / path)
            for name, path in config.plugins.items()
        }
        plugins = {CORE: materialized[CORE]}
        receipt = dict(
            metadata,
            schema_version=3,
            approval_id=expected_id,
            commit=ACTIVE,
            source_url=ORIGIN,
            config_sha256=hashlib.sha256(data).hexdigest(),
            materialized_root=str(manager.active_path),
            plugins=plugins,
            materialized_plugins=materialized,
        )
        key, binding = str(work.project), "a" * 64
        row = {"commit": ACTIVE, "profile": "code_app", "plugins": plugins, "binding": binding}
        lock = captured_enrollment(config, row, binding=binding)
        prior["registry"].update(active_commit=ACTIVE, active_plugins=plugins, consumers={key: row})
        prior["bindings"][key] = binding
        prior["project_locks"][key] = prior["verified_project_paths"][key] = lock
        prior["verified_active_trees"][key] = lock
        put(manager.capability_home, "active.json", receipt)
        prior.update(
            active_exists=True,
            receipt=manager.active_receipt_path.read_bytes(),
            active_config=data,
            materialized_plugins=materialized.copy(),
            runtime_registration={
                runtime: ("mir-yoke", str(manager.active_path), (CORE,))
                for runtime in module._RUNTIMES
            },
        )
        return prior

    def verify(prior):
        old_config = manager.config
        with manager._converted_apply_guard(), unchanged(work), monkeypatch.context() as patch:
            patch.setattr(subprocess, "Popen", unexpected)
            try:
                return manager._verify_converted_prior(prior, client=client)
            finally:
                assert manager.config is old_config
                assert candidate.active_digest_acknowledgements == {}

    return SimpleNamespace(
        capture=capture,
        verify=verify,
        work=work,
        manager=manager,
        client=client,
        approval_id=expected_id,
        pending=pending,
        selection=selection,
        calls=calls,
        metadata=metadata,
        recovery_writers=recovery_writers,
    )


@pytest.fixture
def legacy_prior(prior_checkpoint):
    state = prior_checkpoint

    def capture(receipt_schema=2, *, registry_schema=None, acks=None):
        prior = state.capture()
        path = state.manager.active_path / CONFIG
        receipt = json.loads(prior["receipt"])
        payload = json.loads(prior["active_config"])
        materialized = prior["materialized_plugins"]
        if receipt_schema == 1:
            payload = json.loads(provider(state.work.provider).read_bytes())
        if acks:
            payload["schema_version"] = 5
            payload["plugins"][PEER].update(
                package_kind="skills-hooks",
                hooks=["SessionStart", "UserPromptSubmit", "PreToolUse", "Stop"],
            )
            payload["plugins"][MCP_NAME] = MCP_METADATA
            payload["plugin_component_policy"] = _MCP_COMPONENT_POLICY
            materialized[MCP_NAME] = "c" * 64
        contents = json.dumps(payload).encode()
        config = load_capability_config(path, text=contents)
        verifier = copy(state.manager)
        verifier.config = config
        key = str(state.work.project)
        registry_schema = receipt_schema if registry_schema is None else registry_schema
        plugins = {CORE: materialized[CORE]}
        row = {"commit": ACTIVE, "profile": "code_app", "plugins": plugins}
        if acks:
            plugins.update({name: materialized[name] for name in (PEER, MCP_NAME)})
        binding = "a" * 64 if registry_schema == 3 or acks else None
        if binding:
            row["binding"] = binding
        lock = json.loads(captured_enrollment(config, row, binding=binding))
        if acks:
            lock["plugins"][MCP_NAME] = verifier._plugin_metadata(MCP_NAME, materialized[MCP_NAME])
        marketplaces = dict.fromkeys(module._MARKETPLACE_PATHS, "b" * 64)
        if lock["schema_version"] == 2:
            lock["marketplaces"] = {
                name: {"sha256": digest} for name, digest in marketplaces.items()
            }
        lock_bytes = json.dumps(lock).encode()
        for name in ("approval_id", *state.metadata):
            del receipt[name]
        receipt.update(
            schema_version=receipt_schema,
            config_sha256=hashlib.sha256(contents).hexdigest(),
            plugins=plugins,
            materialized_plugins=materialized.copy(),
            marketplaces={name: {"sha256": digest} for name, digest in marketplaces.items()},
        )
        if receipt_schema == 1:
            del receipt["marketplaces"], receipt["materialized_plugins"]
        local = {PEER: "f" * 64} if acks else {}
        if acks:
            receipt["mcp_packages"] = verifier._mcp_packages(materialized)
            if acks == "mcp-only":
                receipt["mcp_digest_acknowledgements"] = {MCP_NAME: materialized[MCP_NAME]}
            else:
                receipt["consumer_digest_acknowledgements"] = {
                    name: materialized[name] for name in (PEER, MCP_NAME)
                }
        prior.update(
            host_mode="legacy",
            active_config=contents,
            legacy_marketplaces=marketplaces,
            legacy_native={},
            local_hook_acks=local,
            receipt=json.dumps(receipt).encode(),
            registry={
                "schema_version": registry_schema,
                "active_commit": ACTIVE,
                "consumers": {key: row},
            },
            bindings={key: binding} if binding else {},
            project_locks={key: lock_bytes},
            verified_project_paths={key: lock_bytes},
            verified_active_trees={key: lock_bytes},
            runtime_registration={
                runtime: ("mir-yoke", str(state.manager.active_path), tuple(sorted(plugins)))
                for runtime in config.required_runtimes
            },
        )
        if registry_schema != 1:
            prior["registry"]["active_plugins"] = plugins.copy()
        return prior

    return capture


_FIXTURE_CLI_VERSIONS = dict(zip(module._RUNTIMES, ("2.1.335", "0.174.0"), strict=True))


def fixture_operation_inputs(work, manager, **overrides):
    stage = work.capability / "stage"
    stage.mkdir(exist_ok=True)
    claude, codex = module._RUNTIMES
    if "executables" not in overrides:
        overrides["executables"] = {
            runtime: put(work.control, name, "fixture executable")
            for runtime, name in ((claude, "fixture-c"), (codex, "fixture-x"))
        }
    runtime_sets = (
        overrides.pop("runtimes", module._RUNTIMES),
        overrides.pop("prior_runtimes", ()),
    )
    observe = overrides.pop("observe_version", lambda runtime, path: _FIXTURE_CLI_VERSIONS[runtime])
    cached = overrides.pop("cached_temp", None)
    compensate = overrides.pop("compensate", False)
    raw = module._ConvertedOperationInputs(
        **(
            dict(
                homes={claude: work.account / ".claude", codex: work.account / ".codex"},
                cwd=work.control,
                environment={"LC_ALL": "C"},
                runner=unexpected,
                export_parent=work.export_root,
                view_parent=work.outside,
                stage_parent=stage,
            )
            | overrides
        )
    )
    options = {"compensate": True} if compensate else {}
    return manager._converted_operation_inputs(raw, runtime_sets, observe, cached, **options)


@pytest.fixture
def guarded_prior(prior_checkpoint, monkeypatch):
    state = prior_checkpoint
    manager = state.manager

    def read_runtime_config(path, **options):
        assert path == state.work.account / ".codex/config.toml"
        return CapabilityManager._read_preview_file(manager, path, **options)

    monkeypatch.setattr(manager, "_read_preview_file", read_runtime_config)

    def read_local_acks(path):
        assert path.is_relative_to(state.work.export_root)
        return load_consumer_acknowledgements(path)

    monkeypatch.setattr(module, "load_consumer_acknowledgements", read_local_acks)

    def install(prior):
        put(manager.registry_path.parent, manager.registry_path.name, prior["registry"])
        put(
            manager.consumer_bindings_path.parent,
            manager.consumer_bindings_path.name,
            {"schema_version": 1, "consumers": prior["bindings"]},
        ).chmod(0o600)
        if prior["receipt"] is not None:
            manager.active_receipt_path.write_bytes(prior["receipt"])
            (manager.active_path / CONFIG).write_bytes(prior["active_config"])
            if prior["host_mode"] == "converted":
                restrict_prior_marketplaces(manager, json.loads(prior["receipt"])["plugins"])
        lock = prior["project_locks"][str(manager.project_root)]
        if lock is not None:
            manager.lock_path.parent.mkdir(exist_ok=True)
            manager.lock_path.write_bytes(lock)

    def verify(prior):
        inputs = installed_prior_runtime_inputs(state, prior)
        with manager._converted_apply_guard() as lease:
            return manager._capture_and_verify_converted_prior(
                prior, inputs=inputs, lease=lease, client=state.client
            )

    return state, install, verify


def installed_prior_runtime_inputs(state, prior):
    registration = prior["runtime_registration"]
    return prior_runtime_inputs(
        state, registration, {runtime: row[2] for runtime, row in registration.items()}, []
    )


def prior_runtime_inputs(
    state,
    markets,
    plugins,
    calls,
    *,
    claude_rows=None,
    codex_rows=None,
    codex_plugins=None,
    codex_source=None,
    missing_market_source=None,
):
    work, manager = state.work, state.manager
    claude, codex = module._RUNTIMES
    sources = {
        claude: {
            "name": "mir-yoke",
            "source": "directory",
            "path": str(manager.active_path),
            "installLocation": str(manager.active_path),
        },
        codex: {
            "name": "mir-yoke",
            "root": str(manager.active_path),
            "marketplaceSource": {"sourceType": "local", "source": str(manager.active_path)},
        },
    }
    if missing_market_source is not None:
        field = "source" if missing_market_source == claude else "marketplaceSource"
        del sources[missing_market_source][field]

    def run(argv, **options):
        runtime = {"fixture-c": claude, "fixture-x": codex}[Path(argv[0]).name]
        assert options["cwd"] == work.control
        args = tuple(argv[1:])
        calls.append((runtime, args))
        if args == ("plugin", "marketplace", "list", "--json"):
            market_rows = [sources[runtime]] if runtime in markets else []
            payload = {"marketplaces": market_rows} if runtime == codex else market_rows
        else:
            assert args == ("plugin", "list", "--json")
            if runtime == codex:
                payload = fixture_plugin_listing(runtime, rows, source=str(manager.active_path))
                if codex_rows is not None:
                    payload["installed"] = codex_rows
            else:
                payload = (
                    claude_rows
                    if claude_rows is not None
                    else [
                        {"id": f"{name}@mir-yoke", "enabled": True, "scope": "user"}
                        for name in plugins.get(runtime, ())
                    ]
                )
        return subprocess.CompletedProcess(argv, 0, stdout=json.dumps(payload))

    for home in (work.account / ".claude", work.account / ".codex"):
        home.mkdir(exist_ok=True)
    rows = [
        {"name": name, "marketplaceName": "mir-yoke", "enabled": True}
        for name in plugins.get(codex, ())
    ]
    if codex_plugins is None:
        codex_plugins = {row["name"]: row["enabled"] for row in rows}
    config = ""
    if codex in markets:
        config = (
            '[marketplaces.mir-yoke]\nsource_type = "local"\n'
            f"source = {json.dumps(codex_source or str(manager.active_path))}\n"
        )
    config += "".join(
        f'[plugins."{name}@mir-yoke"]\nenabled = {json.dumps(enabled)}\n'
        for name, enabled in codex_plugins.items()
    )
    if config:
        put(work.account / ".codex", "config.toml", config)
    return fixture_operation_inputs(work, manager, runner=run, view_parent=work.export_root)


def restrict_prior_marketplaces(manager, names):
    for relative in module._MARKETPLACE_PATHS:
        path = manager.active_path / relative
        document = json.loads(path.read_bytes())
        document["plugins"] = [entry for entry in document["plugins"] if entry["name"] in names]
        put(path.parent, path.name, document)


def lagging_row(prior, key, plugins, *, binding="b" * 64, commit=LOCKED):
    row = {"commit": commit, "profile": "retired-profile", "plugins": plugins, "binding": binding}
    prior["registry"]["consumers"][key] = row
    prior["bindings"][key] = binding
    return row


@pytest.fixture
def prepared_candidate(guarded_prior, monkeypatch):
    state, install, _ = guarded_prior
    work, manager, client = state.work, state.manager, state.client
    trace, continuations = [], []
    guard_path = work.capability / ".apply.lock"
    schema4(work.project)
    # Reloading the enrollment under the guard must see this configuration.
    next_config = json.loads((work.next_provider / CONFIG).read_bytes())
    next_config["source"]["url"] = ORIGIN
    next_config["active_package_digest_acknowledgements"] = {PEER: "bad"}
    put(work.next_provider, CONFIG, next_config)
    monkeypatch.setattr(manager, "git", GitClient(work.run, env={}))
    monkeypatch.delattr(manager, "_converted_registration_plan")
    monkeypatch.setattr(
        module,
        "tempfile",
        SimpleNamespace(TemporaryDirectory=work.tempdir, gettempdir=lambda: str(work.export_root)),
    )

    def enroll(prior, *, lagging=False, peers=()):
        if prior["receipt"] is not None:
            key = str(work.project)
            row = prior["registry"]["consumers"][key]
            config = load_capability_config(work.project / CONFIG)
            if lagging:
                row["commit"] = LOCKED
                config = replace(config, source_url=NEXT_ORIGIN, source_ref="fixture-old")
            lock = json.loads(captured_enrollment(config, row, binding=row["binding"]))
            for agent, record in lock["agents"].items():
                target = put(work.project, agent, (work.provider / agent).read_text())
                record["sha256"] = hashlib.sha256(target.read_bytes()).hexdigest()
            lock = json.dumps(lock).encode()
            prior["project_locks"][key] = prior["verified_project_paths"][key] = lock
            for peer in peers:
                lagging_row(prior, str(work.root / f"lagging-{peer}"), {CORE: "0" * 64})
        install(prior)
        return prior

    def prepare(prior, operation, *, git=work.run, refuse=False, publication=None, **guard):
        inputs = installed_prior_runtime_inputs(state, prior)
        if publication is not None:
            inputs = inputs._replace(
                target="aarch64-apple-darwin", reader=publication.reader, probe=publication.probe
            )
        runtime_run = inputs.runner

        def run(argv, **options):
            assert guard_path.is_dir()
            if argv[0] == "/usr/bin/git":
                trace.append(("git", argv[1]))
                return git(argv, **options)
            trace.append(("prior", argv[1]))
            return runtime_run(argv, **options)

        def admit(proof):
            assert guard_path.is_dir()
            assert proof["export_tree"].is_dir()
            assert proof["lock_path"].is_file()
            assert proof["actual_origin"] == FETCH_ORIGIN
            trace.append(("admit", proof["fetched_commit"]))
            if refuse:
                raise HostApprovalRefusal("mismatch", "fixture-selection")
            return admission_verdict(work)

        def continued(verified, admission, export, **publication_inputs):
            assert guard_path.is_dir()
            assert export == admission.inputs["export_tree"]
            assert export.is_dir() and not (export / ".git").exists()
            trace.append(("continue", admission.inputs["fetched_commit"]))
            continuations.append((verified, admission, export))
            if publication is not None:
                publication.run(verified, admission, export, inputs=inputs, **publication_inputs)

        monkeypatch.setattr(client, "admit", admit)
        monkeypatch.setattr(module, "load_consumer_acknowledgements", unexpected)
        monkeypatch.setattr(manager, "_apply", unexpected)
        manager._converted_prepare_candidate(
            operation,
            captured=prior,
            inputs=inputs._replace(runner=run),
            continuation=continued,
            **guard,
        )

    return SimpleNamespace(
        state=state,
        enroll=enroll,
        prepare=prepare,
        trace=trace,
        continued=continuations,
        guard=guard_path,
    )


def published_runtime_fixture(work, manager, *, run_prior=(), fault=None):
    events = []
    homes = dict(
        zip(module._RUNTIMES, (work.account / ".claude", work.account / ".codex"), strict=True)
    )
    names = {runtime: set(run_prior) for runtime in homes}
    markets = dict.fromkeys(homes, str(manager.active_path) if run_prior else None)
    prior_id = module._directory_identity(manager.active_path)
    unrelated = "fixture-unmanaged"
    for home in homes.values():
        home.mkdir(exist_ok=True)

    def cache(runtime, name):
        return homes[runtime] / "plugins/cache/mir-yoke" / name / "1.0.0"

    def run(argv, *, cwd, env):
        claude, codex = module._RUNTIMES
        runtime = {"fixture-c": claude, "fixture-x": codex}[Path(argv[0]).name]
        assert cwd == work.control
        assert env["HOME"] == str(work.account)
        assert env["CLAUDE_CONFIG_DIR"] == str(homes[claude])
        assert env["CODEX_HOME"] == str(homes[codex])
        assert (work.capability / ".apply.lock").is_dir()
        _, _, action, *args = argv
        rollback = module._directory_identity(manager.active_path) == prior_id
        if action != "list" and (action != "marketplace" or args[0] != "list"):
            events.append(("mutate", runtime, rollback, action, tuple(args)))
        output = None
        if action == "marketplace":
            verb = args[0]
            if verb == "add":
                assert args[1] == str(manager.active_path)
                markets[runtime] = args[1]
                if not rollback and fault in {"first-argv", "active-restore"}:
                    names[runtime].clear()
                    raise OSError("fixture CLI failure after mutation")
            elif verb == "remove":
                markets[runtime] = None
            else:
                output = fixture_marketplace_listing(runtime, markets[runtime])
                if markets[runtime] and runtime == claude:
                    output[0]["source"] = "directory"
                    if fault == "foreign-source" and not rollback:
                        output[0]["path"] = str(work.outside)
        elif action in {"uninstall", "remove"}:
            name = args[0].removesuffix("@mir-yoke")
            names[runtime].discard(name)
            if cache(runtime, name).exists():
                shutil.rmtree(cache(runtime, name))
        elif action in {"install", "add"}:
            name = args[0].removesuffix("@mir-yoke")
            names[runtime].add(name)
            source = manager.active_path / "plugins" / name
            shutil.copytree(source, cache(runtime, name), dirs_exist_ok=True)
        else:
            assert action == "list"
            rows = []
            for name in sorted(names[runtime] | {unrelated}):
                market = "other" if name == unrelated else "mir-yoke"
                row = {"version": "1.0.0", "enabled": True}
                if runtime == claude:
                    row.update(id=f"{name}@{market}", scope="user")
                    if market == "mir-yoke":
                        row["installPath"] = str(cache(runtime, name))
                else:
                    row.update(name=name, marketplaceName=market)
                rows.append(row)
            output = fixture_plugin_listing(runtime, rows, source=markets[runtime])
            if runtime == codex:
                config = ""
                if markets[runtime] is not None:
                    config = (
                        '[marketplaces.mir-yoke]\nsource_type = "local"\n'
                        f"source = {json.dumps(markets[runtime])}\n"
                    )
                for name in sorted(names[runtime]):
                    config += f'[plugins."{name}@mir-yoke"]\nenabled = true\n'
                put(homes[runtime], "config.toml", config)
        return subprocess.CompletedProcess(argv, 0, json.dumps(output))

    return SimpleNamespace(run=run, events=events, names=names, markets=markets, cache=cache)


@pytest.fixture
def private_transaction(prepared_candidate, monkeypatch):
    from mir.core.capabilities.host_approval import (
        AccountContext,
        Candidate,
        approval_id,
        validate_bytes,
    )

    fixture = prepared_candidate
    state = fixture.state
    work, manager, client = state.work, state.manager, state.client
    monkeypatch.setattr(os, "replace", state.recovery_writers[1])
    monkeypatch.delattr(manager, "_read_preview_file")
    monkeypatch.setattr(module, "make_tree_inherit_parent", lambda _: None)
    target = "aarch64-apple-darwin"
    monkeypatch.setattr(module, "host_target", lambda: target)
    paths = (
        manager.active_receipt_path,
        manager.registry_path,
        manager.consumer_bindings_path,
        manager.lock_path,
    )
    backup = work.capability / ".active.previous"
    events = []
    now = module.datetime(2026, 2, 3, tzinfo=module.UTC)

    def configure(prior, *, native=False, drift=None, project=None):
        project = project or work.project
        config = json.loads((work.next_provider / CONFIG).read_bytes())
        config.pop("active_package_digest_acknowledgements", None)
        put(work.next_provider, CONFIG, config)
        if drift == "removed-command":
            replacement = ".claude/commands/replacement.md"
            config["profiles"]["packs"]["code_app"]["commands"] = [replacement]
            config["commands"]["allowlist"][replacement] = f"{CORE}:{CORE}"
            put(work.next_provider, replacement, "fixture replacement command")
            shutil.copyfile(work.next_provider / COMMAND, work.project / COMMAND)
        command = work.project / COMMAND
        if drift in {"created-parent", "new-parent"}:
            command.unlink()
            command.parent.rmdir()
        put(work.next_provider, CONFIG, config)
        candidate = load_capability_config(work.next_provider / CONFIG)
        legacy = prior["host_mode"] == "legacy"
        if legacy:
            candidate = add_fixture_mcp(work.next_provider, config)
        data = b"fixture host payload"
        digest = hashlib.sha256(data).hexdigest()
        pin = {"url": "https://example.invalid/host", "sha256": digest, "size": len(data)}
        pins = {target: pin}
        if native:
            pins["x86_64-pc-windows-msvc"] = {**pin, "sha256": "9" * 64}
        record = {"plugin": CORE, "install_path": "bin/project-hooks", "targets": pins}
        records = {"project-hooks": record}
        assets = [
            {
                "name": "project-hooks",
                "plugin": CORE,
                "install_path": record["install_path"],
                "asset_name": f"project-hooks-{target}",
                "native_tag": f"native-{LOCKED[:12]}",
                "build_commit": LOCKED,
                "sha256": digest,
                "size": len(data),
            }
        ]
        if legacy:
            install_path = "bin/mir-mcp"
            records[MCP_NAME] = {
                "plugin": MCP_NAME,
                "install_path": install_path,
                "targets": {
                    target: {
                        **pin,
                        "url": f"https://example.invalid/download/native-{LOCKED[:12]}/mir-mcp",
                    }
                },
            }
            assets.insert(
                0,
                {
                    **assets[0],
                    "name": MCP_NAME,
                    "plugin": MCP_NAME,
                    "asset_name": f"{MCP_NAME}-{target}",
                    "install_path": install_path,
                },
            )
        put(work.next_provider, LOCK, {"source": {"commit": LOCKED}, "native_artifacts": records})
        bits = json.loads((FIXTURES / "mac-approved.json").read_bytes())
        metadata = {
            "provider": ORIGIN,
            "export_commit": REMOTE,
            "source_commit": LOCKED,
            "release_kind": "native-prerelease" if native else "stable",
            "release_tag": f"native-{LOCKED[:12]}" if native else "fixture-release",
        }
        hashes = {
            name: module._tree_digest(work.next_provider / relative)
            for name, relative in candidate.plugins.items()
        }
        union = sorted(set(candidate.packs["code_app"].plugins) | ({MCP_NAME} if legacy else set()))
        facts = Candidate(assets=assets, plugin_trees=hashes, registration_union=union, **metadata)
        bits.update(metadata, assets=assets, plugin_trees=hashes, registration_union=union)
        raw = (json.dumps(bits, sort_keys=True, separators=(",", ":")) + "\n").encode("ascii")
        approved = approval_id(raw)
        account = AccountContext(str(work.state), bits["host_id"], bits["account_id"], target)
        provenance = module._ConvertedProvenance(
            approved, validate_bytes(raw, approved, account, facts)
        )
        verdict = replace(admission_verdict(work), approval_id=approved)
        state.selection.write_text(approved)
        names = next(iter(prior["runtime_registration"].values()), (None, None, ()))[2]
        runtime = published_runtime_fixture(work, manager, run_prior=names)
        if names:
            installed_prior_runtime_inputs(state, prior)
        script = put(project, "scripts/generate_codex_derivatives.py", "fixture generator")
        interpreter = put(work.control, "fixture-python", "fixture interpreter")
        agent = project / candidate.packs["code_app"].agents[0]
        put(work.next_provider, agent.relative_to(project).as_posix(), "candidate agent")

        def run(argv, **kwargs):
            assert fixture.guard.is_dir()
            if argv[0] == "/usr/bin/git":
                if argv[1] == "init":
                    scratch = kwargs["cwd"].parent
                    assert scratch.parent == work.export_root
                    work.scratch = scratch
                result = work.run(argv, **kwargs)
                if argv[1:3] == ["remote", "get-url"]:
                    result.stdout = ORIGIN + "\n"
                return result
            if argv == [str(interpreter), str(script)]:
                events.append(("derivatives", agent.read_text()))
                if sum(event == "derivatives" for event, _ in events) == 1:
                    if drift == "agent":
                        agent.write_text("fixture changed agent")
                    if drift == "agent-mode":
                        agent.chmod(0o644)
                    if drift == "removed-command":
                        assert not (work.project / COMMAND).exists()
                        put(work.project, COMMAND, "fixture restored command")
                    if drift == "created-parent":
                        command.parent.rename(command.parent.with_name("parked"))
                        put(
                            command.parent, command.name, (work.next_provider / COMMAND).read_text()
                        )
                        command.chmod(0o600)
                return subprocess.CompletedProcess(argv, 0)
            return runtime.run(argv, **kwargs)

        def admit(supplied):
            assert tuple(supplied["registration_union"]) == tuple(union)
            assert supplied["fetched_commit"] == REMOTE
            assert state.selection.read_text() == approved
            events.append(("admit", deepcopy(supplied)))
            return verdict

        def verify(identifier, copy_kind, tree):
            if copy_kind == "cache":
                assert identifier in {approved, state.approval_id}
                return
            assert identifier == approved
            for name, relative in tree["plugin_paths"].items():
                if hashes[name] != manager._materialized_plugin(
                    tree["root"] / relative,
                    name,
                    package_kind=candidate.plugin_kinds[name],
                    native_artifacts=records,
                    bound_view=(target, work.export_root),
                ):
                    raise HostApprovalRefusal("mismatch", name)
            events.append((copy_kind, tree["root"]))

        def commit(**evidence):
            events.append(("commit", evidence["tree"]["root"]))
            assert fixture.guard.is_dir()
            with competing_root_lock(work.state) as exclusive, pytest.raises(BlockingIOError):
                exclusive()
            assert evidence["approval_id"] == approved
            assert evidence["inputs"] == next(value for event, value in events if event == "admit")
            assert evidence["exact_tags"] == verdict.exact_tags
            assert evidence["tree"]["root"] == manager.active_path
            if state.selection.read_text() != approved:
                raise HostApprovalRefusal("mismatch", "selection")
            verify(approved, "published", evidence["tree"])
            return verdict

        client.admit, client.verify_bytes, client.commit = admit, verify, commit

        def read(url, size):
            assert size == len(data)
            assert url in {record["targets"][target]["url"] for record in records.values()}
            return data

        def probe(argv, **kwargs):
            assert legacy and argv[-1] == "--mir-warmup"
            assert fixture.guard.is_dir() and Path(argv[0]).read_bytes() == data
            return subprocess.CompletedProcess(argv, 0)

        inputs = fixture_operation_inputs(
            work,
            manager,
            target=target,
            runner=run,
            reader=read,
            probe=probe,
            clock=lambda _: now,
            generator=(interpreter, script),
            view_parent=work.export_root,
            environment={module._SESSION_ENV[module._RUNTIMES[0]][0]: "fixture-session"},
        )

        def apply(approval=provenance.approval, **changes):
            supplied = provenance._replace(approval=approval)
            return manager._converted_transaction(
                "update", captured=prior, inputs=inputs._replace(**changes), provenance=supplied
            )

        return SimpleNamespace(
            apply=apply,
            approval=provenance.approval,
            inputs=inputs,
            runtime=runtime,
            approved=approved,
            metadata=metadata,
            agent=agent,
        )

    return SimpleNamespace(
        configure=configure, state=state, fixture=fixture, paths=paths, backup=backup, events=events
    )


def public_transaction_manager(case, prior, bound, *, project=None):
    work = case.state.work
    fixture = module._ConvertedOperationsFixture(
        inputs=bound.inputs,
        provenance=module._ConvertedProvenance(bound.approved, bound.approval),
        captured=prior,
    )
    return CapabilityManager(
        project or work.project,
        host_approval_client=case.state.client,
        git=GitClient(work.run),
        command_runner=unexpected,
        which=unexpected,
        converted_operations=fixture,
    )


def apply_public_transaction(manager, operation, **options):
    before = vars(manager).copy()
    try:
        result = getattr(manager, operation)(apply=True, **options)
    finally:
        assert vars(manager) == before
    assert result["dry_run"] is False and "ready_to_apply" not in result
    return result
