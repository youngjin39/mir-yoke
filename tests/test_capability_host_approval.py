"""Exercise manager previews through the pinned v1 stand-in with synthetic homes."""

from __future__ import annotations

import errno
import hashlib
import json
import os
import shutil
import stat
import subprocess
import sys
from contextlib import contextmanager
from copy import copy, deepcopy
from dataclasses import replace
from pathlib import Path
from tempfile import TemporaryDirectory
from types import MappingProxyType, SimpleNamespace

import pytest

from mir.core.capabilities import manager as module
from mir.core.capabilities import native
from mir.core.capabilities.config import (
    _COMMAND_DELIVERY,
    _MCP_COMPONENT_POLICY,
    _PLUGIN_COMPONENT_POLICY,
    _PROJECT_INTEGRATIONS,
    MCP_METADATA,
    MCP_NAME,
    CapabilityConfigError,
    load_capability_config,
    load_consumer_acknowledgements,
)
from mir.core.capabilities.host_approval_client import (
    HostApprovalClient,
    HostApprovalRefusal,
    ProvenHostAbsence,
    VerifiedHostApproval,
)
from mir.core.capabilities.manager import CapabilityError, CapabilityManager, GitClient
from tests.test_host_approval_client import scenario as scenario

if os.name == "posix":
    import fcntl

FIXTURES = Path(__file__).parent / "fixtures" / "host-release-approval"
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
pytestmark = pytest.mark.skipif(os.name != "posix", reason="POSIX verifier transport")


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


@pytest.fixture
def preview(scenario, monkeypatch):
    with (
        TemporaryDirectory(prefix="exports-", dir=scenario) as export_root,
        monkeypatch.context() as patch,
    ):
        work = Preview(scenario / "work", Path(export_root))
        patch.chdir(work.control)
        patch.setenv("HOME", str(work.account))
        for variable in ("CODEX_HOME", "CLAUDE_CONFIG_DIR", "MIR_CAPABILITY_HOME"):
            patch.delenv(variable, raising=False)
        patch.setattr(
            module,
            "tempfile",
            SimpleNamespace(
                TemporaryDirectory=work.tempdir, gettempdir=lambda: str(work.export_root)
            ),
        )
        patch.setattr(module, "GitClient", lambda **kwargs: GitClient(work.run, **kwargs))
        try:
            yield work
        finally:
            # A test's own monkeypatch saved this context's values as the originals: undo it
            # first, or its teardown writes the temporary HOME back after this context restores.
            monkeypatch.undo()


@contextmanager
def unchanged(work):
    before = work.snapshot()
    try:
        yield
    finally:
        assert work.snapshot() == before, "protected snapshot changed"


def unexpected(*args, **kwargs):
    pytest.fail("unexpected legacy discovery, ACK, or apply call")


def test_converted_preview_and_apply_use_account_state_without_candidate_acks(preview, monkeypatch):
    helper = preview.client()
    for seam in (
        "default_capability_home",
        "_codex_provider_home",
        "_resolved_account_home",
        "load_consumer_acknowledgements",
        "host_target",
    ):
        monkeypatch.setattr(module, seam, unexpected)
    monkeypatch.setattr(CapabilityManager, "_assert_active_digest_acknowledgements", unexpected)
    monkeypatch.setattr(CapabilityManager, "_apply", unexpected)
    monkeypatch.setattr(Path, "home", unexpected)
    monkeypatch.delenv("HOME")
    monkeypatch.setenv("GIT_TRACE", str(preview.outside / "trace"))
    monkeypatch.setenv("GIT_DIR", str(preview.outside / "git-dir"))
    with unchanged(preview):
        manager = preview.manager(helper)
        assert manager.user_home == preview.account
        assert manager._account_home == preview.account
        assert manager._host_state_root == preview.state
        assert manager.codex_home == preview.account / ".codex"
        assert manager.capability_home == preview.capability
        assert manager.check()["ready_to_apply"] is True
        assert_converted_git(preview)


def assert_converted_git(preview):
    expected = {
        "PATH": "/usr/bin:/bin",
        "LC_ALL": "C",
        "GIT_CONFIG_NOSYSTEM": "1",
        "GIT_CONFIG_GLOBAL": "/dev/null",
        "GIT_TERMINAL_PROMPT": "0",
        "HOME": str(preview.account),
        "CODEX_HOME": str(preview.account / ".codex"),
        "CLAUDE_CONFIG_DIR": str(preview.account / ".claude"),
        "MIR_CAPABILITY_HOME": str(preview.capability),
    }
    assert preview.environments
    assert all(env == expected for env in preview.environments)
    assert set(preview.git_executables) == {"/usr/bin/git"}


def test_converted_git_ignores_invoking_repository_config(preview):
    put(preview.control, ".git/config", f'[url "{NEXT_ORIGIN}"]\n    insteadOf = {ORIGIN}\n')
    put(preview.control, ".git/HEAD", "ref: refs/heads/main\n")
    (preview.control / ".git/objects").mkdir()
    (preview.control / ".git/refs").mkdir()

    def run(args, *, cwd, **kwargs):
        if args[1] == "ls-remote":
            # Model the invoking repository's URL rewrite without running Git or contacting it.
            config = (cwd or Path.cwd()) / ".git/config"
            origin = NEXT_ORIGIN if config.is_file() and args[3] in config.read_text() else args[3]
            commit = {ORIGIN: REMOTE, NEXT_ORIGIN: LOCKED}[origin]
            return subprocess.CompletedProcess(args, 0, f"{commit}\trefs/heads/main\n", "")
        return preview.run(args, cwd=cwd, **kwargs)

    helper = preview.client()
    with unchanged(preview):
        result = preview.manager(helper, git=GitClient(run)).check()
    assert result["remote_commit"] == REMOTE
    assert result["ready_to_apply"] is True


def test_converted_checks_git_root_is_repository_free(preview, monkeypatch):
    helper = preview.client()
    with unchanged(preview):
        monkeypatch.setattr(os.path, "lexists", lambda path: path == "/.git")
        with pytest.raises(CapabilityError, match="Git working directory"):
            preview.manager(helper)


def test_converted_rejects_protected_tmpdir_before_probe(preview):
    target = preview.capability / "temporary"
    target.mkdir()
    preview.client()
    program = """
import sys
import tempfile
from pathlib import Path
from mir.core.capabilities.host_approval_client import HostApprovalClient
from mir.core.capabilities.manager import CapabilityManager, GitClient

def unexpected_git(*args, **kwargs):
    raise AssertionError("Git is disabled in this test")

project, helper, pin = sys.argv[1:]
assert tempfile.tempdir is None
manager = CapabilityManager(
    Path(project), host_approval_client=HostApprovalClient(Path(helper), pin),
    git=GitClient(unexpected_git),
)
result = manager.check()
assert (result["ready_to_apply"], result["reason"], result["member"]) == (
    False, "invalid", "scratch-parent"
)
"""
    env = {
        "HOME": str(preview.account),
        "PATH": "/usr/bin:/bin",
        "PYTHONPATH": str(FIXTURES.parents[2] / "src"),
        "PYTHONNOUSERSITE": "1",
        "TMPDIR": str(target),
    }
    # Compare metadata after the child exits, including any probe that it removed.
    before = preview.snapshot()
    completed = subprocess.run(
        [
            sys.executable,
            "-B",
            "-c",
            program,
            str(preview.project),
            str(preview.helper),
            preview.pin,
        ],
        env=env,
        capture_output=True,
        text=True,
    )
    assert completed.returncode == 0, completed.stderr
    assert preview.snapshot() == before


@pytest.mark.parametrize("location", ["codex", "claude", "state", "project", "cached"])
def test_converted_rejects_every_protected_scratch_root(preview, monkeypatch, location):
    roots = {
        "codex": preview.account / ".codex",
        "claude": preview.account / ".claude",
        "state": preview.state,
        "project": preview.project,
    }
    if location == "cached":
        monkeypatch.setattr(module.tempfile, "gettempdir", lambda: str(preview.capability))
    else:
        monkeypatch.setenv(
            "TEMP" if location in {"codex", "state"} else "TMP", str(roots[location])
        )
    helper = preview.client()
    with unchanged(preview):
        result = preview.manager(helper).check()
    assert (result["ready_to_apply"], result["reason"], result["member"]) == (
        False,
        "invalid",
        "scratch-parent",
    )


def test_converted_skips_empty_temp_variables_like_the_standard_library(preview, monkeypatch):
    helper = preview.client()
    for name in ("TMPDIR", "TEMP", "TMP"):
        monkeypatch.setenv(name, "")
    # An empty value resolves to the working directory; the standard library skips it.
    monkeypatch.setattr(os, "getcwd", lambda: str(preview.project))
    result = preview.manager(helper).check()
    assert result.get("member") != "scratch-parent"


def test_converted_passes_selected_scratch_parent_explicitly(preview, monkeypatch):
    calls = []

    def choose():
        calls.append("select")
        return str(preview.account)

    def allocate(*, prefix, dir):
        assert dir == preview.account
        calls.append("allocate")
        return preview.tempdir(prefix=prefix)

    helper = preview.client()
    monkeypatch.setattr(module.tempfile, "gettempdir", choose)
    monkeypatch.setattr(module.tempfile, "TemporaryDirectory", allocate)
    with unchanged(preview):
        assert preview.manager(helper).check()["ready_to_apply"] is True
    assert calls == ["select", "allocate"]


def test_converted_injected_git_binds_environment(preview):
    helper = preview.client()
    with unchanged(preview):
        assert preview.manager(helper, git=GitClient(preview.run)).check()["ready_to_apply"]
        assert_converted_git(preview)


def test_converted_refuses_unbound_git_transport(preview):
    helper = preview.client()
    git = SimpleNamespace(resolve=unexpected, export=unexpected)
    with unchanged(preview), pytest.raises(CapabilityError) as error:
        preview.manager(helper, git=git)
    assert (error.value.reason, error.value.member) == ("unsupported", "git-environment")


@pytest.mark.parametrize(
    ("override", "member"),
    [
        ("capability_home", "capability-home"),
        ("MIR_CAPABILITY_HOME", "capability-home"),
        ("user_home", "account-home"),
        ("account_home", "account-home"),
        ("HOME", "account-home"),
        ("codex_home", "codex-home"),
        ("CODEX_HOME", "codex-home"),
        ("CLAUDE_CONFIG_DIR", "claude-home"),
    ],
)
def test_converted_preview_refuses_home_overrides(preview, monkeypatch, override, member):
    helper = preview.client()
    wrong = preview.root / "other"
    options = {} if override.isupper() else {override: wrong}
    if override.isupper():
        monkeypatch.setenv(override, str(wrong))
    with unchanged(preview), pytest.raises(CapabilityError) as error:
        preview.manager(helper, **options)
    assert (error.value.reason, error.value.member) == ("mismatch", member)


@pytest.mark.parametrize("reply", CASES["mode"].keys() - {"legacy"})
def test_mode_refusal_maps_to_capability_error(preview, monkeypatch, reply):
    helper = preview.client(mode=reply)
    monkeypatch.setattr(module, "default_capability_home", unexpected)
    with unchanged(preview), pytest.raises(CapabilityError) as error:
        preview.manager(helper, proven_host_absence=ProvenHostAbsence.PROVEN)
    expected = CASES["mode"][reply]
    assert (error.value.reason, error.value.member) == (expected["reason"], expected["member"])
    assert str(error.value) == f"host-approval {reply} {expected['member']}"


@pytest.mark.parametrize("reply", CASES["preview"].keys() - {"approved"})
def test_preview_refusal_returns_stable_fields(preview, reply):
    helper = preview.client(reply=reply, union=(CORE, PEER))
    with unchanged(preview):
        result = preview.manager(helper).update()
    assert result["dry_run"] is True
    assert result["ready_to_apply"] is False
    assert {key: result[key] for key in ("reason", "member")} == CASES["preview"][reply]
    assert "approval_id" not in result


@pytest.mark.parametrize("operation", ["check", "sync", "update"])
@pytest.mark.parametrize("absence", [False, True], ids=["wire-legacy", "proven-absence"])
def test_client_legacy_matches_no_client(preview, operation, absence):
    options = {
        "capability_home": preview.capability,
        "account_home": preview.account,
        "user_home": preview.account,
    }
    helper = preview.client(mode="legacy")
    if absence:
        preview.helper.unlink()
        helper = HostApprovalClient(preview.helper, preview.pin)
        with unchanged(preview), pytest.raises(CapabilityError) as error:
            preview.manager(helper, **options)
        assert (error.value.reason, error.value.member) == ("helper_missing", "helper")
    with unchanged(preview):
        bare = getattr(preview.manager(**options), operation)()
        if absence:
            options["proven_host_absence"] = ProvenHostAbsence.PROVEN
        with_client = getattr(preview.manager(helper, **options), operation)()
    assert json.dumps(with_client) == json.dumps(bare)


def test_converted_locked_sync(preview):
    put(preview.project, LOCK, {"source": {"commit": LOCKED}, "plugins": {CORE: {}}})
    helper = preview.client(commit=LOCKED)
    with unchanged(preview):
        result = preview.manager(helper).sync()
    assert result["ready_to_apply"] is True
    assert (result["locked_commit"], result["required_commit"]) == (LOCKED, LOCKED)
    assert preview.fetches == [LOCKED]


def test_converted_provider_update(preview, monkeypatch):
    helper = preview.client(union=(CORE, PEER))
    monkeypatch.setattr(module, "load_consumer_acknowledgements", unexpected)
    monkeypatch.setattr(CapabilityManager, "_assert_active_digest_acknowledgements", unexpected)
    with unchanged(preview):
        result = preview.manager(helper).update()
    assert result["ready_to_apply"] is True
    assert result["plugins"] == [CORE, PEER]
    assert preview.fetches == [REMOTE, REMOTE]


def catch_up(preview):
    configured = schema4(preview.project)
    active_source = schema4(preview.provider)
    bound_consumer(preview)
    active_config = put(preview.capability, f"active/{CONFIG}", active_source.read_text())
    put(
        preview.capability,
        "active.json",
        {
            "source_url": ORIGIN,
            "config_sha256": hashlib.sha256(active_config.read_bytes()).hexdigest(),
        },
    )
    return configured, active_config


def test_converted_active_commit_peer_catch_up(preview):
    configured, _ = catch_up(preview)
    helper = preview.client(commit=ACTIVE, union=(CORE, PEER))
    with unchanged(preview):
        manager = preview.manager(helper)
        result = manager.update()
        assert manager.config_path == configured
    assert result["ready_to_apply"] is True
    assert result["pending_local_update"] is True
    assert result["plugins"] == [CORE]
    assert preview.fetches == [ACTIVE]


def test_converted_catch_up_hashes_and_parses_one_config_snapshot(preview, monkeypatch):
    _, config = catch_up(preview)
    helper = preview.client(commit=ACTIVE, union=(CORE, PEER))
    real_read = CapabilityManager._read_preview_file
    after_edit = None

    def read(manager, path, **kwargs):
        nonlocal after_edit
        data = real_read(manager, path, **kwargs)
        if path == config:
            assert after_edit is None
            config.write_text(config.read_text().replace(ORIGIN, NEXT_ORIGIN))
            after_edit = preview.snapshot()
        return data

    monkeypatch.setattr(CapabilityManager, "_read_preview_file", read)
    assert preview.manager(helper).update()["ready_to_apply"] is True
    assert after_edit is not None
    assert preview.snapshot() == after_edit


def test_converted_catch_up_digest_covers_the_parsed_bytes(preview, monkeypatch):
    _, config = catch_up(preview)
    helper = preview.client(commit=ACTIVE, union=(CORE, PEER))
    real_read = CapabilityManager._read_preview_file

    def read(manager, path, **kwargs):
        if path == config:
            config.write_text(config.read_text() + "\n")
        return real_read(manager, path, **kwargs)

    monkeypatch.setattr(CapabilityManager, "_read_preview_file", read)
    result = preview.manager(helper).update()
    assert (result["ready_to_apply"], result["reason"], result["member"]) == (
        False,
        "invalid",
        "active-config",
    )


def test_converted_refuses_capability_home_replaced_after_construction(preview):
    manager = preview.manager(preview.client())
    moved = preview.capability.with_name("capability-moved")
    preview.capability.rename(moved)
    shutil.copytree(moved, preview.capability, symlinks=True)
    result = manager.check()
    assert (result["ready_to_apply"], result["reason"], result["member"]) == (
        False,
        "invalid",
        "consumers",
    )


def bound_consumer(preview):
    registry = preview.peer_registry(current=True)
    put(
        preview.project,
        LOCK,
        {
            "schema_version": 2,
            "consumer_binding": "e" * 64,
            "source": {"url": ORIGIN, "ref": "main", "commit": LOCKED},
            "plugins": {
                PEER: {"path": f"plugins/{PEER}", "package_kind": "skills", "sha256": "d" * 64}
            },
        },
    )
    return registry


def test_converted_rejects_changed_current_enrollment(preview, monkeypatch):
    schema4(preview.project)
    registry = bound_consumer(preview)
    entry = json.loads(registry.read_bytes())
    entry["consumers"][str(preview.project)]["binding"] = "f" * 64
    registry.write_text(json.dumps(entry))
    helper = preview.client()
    monkeypatch.setattr(CapabilityManager, "_use_receipt_bound_active_config", unexpected)
    with unchanged(preview):
        result = preview.manager(helper).update()
    assert result["ready_to_apply"] is False
    assert (result["reason"], result["member"]) == ("invalid", "current-enrollment")
    assert not preview.fetches


def test_converted_rechecks_enrollment_after_schema_upgrade(preview, monkeypatch):
    bound_consumer(preview)
    (preview.capability / "consumers.json").unlink()
    schema4(preview.next_provider)
    helper = preview.client(union=(CORE, PEER))
    monkeypatch.setattr(helper, "preview", unexpected)
    with unchanged(preview):
        result = preview.manager(helper).update()
    assert (result["ready_to_apply"], result["reason"], result["member"]) == (
        False,
        "invalid",
        "current-enrollment",
    )


@pytest.mark.parametrize(
    ("leaf", "member"),
    [
        ("consumer-bindings.json", "consumer-bindings"),
        ("active.json", "current-enrollment"),
        ("catch-up-receipt", "active-config"),
        ("capability-sources.json", "active-config"),
        ("provider-fallback", "active-config"),
        ("account-config", "active-config"),
        ("aliased-config", "active-config"),
    ],
)
def test_converted_refuses_protected_leaf_swapped_at_open(preview, monkeypatch, leaf, member):
    _, config = catch_up(preview)
    constructor = leaf in {"provider-fallback", "account-config", "aliased-config"}
    options = {}
    if leaf == "account-config":
        config = put(preview.state, CONFIG, config.read_text())
        options["config_path"] = config
    if leaf == "provider-fallback":
        (preview.project / CONFIG).unlink()
    if leaf == "aliased-config":
        alias = preview.outside / "active"
        alias.symlink_to(preview.capability / "active", target_is_directory=True)
        options["config_path"] = alias / CONFIG
    path = (
        config
        if constructor or leaf == "capability-sources.json"
        else preview.capability / ("active.json" if leaf == "catch-up-receipt" else leaf)
    )
    external = put(preview.outside, "replacement", path.read_text())
    external.chmod(0o600)
    original_open = os.open
    after_swap = None
    opens = 0

    def swap_at_open(name, flags, *args, dir_fd=None, **kwargs):
        nonlocal after_swap, opens
        if dir_fd is not None and name == path.name and after_swap is None:
            opens += 1
            if leaf != "catch-up-receipt" or opens == 2:
                path.unlink()
                path.symlink_to(external)
                after_swap = preview.snapshot()
        return original_open(name, flags, *args, dir_fd=dir_fd, **kwargs)

    monkeypatch.setattr(os, "open", swap_at_open)
    helper = preview.client(commit=ACTIVE, union=(CORE, PEER))
    if constructor:
        with pytest.raises(OSError):
            preview.manager(helper, **options)
    else:
        result = preview.manager(helper).update()
        assert (result["ready_to_apply"], result["reason"], result["member"]) == (
            False,
            "invalid",
            member,
        )
    assert after_swap is not None
    assert preview.snapshot() == after_swap


@pytest.mark.parametrize("damaged", [False, True])
def test_converted_validates_installed_native_without_copy(preview, monkeypatch, damaged):
    schema4(preview.project)
    schema4(preview.next_provider)
    bound_consumer(preview)
    artifact = "fixture-native"
    put(preview.capability, f"active/plugins/{PEER}/bin/fixture", "bad" if damaged else artifact)
    put(
        preview.capability,
        "active.json",
        {
            "native_artifacts": {
                "fixture": {
                    "plugin": PEER,
                    "install_path": "bin/fixture",
                    "targets": {
                        "aarch64-apple-darwin": {
                            "url": "fixture",
                            "size": len(artifact),
                            "sha256": hashlib.sha256(artifact.encode()).hexdigest(),
                        },
                    },
                },
            },
        },
    )
    monkeypatch.setattr(native, "host_target", lambda: "aarch64-apple-darwin")
    monkeypatch.setattr(native, "tempfile", SimpleNamespace(TemporaryDirectory=unexpected))
    helper = preview.client(union=(CORE, PEER))
    with unchanged(preview):
        result = preview.manager(helper).check()
    assert result["ready_to_apply"] is not damaged
    if damaged:
        assert (result["reason"], result["member"]) == ("invalid", "current-enrollment")


def test_converted_ignores_apply_only_environment(preview, monkeypatch):
    rejected = {"MIR_CAPABILITY_NATIVE_ARTIFACTS"}
    rejected.update(key for keys in module._SESSION_ENV.values() for key in keys)
    original = type(os.environ).get

    def checked_get(env, key, default=None):
        assert key not in rejected, key
        return original(env, key, default)

    helper = preview.client()
    monkeypatch.setattr(type(os.environ), "get", checked_get)
    with unchanged(preview):
        assert preview.manager(helper).check()["ready_to_apply"] is True


@pytest.mark.parametrize("legacy", [False, True], ids=["unbound", "genuine-legacy"])
def test_converted_checks_enrollment_without_allocating_binding(preview, monkeypatch, legacy):
    config = load_capability_config(schema4(preview.project))
    schema4(preview.next_provider)
    if legacy:
        profile, pack = config.resolve_profile("default")
        plugins = {CORE: "d" * 64}
        agents = {}
        for path in pack.agents:
            agent = put(preview.project, path, (preview.next_provider / path).read_text())
            agents[path] = {
                "project_path": path,
                "sha256": hashlib.sha256(agent.read_bytes()).hexdigest(),
            }
        put(
            preview.capability,
            "consumers.json",
            {
                "schema_version": 1,
                "consumers": {
                    str(preview.project): {"commit": LOCKED, "profile": profile, "plugins": plugins}
                },
            },
        )
        put(
            preview.project,
            LOCK,
            {
                "schema_version": 1,
                "source": {"url": ORIGIN, "ref": "main", "commit": LOCKED},
                "profile": profile,
                "plugins": {CORE: {"path": f"plugins/{CORE}", "sha256": plugins[CORE]}},
                "agents": agents,
                "registration": {"status": "active"},
                "synced_at": "fixture",
            },
        )
    helper = preview.client()
    monkeypatch.setattr(module, "secrets", SimpleNamespace(token_hex=unexpected))
    with unchanged(preview):
        assert preview.manager(helper).check()["ready_to_apply"] is True


@pytest.mark.parametrize("outcome", ["mismatch", "approved", "exception"])
def test_converted_update_keeps_original_config(preview, outcome):
    helper = preview.client(
        reply="mismatch" if outcome == "exception" else outcome, union=(CORE, PEER)
    )
    marketplace = preview.next_provider / ".claude-plugin/marketplace.json"
    marketplace_bytes = marketplace.read_bytes()
    if outcome == "exception":
        marketplace.write_text("{")
    with unchanged(preview):
        manager = preview.manager(helper)
        original = manager.config, manager.config_path
        if outcome == "exception":
            with pytest.raises(CapabilityError, match="invalid JSON"):
                manager.update()
        else:
            assert manager.update()["ready_to_apply"] is (outcome == "approved")
    if outcome == "exception":
        marketplace.write_bytes(marketplace_bytes)
    preview.client()
    with unchanged(preview):
        assert manager.check()["ready_to_apply"] is True
        assert manager.config is original[0]
        assert manager.config_path == original[1]
    assert preview.resolutions == [ORIGIN, ORIGIN]


def test_converted_results_do_not_alias_config(preview):
    helper = preview.client()
    with unchanged(preview):
        manager = preview.manager(helper)
        result = manager.check()
        result["runtime_support"]["supported"].append("fixture-runtime")
        assert "fixture-runtime" not in manager.check()["runtime_support"]["supported"]


@pytest.mark.parametrize(
    ("fault", "member"),
    [
        ("update-required", CORE),
        ("missing-active-config", "active-config"),
        ("invalid-active-commit", "consumers"),
    ],
)
def test_converted_catch_up_readiness_refusals(preview, fault, member):
    _, config = catch_up(preview)
    if fault == "missing-active-config":
        config.unlink()
    elif fault == "invalid-active-commit":
        registry = preview.capability / "consumers.json"
        data = json.loads(registry.read_bytes())
        data["active_commit"] = "bad"
        registry.write_text(json.dumps(data))
    helper = preview.client(
        commit=REMOTE if fault == "invalid-active-commit" else ACTIVE, union=(CORE, PEER)
    )
    with unchanged(preview):
        manager = preview.manager(helper)
        result = manager.sync() if fault == "update-required" else manager.update()
    assert (result["ready_to_apply"], result["reason"], result["member"]) == (
        False,
        "missing" if fault == "update-required" else "invalid",
        member,
    )
    assert not preview.fetches


@pytest.mark.parametrize("location", ["project", "update-export"])
def test_converted_ignores_malformed_inline_ack(preview, location):
    if location == "project":
        filename = schema4(preview.project, hooks=True, malformed_ack=True)
        schema4(preview.next_provider, hooks=True)
        operation, union = "check", (CORE,)
    else:
        filename = schema4(preview.next_provider, hooks=True, malformed_ack=True)
        schema4(preview.project)
        operation, union = "update", (CORE, PEER)
    with pytest.raises(CapabilityConfigError, match="acknowledgement"):
        load_capability_config(filename)
    helper = preview.client(union=union)
    with unchanged(preview):
        assert getattr(preview.manager(helper), operation)()["ready_to_apply"] is True


@pytest.mark.parametrize(
    ("fault", "pair"),
    [
        ("missing-path", ("missing", "AGENTS.md")),
        ("collision", ("collision", "standalone-skills")),
        ("agent-diverged", ("diverged", ".claude/agents/fixture-0.md")),
        ("command-diverged", ("diverged", COMMAND)),
        ("registry-json", ("invalid", "consumers")),
        ("registry-schema", ("invalid", "consumers")),
        ("registry-depth", ("invalid", "consumers")),
        ("binding-mode", ("invalid", "consumer-bindings")),
        ("binding-json", ("invalid", "consumer-bindings")),
        ("binding-depth", ("invalid", "consumer-bindings")),
    ],
)
def test_converted_readiness_blocker_has_stable_pair(preview, monkeypatch, fault, pair):
    union = (CORE,)
    if fault.endswith("-depth"):
        # The C decoder can have a different recursion limit across Python builds.
        monkeypatch.setattr(json.scanner, "make_scanner", json.scanner.py_make_scanner)
        monkeypatch.setattr(json, "_default_decoder", json.JSONDecoder())
    depth = sys.getrecursionlimit() + 1
    nested = "[" * depth + "0" + "]" * depth
    if fault == "missing-path":
        (preview.project / "AGENTS.md").unlink()
    elif fault == "collision":
        put(preview.project, f".claude/skills/{CORE}/SKILL.md", "# Collision\n")
    elif fault in ("agent-diverged", "command-diverged"):
        if fault == "command-diverged":
            schema4(preview.project)
            schema4(preview.next_provider)
        put(preview.project, pair[1], "# Changed locally\n")
    elif fault.startswith("registry"):
        put(
            preview.capability,
            "consumers.json",
            {
                "registry-json": "{",
                "registry-schema": {"schema_version": 99},
                "registry-depth": nested,
            }[fault],
        )
    else:
        preview.peer_registry()
        union = (CORE, PEER)
        ledger = preview.capability / "consumer-bindings.json"
        if fault == "binding-mode":
            ledger.chmod(0o644)
        else:
            ledger.write_text(nested if fault == "binding-depth" else "{")
    helper = preview.client(union=union)
    with unchanged(preview):
        result = preview.manager(helper).check()
    assert result["ready_to_apply"] is False
    assert (result["reason"], result["member"]) == pair


@pytest.mark.parametrize("component", ["leaf", "parent"])
def test_converted_refuses_linked_registry(preview, component):
    external = put(preview.outside, "consumers.json", {"schema_version": 1, "consumers": {}})
    if component == "leaf":
        (preview.capability / external.name).symlink_to(external)
    else:
        preview.capability.rmdir()
        preview.capability.symlink_to(preview.outside, target_is_directory=True)
    helper = preview.client()
    with unchanged(preview):
        result = preview.manager(helper).check()
    assert result["ready_to_apply"] is False
    assert (result["reason"], result["member"]) == ("invalid", "consumers")


@pytest.mark.parametrize("fault", ["persistent", "transient", "outside"])
def test_converted_write_snapshot_detects_changes(preview, fault):
    helper = preview.client()

    def write_during_fetch():
        if fault == "outside":
            preview.sentinel.write_text("outside write\n")
            return
        component = preview.capability / "unexpected"
        component.mkdir()
        if fault == "transient":
            component.rmdir()

    preview.after_fetch = write_during_fetch
    with pytest.raises(AssertionError, match="protected snapshot changed"), unchanged(preview):
        result = preview.manager(helper).check()
    assert result["ready_to_apply"]


@pytest.mark.parametrize("guard", [False, True], ids=["live-change", "guard-held"])
def test_converted_registry_snapshot_survives_live_change(preview, monkeypatch, guard):
    """D-062/D-067: a live change mid-preview yields one consistent verdict, or busy."""
    registry = preview.peer_registry()
    helper = preview.client(union=(CORE, PEER))
    if guard:
        (preview.capability / ".apply.lock").mkdir(mode=0o700)
    before = preview.snapshot()
    changed = '{"schema_version": 3, "consumers": {}}'
    path = registry.relative_to(preview.root.parent)

    def change_live_registry():
        registry.write_text(changed)
        before[path] = preview.snapshot()[path]

    preview.after_fetch = change_live_registry
    manager = preview.manager(helper)
    now = [0.0]
    monkeypatch.setattr(manager, "_reader_clock", lambda: now[0], raising=False)
    sleep = lambda _: now.__setitem__(0, now[0] + 1)  # noqa: E731
    monkeypatch.setattr(manager, "_reader_sleep", sleep, raising=False)
    result = manager.check()
    assert preview.snapshot() == before
    if guard:
        assert result == {
            "operation": "check",
            "dry_run": True,
            "ready_to_apply": False,
            "reason": "busy",
            "member": "generation",
            "retryable": True,
        }
    else:
        preview.after_fetch = lambda: None
        assert result.get("reason") != "busy" and now[0] >= 1
        assert result == preview.manager(helper).check()
        # Positive: the refusal is the new registry's union; scripted for it, the helper approves.
        assert (result["reason"], result["member"]) == ("nonzero_exit", "helper")
        preview.client(union=(CORE,))
        assert preview.manager(helper).check()["ready_to_apply"] is True


def test_converted_preview_does_not_authorize_apply(preview, monkeypatch):
    helper = preview.client()
    monkeypatch.setattr(CapabilityManager, "_apply", unexpected)
    with unchanged(preview):
        manager = preview.manager(helper)
        result = manager.sync()
        assert result["ready_to_apply"] is True
        assert "approval_id" not in result
        with pytest.raises(CapabilityError, match="converted apply"):
            manager.sync(apply=True)
    assert preview.fetches == [REMOTE]


def test_legacy_manager_import_does_not_load_verifier(preview):
    command = (
        "import os, site, sys; assert os.environ['HOME'] == sys.argv[1]; "
        "assert not site.ENABLE_USER_SITE; import mir.cli.capability; "
        "assert 'mir.core.capabilities.host_approval_client' not in sys.modules"
    )
    env = {
        "PYTHONPATH": str(FIXTURES.parents[2] / "src"),
        "PATH": "/usr/bin:/bin",
        "HOME": str(preview.account),
        "PYTHONNOUSERSITE": "1",
    }
    with unchanged(preview):
        subprocess.run(
            [sys.executable, "-B", "-c", command, str(preview.account)], env=env, check=True
        )


@pytest.mark.parametrize("mode", ["legacy", "converted", None])
def test_manager_assigns_runtime_homes_once(preview, mode):
    assigned = []

    class TrackingManager(CapabilityManager):
        def __setattr__(self, name, value):
            if name in {"codex_home", "capability_home"}:
                assigned.append((name, value))
            super().__setattr__(name, value)

    helper = preview.client(mode=mode) if mode is not None else None
    with unchanged(preview):
        manager = TrackingManager(
            preview.project,
            capability_home=preview.capability,
            account_home=preview.account,
            host_approval_client=helper,
        )
    assert assigned == [
        ("codex_home", manager.codex_home),
        ("capability_home", manager.capability_home),
    ]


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


def test_converted_guard_snapshot_contains_protected_state(converted_guard):
    work, _, _ = converted_guard
    assert work.sentinel.relative_to(work.root.parent) in work.snapshot()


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


@pytest.mark.parametrize(
    "case",
    json.loads((FIXTURES / "registry-change.json").read_bytes()),
    ids=lambda case: case["name"],
)
def test_converted_apply_recomputes_registry_union_under_guard(
    converted_plan, converted_guard, case, monkeypatch
):
    work, manager, candidate = converted_plan
    _, _, client = converted_guard
    exported = planning_inputs(work, schema=case["schema_version"])
    peer = str(work.root / "peer")
    hashes = {CORE: "a" * 64, PEER: "d" * 64}
    binding = case["peer_binding"]
    historical_digest = "b" * 64 if binding else hashes[PEER]
    row = {
        "commit": case["peer_commit"],
        "profile": "code_app",
        "plugins": {PEER: historical_digest},
    }
    if binding is not None:
        row["binding"] = binding
    fresh = {
        "registry": {
            "schema_version": case["schema_version"],
            "active_commit": case["peer_commit"],
            "consumers": {peer: row},
        },
        "bindings": {} if binding is None else {peer: binding},
        "project_locks": {
            **exported["project_locks"],
            peer: captured_enrollment(manager.config, row, binding=binding),
        },
    }
    fresh["verified_project_paths"] = fresh["project_locks"].copy()
    fresh["verified_active_trees"] = {peer: fresh["project_locks"][peer]} if binding else {}

    lock = work.capability / ".apply.lock"
    build_plan = manager._converted_registration_plan

    def build_under_guard(*args, **kwargs):
        assert lock.is_dir()
        with monkeypatch.context() as trap:
            trap.setattr(os, "open", unexpected)
            trap.setattr(Path, "open", unexpected)
            trap.setattr(Path, "lstat", unexpected)
            trap.setattr(Path, "stat", unexpected)
            trap.setattr(Path, "resolve", unexpected)
            return build_plan(*args, **kwargs)

    monkeypatch.setattr(manager, "_converted_registration_plan", build_under_guard)

    def admit(captures):
        return admit_captures(work, manager, client, candidate, hashes, captures)

    before = snapshot(work.root)
    if case["schema_version"] == 2:
        mixed = {**fresh, "project_locks": exported["project_locks"]}
        with pytest.raises(CapabilityError) as error:
            admit(mixed)
        assert (error.value.reason, error.value.member) == ("missing", "peer-project-lock")
        assert not lock.exists()
    else:
        del fresh["project_locks"][peer]
        del fresh["verified_project_paths"][peer]

    verdict = admission_verdict(work)
    requests = []

    def approve(inputs):
        assert lock.is_dir()
        requests.append(inputs)
        if inputs["registration_union"] != case["guarded_plugins"]:
            raise HostApprovalRefusal("mismatch", "registration_union")
        return verdict

    client.admit = approve
    with pytest.raises(CapabilityError) as error:
        admit(exported)
    assert (error.value.reason, error.value.member) == ("mismatch", "registration_union")
    assert not lock.exists()
    assert requests[0]["registration_union"] == case["export_plugins"]

    home = work.capability.stat()
    writes = []

    def trace(operation):
        def call(path, *args, dir_fd=None, **kwargs):
            info = os.fstat(dir_fd)
            writes.append((operation.__name__, path, info.st_dev, info.st_ino))
            return operation(path, *args, dir_fd=dir_fd, **kwargs)

        return call

    monkeypatch.setattr(os, "mkdir", trace(os.mkdir))
    monkeypatch.setattr(os, "rmdir", trace(os.rmdir))
    result = admit(fresh)
    assert requests[1:] == [
        {
            "export_tree": work.next_provider,
            "lock_path": work.next_provider / LOCK,
            "registration_union": case["guarded_plugins"],
            "plugin_paths": candidate.plugins,
            "actual_origin": FETCH_ORIGIN,
            "fetched_commit": REMOTE,
        }
    ]
    assert result.approval_id == verdict.approval_id
    proof_key = "refs/tags/fixture"
    expected_proofs = {proof_key: verdict.exact_tags[proof_key].copy()}
    assert result.exact_tags == expected_proofs
    verdict.exact_tags[proof_key]["peeled_commit"] = None
    verdict.exact_tags.clear()
    assert result.exact_tags == expected_proofs
    with pytest.raises(AttributeError):
        result.approval_id = "0" * 64
    assert result.plan.registration_union == tuple(case["guarded_plugins"])
    registry = json.loads(result.plan.registry)
    assert registry["consumers"][peer] == row
    assert registry["active_plugins"] == hashes
    assert fresh["registry"]["consumers"] == {peer: row}
    assert set(fresh["bindings"]) <= {peer}
    assert writes == [
        ("mkdir", ".apply.lock", home.st_dev, home.st_ino),
        ("rmdir", ".apply.lock", home.st_dev, home.st_ino),
    ]
    after = snapshot(work.root)
    capability = work.capability.relative_to(work.root)
    assert after.pop(capability)[:2] == before.pop(capability)[:2]
    assert after == before


@pytest.mark.parametrize(
    ("fault", "member"),
    [
        ("home-path", "capability-home"),
        ("root-identity", "root-identity"),
        ("home-inode", "capability-home"),
        ("relative-home", "reply"),
        ("empty-id", "approval-id"),
        ("missing-tags", "exact_tags"),
        ("empty-tags", "exact_tags"),
        ("exception", None),
    ],
)
def test_converted_guarded_admission_cleans_lock(
    converted_plan, converted_guard, monkeypatch, fault, member
):
    work, manager, candidate = converted_plan
    _, _, client = converted_guard
    lock = work.capability / ".apply.lock"
    verdict = admission_verdict(work)
    identity = module._directory_identity

    def changed_identity(path):
        monkeypatch.setattr(module, "_directory_identity", identity)
        device, inode = identity(path)
        return device, inode + 1

    def admit(inputs):
        assert lock.is_dir()
        if fault == "exception":
            raise RuntimeError("fixture admission failed")
        if fault == "home-path":
            return replace(verdict, _capability_home=os.fsencode(work.outside))
        if fault == "relative-home":
            return replace(verdict, _capability_home=b"relative")
        if fault == "empty-id":
            return replace(verdict, approval_id="")
        if fault in ("missing-tags", "empty-tags"):
            return replace(verdict, exact_tags=None if fault == "missing-tags" else {})
        if fault == "root-identity":
            root = verdict.root_identity
            return replace(verdict, root_identity={**root, "inode": root["inode"] + 1})
        monkeypatch.setattr(module, "_directory_identity", changed_identity)
        return verdict

    client.admit = admit
    with pytest.raises(CapabilityError if member else RuntimeError) as error:
        admit_captures(work, manager, client, candidate, {CORE: "a" * 64}, planning_inputs(work))
    reasons = {"reply": "unexpected_reply", "approval-id": "missing", "exact_tags": "missing"}
    if member:
        assert (error.value.reason, error.value.member) == (reasons.get(member, "mismatch"), member)
    else:
        assert str(error.value) == "fixture admission failed"
    assert not lock.exists()


def test_converted_plan_refuses_different_project_path_attestation(converted_plan):
    work, manager, candidate = converted_plan
    captures = planning_inputs(work)
    args = (candidate, REMOTE, "code_app", [CORE], {CORE: "a" * 64})
    manager._converted_registration_plan(*args, **captures)
    captures["verified_project_paths"][str(work.project)] = b"{}"
    with pytest.raises(CapabilityError) as error:
        manager._converted_registration_plan(*args, **captures)
    assert (error.value.reason, error.value.member) == ("invalid", "project-paths")


@pytest.mark.parametrize(
    ("omitted", "member"),
    [
        ("registry", "registry"),
        ("bindings", "bindings"),
        ("project_locks", "current-project-lock"),
        ("current", "current-project-lock"),
        ("verified_project_paths", "project-paths"),
    ],
)
def test_converted_plan_refuses_omitted_capture(converted_plan, monkeypatch, omitted, member):
    work, manager, candidate = converted_plan
    inputs = planning_inputs(work)
    if omitted == "current":
        inputs["project_locks"].clear()
    else:
        del inputs[omitted]
    monkeypatch.setattr(module, "_read_json", unexpected)
    monkeypatch.setattr(manager, "_load_registry", unexpected)
    monkeypatch.setattr(manager, "_load_consumer_bindings", unexpected)
    monkeypatch.setattr(manager, "_load_lock", unexpected)
    monkeypatch.setattr(module.secrets, "token_hex", unexpected)
    with pytest.raises(CapabilityError) as error:
        manager._converted_registration_plan(
            candidate, REMOTE, "code_app", [CORE], {CORE: "a" * 64}, **inputs
        )
    assert (error.value.reason, error.value.member) == ("missing", member)


@pytest.mark.parametrize(
    "enrollment",
    ["new", "legacy", "bound", "missing-lock", "bad-agents", "unverified-active", "stale-active"],
)
def test_converted_plan_rechecks_enrollment_after_transition(
    converted_plan, monkeypatch, enrollment
):
    work, manager, candidate = converted_plan
    original = manager._enrollment_config
    assert original.source_schema_version == 1 < candidate.source_schema_version
    packs = dict(candidate.packs)
    packs["code_app"] = replace(packs["code_app"], agents=(".claude/agents/new-fixture.md",))
    candidate = replace(candidate, packs=packs)
    current = str(work.project)
    existing, minted = "e" * 64, "f" * 64
    issued = []

    def mint(size):
        assert size == 32
        issued.append(minted)
        return minted

    monkeypatch.setattr(module.secrets, "token_hex", mint)
    inputs = planning_inputs(work)
    if enrollment != "new":
        row = {"commit": LOCKED, "profile": "code_app", "plugins": {CORE: "a" * 64}}
        inputs["registry"]["consumers"][current] = row
        if enrollment in {"bound", "unverified-active", "stale-active"}:
            row["binding"] = inputs["bindings"][current] = existing
            inputs["registry"].update(schema_version=3, active_commit=LOCKED)
        if enrollment != "missing-lock":
            lock_config = (
                candidate
                if current in inputs["bindings"] or enrollment == "bad-agents"
                else original
            )
            inputs["project_locks"][current] = captured_enrollment(
                lock_config, row, binding=inputs["bindings"].get(current)
            )
        payload = inputs["project_locks"][current]
        inputs["verified_project_paths"][current] = payload
        if enrollment == "bound":
            inputs["verified_active_trees"][current] = payload
        elif enrollment == "unverified-active":
            del inputs["verified_active_trees"]
        elif enrollment == "stale-active":
            inputs["verified_active_trees"][current] = payload + b"\n"
    before = snapshot(work.root)

    def plan():
        with monkeypatch.context() as trap:
            trap.setattr(os, "open", unexpected)
            trap.setattr(Path, "open", unexpected)
            trap.setattr(Path, "lstat", unexpected)
            trap.setattr(Path, "stat", unexpected)
            trap.setattr(Path, "resolve", unexpected)
            return manager._converted_registration_plan(
                candidate, REMOTE, "code_app", [CORE], {CORE: "a" * 64}, **inputs
            )

    if enrollment in {"missing-lock", "bad-agents", "unverified-active", "stale-active"}:
        with pytest.raises(CapabilityError) as error:
            plan()
        assert (error.value.reason, error.value.member) == ("invalid", "current-enrollment")
        assert issued == []
    else:
        result = plan()
        binding = existing if enrollment == "bound" else minted
        registry = json.loads(result.registry)
        assert registry["schema_version"] == 3
        assert registry["active_commit"] == REMOTE
        assert registry["consumers"][current]["binding"] == binding
        assert json.loads(result.bindings) == {current: binding}
        assert issued == ([] if enrollment == "bound" else [minted])
    assert manager.config is manager._enrollment_config is original
    assert snapshot(work.root) == before


def test_converted_plan_freezes_sorted_digest_union(converted_plan, monkeypatch):
    work, manager, _ = converted_plan
    monkeypatch.setattr(module.secrets, "token_hex", unexpected)
    result = manager._converted_registration_plan(
        manager.config,
        REMOTE,
        "code_app",
        [CORE, PEER],
        {CORE: "a" * 64, PEER: "d" * 64},
        **planning_inputs(work),
    )
    assert result.registration_union == (PEER, CORE)
    assert not json.loads(result.bindings)
    with pytest.raises(AttributeError):
        result.registration_union = ()


def test_converted_guard_refuses_existing_lock(converted_guard):
    work, manager, _ = converted_guard
    lock = work.capability / ".apply.lock"
    lock.mkdir()
    before = snapshot(work.capability)
    with pytest.raises(CapabilityError):
        with manager._converted_apply_guard():
            unexpected()
    assert snapshot(work.capability) == before


def test_converted_guard_removes_only_its_lock_on_error(converted_guard, monkeypatch):
    work, manager, _ = converted_guard
    cap_before = snapshot(work.capability)
    project_before = snapshot(work.project)
    lock = work.capability / ".apply.lock"
    mkdir, rmdir = os.mkdir, os.rmdir
    writes = []

    def trace(operation):
        def write(path, *args, dir_fd=None, **kwargs):
            info = os.fstat(dir_fd)
            writes.append((operation.__name__, path, info.st_dev, info.st_ino))
            return operation(path, *args, dir_fd=dir_fd, **kwargs)

        return write

    with monkeypatch.context() as patch:
        patch.setattr(os, "mkdir", trace(mkdir))
        patch.setattr(os, "rmdir", trace(rmdir))
        with pytest.raises(RuntimeError, match="fixture admission failed"):
            with manager._converted_apply_guard():
                assert lock.is_dir()
                assert snapshot(work.project) == project_before
                during = snapshot(work.capability)
                assert set(during) == set(cap_before) | {Path(".apply.lock")}
                assert during[Path(".")][2:4] != cap_before[Path(".")][2:4]
                raise RuntimeError("fixture admission failed")
    info = work.capability.stat()
    assert writes == [
        ("mkdir", ".apply.lock", info.st_dev, info.st_ino),
        ("rmdir", ".apply.lock", info.st_dev, info.st_ino),
    ]
    cap_after = snapshot(work.capability)
    assert cap_after.pop(Path("."))[:2] == cap_before.pop(Path("."))[:2]
    assert cap_after == cap_before
    assert snapshot(work.project) == project_before


def test_converted_guard_refuses_replaced_lock_at_cleanup(converted_guard):
    work, manager, _ = converted_guard
    lock = work.capability / ".apply.lock"
    moved = work.capability / "moved"
    with pytest.raises(CapabilityError) as error:
        with manager._converted_apply_guard():
            lock.rename(moved)
            lock.mkdir()
    assert (error.value.reason, error.value.member) == ("mismatch", "apply-lock")
    assert lock.is_dir()
    assert moved.is_dir()
    assert f"last known name: {lock}" in "\n".join(error.value.__notes__)


def test_converted_guard_refuses_lock_swapped_before_open(converted_guard, monkeypatch):
    work, manager, _ = converted_guard
    lock = work.capability / ".apply.lock"
    moved = work.capability / "moved"
    open_dir = os.open

    def swap(path, flags, *args, **kwargs):
        if path == ".apply.lock":
            lock.rename(moved)
            lock.mkdir()
        return open_dir(path, flags, *args, **kwargs)

    with monkeypatch.context() as patch, pytest.raises(CapabilityError) as error:
        patch.setattr(os, "open", swap)
        with manager._converted_apply_guard():
            unexpected()
    assert (error.value.reason, error.value.member) == ("mismatch", "apply-lock")
    assert lock.is_dir()
    assert moved.is_dir()
    notes = "\n".join(error.value.__notes__)
    assert f"last known name: {lock}" in notes
    assert f"inode {moved.stat().st_ino}" in notes
    assert f"inode {lock.stat().st_ino})" not in notes


def test_converted_guard_refuses_home_swapped_during_body(converted_guard):
    work, manager, _ = converted_guard
    moved = work.capability.with_name("moved")
    with pytest.raises(CapabilityError) as error:
        with manager._converted_apply_guard():
            work.capability.rename(moved)
            (work.capability / ".apply.lock").mkdir(parents=True)
    assert (error.value.reason, error.value.member) == ("mismatch", "capability-home")
    assert (work.capability / ".apply.lock").is_dir()
    assert (moved / ".apply.lock").is_dir()


@pytest.mark.parametrize("change", ["absent", "replacement", "linked-ancestor"])
def test_converted_guard_requires_original_home(converted_guard, change):
    work, manager, _ = converted_guard
    original = work.capability
    moved = original.with_name("moved")
    original.rename(moved)
    if change == "replacement":
        original.mkdir()
    elif change == "linked-ancestor":
        manager._capability_home_anchor = original / moved.name
        original.symlink_to(moved.parent, target_is_directory=True)
    before = snapshot(work.root)
    with pytest.raises(CapabilityError):
        with manager._converted_apply_guard():
            unexpected()
    assert snapshot(work.root) == before


def test_converted_guard_compares_the_walked_home_identity(converted_guard, monkeypatch):
    work, manager, _ = converted_guard
    original = work.capability
    original.rename(original.with_name("moved"))
    original.mkdir()
    monkeypatch.setattr(manager, "_assert_capability_home_safe", lambda **_: None)
    before = snapshot(work.root)
    with pytest.raises(CapabilityError) as error:
        with manager._converted_apply_guard():
            unexpected()
    assert (error.value.reason, error.value.member) == ("invalid", "capability-home")
    assert snapshot(work.root) == before


def test_converted_guard_removes_its_lock_on_normal_exit(converted_guard):
    work, manager, _ = converted_guard
    with manager._converted_apply_guard():
        assert (work.capability / ".apply.lock").is_dir()
    assert not (work.capability / ".apply.lock").exists()


def test_converted_standalone_guard_cleans_up_after_anchor_rebind(converted_guard):
    work, manager, _ = converted_guard
    moved = work.capability.with_name("moved")
    with manager._converted_apply_guard():
        work.capability.rename(moved)
        manager._capability_home_anchor = moved
    assert not (moved / ".apply.lock").exists()


@pytest.mark.parametrize("step", ["stat", "open", "fstat"])
def test_converted_guard_reports_lock_left_by_acquisition_failure(
    converted_guard, monkeypatch, step
):
    work, manager, _ = converted_guard
    operation = getattr(os, step)

    failure = PermissionError(f"fixture {step} refusal")
    open_dir = os.open
    lock_fd = None

    def track_open(path, *args, **kwargs):
        nonlocal lock_fd
        fd = open_dir(path, *args, **kwargs)
        if path == ".apply.lock":
            lock_fd = fd
        return fd

    def refuse(target, *args, **kwargs):
        if target in (".apply.lock", lock_fd):
            raise failure
        return operation(target, *args, **kwargs)

    with monkeypatch.context() as patch, pytest.raises(CapabilityError) as error:
        if step == "fstat":
            patch.setattr(os, "open", track_open)
        patch.setattr(os, step, refuse)
        with manager._converted_apply_guard():
            unexpected()
    assert (error.value.reason, error.value.member) == ("invalid", "apply-lock")
    lock = work.capability / ".apply.lock"
    assert lock.is_dir()
    notes = "\n".join(error.value.__notes__)
    assert f"last known name: {lock}" in notes
    if step == "stat":
        assert "possible survivor" in notes
    else:
        assert f"inode {lock.stat().st_ino}" in notes
    assert error.value.__cause__ is failure


def fail_lock_stat(patch, fault_index):
    stat_path = os.stat
    failure = OSError("fixture lock stat failure")
    count = 0

    def refuse(path, *args, **kwargs):
        nonlocal count
        if path == ".apply.lock":
            count += 1
            if count == fault_index:
                raise failure
        return stat_path(path, *args, **kwargs)

    patch.setattr(os, "stat", refuse)
    return failure


@pytest.mark.parametrize("step", ["guard", "admission"])
def test_converted_pre_yield_failure_survives_teardown(converted_plan, monkeypatch, step):
    work, manager, candidate = converted_plan
    rmdir = os.rmdir

    def fail_rmdir(path, *args, **kwargs):
        if path == ".apply.lock":
            raise OSError("fixture lock teardown failure")
        return rmdir(path, *args, **kwargs)

    with monkeypatch.context() as patch, pytest.raises(OSError) as error:
        failure = fail_lock_stat(patch, 2)
        patch.setattr(os, "rmdir", fail_rmdir)
        if step == "guard":
            with manager._converted_apply_guard():
                unexpected()
        else:
            admit_captures(work, manager, None, candidate, {}, {})
    assert error.value is failure
    lock = work.capability / ".apply.lock"
    assert lock.is_dir()
    assert any(
        "fixture lock teardown failure" in note and str(lock) in note for note in failure.__notes__
    )


@pytest.mark.parametrize("borrow", [False, True])
def test_converted_guard_rebinds_to_different_home(converted_guard, monkeypatch, borrow):
    work, manager, _ = converted_guard
    replacement = work.root / "new-home"
    replacement.mkdir()
    with manager._converted_apply_guard() as lease:
        monkeypatch.setattr(manager, "_capability_home_anchor", replacement)
        monkeypatch.setattr(
            manager, "_capability_home_identity", module._directory_identity(replacement)
        )
        if borrow:
            with pytest.raises(CapabilityError) as error, manager._converted_guard_scope(lease):
                unexpected()
            assert (error.value.reason, error.value.member) == ("mismatch", "capability-home")
    assert not (work.capability / ".apply.lock").exists()


def test_converted_guard_cleanup_refusal_keeps_body_error(converted_guard):
    work, manager, _ = converted_guard
    lock = work.capability / ".apply.lock"
    with pytest.raises(CapabilityError) as error:
        with manager._converted_apply_guard():
            lock.rename(work.capability / "moved")
            lock.mkdir()
            raise RuntimeError("fixture body failure")
    assert (error.value.reason, error.value.member) == ("mismatch", "apply-lock")
    assert isinstance(error.value.__context__, RuntimeError)
    assert lock.is_dir()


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


@pytest.mark.parametrize(
    ("fault", "pair"),
    [
        ("absent-remove", None),
        ("recorded-shapes", None),
        ("remove-still-listed", ("invalid", "claude-code")),
        ("remove-disabled-leftover", ("invalid", "claude-code")),
        ("remove-timeout", ("invalid", "claude-code")),
        ("remove-list-json", ("invalid", "claude-code")),
        ("claude-command", ("invalid", "claude-code")),
        ("codex-command", ("invalid", "codex-cli-desktop")),
        ("marketplace-add-error", ("invalid", "claude-code")),
        ("list-ambiguous", ("invalid", "codex-cli-desktop")),
        ("tampered", ("mismatch", CORE)),
        ("verifier-refusal", ("invalid", "cache-tree")),
        ("list-error", ("invalid", "codex-cli-desktop")),
        ("list-json", ("invalid", "codex-cli-desktop")),
        ("disabled", ("mismatch", CORE)),
        ("missing-plugin", ("missing", CORE)),
        ("missing-cli", ("missing", "codex-cli-desktop")),
        ("relative-cli", ("invalid", "codex-cli-desktop")),
        ("missing-executable", ("missing", "codex-cli-desktop")),
        ("wrong-scope", ("mismatch", CORE)),
        ("relative-cache", ("invalid", CORE)),
        ("foreign-cache", ("invalid", CORE)),
        ("linked-cache", ("invalid", CORE)),
        ("parent-cache", ("invalid", CORE)),
        ("missing-cache", ("invalid", CORE)),
        ("codex-version", ("invalid", CORE)),
        ("codex-source", ("mismatch", CORE)),
        ("codex-enabled-set", ("mismatch", "codex-cli-desktop")),
        ("linked-config", ("invalid", "codex-cli-desktop")),
        ("extra-enabled", ("mismatch", "claude-code")),
        ("foreign-home", ("invalid", "runtime-binding")),
        ("linked-claude-home", ("invalid", "claude-code")),
        ("linked-codex-home", ("invalid", "codex-cli-desktop")),
        ("linked-cache-prefix", ("invalid", "codex-cli-desktop")),
        ("late-linked-prefix", ("invalid", "codex-cli-desktop")),
        ("fresh-codex-home", None),
        ("replaced-claude-home", ("invalid", "claude-code")),
        ("replaced-codex-home", ("invalid", "codex-cli-desktop")),
        ("linked-active", ("mismatch", CORE)),
        ("late-claude-rewrite", ("mismatch", CORE)),
        ("verifier-oserror", ("invalid", CORE)),
        ("list-recursion", ("invalid", "codex-cli-desktop")),
        ("foreign-child-env", None),
        ("optional-linked-claude", ("invalid", "claude-code")),
        ("unencodable-cache", ("invalid", CORE)),
    ],
)
def test_converted_staging_and_cache_bytes_precede_warmup(
    converted_guard, monkeypatch, fault, pair
):
    work, manager, client = converted_guard
    candidate = load_capability_config(schema4(work.next_provider))
    claude, codex = candidate.required_runtimes
    homes = {claude: work.account / ".claude", codex: work.account / ".codex"}
    version = "1.0.0"
    caches = {
        claude: homes[claude] / "plugins" / "cache" / CORE / version,
        codex: homes[codex] / "plugins" / "cache" / "mir-yoke" / CORE / version,
    }
    for cache in caches.values():
        cache.parent.mkdir(parents=True)
        shutil.copytree(work.provider / f"plugins/{CORE}", cache)
    digest = module._tree_digest(caches[claude])
    cid = admission_verdict(work).approval_id
    client.admit = lambda _: admission_verdict(work)
    admission = admit_captures(
        work, manager, client, candidate, {CORE: digest}, planning_inputs(work)
    )
    if fault == "linked-active":
        manager.active_path.symlink_to(work.outside, target_is_directory=True)
    else:
        manager.active_path.mkdir()
    source = "~/foreign" if fault == "codex-source" else str(manager.active_path)
    config = (
        f'[marketplaces.mir-yoke]\nsource_type = "local"\nsource = {json.dumps(source)}\n'
        f'[plugins."{CORE}@mir-yoke"]\nenabled = true\n'
    )
    if fault == "codex-enabled-set":
        config += '[plugins."fixture-extra@mir-yoke"]\nenabled = true\n'
    config_path = homes[codex] / "config.toml"
    if fault == "linked-config":
        config_path.symlink_to(put(work.outside, "fixture.toml", config))
    else:
        config_path.write_text(config)
    if fault == "tampered":
        put(caches[codex], f"skills/{CORE}/SKILL.md", "changed\n")
    blocked_runtime = {
        "linked-claude-home": claude,
        "optional-linked-claude": claude,
        "linked-codex-home": codex,
        "linked-cache-prefix": codex,
    }.get(fault)
    if blocked_runtime is not None:
        linked = homes[blocked_runtime]
        if fault == "linked-cache-prefix":
            linked /= "plugins/cache"
        target = linked.rename(work.outside / "linked-target")
        linked.symlink_to(target, target_is_directory=True)
    if fault == "optional-linked-claude":
        candidate = replace(candidate, required_runtimes=(codex,))
    provision_runtime = {
        "fresh-codex-home": codex,
        "replaced-claude-home": claude,
        "replaced-codex-home": codex,
    }.get(fault)
    if provision_runtime is not None:
        fixture_home = homes[provision_runtime].rename(work.outside / "unprovisioned")
    claude_path = caches[claude]
    if fault == "relative-cache":
        claude_path = claude_path.relative_to(homes[claude])
    elif fault == "foreign-cache":
        claude_path = work.outside
    elif fault == "parent-cache":
        claude_path = homes[claude] / ".." / ".claude" / claude_path.relative_to(homes[claude])
    elif fault == "linked-cache":
        claude_path = homes[claude] / "redirect"
        claude_path.symlink_to(caches[claude], target_is_directory=True)
    elif fault == "missing-cache":
        claude_path = homes[claude] / "absent"
    elif fault == "unencodable-cache":
        claude_path = homes[claude] / "\ud800"
    installed = {runtime: {} for runtime in homes}
    if fault == "recorded-shapes":
        installed[claude][CORE] = True
    if fault in {"remove-still-listed", "remove-disabled-leftover"}:
        installed[claude][CORE] = fault == "remove-still-listed"
    markets = {}
    executables = {claude: work.control / "fixture-c", codex: work.control / "fixture-x"}
    for executable in executables.values():
        executable.write_text("fixture executable")
    (work.capability / "stage").mkdir()
    runtime_by_path = {str(path): runtime for runtime, path in executables.items()}
    if fault == "missing-cli":
        del executables[codex]
    elif fault == "relative-cli":
        executables[codex] = Path("fixture-x")
    bound_environment = {
        "HOME": str(work.account),
        "CLAUDE_CONFIG_DIR": str(homes[claude]),
        "CODEX_HOME": str(homes[codex]),
        "LC_ALL": "C",
    }
    environment = bound_environment.copy()
    if fault == "foreign-child-env":
        for key in ("HOME", "CLAUDE_CONFIG_DIR", "CODEX_HOME"):
            environment[key] = str(work.outside / key.lower())
    trace = []
    commands = []
    monkeypatch.setattr(manager, "which", unexpected)
    for name in environment:
        monkeypatch.setenv(name, str(work.outside))
    if fault == "list-recursion":
        monkeypatch.setattr(json.scanner, "make_scanner", json.scanner.py_make_scanner)
        monkeypatch.setattr(json, "_default_decoder", json.JSONDecoder())
    records = {"fixture-native": {"plugin": CORE}}

    def run(argv, *, cwd, env):
        commands.append((argv, cwd, env))
        runtime = runtime_by_path[argv[0]]
        call = sum(args[0] == argv[0] for args, _, _ in commands)
        if runtime == provision_runtime and call == 1:
            shutil.copytree(fixture_home, homes[runtime])
        if runtime == provision_runtime and call == 2:
            if fault == "fresh-codex-home":
                assert manager._codex_home_identity == caller_identity
            else:
                homes[runtime].rename(work.account / "initial-home")
                shutil.copytree(fixture_home, homes[runtime])
        if runtime == codex and call == 1:
            if fault == "late-claude-rewrite":
                put(caches[claude], f"skills/{CORE}/SKILL.md", "changed\n")
            if fault == "late-linked-prefix":
                prefix = homes[codex] / "plugins/cache"
                target = prefix.rename(homes[codex] / "original-cache")
                prefix.symlink_to(target, target_is_directory=True)
        if runtime == codex and fault == "missing-executable":
            raise FileNotFoundError(argv[0])
        assert argv[1] == "plugin"
        action = argv[2]
        if action == "marketplace":
            verb = argv[3]
            if verb == "add":
                markets[runtime] = argv[4]
                if fault == "marketplace-add-error":
                    return subprocess.CompletedProcess(argv, 1, "", "fixture error")
            elif verb == "remove":
                if markets.pop(runtime, None) is None:
                    return subprocess.CompletedProcess(argv, 1, "", "fixture error")
                installed[runtime].clear()
            else:
                assert verb == "list" and argv[4:] == ["--json"]
                output = fixture_marketplace_listing(runtime, markets.get(runtime))
                return subprocess.CompletedProcess(argv, 0, json.dumps(output), "")
        elif action in {"uninstall", "remove"}:
            assert argv[3] == f"{CORE}@mir-yoke"
            if runtime == claude and fault == "remove-timeout":
                raise subprocess.TimeoutExpired(argv, 1)
            if runtime == claude and fault in {"remove-still-listed", "remove-disabled-leftover"}:
                return subprocess.CompletedProcess(argv, 1, "", "fixture error")
            existed = installed[runtime].pop(CORE, None) is not None
            return subprocess.CompletedProcess(argv, int(runtime == claude and not existed), "", "")
        elif action in {"install", "add"}:
            assert argv[3] == f"{CORE}@mir-yoke"
            installed[runtime][CORE] = True
            if fault == ("claude-command" if runtime == claude else "codex-command"):
                return subprocess.CompletedProcess(argv, 1, "", "fixture error")
            if runtime == claude and fault == "extra-enabled":
                installed[runtime][PEER] = True
        else:
            assert action == "list" and argv[3:] == ["--json"]
            after_install = commands[-2][0][2] in {"install", "add"}
            rows = [
                {
                    "id": f"{name}@mir-yoke",
                    "enabled": enabled,
                    "installPath": str(claude_path),
                    "scope": "project" if fault == "wrong-scope" else "user",
                    "version": version,
                }
                if runtime == claude
                else {
                    "name": name,
                    "marketplaceName": "mir-yoke",
                    "enabled": enabled and fault != "disabled",
                    "version": ".." if fault == "codex-version" else version,
                }
                for name, enabled in installed[runtime].items()
                if not (runtime == codex and fault == "missing-plugin")
            ]
            payload = fixture_plugin_listing(runtime, rows, source=source)
            status, output = 0, json.dumps(payload)
            if runtime == codex and after_install:
                if fault == "list-error":
                    status = 1
                elif fault == "list-json":
                    output = "{"
                elif fault == "list-recursion":
                    depth = sys.getrecursionlimit() + 1
                    output = "[" * depth + "0" + "]" * depth
                elif fault == "list-ambiguous":
                    output = json.dumps({**payload, "plugins": []})
            if runtime == claude and fault == "remove-list-json" and not after_install:
                output = "{"
            return subprocess.CompletedProcess(argv, status, output, "")
        return subprocess.CompletedProcess(argv, 0, "", "")

    def verify(approval_id, copy, tree):
        assert approval_id == cid and copy == "cache"
        assert tree["plugin_paths"] == {CORE: ""}
        root = tree["root"]
        trace.append(("bytes", root))
        if fault == "verifier-refusal" and root == caches[codex]:
            raise HostApprovalRefusal("invalid", "cache-tree")
        if fault == "verifier-oserror" and root == caches[codex]:
            raise OSError("fixture transport failure")
        if module._tree_digest(root) != digest:
            raise HostApprovalRefusal("mismatch", CORE)
        return VerifiedHostApproval(approval_id=cid)

    def warm(root, name, native_records):
        assert name == CORE and native_records is records
        trace.append(("warm", root))

    client.verify_bytes = verify
    if fault == "foreign-home":
        homes = {**homes, codex: work.outside}

    def register():
        inputs = fixture_operation_inputs(
            work,
            manager,
            homes=homes,
            executables=executables,
            environment=environment,
            runner=run,
            runtimes=candidate.required_runtimes,
        )
        return manager._converted_install_and_verify(
            admission, candidate, client=client, inputs=inputs, warmup=warm, native_records=records
        )

    def protected_snapshot():
        if provision_runtime is not None or fault in {"late-claude-rewrite", "late-linked-prefix"}:
            return [snapshot(root) for root in (work.project, work.state, work.capability)]
        return work.snapshot()

    caller_identity = manager._codex_home_identity
    before = protected_snapshot()
    try:
        if pair:
            with pytest.raises(CapabilityError) as error:
                register()
            assert (error.value.reason, error.value.member) == pair
            assert all(operation == "bytes" for operation, _ in trace)
            if fault in {"tampered", "verifier-refusal"}:
                assert trace == [("bytes", caches[claude]), ("bytes", caches[codex])]
            if fault in {"missing-cli", "relative-cli", "optional-linked-claude"}:
                assert not commands
            if fault == "unencodable-cache":
                assert not trace
            if blocked_runtime is not None:
                assert all(args[0] != str(executables[blocked_runtime]) for args, _, _ in commands)
            if fault == "late-linked-prefix":
                assert sum(args[0] == str(executables[codex]) for args, _, _ in commands) == 1
            if fault in {"replaced-claude-home", "replaced-codex-home"}:
                executable = str(executables[provision_runtime])
                assert sum(args[0] == executable for args, _, _ in commands) == 2
            if fault == "late-claude-rewrite":
                assert trace == [("bytes", caches[claude])]
            if fault in {"linked-active", "list-recursion", "verifier-oserror"}:
                assert len(commands) == 10
            if fault.startswith("remove-"):
                assert all(argv[2] != "install" for argv, _, _ in commands)
            return
        result = register()
    finally:
        assert protected_snapshot() == before, "protected snapshot changed"

    assert manager._codex_home_identity == caller_identity
    if fault == "foreign-child-env":
        assert all(
            environment[key] != bound_environment[key]
            for key in ("HOME", "CLAUDE_CONFIG_DIR", "CODEX_HOME")
        )
    assert trace == [
        (operation, caches[runtime])
        for operation in ("bytes", "warm")
        for runtime in (claude, codex)
    ]
    assert commands == [
        ([str(executables[runtime]), *args], work.control, bound_environment)
        for runtime, group in (
            (
                claude,
                [
                    ["plugin", "marketplace", "add", str(manager.active_path), "--scope", "user"],
                    ["plugin", "uninstall", f"{CORE}@mir-yoke", "--scope", "user"],
                    ["plugin", "list", "--json"],
                    ["plugin", "install", f"{CORE}@mir-yoke", "--scope", "user"],
                    ["plugin", "list", "--json"],
                ],
            ),
            (
                codex,
                [
                    ["plugin", "marketplace", "add", str(manager.active_path), "--json"],
                    ["plugin", "remove", f"{CORE}@mir-yoke", "--json"],
                    ["plugin", "list", "--json"],
                    ["plugin", "add", f"{CORE}@mir-yoke", "--json"],
                    ["plugin", "list", "--json"],
                ],
            ),
        )
        for args in group
    ]
    assert result["plugins"] == {CORE: digest}
    for runtime in (claude, codex):
        assert result["evidence"][runtime] == {
            "enabled": [CORE],
            "plugins": {CORE: {"installed_path": str(caches[runtime]), "sha256": digest}},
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
def staged_checkpoint(converted_guard):
    work, manager, client = converted_guard
    export = work.next_provider
    server = MCP_NAME
    candidate = add_fixture_mcp(export, json.loads(schema4(export).read_bytes()))
    hashes = {
        name: module._validate_plugin(
            export / relative, name, package_kind=candidate.plugin_kinds[name]
        )
        for name, relative in candidate.plugins.items()
    }
    module._validate_marketplaces(export, candidate)
    client.admit = lambda _: admission_verdict(work)
    admission = manager._converted_guarded_admission(
        candidate,
        "code_app",
        (CORE, server),
        hashes,
        client=client,
        capture=lambda: planning_inputs(work),
        export_tree=export,
        export_lock=export / LOCK,
        export_proof=(FETCH_ORIGIN, REMOTE),
    )
    return work, manager, client, admission, candidate


@pytest.mark.parametrize(
    ("fault", "pair"),
    [
        ("ok", None),
        ("missing-pin", ("missing", "mir-mcp")),
        ("bad-pin-bytes", ("invalid", "mir-mcp")),
        ("marketplace", ("mismatch", ".agents/plugins/marketplace.json")),
        ("declaration", ("mismatch", ".mcp.codex.json")),
        ("disabled", ("disabled", "native-artifacts")),
        ("verifier-refusal", ("mismatch", CORE)),
        ("cleanup", ("mismatch", CORE)),
        ("view-cleanup", ("cleanup incomplete", "mir-mcp")),
        ("linked-parent", ("invalid", "stage-parent")),
        ("missing-parent", ("invalid", "stage-parent")),
        ("preexisting-parent", None),
        ("active-alias", ("invalid", "stage-parent")),
        ("active-view", ("invalid", "view-parent")),
        ("stale-view", ("invalid", "view-parent")),
        ("external-stale-view", ("invalid", "view-parent")),
        ("state-view", ("invalid", "view-parent")),
        ("project-view", ("invalid", "view-parent")),
        ("lock-view", ("invalid", "view-parent")),
        ("linked-view", ("invalid", "view-parent")),
        ("missing-view", ("invalid", "view-parent")),
        ("null-view", ("invalid", "view-parent")),
        ("stage-stat", ("cleanup incomplete", "stage-parent")),
        ("view-stat", ("cleanup incomplete", "mir-mcp")),
        ("invalid-record", ("invalid", "fixture-extra")),
        ("missing-home-identity", ("invalid", "capability-home")),
        ("marketplace-read", ("invalid", ".claude-plugin/marketplace.json")),
        ("body-error", None),
        ("bound-null-view", ("invalid", "view-parent")),
        ("nul-view", ("invalid", "view-parent")),
        ("nul-stage", ("invalid", "stage-parent")),
        ("overlap-records", ("invalid", "fixture-overlap")),
        ("claude-isfile", ("invalid", ".claude-plugin/marketplace.json")),
        ("codex-prefix-read", ("invalid", ".agents/plugins/marketplace.json")),
    ],
)
def test_converted_stage_checkpoint(staged_checkpoint, monkeypatch, fault, pair):
    _check_converted_stage(staged_checkpoint, monkeypatch, fault, pair)


def test_converted_stage_rejects_valid_plugin_drift_before_verdict(staged_checkpoint, monkeypatch):
    _check_converted_stage(staged_checkpoint, monkeypatch, "plugin-drift", ("mismatch", PEER))


def test_converted_stage_refuses_cross_device_parent(staged_checkpoint, monkeypatch):
    _check_converted_stage(
        staged_checkpoint, monkeypatch, "cross-device", ("invalid", "stage-parent")
    )


def test_converted_stage_cleanup_preserves_replacement(staged_checkpoint, monkeypatch):
    _check_converted_stage(staged_checkpoint, monkeypatch, "replacement", ("mismatch", CORE))


def test_converted_stage_refuses_held_apply_guard(staged_checkpoint, monkeypatch):
    _check_converted_stage(staged_checkpoint, monkeypatch, "held-lock", ("busy", "apply-lock"))


def test_converted_stage_refuses_outside_parent(staged_checkpoint, monkeypatch):
    _check_converted_stage(
        staged_checkpoint, monkeypatch, "outside-parent", ("invalid", "stage-parent")
    )


@pytest.mark.parametrize("plugin", [CORE, PEER])
def test_converted_stage_refuses_final_drift(staged_checkpoint, monkeypatch, plugin):
    _check_converted_stage(staged_checkpoint, monkeypatch, "final-refusal", ("mismatch", plugin))


@pytest.mark.parametrize("fault", ["probe-failure", "probe-timeout", "probe-status"])
def test_converted_stage_types_probe_failure(staged_checkpoint, monkeypatch, fault):
    _check_converted_stage(staged_checkpoint, monkeypatch, fault, ("invalid", "mir-mcp"))


@pytest.mark.parametrize("refuse", [False, True])
def test_converted_published_checkpoint(staged_checkpoint, monkeypatch, refuse):
    work, manager, client, admission, candidate = staged_checkpoint
    published = work.root / "published"
    shutil.copytree(work.next_provider, published)
    before = snapshot(published)
    calls = []
    assert PEER not in admission.plan.registration_union

    def unexpected(*args, **kwargs):
        pytest.fail("published checkpoint used an unbound dependency")

    def verdict(approval_id, copy, tree):
        calls.append((approval_id, copy, tree))
        assert tree["root"] != manager.active_path
        assert all((tree["root"] / path).is_dir() for path in tree["plugin_paths"].values())
        if refuse:
            raise HostApprovalRefusal("mismatch", PEER)
        return VerifiedHostApproval(approval_id=approval_id)

    client.verify_bytes = verdict
    with monkeypatch.context() as patch:
        patch.setattr(type(os.environ), "__getitem__", unexpected)
        patch.setattr(module.tempfile, "mkdtemp", unexpected)
        patch.setattr(module.tempfile, "gettempdir", unexpected)
        patch.setattr(subprocess, "Popen", unexpected)
        if refuse:
            with pytest.raises(CapabilityError) as caught:
                module._verify_converted_published_tree(
                    admission, candidate, published_root=published, client=client
                )
            assert (caught.value.reason, caught.value.member) == ("mismatch", PEER)
        else:
            module._verify_converted_published_tree(
                admission, candidate, published_root=published, client=client
            )
    assert calls == [
        (
            admission.approval_id,
            "published",
            {"root": published, "plugin_paths": candidate.plugins},
        )
    ]
    assert snapshot(published) == before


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


@pytest.mark.parametrize("fault", ["check-lock", "create-guard"])
def test_converted_standalone_stage_maps_guard_acquisition(commit_checkpoint, monkeypatch, fault):
    work, manager, candidate, admission, _, _, _ = commit_checkpoint

    def fail_guard(**kwargs):
        raise OSError("fixture guard construction failure")

    with monkeypatch.context() as patch:
        if fault == "check-lock":
            fail_lock_stat(patch, 2)
        else:
            patch.setattr(manager, "_converted_apply_guard", fail_guard)
        with pytest.raises(CapabilityError) as error:
            with standalone_stage(work, manager, admission, candidate, None):
                unexpected()
    assert type(error.value) is CapabilityError
    assert (error.value.reason, error.value.member) == ("invalid", "stage-parent")
    assert not (work.capability / ".apply.lock").exists()


@pytest.mark.parametrize("step", ["guard", "admission", "stage", "commit"])
@pytest.mark.parametrize("fault", ["acquire-stat", "release-stat", "close"])
def test_converted_standalone_single_guard_fault(commit_checkpoint, monkeypatch, step, fault):
    work, manager, candidate, admission, _, _, commit = commit_checkpoint
    client = SimpleNamespace(
        admit=lambda _: admission_verdict(work),
        verify_bytes=lambda *_: None,
        commit=lambda **_: admission_verdict(work),
    )
    open_dir, close = os.open, os.close
    lock_fd = None

    def track_open(path, *args, **kwargs):
        nonlocal lock_fd
        fd = open_dir(path, *args, **kwargs)
        if path == ".apply.lock":
            lock_fd = fd
        return fd

    def fail_close(fd):
        close(fd)
        if fd == lock_fd:
            raise OSError("fixture apply-lock close failure")

    if fault == "acquire-stat":
        expected = (OSError, None, None)
    elif fault == "release-stat":
        expected = (CapabilityError, "invalid", "apply-lock")
    elif step == "stage":
        expected = (CapabilityError, "invalid", "staged")
    else:
        expected = (OSError, None, None)
    if step == "stage" and fault == "acquire-stat":
        expected = (CapabilityError, "invalid", "stage-parent")

    with monkeypatch.context() as patch:
        if fault == "close":
            patch.setattr(os, "open", track_open)
            patch.setattr(os, "close", fail_close)
        else:
            fail_lock_stat(patch, 2 if fault == "acquire-stat" else 3)
        with pytest.raises(Exception) as error:
            if step == "admission":
                admit_captures(
                    work, manager, client, candidate, {CORE: "a" * 64}, planning_inputs(work)
                )
            else:
                enter = {
                    "guard": manager._converted_apply_guard,
                    "stage": lambda: standalone_stage(work, manager, admission, candidate, client),
                    "commit": lambda: commit(client),
                }[step]
                with enter():
                    pass
    exc = error.value
    assert (type(exc), getattr(exc, "reason", None), getattr(exc, "member", None)) == expected
    assert (work.capability / ".apply.lock").exists() == (fault == "release-stat")


def test_converted_standalone_commit_preserves_root_unlock_error(commit_checkpoint, monkeypatch):
    work, _, _, _, _, _, commit = commit_checkpoint
    flock = fcntl.flock
    failure = OSError("fixture root unlock failure")

    def fail_unlock(fd, operation):
        flock(fd, operation)
        if operation == fcntl.LOCK_UN:
            raise failure

    monkeypatch.setattr(fcntl, "flock", fail_unlock)
    client = SimpleNamespace(commit=lambda **_: admission_verdict(work))
    with pytest.raises(OSError) as error, commit(client):
        pass
    assert error.value is failure


def composed_stage(work, manager, candidate, admission, client, stage_parent, lease):
    return manager._converted_stage_with_lease(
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
        lease=lease,
    )


def test_converted_transaction_uses_one_apply_guard(converted_plan, converted_guard, monkeypatch):
    work, manager, candidate = converted_plan
    _, _, client = converted_guard
    guard = work.capability / ".apply.lock"
    stage_parent = work.capability / "stage"
    stage_parent.mkdir()
    assert not (work.state / ".apply.lock").exists()
    acquisitions = []
    mkdir = os.mkdir

    def count_apply_lock(path, *args, **kwargs):
        if path == guard.name:
            acquisitions.append(os.fstat(kwargs["dir_fd"]).st_ino)
        return mkdir(path, *args, **kwargs)

    def approve(*args, **kwargs):
        assert guard.is_dir()
        return admission_verdict(work)

    monkeypatch.setattr(os, "mkdir", count_apply_lock)
    client.admit = client.verify_bytes = client.commit = approve
    with manager._converted_apply_guard() as lease:
        admission = admit_captures(
            work, manager, client, candidate, {CORE: "a" * 64}, planning_inputs(work), lease=lease
        )
        with composed_stage(
            work, manager, candidate, admission, client, stage_parent, lease
        ) as stage:
            with manager._converted_commit_with_lease(
                admission, candidate, published_root=stage, client=client, lease=lease
            ):
                assert guard.is_dir()
        assert guard.is_dir()
        assert list(stage_parent.iterdir()) == []
    assert acquisitions == [work.capability.stat().st_ino]
    assert not guard.exists()


def test_converted_borrow_checks_deferred_entry(converted_guard):
    work, manager, _ = converted_guard
    with manager._converted_apply_guard() as lease:
        scope = manager._converted_guard_scope(lease)
    with pytest.raises(CapabilityError) as error, scope:
        unexpected()
    assert (error.value.reason, error.value.member) == ("invalid", "apply-lock")
    assert not (work.capability / ".apply.lock").exists()


@pytest.mark.parametrize("step", ["admission", "stage", "commit"])
def test_converted_composed_entry_requires_lease(commit_checkpoint, step):
    work, manager, candidate, admission, _, published, _ = commit_checkpoint
    stage_parent = work.capability / "stage"
    stage_parent.mkdir()
    before = snapshot(work.capability)
    if step == "admission":
        enter = manager._converted_guarded_admission_with_lease
        with pytest.raises(TypeError, match="lease"):
            enter(
                candidate,
                "code_app",
                [CORE],
                {},
                client=None,
                capture=unexpected,
                export_tree=work.next_provider,
                export_lock=work.next_provider / LOCK,
                export_proof=(FETCH_ORIGIN, REMOTE),
            )
    elif step == "stage":
        enter = manager._converted_stage_with_lease
        with pytest.raises(TypeError, match="lease"):
            enter(
                admission,
                candidate,
                export_tree=work.next_provider,
                stage_parent=stage_parent,
                view_parent=work.export_root,
                client=None,
                native_records={},
                target="aarch64-apple-darwin",
                enabled=True,
                reader=unexpected,
                source_commit=REMOTE,
                probe=unexpected,
            )
    else:
        enter = manager._converted_commit_with_lease
        with pytest.raises(TypeError, match="lease"):
            enter(admission, candidate, published_root=published, client=None)
    assert snapshot(work.capability) == before


@pytest.mark.parametrize(
    "condition", ["absent", "released", "foreign", "stale", "replaced-lock", "rebound-anchor"]
)
def test_converted_composition_rejects_stale_or_foreign_guard(
    converted_plan, converted_guard, condition
):
    work, manager, candidate = converted_plan
    _, _, client = converted_guard
    guard = work.capability / ".apply.lock"
    stage_parent = work.capability / "stage"
    stage_parent.mkdir()

    def check(operation, lease, pair):
        before = snapshot(work.root)
        with pytest.raises(CapabilityError) as error:
            operation._converted_guarded_admission_with_lease(
                candidate,
                "code_app",
                [CORE],
                {},
                client=client,
                capture=unexpected,
                export_tree=work.next_provider,
                export_lock=work.next_provider / LOCK,
                export_proof=(FETCH_ORIGIN, REMOTE),
                lease=lease,
            )
        assert (error.value.reason, error.value.member) == pair
        with pytest.raises(CapabilityError) as error:
            with composed_stage(work, operation, candidate, None, client, stage_parent, lease):
                unexpected()
        assert (error.value.reason, error.value.member) == pair
        with pytest.raises(CapabilityError) as error:
            with operation._converted_commit_with_lease(
                None,
                candidate,
                published_root=work.next_provider,
                client=client,
                lease=lease,
                recover=unexpected,
            ):
                unexpected()
        assert (error.value.reason, error.value.member) == pair
        assert snapshot(work.root) == before

    pair = ("invalid", "apply-lock")
    if condition == "absent":
        check(manager, None, pair)
        return
    with manager._converted_apply_guard() as lease:
        if condition == "foreign":
            check(copy(manager), lease, pair)
        if condition == "stale":
            parked = work.capability.rename(work.root / "parked")
            # The lock still points to the original inode through its held parent FD.
            work.capability.mkdir()
            try:
                check(manager, lease, ("mismatch", "capability-home"))
                assert (parked / guard.name).is_dir()
            finally:
                work.capability.rmdir()
                parked.rename(work.capability)
        if condition == "replaced-lock":
            parked = guard.rename(guard.with_name("parked-lock"))
            guard.mkdir()
            try:
                check(manager, lease, ("mismatch", "apply-lock"))
            finally:
                guard.rmdir()
                parked.rename(guard)
        if condition == "rebound-anchor":
            parked = work.capability.rename(work.root / "parked")
            manager._capability_home_anchor = parked
            try:
                check(manager, lease, ("mismatch", "capability-home"))
            finally:
                manager._capability_home_anchor = parked.rename(work.capability)
    if condition == "released":
        with manager._converted_apply_guard():
            check(manager, lease, pair)


@pytest.mark.parametrize("fault", ["refusal", "write", "open", "lock", "post-commit"])
def test_converted_commit_refusal_recovers_before_root_unlock(
    commit_checkpoint, monkeypatch, fault
):
    work, manager, candidate, admission, _, published, _ = commit_checkpoint
    lock = work.capability / ".apply.lock"
    calls = []
    flock, open_dir = fcntl.flock, os.open

    def refuse_lock(fd, operation):
        if operation == fcntl.LOCK_SH | fcntl.LOCK_NB:
            raise BlockingIOError("fixture lock refusal")
        return flock(fd, operation)

    def refuse_open(path, *args, **kwargs):
        if path == work.state.name:
            raise OSError("fixture root open refusal")
        return open_dir(path, *args, **kwargs)

    def commit(**kwargs):
        calls.append("commit")
        if fault == "refusal":
            raise HostApprovalRefusal("mismatch", "selection")
        assert fault in ("write", "post-commit")
        return VerifiedHostApproval(approval_id=admission.approval_id)

    def recover():
        assert lock.is_dir()
        if fault in ("open", "lock"):
            try_exclusive()
        else:
            with pytest.raises(BlockingIOError):
                try_exclusive()
        calls.append("recover")

    with competing_root_lock(work.state) as try_exclusive:
        if fault == "open":
            monkeypatch.setattr(os, "open", refuse_open)
        if fault == "lock":
            monkeypatch.setattr(fcntl, "flock", refuse_lock)
        with manager._converted_apply_guard() as lease, pytest.raises(CapabilityError) as error:
            with manager._converted_commit_with_lease(
                admission,
                candidate,
                published_root=published,
                client=SimpleNamespace(commit=commit),
                lease=lease,
                recover=recover,
            ) as mark_committed:
                assert fault in ("write", "post-commit")
                if fault == "post-commit":
                    for item in ("receipt", "registry", "ledger", "project-lock"):
                        os.replace(put(work.outside, "pending", item), work.outside / item)
                    mark_committed()
                    raise CapabilityError(
                        "cleanup pending: fixture-stage", reason="invalid", member="stage-parent"
                    )
                raise CapabilityError(
                    "fixture write refusal", reason="invalid", member="project-lock"
                )
        assert (error.value.reason, error.value.member) == {
            "open": ("invalid", "state-root"),
            "lock": ("invalid", "root-lock"),
            "refusal": ("mismatch", "selection"),
            "write": ("invalid", "project-lock"),
            "post-commit": ("invalid", "stage-parent"),
        }[fault]
        if fault == "post-commit":
            assert calls == ["commit"]
            assert (work.outside / "project-lock").read_text() == "project-lock"
            assert "cleanup pending: fixture-stage" in str(error.value)
        else:
            assert calls == (["recover"] if fault in ("open", "lock") else ["commit", "recover"])
        try_exclusive()
    assert not lock.exists()


def test_converted_commit_replays_snapshot_under_parent_lock(commit_checkpoint, monkeypatch):
    work, _, candidate, admission, sent, published, enter = commit_checkpoint
    root = work.state.stat()
    assert stat.S_IMODE(root.st_mode) == 0o700
    assert admission.inputs == sent
    assert admission.inputs is not sent
    union = sent["registration_union"].copy()
    sent["registration_union"].clear()
    sent["plugin_paths"] = {}
    guard = work.capability / ".apply.lock"
    trace = []
    root_fds = []
    open_dir, fstat, flock = os.open, os.fstat, fcntl.flock

    def record_open(path, flags, *args, dir_fd=None, **kwargs):
        fd = open_dir(path, flags, *args, dir_fd=dir_fd, **kwargs)
        if path == work.state.name and dir_fd is not None:
            assert flags & os.O_DIRECTORY and flags & os.O_NOFOLLOW
            assert os.path.samestat(fstat(dir_fd), work.state.parent.stat())
            assert guard.is_dir()
            root_fds.append(fd)
            trace.append("walk")
        return fd

    def record_fstat(fd):
        info = fstat(fd)
        if fd in root_fds:
            assert os.path.samestat(info, root)
            trace.append("identity")
        return info

    def record_flock(fd, operation):
        if fd in root_fds:
            trace.append(operation)
        return flock(fd, operation)

    verifier = HostApprovalClient(work.helper, work.pin)

    def exchange(frame, operation, *, pass_fds, expected_id):
        trace.append("commit")
        (fd,) = root_fds
        assert pass_fds == (fd,)
        assert not os.get_inheritable(fd)
        assert operation == "commit" and expected_id == admission.approval_id
        assert json.loads(frame) == {
            "version": 1,
            "request": {
                "op": "commit",
                "root_fd": fd,
                "root_identity": {"device": root.st_dev, "inode": root.st_ino},
                "approval_id": admission.approval_id,
                "capability_home": os.fsencode(work.capability).hex(),
                "inputs": {
                    "export_tree": os.fsencode(work.next_provider).hex(),
                    "lock_path": os.fsencode(work.next_provider / LOCK).hex(),
                    "actual_origin": FETCH_ORIGIN,
                    "fetched_commit": REMOTE,
                    "registration_union": union,
                    "plugin_paths": {
                        name: os.fsencode(path).hex() for name, path in candidate.plugins.items()
                    },
                },
                "exact_tags": admission.exact_tags,
                "tree": {
                    "root": os.fsencode(published).hex(),
                    "plugin_paths": {
                        name: os.fsencode(path).hex() for name, path in candidate.plugins.items()
                    },
                },
            },
        }
        with pytest.raises(BlockingIOError):
            try_exclusive()

        class Reply:
            @property
            def approval_id(self):
                trace.append("id")
                return admission.approval_id

        return Reply()

    monkeypatch.setattr(os, "open", record_open)
    monkeypatch.setattr(os, "fstat", record_fstat)
    monkeypatch.setattr(fcntl, "flock", record_flock)
    monkeypatch.setattr(verifier, "_call", exchange)
    with competing_root_lock(work.state) as try_exclusive:
        with enter(verifier):
            trace.append("body")
            assert guard.is_dir()
            with pytest.raises(BlockingIOError):
                try_exclusive()
        try_exclusive()
    (fd,) = root_fds
    with pytest.raises(OSError):
        fstat(fd)
    assert not guard.exists()
    assert trace == [
        "walk",
        "identity",
        fcntl.LOCK_SH | fcntl.LOCK_NB,
        "identity",  # The client checks the descriptor before including it in pass_fds.
        "commit",
        "id",
        "body",
        fcntl.LOCK_UN,
    ]


@pytest.mark.parametrize(
    ("fault", "pair"),
    [
        ("replaced", ("mismatch", "root-identity")),
        ("missing", ("invalid", "state-root")),
        ("file", ("invalid", "state-root")),
        ("symlink", ("invalid", "state-root")),
        ("ancestor-symlink", ("invalid", "state-root")),
        ("fstat", ("invalid", "state-root")),
    ],
)
def test_converted_commit_refuses_invalid_root(commit_checkpoint, monkeypatch, fault, pair):
    work, _, _, _, _, _, enter = commit_checkpoint
    if fault == "ancestor-symlink":
        parked = work.account.rename(work.root / "parked-account")
        work.account.symlink_to(parked, target_is_directory=True)
    elif fault == "fstat":
        identity, fstat = work.state.stat(), os.fstat

        def fail_root_fstat(fd):
            info = fstat(fd)
            if os.path.samestat(info, identity):
                raise OSError("fixture fstat failure")
            return info

        monkeypatch.setattr(os, "fstat", fail_root_fstat)
    else:
        parked = work.state.rename(work.account / "parked-state")
        if fault == "replaced":
            work.state.mkdir(mode=0o700)
        elif fault == "file":
            work.state.touch()
        elif fault == "symlink":
            work.state.symlink_to(parked, target_is_directory=True)
    with pytest.raises(CapabilityError) as error, enter(SimpleNamespace(commit=unexpected)):
        unexpected()
    assert (error.value.reason, error.value.member) == pair
    assert not (work.capability / ".apply.lock").exists()


def test_converted_commit_refuses_exclusive_holder_without_waiting(commit_checkpoint, monkeypatch):
    work, _, _, _, _, _, enter = commit_checkpoint
    with competing_root_lock(work.state) as try_exclusive:
        try_exclusive()
        flock = fcntl.flock

        def nonblocking(fd, operation):
            assert operation & fcntl.LOCK_NB
            return flock(fd, operation)

        monkeypatch.setattr(fcntl, "flock", nonblocking)
        with pytest.raises(CapabilityError) as error, enter(SimpleNamespace(commit=unexpected)):
            unexpected()
    assert (error.value.reason, error.value.member) == ("invalid", "root-lock")
    assert not (work.capability / ".apply.lock").exists()


def test_converted_commit_refuses_held_apply_guard_first(commit_checkpoint, monkeypatch):
    work, manager, _, _, _, _, enter = commit_checkpoint
    with manager._converted_apply_guard():
        with monkeypatch.context() as patch:
            open_dir = os.open

            def no_root_walk(path, *args, **kwargs):
                assert path != work.state.name
                return open_dir(path, *args, **kwargs)

            patch.setattr(os, "open", no_root_walk)
            with pytest.raises(CapabilityError) as error, enter(SimpleNamespace(commit=unexpected)):
                unexpected()
        assert (error.value.reason, error.value.member) == ("busy", "apply-lock")
        assert (work.capability / ".apply.lock").is_dir()


@pytest.mark.parametrize(
    ("fault", "pair"),
    [
        ("refusal", ("mismatch", "selection")),
        ("timeout", ("helper_timeout", "helper")),
        ("death", ("child_died", "helper")),
        ("malformed", ("malformed_frame", "reply")),
        ("mismatched-id", ("mismatch", "approval-id")),
        ("wire-mismatched-id", ("unexpected_reply", "reply")),
    ],
)
def test_converted_commit_releases_root_on_refusal(commit_checkpoint, fault, pair):
    from mir.core.capabilities.host_approval_client import _reply

    work, _, _, admission, _, _, enter = commit_checkpoint
    seen = []

    def commit(*, root_fd, **kwargs):
        seen.append(root_fd)
        with pytest.raises(BlockingIOError):
            try_exclusive()
        if fault == "mismatched-id":
            return VerifiedHostApproval(approval_id="0" * 64)
        if fault == "death":
            return _reply(b"", -9, "commit", admission.approval_id)
        if fault == "malformed":
            return _reply(b"{\n", 0, "commit", admission.approval_id)
        if fault == "wire-mismatched-id":
            frame = json.dumps({"result": {"approval_id": "b" * 64}}).encode() + b"\n"
            return _reply(frame, 0, "commit", admission.approval_id)
        raise HostApprovalRefusal(*pair)

    with competing_root_lock(work.state) as try_exclusive:
        with pytest.raises(CapabilityError) as error, enter(SimpleNamespace(commit=commit)):
            unexpected()
        assert (error.value.reason, error.value.member) == pair
        (fd,) = seen
        with pytest.raises(OSError):
            os.fstat(fd)
        try_exclusive()
    assert not (work.capability / ".apply.lock").exists()


def test_converted_commit_releases_root_on_body_error(commit_checkpoint):
    work, _, _, admission, _, _, enter = commit_checkpoint
    failure = OSError("fixture write failure")
    seen = []

    def commit(*, root_fd, **kwargs):
        seen.append(root_fd)
        return VerifiedHostApproval(approval_id=admission.approval_id)

    with competing_root_lock(work.state) as try_exclusive:
        with pytest.raises(OSError) as error, enter(SimpleNamespace(commit=commit)):
            with pytest.raises(BlockingIOError):
                try_exclusive()
            raise failure
        assert error.value is failure
        (fd,) = seen
        with pytest.raises(OSError):
            os.fstat(fd)
        try_exclusive()
    assert not (work.capability / ".apply.lock").exists()


@pytest.mark.parametrize("fault", ["refusal", "body"])
@pytest.mark.parametrize("composed", [False, True])
def test_converted_commit_keeps_first_failure_over_guard_release(
    commit_checkpoint, monkeypatch, fault, composed
):
    work, manager, candidate, admission, _, published, enter = commit_checkpoint
    failure = OSError("fixture write failure")
    seen = []
    rmdir = os.rmdir

    def failing_rmdir(path, *args, **kwargs):
        if path == ".apply.lock":
            raise OSError("fixture guard release failure")
        return rmdir(path, *args, **kwargs)

    def commit(*, root_fd, **kwargs):
        seen.append(root_fd)
        if fault == "refusal":
            raise HostApprovalRefusal("mismatch", "selection")
        return VerifiedHostApproval(approval_id=admission.approval_id)

    @contextmanager
    def composed_commit():
        with manager._converted_apply_guard() as lease:
            with manager._converted_commit_with_lease(
                admission,
                candidate,
                published_root=published,
                client=SimpleNamespace(commit=commit),
                lease=lease,
            ):
                yield

    monkeypatch.setattr(os, "rmdir", failing_rmdir)
    with competing_root_lock(work.state) as try_exclusive:
        checkpoint = composed_commit() if composed else enter(SimpleNamespace(commit=commit))
        with pytest.raises(Exception) as error, checkpoint:
            if fault == "refusal":
                unexpected()
            raise failure
        if fault == "refusal":
            assert isinstance(error.value, CapabilityError)
            assert (error.value.reason, error.value.member) == ("mismatch", "selection")
        else:
            assert error.value is failure
        (fd,) = seen
        with pytest.raises(OSError):
            os.fstat(fd)
        try_exclusive()
    monkeypatch.setattr(os, "rmdir", rmdir)
    guard = work.capability / ".apply.lock"
    assert guard.is_dir()
    assert f"cleanup pending, last known name: {guard}" in "\n".join(error.value.__notes__)
    guard.rmdir()


@pytest.mark.parametrize("primary", ["commit", "root-teardown", "guard-teardown"])
def test_converted_commit_keeps_first_failure_over_descriptor_teardown(
    commit_checkpoint, monkeypatch, primary
):
    work, manager, candidate, admission, _, published, _ = commit_checkpoint
    open_dir, close, flock = os.open, os.close, fcntl.flock
    tracked = []
    closed = []
    outer_fds = set()

    def track_open(path, *args, **kwargs):
        fd = open_dir(path, *args, **kwargs)
        tracked.append((fd, path))
        return fd

    def fail_close(fd):
        close(fd)
        if fd in dict(tracked) and (primary != "guard-teardown" or fd in outer_fds):
            closed.append(fd)
            raise OSError(f"fixture close refusal {fd}")

    def fail_unlock(fd, operation):
        flock(fd, operation)
        if operation == fcntl.LOCK_UN and primary != "guard-teardown":
            raise OSError("fixture unlock refusal")

    def commit(**kwargs):
        if primary == "commit":
            raise HostApprovalRefusal("mismatch", "selection")
        return VerifiedHostApproval(approval_id=admission.approval_id)

    with monkeypatch.context() as patch:
        patch.setattr(os, "open", track_open)
        patch.setattr(os, "close", fail_close)
        patch.setattr(fcntl, "flock", fail_unlock)
        with pytest.raises(CapabilityError) as error:
            with manager._converted_apply_guard() as lease:
                outer_fds.update(fd for fd, _ in tracked)
                with manager._converted_commit_with_lease(
                    admission,
                    candidate,
                    published_root=published,
                    client=SimpleNamespace(commit=commit),
                    lease=lease,
                ):
                    assert primary != "commit"
    assert (error.value.reason, error.value.member) == {
        "commit": ("mismatch", "selection"),
        "root-teardown": ("invalid", "root-lock"),
        "guard-teardown": ("invalid", "apply-lock"),
    }[primary]
    assert len(closed) == (len(outer_fds) if primary == "guard-teardown" else len(tracked))
    notes = error.value.__notes__
    assert sum("fixture close refusal" in note for note in notes) == len(closed)
    assert sum("fixture unlock refusal" in note for note in notes) == (primary != "guard-teardown")
    lock = work.capability / ".apply.lock"
    assert not lock.exists()
    assert f"last known name: {lock}" in "\n".join(notes)


def _check_converted_stage(staged_checkpoint, monkeypatch, fault, pair):
    work, manager, client, admission, candidate = staged_checkpoint
    server = module.MCP_NAME
    target = "aarch64-apple-darwin"
    data = b"synthetic native bytes"
    url = f"https://example.invalid/fixture/download/native-{REMOTE[:12]}/fixture"
    pin = {"url": url, "size": len(data), "sha256": hashlib.sha256(data).hexdigest()}
    records = {
        server: {
            "plugin": server,
            "install_path": "bin/mir-mcp",
            "targets": {} if fault == "missing-pin" else {target: pin},
        }
    }
    stage_parent, view_parent = work.capability / "stage", work.export_root
    if fault == "active-alias":
        stage_parent = work.capability / "Active"
    if fault == "outside-parent":
        stage_parent = work.root / "outside-stage"
    stale = put(work.capability, ".active.stale-fixture/keep", "unrelated\n")
    put(manager.active_path, "previous", "previous active bytes\n")
    put(manager.active_receipt_path.parent, manager.active_receipt_path.name, {})
    lock = work.capability / ".apply.lock"
    if fault in {"held-lock", "lock-view"}:
        put(lock, "keep", "fixture lock\n")
    if fault == "linked-view":
        view_parent = work.export_root / "linked"
        view_parent.symlink_to(work.outside, target_is_directory=True)
    if fault == "external-stale-view":
        view_parent = work.export_root / ".active.stale-fixture"
        view_parent.mkdir()
    view_parent = {
        "active-view": manager.active_path,
        "stale-view": stale.parent,
        "state-view": work.state,
        "project-view": work.project,
        "lock-view": lock,
        "missing-view": work.export_root / "missing",
        "null-view": None,
        "bound-null-view": None,
        "nul-view": Path(f"{work.export_root}\0fixture"),
    }.get(fault, view_parent)
    if fault == "linked-parent":
        stage_parent.symlink_to(work.outside, target_is_directory=True)
    elif fault != "missing-parent" and not stage_parent.exists():
        stage_parent.mkdir()
    if fault == "preexisting-parent":
        put(stage_parent, "keep", "unrelated\n")
    if fault == "invalid-record":
        records["fixture-extra"] = {}
    if fault == "overlap-records":
        records = {
            "fixture-core": {
                "plugin": CORE,
                "install_path": "bin/fixture-core",
                "targets": {target: pin},
            },
            **records,
            "fixture-overlap": {**records[server], "install_path": "bin/mir-mcp/extra"},
        }
    if fault == "nul-stage":
        stage_parent = Path(f"{stage_parent}\0fixture")
    if fault == "bound-null-view":
        monkeypatch.setattr(manager, "_check_stage_view_parent", lambda parent: None)
    if fault == "missing-home-identity":
        monkeypatch.setattr(manager, "_capability_home_identity", None)
    parked = stage_parent / "parked"
    body_error = OSError("fixture body error")

    def protected():
        return [
            snapshot(root)
            for root in (
                work.account,
                work.control,
                work.project,
                work.outside,
                manager.active_path,
                stale.parent,
                work.next_provider,
            )
        ]

    with_lock = snapshot(lock) if lock.is_dir() else None
    before = protected()
    view_entries = set(work.export_root.iterdir())
    parent_entries = set(stage_parent.iterdir()) if stage_parent.exists() else set()
    cap_entries = set(work.capability.iterdir())
    trace = []
    verdicts = []
    probe_calls = []
    changed = None
    stage_roots = []
    copy2, write, remove = shutil.copy2, module._atomic_write_bytes, module._rmtree
    copy_tree, remove_tree = shutil.copytree, shutil.rmtree
    mkdtemp = module.tempfile.mkdtemp
    validate, marketplaces = module._validate_plugin, module._validate_marketplaces
    environment_get = type(os.environ).get
    identity, lstat, path_open = module._directory_identity, Path.lstat, Path.open
    stat_failures = []
    allocation_failures = []
    parked_contents = {}
    file_comparisons = []
    file_digest = module._file_digest
    claude_market = module._MARKETPLACE_PATHS[0]
    preflight = {
        "active-alias",
        "active-view",
        "stale-view",
        "external-stale-view",
        "state-view",
        "project-view",
        "lock-view",
        "linked-view",
        "missing-view",
        "null-view",
        "nul-view",
        "nul-stage",
        "cross-device",
        "held-lock",
        "outside-parent",
        "missing-home-identity",
    }

    def bound_temp(*args, dir=None, prefix=None, **kwargs):
        assert dir is not None
        trace.append(("allocating", dir))
        assert fault not in preflight, "preflight allowed scratch allocation"
        path = Path(mkdtemp(*args, dir=dir, prefix=prefix, **kwargs))
        trace.append(("allocate", path.parent))
        if path.parent == stage_parent:
            stage_roots.append(path)
        assert path.is_relative_to(stage_parent) or path.is_relative_to(view_parent)
        if (fault, prefix) in {("stage-stat", "apply-"), ("view-stat", "native-check-")}:
            allocation_failures.append(path)
            stat_failures.append(path)
        return str(path)

    def injected_identity(path):
        if path == stage_parent and fault == "active-alias":
            return identity(manager.active_path)
        if path == stage_parent and fault == "cross-device":
            device, inode = identity(path)
            return device + 1, inode
        return identity(path)

    def injected_lstat(path, *args, **kwargs):
        if path in stat_failures:
            stat_failures.remove(path)
            raise OSError("fixture first post-allocation stat failure")
        return lstat(path, *args, **kwargs)

    def guarded_open(path, *args, **kwargs):
        if path == manager.active_receipt_path:
            pytest.fail("staged normalization read the active receipt")
        if (
            fault == "marketplace-read"
            and path.as_posix().endswith(claude_market)
            and any(path.is_relative_to(root) for root in stage_roots)
            and path in file_comparisons
        ):
            assert ("marketplace-read", path) not in trace
            trace.append(("marketplace-read", path))
            raise OSError("fixture Claude marketplace read failure")
        return path_open(path, *args, **kwargs)

    def checked_digest(path):
        digest = file_digest(path)
        file_comparisons.append(path)
        return digest

    def env_get(env, key, default=None):
        if key in {"MIR_CAPABILITY_NATIVE_ARTIFACTS", "TMPDIR", "TEMP", "TMP"}:
            unexpected(key)
        return environment_get(env, key, default)

    def read(asset_url, size):
        assert (asset_url, size) == (url, pin["size"])
        trace.append(("read", server))
        return b"x" * len(data) if fault == "bad-pin-bytes" else data

    def copy_file(source, dest, **kwargs):
        result = copy2(source, dest, **kwargs)
        if fault == "marketplace" and Path(dest).as_posix().endswith(module._MARKETPLACE_PATHS[1]):
            Path(dest).write_bytes(b"{}")
        return result

    def copy_directory(source, dest, *args, **kwargs):
        result = copy_tree(source, dest, *args, **kwargs)
        if fault == "plugin-drift" and source == work.next_provider / candidate.plugins[PEER]:
            with (dest / f"skills/{PEER}/SKILL.md").open("a") as stream:
                stream.write("\nValid fixture Markdown.\n")
        return result

    def write_bytes(path, payload, **kwargs):
        write(path, payload, **kwargs)
        trace.append(("declaration", path.name))
        if fault == "declaration" and path.name == ".mcp.codex.json":
            path.write_bytes(b"{}")

    def staged_plugin(path, name, **kwargs):
        digest = validate(path, name, **kwargs)
        trace.append(("plugin", name))
        return digest

    def staged_marketplaces(root, config):
        trace.append(("marketplaces", root))
        return marketplaces(root, config)

    def cleanup(path):
        trace.append(("cleanup", path))
        if fault == "cleanup" and path in stage_roots:
            raise PermissionError("fixture cleanup failure")
        remove(path)

    def cleanup_view(path, *args, **kwargs):
        if Path(path).parent == view_parent:
            trace.append(("view-cleanup", Path(path)))
            if fault == "view-cleanup":
                raise PermissionError("fixture view cleanup failure")
        return remove_tree(path, *args, **kwargs)

    def verify(approval_id, copy, tree):
        root = tree["root"]
        trace.append(("bytes", root))
        verdicts.append(tree)
        assert approval_id == admission.approval_id and copy == "staged"
        assert tree["plugin_paths"] == candidate.plugins
        assert [name for kind, name in trace if kind == "plugin"] == list(candidate.plugins)
        assert root.parent in stage_roots and root.parent.stat().st_mode & 0o777 == 0o700
        assert (root / CONFIG).read_bytes() == (work.next_provider / CONFIG).read_bytes()
        for relative in module._MARKETPLACE_PATHS:
            assert (root / relative).read_bytes() == (work.next_provider / relative).read_bytes()
        assert not list(view_parent.iterdir())
        plugin = root / candidate.plugins[server]
        assert (plugin / "bin/mir-mcp").read_bytes() == data
        assert (plugin / "bin/native-artifacts.json").is_file()
        for runtime in ("claude", "codex"):
            path = plugin / f".mcp.{runtime}.json"
            assert path.stat().st_mode & 0o777 == 0o600
            launcher = json.loads(path.read_bytes())["mcpServers"][server]
            assert launcher["command"].endswith("/bin/mir-mcp")
        if fault in {"verifier-refusal", "cleanup"}:
            raise HostApprovalRefusal("mismatch", CORE)
        if fault == "replacement":
            parked_contents.update(snapshot(root.parent))
            parked_contents.pop(Path("."))
            root.parent.rename(parked)
            put(root.parent, "keep", "replacement\n")
            raise HostApprovalRefusal("mismatch", CORE)
        if len(verdicts) == 2 and fault == "final-refusal":
            assert changed is not None and changed.read_bytes() == b"fixture probe bytes\n"
            raise HostApprovalRefusal(*pair)
        return VerifiedHostApproval(approval_id=approval_id)

    def probe(argv, *, cwd, env, **kwargs):
        nonlocal changed
        probe_calls.append((argv, cwd, env))
        root = stage_roots[0] / "active"
        trace.append(("probe", root))
        assert [kind for kind, _ in trace if kind in {"bytes", "probe"}] == ["bytes", "probe"]
        assert cwd == root / candidate.plugins[server]
        assert argv == [str(cwd / "bin/mir-mcp"), "--mir-warmup"]
        assert env == {}
        assert kwargs == {
            "stdin": subprocess.DEVNULL,
            "stdout": subprocess.DEVNULL,
            "stderr": subprocess.DEVNULL,
            "timeout": 3,
            "check": False,
        }
        assert (work.capability / ".apply.lock").is_dir()
        assert (cwd / "bin/mir-mcp").read_bytes() == data
        if fault == "final-refusal":
            plugin = pair[1]
            assert (plugin in admission.plan.registration_union) == (plugin == CORE)
            changed = put(root / candidate.plugins[plugin], "probe.txt", "fixture probe bytes\n")
        if fault == "probe-failure":
            raise OSError("fixture probe failed")
        if fault == "probe-timeout":
            raise subprocess.TimeoutExpired(argv, 1)
        return subprocess.CompletedProcess(argv, int(fault == "probe-status"))

    monkeypatch.setattr(module.tempfile, "mkdtemp", bound_temp)
    monkeypatch.setattr(module.tempfile, "_get_default_tempdir", unexpected)
    monkeypatch.setattr(module.tempfile, "gettempdir", unexpected)
    monkeypatch.setattr(type(os.environ), "get", env_get)
    monkeypatch.setattr(native, "host_target", unexpected)
    monkeypatch.setattr(native, "_read", unexpected)
    monkeypatch.setattr(shutil, "copy2", copy_file)
    monkeypatch.setattr(shutil, "copytree", copy_directory)
    monkeypatch.setattr(shutil, "rmtree", cleanup_view)
    monkeypatch.setattr(module, "_atomic_write_bytes", write_bytes)
    monkeypatch.setattr(module, "_validate_plugin", staged_plugin)
    monkeypatch.setattr(module, "_validate_marketplaces", staged_marketplaces)
    monkeypatch.setattr(module, "_rmtree", cleanup)
    monkeypatch.setattr(module, "_directory_identity", injected_identity)
    monkeypatch.setattr(module, "_file_digest", checked_digest)
    monkeypatch.setattr(Path, "lstat", injected_lstat)
    is_file = Path.is_file

    one_shot = {
        "claude-isfile": (claude_market, ""),
        "codex-prefix-read": (
            module._MARKETPLACE_PATHS[1],
            f"fixture failure below {claude_market}",
        ),
    }

    def injected_is_file(path, *args, **kwargs):
        suffix, message = one_shot.get(fault, (None, ""))
        if (
            suffix is not None
            and path.as_posix().endswith(suffix)
            and any(path.is_relative_to(root) for root in stage_roots)
            and path in file_comparisons
        ):
            del one_shot[fault]
            raise OSError(message)
        return is_file(path, *args, **kwargs)

    monkeypatch.setattr(Path, "is_file", injected_is_file)
    monkeypatch.setattr(manager, "_provider_native_records", unexpected)
    client.verify_bytes = verify

    def stage():
        with monkeypatch.context() as patch:
            patch.setattr(Path, "open", guarded_open)
            patch.setattr(type(os.environ), "__getitem__", unexpected)
            patch.setattr(subprocess, "Popen", unexpected)
            enter_stage()

    def enter_stage():
        with manager._converted_stage(
            admission,
            candidate,
            client=client,
            export_tree=work.next_provider,
            stage_parent=stage_parent,
            view_parent=view_parent,
            native_records=records,
            target=target,
            enabled=fault != "disabled",
            reader=read,
            source_commit=REMOTE,
            probe=probe,
        ) as root:
            trace.append(("yield", root))
            assert trace.index(("bytes", root)) < trace.index(("yield", root))
            if fault == "body-error":
                raise body_error

    try:
        if fault == "body-error":
            with pytest.raises(OSError) as caught:
                stage()
            assert caught.value is body_error
        elif pair is None:
            stage()
        else:
            with pytest.raises(CapabilityError) as caught:
                stage()
            assert (caught.value.reason, caught.value.member) == pair
            assert not any(kind == "yield" for kind, _ in trace)
            if fault == "replacement":
                (replacement,) = stage_roots
                assert "cleanup incomplete" in str(caught.value)
                assert str(replacement) in str(caught.value)
                assert set(replacement.iterdir()) == {replacement / "keep"}
                assert (replacement / "keep").read_text() == "replacement\n"
                observed = snapshot(parked)
                observed.pop(Path("."))
                assert observed == parked_contents
                assert ("cleanup", replacement) not in trace
                remove_tree(replacement)
                remove_tree(parked)
            if fault in {"stage-stat", "view-stat"}:
                (remaining,) = allocation_failures
                assert "cleanup incomplete" in str(caught.value)
                assert str(remaining) in str(caught.value)
                assert remaining.is_dir()
                assert not stat_failures
                assert ("cleanup", remaining) not in trace
                assert ("view-cleanup", remaining) not in trace
                remove_tree(remaining)
            if fault == "cleanup":
                assert "cleanup incomplete" in str(caught.value)
                assert str(stage_roots[0]) in str(caught.value)
                assert stage_roots[0].is_dir()
            else:
                assert all(not path.exists() for path in stage_roots)
            if fault == "view-cleanup":
                (remaining,) = view_parent.iterdir()
                assert str(remaining) in str(caught.value)
                remove_tree(remaining)
    finally:
        assert protected() == before
        assert set(work.export_root.iterdir()) == view_entries
        if with_lock is not None:
            assert snapshot(lock) == with_lock
    if fault != "cleanup":
        assert set(work.capability.iterdir()) == cap_entries
        if stage_parent.exists():
            assert set(stage_parent.iterdir()) == parent_entries
    events = [kind for kind, _ in trace]
    if fault in {
        "ok",
        "preexisting-parent",
        "verifier-refusal",
        "cleanup",
        "body-error",
        "replacement",
        "final-refusal",
        "probe-failure",
        "probe-timeout",
        "probe-status",
    }:
        assert events.index("read") < trace.index(("declaration", ".mcp.codex.json"))
        assert trace.index(("declaration", ".mcp.codex.json")) < events.index("plugin")
        assert trace.index(("plugin", server)) < events.index("marketplaces")
        assert events.index("marketplaces") < events.index("bytes")
    else:
        assert "bytes" not in events
    if fault in preflight:
        assert "allocating" not in events
    if fault == "plugin-drift":
        assert ("plugin", PEER) in trace
    if fault in {"invalid-record", "overlap-records"}:
        assert "read" not in events
    if fault in {"disabled", "missing-pin", "linked-parent", "missing-parent"} | preflight:
        assert "read" not in events
    checkpoint_events = [kind for kind in events if kind in {"bytes", "probe", "yield"}]
    if fault in {"ok", "preexisting-parent", "body-error"}:
        assert checkpoint_events == ["bytes", "probe", "bytes", "yield"]
    elif fault == "final-refusal":
        assert checkpoint_events == ["bytes", "probe", "bytes"]
        assert not changed.exists()
    elif fault in {"probe-failure", "probe-timeout", "probe-status"}:
        assert checkpoint_events == ["bytes", "probe"]
    else:
        assert not probe_calls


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


def test_converted_verifies_empty_prior(prior_checkpoint):
    state = prior_checkpoint
    plan = state.verify(state.capture(empty=True))
    assert (plan.approval_id, plan.plugins, plan.registration) == (None, (), ())
    assert state.calls == []


def test_converted_verifies_prior_receipt_with_different_pending_selection(prior_checkpoint):
    state = prior_checkpoint
    prior = state.capture()
    assert json.loads(state.selection.read_bytes())["approval_id"] == state.pending
    plan = state.verify(prior)
    assert state.calls == [
        (
            state.approval_id,
            state.metadata,
            {
                "root": state.manager.active_path,
                "plugin_paths": {CORE: f"plugins/{CORE}", PEER: f"plugins/{PEER}"},
            },
        )
    ]
    assert plan.approval_id == state.approval_id
    assert plan.plugins == ((CORE, prior["materialized_plugins"][CORE]),)
    assert plan.registration == tuple(sorted(prior["runtime_registration"].items()))
    assert plan.cache_evidence is None
    prior["materialized_plugins"].clear()
    prior["runtime_registration"].clear()
    assert plan.plugins and plan.registration
    with pytest.raises(AttributeError):
        plan.approval_id = state.pending


def test_converted_verifies_config_from_capture_without_path_reads(prior_checkpoint, monkeypatch):
    state = prior_checkpoint
    prior = state.capture()
    state.selection.write_text(json.dumps({"approval_id": state.approval_id}))
    config_path = state.manager.active_path / CONFIG
    config_path.write_text("fixture changed after capture")
    path_reads = []
    verify = state.manager._verify_converted_prior
    path_open = Path.open

    def record_open(path, *args, **kwargs):
        if path == config_path:
            path_reads.append(path)
        return path_open(path, *args, **kwargs)

    def record_verifier_reads(*args, **kwargs):
        with monkeypatch.context() as patch:
            patch.setattr(Path, "open", record_open)
            return verify(*args, **kwargs)

    def refuse_tree(approval_id, receipt, tree):
        state.calls.append((approval_id, receipt, tree))
        raise HostApprovalRefusal("mismatch", "fixture-old-tree")

    monkeypatch.setattr(state.manager, "_verify_converted_prior", record_verifier_reads)
    state.client.active = refuse_tree
    with pytest.raises(CapabilityError) as error:
        state.verify(prior)
    assert path_reads == []
    assert (error.value.reason, error.value.member) == ("mismatch", "fixture-old-tree")
    assert state.calls == [
        (
            state.approval_id,
            state.metadata,
            {
                "root": state.manager.active_path,
                "plugin_paths": {CORE: f"plugins/{CORE}", PEER: f"plugins/{PEER}"},
            },
        )
    ]


@pytest.mark.parametrize(
    ("field", "bad", "member", "empty"),
    [
        ("active_exists", None, "prior", True),
        ("receipt", "{}", "active-receipt", False),
        ("active_config", "{}", "active-config", False),
        ("registry", None, "registry", False),
        ("bindings", [], "bindings", True),
        ("project_locks", None, "project-lock", False),
        ("verified_project_paths", MappingProxyType, "project-lock", True),
        ("verified_active_trees", [], "prior", True),
        ("materialized_plugins", None, "materialized-plugins", True),
        ("runtime_registration", [], "runtime-registration", True),
    ],
)
def test_converted_refuses_wrong_prior_capture_types(prior_checkpoint, field, bad, member, empty):
    state = prior_checkpoint
    prior = state.capture(empty=empty)
    prior[field] = MappingProxyType(prior[field]) if bad is MappingProxyType else bad
    with pytest.raises(CapabilityError) as error:
        state.verify(prior)
    assert (error.value.reason, error.value.member) == ("invalid", member)
    assert state.calls == []


@pytest.mark.parametrize("shape", ["none", "list", "extra-key", "extra-string-key"])
def test_converted_refuses_malformed_prior_snapshot(prior_checkpoint, shape):
    state = prior_checkpoint
    prior = state.capture(empty=True)
    if shape == "none":
        prior = None
    elif shape == "list":
        prior = []
    elif shape == "extra-key":
        prior[None] = None
    else:
        prior["unexpected_capture"] = None
    with pytest.raises(CapabilityError) as error:
        state.verify(prior)
    assert (error.value.reason, error.value.member) == ("invalid", "prior")
    assert state.calls == []


def test_converted_refuses_non_integer_lock_schema(prior_checkpoint):
    state = prior_checkpoint
    prior = state.capture()
    key = str(state.work.project)
    lock = json.loads(prior["project_locks"][key])
    assert lock["schema_version"] == 2
    data = json.dumps(lock).encode().replace(b'"schema_version": 2', b'"schema_version": 2.0', 1)
    assert data != json.dumps(lock).encode()
    prior["project_locks"][key] = prior["verified_project_paths"][key] = data
    with pytest.raises(CapabilityError) as error:
        state.verify(prior)
    assert (error.value.reason, error.value.member) == ("invalid", "project-lock")


@pytest.mark.parametrize("field", ["receipt", "active_config", "project_lock"])
@pytest.mark.parametrize("payload", ["nested", "integer"])
def test_converted_refuses_prior_json_decoder_failures(prior_checkpoint, field, payload):
    state = prior_checkpoint
    prior = state.capture()
    if payload == "nested":
        data = b"[" * 10000 + b"]" * 10000
    else:
        data = b"1" * 5000
    if field == "receipt":
        prior[field] = data
        member = "active-receipt"
    elif field == "active_config":
        receipt = json.loads(prior["receipt"])
        receipt["config_sha256"] = hashlib.sha256(data).hexdigest()
        prior["receipt"] = json.dumps(receipt).encode()
        prior[field] = data
        member = "active-config"
    else:
        key = str(state.work.project)
        prior["project_locks"][key] = prior["verified_project_paths"][key] = data
        member = "project-lock"
    with pytest.raises(CapabilityError) as error:
        state.verify(prior)
    assert (error.value.reason, error.value.member) == ("invalid", member)


@pytest.mark.parametrize(
    ("fault", "pair"),
    [
        pytest.param("wrong-prior-id", ("mismatch", "approval-id")),
        pytest.param("wrong-config-digest", ("mismatch", "active-config")),
        pytest.param("wrong-pins", ("mismatch", "materialized-plugins")),
        pytest.param("wrong-union", ("mismatch", "registry")),
        pytest.param("wrong-current-row-pin", ("mismatch", "registry")),
        pytest.param("mixed-shape", ("invalid", "prior")),
        pytest.param("missing-capture", ("missing", "prior")),
        pytest.param("invalid-receipt", ("invalid", "active-receipt")),
        pytest.param("invalid-config", ("invalid", "active-config")),
        pytest.param("orphan-registration", ("invalid", "prior")),
        pytest.param("orphan-project-lock", ("invalid", "project-lock")),
        pytest.param("wrong-registration", ("mismatch", "runtime-registration")),
        pytest.param("wrong-binding", ("invalid", "bindings")),
        pytest.param("missing-project-lock", ("invalid", "project-lock")),
        pytest.param("wrong-receipt-metadata", ("mismatch", "fixture-receipt-metadata")),
        pytest.param("active-refusal", ("missing", "fixture-old-tree")),
        pytest.param("wrong-materialized-root", ("mismatch", "active-receipt")),
        pytest.param("wrong-registry-schema", ("mismatch", "registry")),
        pytest.param("orphan-binding", ("invalid", "prior")),
        pytest.param("wrong-lock-profile", ("invalid", "project-lock")),
        pytest.param("wrong-lock-source-commit", ("invalid", "project-lock")),
        pytest.param("non-string-absent-lock-key", ("invalid", "project-lock")),
        pytest.param("extra-absent-lock", ("invalid", "project-lock")),
        pytest.param("malformed-unregistered-peer-digest", ("invalid", "materialized-plugins")),
        pytest.param("off-commit-row-and-lock", None),
        pytest.param("unattested-lock-bytes", ("invalid", "project-lock")),
        pytest.param("orphan-active-tree", ("invalid", "prior")),
    ],
)
def test_converted_refuses_unverified_prior_state_before_mutation(prior_checkpoint, fault, pair):
    state = prior_checkpoint
    prior = state.capture(empty=fault.startswith("orphan-"))
    key = str(state.work.project)
    receipt = json.loads(prior["receipt"]) if prior["receipt"] else {}
    if fault == "wrong-prior-id":
        receipt["approval_id"] = "c" * 64
    elif fault == "wrong-config-digest":
        receipt["config_sha256"] = "0" * 64
    elif fault == "wrong-pins":
        prior["materialized_plugins"][PEER] = "0" * 64
    elif fault == "wrong-union":
        prior["registry"]["active_plugins"] = {PEER: prior["materialized_plugins"][PEER]}
    elif fault == "wrong-current-row-pin":
        prior["registry"]["consumers"][key]["plugins"] = {CORE: "0" * 64}
    elif fault == "mixed-shape":
        prior["active_exists"] = False
    elif fault == "missing-capture":
        prior.pop("runtime_registration")
    elif fault == "invalid-receipt":
        prior["receipt"] = b"[]"
    elif fault == "invalid-config":
        prior["active_config"] = b"[]"
        receipt["config_sha256"] = hashlib.sha256(prior["active_config"]).hexdigest()
    elif fault == "orphan-registration":
        prior["runtime_registration"]["claude-code"] = ("mir-yoke", "/fixture/active", (CORE,))
    elif fault == "orphan-project-lock":
        prior["project_locks"][key] = prior["verified_project_paths"][key] = b"{}"
    elif fault == "wrong-registration":
        prior["runtime_registration"].pop("claude-code")
    elif fault == "wrong-binding":
        prior["bindings"][key] = "0" * 64
    elif fault == "missing-project-lock":
        prior["project_locks"][key] = prior["verified_project_paths"][key] = None
    elif fault == "wrong-receipt-metadata":
        receipt["source_commit"] = "0" * 40
    elif fault == "wrong-materialized-root":
        receipt["materialized_root"] = "/fixture/other-active"
    elif fault == "wrong-registry-schema":
        prior["registry"]["schema_version"] = 2
    elif fault == "orphan-binding":
        prior["bindings"][key] = "a" * 64
    elif fault in {"wrong-lock-profile", "wrong-lock-source-commit", "off-commit-row-and-lock"}:
        lock = json.loads(prior["project_locks"][key])
        if fault == "wrong-lock-profile":
            lock["profile"] = "infra_runtime"
        else:
            lock["source"]["commit"] = LOCKED
        if fault == "off-commit-row-and-lock":
            prior["registry"]["consumers"][key]["commit"] = LOCKED
        lock_bytes = json.dumps(lock).encode()
        prior["project_locks"][key] = prior["verified_project_paths"][key] = lock_bytes
    elif fault == "non-string-absent-lock-key":
        prior["project_locks"][None] = prior["verified_project_paths"][None] = None
    elif fault == "extra-absent-lock":
        absent = "/fixture/absent"
        prior["project_locks"][absent] = prior["verified_project_paths"][absent] = None
    elif fault == "unattested-lock-bytes":
        prior["verified_project_paths"][key] = prior["project_locks"][key] + b" "
    elif fault == "orphan-active-tree":
        prior["verified_active_trees"] = {"/fixture/active": b"fixture tree\n"}
    elif fault == "malformed-unregistered-peer-digest":
        prior["materialized_plugins"][PEER] = receipt["materialized_plugins"][PEER] = "A" * 64
    elif fault == "active-refusal":

        def refuse(*args):
            raise HostApprovalRefusal(*pair)

        state.client.active = refuse
    if receipt and fault != "invalid-receipt":
        prior["receipt"] = json.dumps(receipt).encode()
    if pair is None:
        assert dict(state.verify(prior).plugins) == receipt["plugins"]
        return
    with pytest.raises(CapabilityError) as error:
        state.verify(prior)
    assert (error.value.reason, error.value.member) == pair
    if fault == "wrong-materialized-root":
        assert state.calls == []


def test_rollback_empty_expected_uses_removal_commands(preview, monkeypatch):
    class TruthyEmptyPlugins(dict):
        # Enter prior-receipt validation while producing an empty expected set.
        def __bool__(self):
            return True

    commands = []

    def run(command, **kwargs):
        commands.append(command)
        return subprocess.CompletedProcess(command, 0)

    manager = preview.manager(
        capability_home=preview.capability,
        command_runner=run,
        which=lambda name: f"/fixture/{name}",
    )
    monkeypatch.setattr(module, "_validate_marketplaces", lambda *_: {})
    monkeypatch.setattr(manager, "_materialized_plugin", lambda *_, **__: "a" * 64)
    monkeypatch.setattr(manager, "_install_and_verify", unexpected)

    receipt = {"schema_version": 1, "plugins": TruthyEmptyPlugins()}
    assert manager._rollback_runtime_registration((CORE,), receipt)
    assert commands == [
        ["/fixture/claude", "plugin", "uninstall", f"{CORE}@mir-yoke", "--scope", "user"],
        ["/fixture/claude", "plugin", "marketplace", "remove", "mir-yoke", "--scope", "user"],
        ["/fixture/codex", "plugin", "remove", f"{CORE}@mir-yoke", "--json"],
        ["/fixture/codex", "plugin", "marketplace", "remove", "mir-yoke", "--json"],
    ]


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


@pytest.fixture
def published_unbound_schema2_prior(converted_guard, monkeypatch, request):
    work, manager, client = converted_guard
    project_ref = getattr(request, "param", "main")
    if project_ref != "main":
        document = json.loads((work.project / CONFIG).read_text())
        document["source"]["ref"] = project_ref
        put(work.project, CONFIG, json.dumps(document))
    writer = work.manager(
        capability_home=work.capability, user_home=work.account, account_home=work.account
    )
    config = writer.config
    profile, pack = config.resolve_profile("code_app")
    hashes = {
        name: writer._materialized_plugin(work.provider / path, name, package_kind="skills")
        for name, path in config.plugins.items()
    }
    marketplaces = module._validate_marketplaces(work.provider, config)
    monkeypatch.setattr(writer, "_install_and_verify", lambda *_: {"status": "restart-required"})
    monkeypatch.setattr(writer, "_regenerate_agent_derivatives", lambda: True)
    writer._apply(
        checkout=work.provider,
        native_artifacts={},
        commit=ACTIVE,
        profile=profile,
        selected_plugins=pack.plugins,
        selected_agents=pack.agents,
        selected_commands=(),
        plugin_hashes=hashes,
        marketplace_hashes=marketplaces,
        agent_hashes={path: module._file_digest(work.provider / path) for path in pack.agents},
        command_hashes={},
    )
    lock = writer.lock_path.read_bytes()
    registry = json.loads(writer.registry_path.read_bytes())
    receipt = writer.active_receipt_path.read_bytes()
    key = str(work.project)
    assert config.source_schema_version < 3
    assert registry["schema_version"] == json.loads(lock)["schema_version"] == 2
    assert json.loads(receipt)["schema_version"] == 2
    assert "binding" not in registry["consumers"][key]
    assert "consumer_binding" not in json.loads(lock)
    assert json.loads(lock)["source"]["ref"] == project_ref
    active_config = module.load_capability_config(
        writer.active_path / CONFIG, skip_inline_acknowledgements=True
    )
    assert active_config.source_ref == "main"

    prior = dict(
        planning_inputs(work),
        host_mode="legacy",
        active_exists=True,
        active_config=(writer.active_path / CONFIG).read_bytes(),
        receipt=receipt,
        registry=registry,
        project_locks={key: lock},
        verified_project_paths={key: lock},
        materialized_plugins=hashes,
        legacy_marketplaces=marketplaces,
        legacy_native={},
        runtime_registration={
            runtime: ("mir-yoke", str(writer.active_path), tuple(sorted(pack.plugins)))
            for runtime in config.required_runtimes
        },
    )
    client.active = unexpected
    for name in ("_converted_stage", "_install_and_verify", "_rollback_runtime_registration"):
        monkeypatch.setattr(manager, name, unexpected)
    for name in ("_atomic_write_json", "_atomic_write_bytes", "warm_artifacts"):
        monkeypatch.setattr(module, name, unexpected)
    monkeypatch.setattr(module.os, "replace", unexpected)

    def verify():
        with manager._converted_apply_guard(), unchanged(work):
            return manager._verify_converted_prior(prior, client=client)

    return prior, verify


@pytest.mark.parametrize("published_unbound_schema2_prior", ["main", "release"], indirect=True)
def test_converted_verifies_published_unbound_schema2_prior(published_unbound_schema2_prior):
    prior, verify = published_unbound_schema2_prior
    plan = verify()
    assert plan.approval_id is None
    assert plan.plugins == tuple(sorted(prior["registry"]["active_plugins"].items()))
    assert plan.registration == tuple(sorted(prior["runtime_registration"].items()))


@pytest.mark.parametrize(("receipt_schema", "registry_schema"), [(1, 1), (2, 3), (2, 2)])
def test_converted_verifies_legacy_prior(
    legacy_prior, prior_checkpoint, receipt_schema, registry_schema
):
    prior = legacy_prior(receipt_schema, registry_schema=registry_schema)
    plan = prior_checkpoint.verify(prior)
    assert plan.approval_id is None
    assert plan.plugins == ((CORE, prior["materialized_plugins"][CORE]),)
    assert plan.registration == tuple(sorted(prior["runtime_registration"].items()))
    assert prior_checkpoint.calls == []


@pytest.mark.parametrize(
    "fault", ["marketplace", "native", "registration", "source-ref", "mcp-launcher"]
)
def test_converted_refuses_captured_legacy_lock(legacy_prior, prior_checkpoint, fault):
    state = prior_checkpoint
    schema = 1 if fault in {"registration", "source-ref"} else 2
    prior = legacy_prior(schema, acks="mcp-only" if schema == 2 else None)
    key = str(state.work.project)
    lock = json.loads(prior["project_locks"][key])
    if fault == "marketplace":
        lock["marketplaces"][module._MARKETPLACE_PATHS[0]]["sha256"] = "a" * 64
    elif fault == "native":
        lock["native_artifacts"] = {"fixture-bin": []}
    elif fault == "registration":
        lock["registration"]["status"] = []
    elif fault == "source-ref":
        lock["source"]["ref"] = ""
    else:
        lock["plugins"][MCP_NAME]["mcp"]["launchers"]["claude"]["command"] = "fixture-launcher"
    contents = json.dumps(lock).encode()
    for field in ("project_locks", "verified_project_paths", "verified_active_trees"):
        prior[field][key] = contents
    with pytest.raises(CapabilityError) as error:
        state.verify(prior)
    assert (error.value.reason, error.value.member) == ("invalid", "project-lock")
    assert state.calls == []


@pytest.mark.parametrize("kind", ["schema3", "legacy1", "legacy2", "transitional"])
def test_converted_accepts_a_project_ref_that_differs_from_the_export(
    legacy_prior, prior_checkpoint, kind
):
    state = prior_checkpoint
    prior = {
        "schema3": state.capture,
        "legacy1": lambda: legacy_prior(1),
        "legacy2": lambda: legacy_prior(2, registry_schema=2),
        "transitional": lambda: legacy_prior(2, registry_schema=3),
    }[kind]()
    key = str(state.work.project)

    def put_lock(**source):
        lock = json.loads(prior["project_locks"][key])
        lock["source"].update(source)
        for field in ("project_locks", "verified_project_paths", "verified_active_trees"):
            if key in prior.get(field, {}):
                prior[field][key] = json.dumps(lock).encode()
        return lock

    assert put_lock()["source"]["ref"] == "main"
    put_lock(ref="release")
    assert state.verify(prior).plugins
    put_lock(url=NEXT_ORIGIN)
    with pytest.raises(CapabilityError) as error:
        state.verify(prior)
    assert error.value.reason == "invalid"


@pytest.mark.parametrize("field", ["legacy_marketplaces", "legacy_native", "local_hook_acks"])
@pytest.mark.parametrize("guarded", [False, True])
def test_converted_refuses_legacy_only_fields_on_schema3(prior_checkpoint, request, field, guarded):
    state = prior_checkpoint
    prior = state.capture()
    prior[field] = {}
    verify = state.verify
    if guarded:
        _, install, verify = request.getfixturevalue("guarded_prior")
        install(prior)
    with pytest.raises(CapabilityError) as error:
        verify(prior)
    assert (error.value.reason, error.value.member) == ("mismatch", "host-mode")
    assert state.calls == []


@pytest.mark.parametrize(
    ("field", "value", "member"),
    [
        ("legacy_marketplaces", [], "legacy-marketplaces"),
        ("legacy_marketplaces", {"fixture": []}, "legacy-marketplaces"),
        ("legacy_native", None, "legacy-native"),
        ("legacy_native", {"fixture-bin": []}, "legacy-native"),
        ("local_hook_acks", [], "legacy-acknowledgements"),
        ("local_hook_acks", {PEER: []}, "legacy-acknowledgements"),
    ],
    ids=["marketplace-map", "marketplace-pin", "native-map", "native-record", "ack-map", "ack-pin"],
)
def test_converted_refuses_malformed_legacy_evidence(
    published_unbound_schema2_prior, field, value, member
):
    prior, verify = published_unbound_schema2_prior
    assert verify().plugins
    prior[field] = value
    with pytest.raises(CapabilityError) as error:
        verify()
    assert (error.value.reason, error.value.member) == ("invalid", member)


def test_converted_refuses_unbound_schema2_lock_with_wrong_package_kind(
    published_unbound_schema2_prior,
):
    prior, verify = published_unbound_schema2_prior
    assert verify().plugins
    (key,) = prior["project_locks"]
    lock = json.loads(prior["project_locks"][key])
    assert lock["plugins"][CORE]["package_kind"] == "skills"
    lock["plugins"][CORE]["package_kind"] = "skills-hooks"
    prior["project_locks"][key] = prior["verified_project_paths"][key] = json.dumps(lock).encode()
    with pytest.raises(CapabilityError) as error:
        verify()
    assert (error.value.reason, error.value.member) == ("invalid", "project-lock")


@pytest.mark.parametrize(
    "source",
    [
        {"url": NEXT_ORIGIN, "ref": "main", "commit": ACTIVE},
        {"url": ORIGIN, "ref": "main", "commit": "c" * 40},
        {"url": ORIGIN, "ref": "", "commit": ACTIVE},
        {"url": ORIGIN, "ref": None, "commit": ACTIVE},
        {"url": ORIGIN, "commit": ACTIVE},
        {"url": ORIGIN, "ref": "main", "commit": ACTIVE, "extra": "x"},
        ["main"],
    ],
    ids=["url", "commit", "empty-ref", "null-ref", "no-ref", "extra-key", "not-a-map"],
)
def test_converted_refuses_unbound_schema2_lock_with_bad_source(
    published_unbound_schema2_prior, source
):
    prior, verify = published_unbound_schema2_prior
    assert verify().plugins
    (key,) = prior["project_locks"]
    lock = json.loads(prior["project_locks"][key])
    assert lock["source"] == {"url": ORIGIN, "ref": "main", "commit": ACTIVE}
    lock["source"] = source
    prior["project_locks"][key] = prior["verified_project_paths"][key] = json.dumps(lock).encode()
    with pytest.raises(CapabilityError) as error:
        verify()
    assert (error.value.reason, error.value.member) == ("invalid", "project-lock")


def test_converted_refuses_null_legacy_native_on_legacy_capture(legacy_prior, prior_checkpoint):
    prior = legacy_prior(2, registry_schema=2)
    assert prior_checkpoint.verify(prior).plugins
    prior["legacy_native"] = None
    with pytest.raises(CapabilityError) as error:
        prior_checkpoint.verify(prior)
    assert (error.value.reason, error.value.member) == ("invalid", "legacy-native")
    assert prior_checkpoint.calls == []


@pytest.mark.parametrize("style", ["mcp-only", "full"])
def test_converted_legacy_plan_uses_only_captured_acknowledgements(
    legacy_prior, prior_checkpoint, style
):
    prior = legacy_prior(acks=style)
    plan = prior_checkpoint.verify(prior)
    receipt = json.loads(prior["receipt"])
    expected = (
        prior["local_hook_acks"] | receipt["mcp_digest_acknowledgements"]
        if style == "mcp-only"
        else receipt["consumer_digest_acknowledgements"]
    )
    assert plan.acknowledgements == tuple(sorted(expected.items()))
    assert prior_checkpoint.calls == []


@pytest.mark.parametrize(
    ("fault", "pair"),
    [
        ("digest", ("mismatch", "active-config")),
        ("plugin-pin", ("mismatch", "materialized-plugins")),
        ("native-pin", ("mismatch", "materialized-plugins")),
        ("marketplace-pin", ("mismatch", "materialized-plugins")),
        ("union", ("mismatch", "registry")),
        ("lock", ("invalid", "project-lock")),
        ("legacy-on-converted", ("mismatch", "host-mode")),
        ("converted-on-legacy", ("mismatch", "host-mode")),
        ("invalid-mode", ("invalid", "host-mode")),
        ("mcp-ack", ("mismatch", "materialized-plugins")),
    ],
)
def test_converted_refuses_legacy_prior_before_mutation(
    legacy_prior, prior_checkpoint, fault, pair
):
    state = prior_checkpoint
    prior = (
        state.capture()
        if fault == "converted-on-legacy"
        else legacy_prior(
            acks="mcp-only" if fault == "mcp-ack" else None,
        )
    )
    receipt = json.loads(prior["receipt"])
    key = str(state.work.project)
    if fault == "digest":
        receipt["config_sha256"] = "a" * 64
    elif fault == "plugin-pin":
        receipt["materialized_plugins"][CORE] = "a" * 64
    elif fault == "native-pin":
        receipt["native_artifacts"] = {
            "fixture-bin": {
                "plugin": CORE,
                "install_path": "bin/fixture",
                "targets": {},
            }
        }
    elif fault == "marketplace-pin":
        prior["legacy_marketplaces"][module._MARKETPLACE_PATHS[0]] = "a" * 64
    elif fault == "union":
        prior["registry"]["active_plugins"][PEER] = prior["materialized_plugins"][PEER]
    elif fault == "lock":
        lock = json.loads(prior["project_locks"][key])
        lock["profile"] = "wrong"
        prior["project_locks"][key] = prior["verified_project_paths"][key] = json.dumps(
            lock
        ).encode()
    elif fault == "legacy-on-converted":
        prior["host_mode"] = "converted"
    elif fault == "converted-on-legacy":
        prior["host_mode"] = "legacy"
    elif fault == "invalid-mode":
        prior["host_mode"] = []
    elif fault == "mcp-ack":
        receipt["mcp_digest_acknowledgements"][MCP_NAME] = "a" * 64
    prior["receipt"] = json.dumps(receipt).encode()
    with pytest.raises(CapabilityError) as error:
        state.verify(prior)
    assert (error.value.reason, error.value.member) == pair
    assert state.calls == []


def test_converted_legacy_prior_config_and_receipt_use_captured_bytes(
    legacy_prior, prior_checkpoint
):
    prior = legacy_prior()
    manager = prior_checkpoint.manager
    (manager.active_path / CONFIG).write_bytes(b"changed after capture")
    manager.active_receipt_path.write_bytes(b"changed after capture")
    assert prior_checkpoint.verify(prior).plugins


def test_converted_legacy_prior_refuses_older_peer_without_evidence(legacy_prior, prior_checkpoint):
    prior = legacy_prior(registry_schema=3)
    current = str(prior_checkpoint.work.project)
    peer = str(prior_checkpoint.work.project.parent / "old-peer")
    rows = prior["registry"]["consumers"]
    binding = "0" * 64
    rows[peer] = {**rows[current], "commit": LOCKED, "binding": binding}
    prior["bindings"][peer] = binding
    lock = json.loads(prior["project_locks"][current])
    lock["source"]["commit"] = LOCKED
    lock["consumer_binding"] = binding
    prior["project_locks"][peer] = prior["verified_project_paths"][peer] = json.dumps(lock).encode()
    with pytest.raises(CapabilityError) as error:
        prior_checkpoint.verify(prior)
    assert (error.value.reason, error.value.member) == ("mismatch", "registry")


def recovery_tree(root):
    return {path: (mode, body) for path, (mode, _, _, _, body) in snapshot(root).items()}


@pytest.fixture
def recovery_files(converted_guard):
    work, manager, _ = converted_guard
    files = {
        "lock": manager.lock_path,
        "registry": manager.registry_path,
        "bindings": manager.consumer_bindings_path,
        "receipt": manager.active_receipt_path,
        "agent": work.project / ".claude/agents/fixture.md",
        "config": work.project / CONFIG,
        "command": work.project / COMMAND,
        "new-command": work.project / ".claude/new/commands/fixture.md",
    }
    for key, path in files.items():
        if key not in {"command", "new-command"}:
            put(path.parent, path.name, f'{{ "prior": "{key}" }}\n')
            path.chmod(0o640)
    files["command"].parent.mkdir()
    return files


def capture_recovery(manager, files):
    managed = tuple(
        files[key].relative_to(manager.project_root).as_posix()
        for key in ("agent", "command", "new-command")
    )
    return manager._capture_converted_state((*managed, CONFIG))


def publish_recovery(manager, work):
    staged = work.root / "candidate"
    put(staged, "fixture", "candidate active")
    candidate = module._directory_identity(staged)
    backup = manager.capability_home / ".active.previous"
    os.replace(manager.active_path, backup)
    os.replace(staged, manager.active_path)
    return candidate


def test_converted_first_upgrade_restores_verified_legacy_mcp_only_receipt(
    legacy_prior, prior_checkpoint, recovery_files, monkeypatch
):
    write_bytes, replace_path = prior_checkpoint.recovery_writers
    prior = legacy_prior(acks="mcp-only")
    work, manager = prior_checkpoint.work, prior_checkpoint.manager
    receipt = manager.active_receipt_path
    receipt.write_bytes(prior["receipt"])
    receipt.chmod(0o640)
    (manager.active_path / CONFIG).write_bytes(prior["active_config"])
    plan = prior_checkpoint.verify(prior)
    assert plan.acknowledgements and plan.approval_id is None
    before = recovery_tree(work.root)
    old_active = module._directory_identity(manager.active_path)
    monkeypatch.setattr(module, "_atomic_write_bytes", write_bytes)
    monkeypatch.setattr(os, "replace", replace_path)
    with manager._converted_apply_guard():
        captured = capture_recovery(manager, recovery_files)
        published = publish_recovery(manager, work)
        module._atomic_write_bytes(receipt, b'{"candidate": true}')
        receipt.chmod(0o644)
        captured.touched.append(receipt)
        captured.moved, captured.published = True, published
        result = manager._restore_converted_state(captured)
    assert result.complete and result.pending == ()
    assert module._directory_identity(manager.active_path) == old_active
    assert recovery_tree(work.root) == before


@pytest.mark.parametrize(
    "fault",
    [
        "backup",
        "publish",
        "lock",
        "registry",
        "bindings",
        "receipt",
        "agent",
        "config",
        "after-config",
    ],
)
def test_converted_selection_change_restores_previous_state(
    commit_checkpoint, recovery_files, monkeypatch, fault
):
    work, manager, _, admission, _, staged, enter = commit_checkpoint
    put(manager.active_path, "fixture", "prior active")
    before = recovery_tree(work.project), recovery_tree(work.capability)
    old_active = module._directory_identity(manager.active_path)
    staged_identity = module._directory_identity(staged)
    backup = manager.capability_home / ".active.previous"
    with manager._converted_apply_guard():
        captured = capture_recovery(manager, recovery_files)
    replace_path = os.replace
    failed = None

    def replace(source, target, **kwargs):
        nonlocal failed
        if failed is None and (
            (fault == "backup" and target == backup)
            or (fault == "publish" and source == staged)
            or target == recovery_files.get(fault)
        ):
            failed = target
            raise OSError("injected replacement failure")
        replace_path(source, target, **kwargs)

    monkeypatch.setattr(os, "replace", replace)
    with (
        competing_root_lock(work.state) as exclusive,
        enter(
            SimpleNamespace(
                commit=lambda **_: VerifiedHostApproval(approval_id=admission.approval_id)
            )
        ),
    ):
        try:
            os.replace(manager.active_path, backup)
            captured.moved = True
            os.replace(staged, manager.active_path)
            captured.published = staged_identity
            for key in (
                "command",
                "lock",
                "registry",
                "bindings",
                "receipt",
                "agent",
                "config",
            ):
                path = recovery_files[key]
                module._atomic_write_bytes(path, b'{"candidate": true}')
                captured.touched.append(path)
            if fault == "after-config":
                failed = recovery_files["config"]
                raise OSError("injected failure after replacements")
        except OSError:
            assert failed is not None
        assert failed is not None
        assert (work.capability / ".apply.lock").is_dir()
        with pytest.raises(BlockingIOError):
            exclusive()
        result = manager._restore_converted_state(captured)
        assert result.complete and result.pending == ()
        with pytest.raises(BlockingIOError):
            exclusive()
    assert not backup.exists()
    assert module._directory_identity(manager.active_path) == old_active
    assert (recovery_tree(work.project), recovery_tree(work.capability)) == before


@pytest.mark.parametrize(
    "fault",
    [
        "project-root",
        "capability-home",
        "parent",
        "created-parent",
        "candidate",
        "backup",
        "restore-rename",
        "restore-write",
    ],
)
def test_converted_restore_names_unrecovered_material(
    converted_guard, recovery_files, monkeypatch, fault
):
    work, manager, _ = converted_guard
    put(manager.active_path, "fixture", "prior active")
    backup = manager.capability_home / ".active.previous"
    agent = recovery_files["agent"]
    command = recovery_files["new-command"]
    before = capture_recovery(manager, recovery_files)
    published = publish_recovery(manager, work)
    module._atomic_write_bytes(agent, b"candidate agent")
    put(command.parent, command.name, "candidate command")
    before.created.update({path: module._directory_identity(path) for path in command.parents[:2]})
    before.touched.extend((agent, command))
    before.moved, before.published = True, published
    replaced = {
        "project-root": work.project,
        "capability-home": work.capability,
        "parent": agent.parent,
        "created-parent": command.parent,
        "candidate": manager.active_path,
        "backup": backup,
    }.get(fault)
    replace_path = os.replace

    def refuse_replace(source, target, **kwargs):
        if (fault == "restore-rename" and source == backup) or (
            fault == "restore-write" and target == agent.name
        ):
            raise OSError("injected recovery failure")
        replace_path(source, target, **kwargs)

    if replaced is not None:
        replaced.rename(work.root / "parked")
        put(replaced, "sentinel", "foreign")
    monkeypatch.setattr(os, "replace", refuse_replace)
    start = recovery_tree(work.root)
    result = manager._restore_converted_state(before)
    assert not result.complete
    created = (command.parent, command.parent.parent)
    assert result.pending == {
        "restore-rename": (backup, agent, command, *created),
        "restore-write": (agent, command, *created),
    }.get(fault, (manager.active_path, backup, agent, command, *created))
    if replaced is not None:
        assert backup in result.pending
        assert recovery_tree(work.root) == start
    if fault == "restore-rename":
        assert backup in result.pending and backup.is_dir()
    if fault == "restore-write":
        assert not backup.exists()
        assert agent.read_bytes() == b"candidate agent"


def test_converted_restore_prewrite_refusal_leaves_tree_untouched(
    converted_guard, recovery_files, monkeypatch
):
    work, manager, _ = converted_guard
    put(manager.active_path, "fixture", "prior active")
    with manager._converted_apply_guard():
        captured = capture_recovery(manager, recovery_files)
        before = snapshot(work.root)
        monkeypatch.setattr(module, "_atomic_write_bytes", unexpected)
        result = manager._restore_converted_state(captured)
        assert result.complete and result.pending == ()
        assert snapshot(work.root) == before


def test_converted_restore_names_created_parents_after_restoring_absence(
    converted_guard, recovery_files
):
    work, manager, _ = converted_guard
    command = recovery_files["new-command"]
    with manager._converted_apply_guard():
        captured = capture_recovery(manager, recovery_files)
        put(command.parent, command.name, "candidate command")
        parents = command.parents[:2]
        captured.created.update({path: module._directory_identity(path) for path in parents})
        captured.touched.append(command)
        result = manager._restore_converted_state(captured)
    assert not result.complete and result.pending == parents
    assert not command.exists()
    assert all(path.is_dir() for path in parents)
    assert recovery_files["command"].parent.is_dir()
    assert work.project.is_dir()


def test_converted_capture_refuses_a_leaf_symlink(converted_guard, recovery_files):
    work, manager, _ = converted_guard
    agent = recovery_files["agent"]
    agent.unlink()
    agent.symlink_to(recovery_files["config"])
    with manager._converted_apply_guard(), pytest.raises(OSError) as error:
        capture_recovery(manager, recovery_files)
    assert error.value.errno == errno.ELOOP


@pytest.mark.parametrize(
    ("first", "second"),
    [
        ("config/fixture.json", "CONFIG/Fixture.json"),
        ("fixture/caf\u00e9.json", "fixture/cafe\u0301.json"),
        ("fixture/original.json", "fixture/hard-link.json"),
    ],
    ids=["case", "unicode", "inode"],
)
def test_converted_capture_refuses_aliases(converted_guard, first, second):
    work, manager, _ = converted_guard
    if second.endswith("hard-link.json"):
        original = put(work.project, first, "fixture")
        os.link(original, work.project / second)
    before = recovery_tree(work.root)
    with pytest.raises(CapabilityError, match="aliased recovery path") as error:
        manager._capture_converted_state([first, second])
    assert (error.value.reason, error.value.member) == ("invalid", "recovery-path")
    assert recovery_tree(work.root) == before


def test_converted_capture_fails_on_a_read_error_after_open(
    converted_guard, recovery_files, monkeypatch
):
    work, manager, _ = converted_guard
    fdopen = os.fdopen

    class Vanishing:
        def __init__(self, stream):
            self.stream = stream

        def __enter__(self):
            return self

        def __exit__(self, *exc):
            self.stream.close()

        def fileno(self):
            return self.stream.fileno()

        def read(self):
            raise FileNotFoundError("injected read failure")

    with manager._converted_apply_guard(), monkeypatch.context() as patch:
        patch.setattr(
            os, "fdopen", lambda fd, *args, **kwargs: Vanishing(fdopen(fd, *args, **kwargs))
        )
        with pytest.raises(FileNotFoundError):
            capture_recovery(manager, recovery_files)


def test_converted_restore_keeps_a_path_pending_when_its_mode_is_not_applied(
    converted_guard, recovery_files, monkeypatch
):
    work, manager, _ = converted_guard
    agent = recovery_files["agent"]
    with manager._converted_apply_guard():
        captured = capture_recovery(manager, recovery_files)
        assert captured.files[agent][1] == 0o640
        module._atomic_write_bytes(agent, b"candidate agent")
        captured.touched.append(agent)
        with monkeypatch.context() as patch:
            patch.setattr(os, "fchmod", lambda *_: None)
            result = manager._restore_converted_state(captured)
    assert not result.complete and result.pending == (agent,)
    assert agent.read_bytes() == b"candidate agent"


def test_converted_restore_removes_empty_created_parents_deepest_first(
    converted_guard, recovery_files
):
    _, manager, _ = converted_guard
    command = recovery_files["new-command"]
    with manager._converted_apply_guard():
        captured = capture_recovery(manager, recovery_files)
        put(command.parent, command.name, "candidate command")
        parents = command.parents[:2]
        captured.created.update({path: module._directory_identity(path) for path in parents})
        captured.touched.append(command)
        result = manager._restore_converted_state(captured, remove_created=True)
    assert result.complete and result.pending == ()
    assert all(not path.exists() for path in parents)


def test_converted_restore_default_preserves_exception_boundary(
    converted_guard, recovery_files, monkeypatch
):
    _, manager, _ = converted_guard
    agent = recovery_files["agent"]

    def write_error(*_args, **_kwargs):
        raise subprocess.SubprocessError("fixture write failure")

    with manager._converted_apply_guard():
        captured = capture_recovery(manager, recovery_files)
        agent.write_bytes(b"candidate")
        captured.touched.append(agent)
        monkeypatch.setattr(os, "replace", write_error)
        with pytest.raises(subprocess.SubprocessError, match="fixture write failure"):
            manager._restore_converted_state(captured)


@pytest.mark.parametrize("condition", ["pre-existing", "non-empty", "foreign"])
def test_converted_restore_preserves_pending_directory(converted_guard, recovery_files, condition):
    work, manager, _ = converted_guard
    parent = recovery_files["new-command"].parent
    sibling = parent.with_name("fixture-sibling")
    parent.parent.mkdir()
    if condition == "pre-existing":
        parent.mkdir()
    with manager._converted_apply_guard():
        captured = manager._capture_converted_state(
            [(path / "fixture").relative_to(work.project).as_posix() for path in (parent, sibling)]
        )
        parent.mkdir(exist_ok=True)
        captured.created[parent] = module._directory_identity(parent)
        if condition == "foreign":
            parent.rename(work.root / "parked-parent")
            parent.mkdir()
        elif condition == "non-empty":
            put(parent, "fixture", "preserve me")
            sibling.mkdir()
            captured.created[sibling] = module._directory_identity(sibling)
        before = recovery_tree(parent)
        result = manager._restore_converted_state(captured, remove_created=True)
    assert not result.complete and result.pending == (parent,)
    assert parent.is_dir() and recovery_tree(parent) == before
    assert not sibling.exists()


def test_converted_restore_rechecks_created_directory_before_removal(
    converted_guard, recovery_files, monkeypatch
):
    work, manager, _ = converted_guard
    parent = recovery_files["new-command"].parent
    agent = recovery_files["agent"]
    parent.parent.mkdir()
    replace = os.replace

    def replace_parent_after_write(source, target, **kwargs):
        replace(source, target, **kwargs)
        parent.rename(work.root / "parked-parent")
        parent.mkdir()

    with manager._converted_apply_guard():
        captured = capture_recovery(manager, recovery_files)
        parent.mkdir()
        captured.created[parent] = module._directory_identity(parent)
        agent.write_text("candidate agent")
        captured.touched.append(agent)
        monkeypatch.setattr(os, "replace", replace_parent_after_write)
        result = manager._restore_converted_state(captured, remove_created=True)
    assert not result.complete and result.pending == (parent,)
    assert parent.is_dir()


@pytest.mark.parametrize("foreign", [False, True], ids=["owned", "foreign"])
def test_converted_commit_disposes_only_owned_backup(converted_guard, recovery_files, foreign):
    work, manager, _ = converted_guard
    put(manager.active_path, "fixture", "prior active")
    backup = manager.capability_home / ".active.previous"
    with manager._converted_apply_guard():
        captured = capture_recovery(manager, recovery_files)
        publish_recovery(manager, work)
        if foreign:
            backup.rename(work.root / "parked-backup")
            put(backup, "fixture", "foreign backup")
        result = manager._dispose_converted_backup(captured)
    assert (manager.active_path / "fixture").read_text() == "candidate active"
    if foreign:
        assert not result.complete and result.pending == (backup,)
        assert (backup / "fixture").read_text() == "foreign backup"
    else:
        assert result.complete and result.pending == ()
        assert not backup.exists()


@pytest.mark.parametrize("shape", ["directory", "file", "symlink", "dangling"])
def test_converted_publication_refuses_preexisting_backup_before_rename(converted_guard, shape):
    work, manager, _ = converted_guard
    put(manager.active_path, "fixture", "prior active")
    backup = manager.capability_home / ".active.previous"
    if shape == "directory":
        put(backup, "fixture", "prior backup")
    elif shape == "file":
        backup.write_text("prior backup")
    else:
        target = manager.active_path if shape == "symlink" else work.root / "missing-backup"
        backup.symlink_to(target, target_is_directory=True)
    with manager._converted_apply_guard():
        before = recovery_tree(work.root)
        with pytest.raises(CapabilityError, match=r"\.active\.previous"):
            manager._assert_converted_backup_absent()
            publish_recovery(manager, work)
        assert recovery_tree(work.root) == before


@pytest.mark.parametrize(
    "change",
    [
        "equal",
        "byte",
        "mode",
        "added",
        "removed",
        "failed",
        "raised",
        "not-attempted",
        "symlink",
        "symlink-text",
        "managed-change",
        "failed-with-new-output",
        "failed-with-link-output",
        "scan-error",
        "discovery-error",
        "runner-error",
    ],
)
def test_converted_restore_verifies_derivative_manifest(
    converted_guard, recovery_files, monkeypatch, change
):
    work, manager, _ = converted_guard
    script = put(work.project, "scripts/generate_codex_derivatives.py", "fixture only")
    put(work.project, "src/fixture/CLAUDE.md", "fixture source")
    nested = put(work.project, "src/fixture/AGENTS.md", "fixture derivative")
    static = put(work.project, ".codex/agents/sub/fixture.toml", "prior bytes")
    static.chmod(0o640)
    tree = static.parent.parent
    outside = put(work.root, "outside/fixture", "outside bytes")
    link = tree / "fixture-link"
    if change in {"symlink", "symlink-text"}:
        link.symlink_to(outside.parent, target_is_directory=True)
    agent = recovery_files["agent"]
    original = agent.read_bytes()
    discovered = work.project / "src/new-fixture/AGENTS.md"
    calls = []

    def scan_error(**_):
        raise RuntimeError("fixture scan failure")

    def regenerate(argv, *, cwd, **_):
        assert argv == [sys.executable, str(script)] and cwd == work.project
        assert agent.read_bytes() == original
        calls.append(argv)
        static.write_text("prior byte!" if change == "byte" else "prior bytes")
        static.chmod(0o600 if change == "mode" else 0o640)
        if change == "added":
            put(tree, "added", "unexpected derivative")
        elif change == "removed":
            static.unlink()
        elif change == "symlink":
            outside.write_text("changed outside the derivative tree")
        elif change == "symlink-text":
            equal_file = put(work.root, "other/fixture", outside.read_text())
            link.unlink()
            link.symlink_to(equal_file.parent, target_is_directory=True)
        elif change == "managed-change":
            agent.write_bytes(b"generator changed the restored agent")
        elif change == "raised":
            raise subprocess.SubprocessError("fixture regeneration failure")
        elif change == "runner-error":
            raise RuntimeError("fixture runner failure")
        elif change in {"failed-with-new-output", "scan-error", "discovery-error"}:
            put(discovered.parent, "CLAUDE.md", "new fixture source")
            put(discovered.parent, discovered.name, "new fixture output")
            if change in {"scan-error", "discovery-error"}:
                monkeypatch.setattr(manager, "_converted_derivative_manifest", scan_error)
            if change == "discovery-error":
                monkeypatch.setattr(manager, "_assert_derivative_paths_safe", scan_error)
        elif change == "failed-with-link-output":
            put(discovered.parent, "CLAUDE.md", "new fixture source")
            discovered.symlink_to(outside)
        return subprocess.CompletedProcess(
            argv, int(change in {"failed", "failed-with-new-output", "failed-with-link-output"})
        )

    monkeypatch.setattr(manager, "command_runner", regenerate)
    with manager._converted_apply_guard():
        captured = manager._capture_converted_state(
            [agent.relative_to(work.project).as_posix()], derivatives=True
        )
        assert nested in captured.derivatives
        if change == "symlink":
            assert captured.derivatives[tree][Path(link.name)][1] == str(outside.parent)
        agent.write_text("candidate agent")
        captured.touched.append(agent)
        static.write_text("candidate derivative")
        captured.derivatives_attempted = change != "not-attempted"
        result = manager._restore_converted_state(captured)
    assert len(calls) == int(change != "not-attempted")
    if change in {"failed", "raised", "runner-error"}:
        assert not result.complete and set(result.pending) == captured.derivatives.keys()
    elif change in {"failed-with-new-output", "failed-with-link-output", "scan-error"}:
        assert not result.complete and set(result.pending) == captured.derivatives.keys() | {
            discovered
        }
    elif change == "discovery-error":
        assert not result.complete and set(result.pending) == captured.derivatives.keys() | {
            work.project
        }
    elif change in {"byte", "mode", "added", "removed", "symlink-text"}:
        assert not result.complete and result.pending == (tree,)
    elif change == "managed-change":
        assert not result.complete and result.pending == (agent,)
    else:
        assert result.complete and result.pending == ()


@pytest.mark.parametrize("change", ["ancestor-link", "empty-derivative-parent"])
def test_converted_restore_rechecks_before_directory_cleanup(converted_guard, monkeypatch, change):
    work, manager, _ = converted_guard
    put(work.project, "scripts/generate_codex_derivatives.py", "fixture only")
    root = work.project / (".claude/commands" if change == "ancestor-link" else ".codex/agents")
    root.mkdir(parents=True)
    parent = root / "new-fixture"
    target = parent / "fixture.md"
    parked = work.root / "parked-fixture"

    def regenerate(argv, **_):
        assert not target.exists() and parent.is_dir()
        if change == "ancestor-link":
            root.rename(parked)
            root.symlink_to(parked, target_is_directory=True)
        return subprocess.CompletedProcess(argv, 0)

    monkeypatch.setattr(manager, "command_runner", regenerate)
    with manager._converted_apply_guard():
        captured = manager._capture_converted_state(
            [target.relative_to(work.project).as_posix()], derivatives=True
        )
        put(parent, target.name, "candidate")
        captured.created[parent] = module._directory_identity(parent)
        captured.touched.append(target)
        captured.derivatives_attempted = True
        result = manager._restore_converted_state(captured, remove_created=True)
    if change == "ancestor-link":
        assert not result.complete and {parent, root} <= set(result.pending)
        assert (parked / parent.name).is_dir()
    else:
        assert result.complete and result.pending == ()
        assert not parent.exists()


@pytest.mark.parametrize("change", ["active", "backup", "recheck-error"])
def test_converted_restore_rechecks_active_rollback_after_generator(
    converted_guard, recovery_files, monkeypatch, change
):
    work, manager, _ = converted_guard
    put(work.project, "scripts/generate_codex_derivatives.py", "fixture only")
    put(manager.active_path, "fixture", "prior active")
    backup = manager.capability_home / ".active.previous"
    agent = recovery_files["agent"]

    def regenerate(argv, **_):
        if change == "active":
            manager.active_path.rename(work.root / "parked-active")
            put(manager.active_path, "fixture", "prior active")
        elif change == "backup":
            backup.mkdir()
        else:
            monkeypatch.setattr(module, "_recovery_file", fail_recheck)
        return subprocess.CompletedProcess(argv, 0)

    def fail_recheck(*_args, **_kwargs):
        raise MemoryError("fixture recheck failure")

    monkeypatch.setattr(manager, "command_runner", regenerate)
    with manager._converted_apply_guard():
        captured = manager._capture_converted_state(
            [agent.relative_to(work.project).as_posix()], derivatives=True
        )
        published = publish_recovery(manager, work)
        module._atomic_write_bytes(agent, b"candidate agent")
        captured.touched.append(agent)
        captured.moved, captured.published = True, published
        captured.derivatives_attempted = True
        result = manager._restore_converted_state(captured)
    expected = {"active": manager.active_path, "backup": backup, "recheck-error": agent}[change]
    assert not result.complete and expected in result.pending


def test_converted_recovery_reread_is_bounded(tmp_path):
    path = put(tmp_path, "fixture", "x" * 64)
    body, _ = module._recovery_file(path, limit=3)
    assert body == b"xxxx"


@pytest.fixture
def runtime_recovery(converted_guard, monkeypatch):
    work, manager, client = converted_guard
    claude, codex = module._RUNTIMES
    homes = {claude: work.account / ".claude", codex: work.account / ".codex"}
    executables = {claude: work.control / "fixture-c", codex: work.control / "fixture-x"}
    for executable in executables.values():
        executable.write_text("fixture executable")
    (work.capability / "stage").mkdir()
    for home in homes.values():
        home.mkdir()
    manager = work.manager(client)
    for name in ("which", "command_runner", "_regenerate_agent_derivatives"):
        monkeypatch.setattr(manager, name, unexpected)
    monkeypatch.setattr(module, "warm_artifacts", unexpected)
    environment = {"LC_ALL": "C"}
    bound = {
        **environment,
        "HOME": str(work.account),
        "CLAUDE_CONFIG_DIR": str(homes[claude]),
        "CODEX_HOME": str(homes[codex]),
    }
    trace, checks = [], []
    foreign = "fixture-unrelated"
    enabled = {runtime: {CORE, PEER, foreign} for runtime in homes}
    markets = dict.fromkeys(homes, str(work.outside))
    version = "1.0.0"
    packages = (CORE, PEER)
    digest = module._tree_digest(work.provider / f"plugins/{CORE}")
    approval_id = "d" * 64

    def cache(runtime, name):
        prefix = homes[runtime] / "plugins/cache"
        if runtime == codex:
            prefix /= "mir-yoke"
        return prefix / name / version

    def restore(*, empty=False, legacy=False, prior_runtime=None, fault=None):
        names = () if empty else (PEER if legacy else CORE,)
        if not empty:
            shutil.copytree(work.provider, manager.active_path)
        if legacy:
            candidate = json.loads((work.project / CONFIG).read_bytes())
            del candidate["plugins"][PEER]
            manager.config = load_capability_config(put(work.project, CONFIG, candidate))
            monkeypatch.setattr(client, "verify_bytes", unexpected, raising=False)
            monkeypatch.setattr(
                manager,
                "_pending_native_artifacts",
                {"fixture-native": {"plugin": CORE}},
                raising=False,
            )
        plan = module._ConvertedRollbackPlan(
            None if legacy or empty else approval_id,
            tuple((name, module._tree_digest(work.provider / f"plugins/{name}")) for name in names),
            tuple(
                (runtime, ("mir-yoke", str(manager.active_path), names))
                for runtime in ((prior_runtime,) if prior_runtime else homes)
                if names
            ),
        )

        def run(argv, *, cwd, env):
            trace.append((argv, cwd, env))
            assert cwd == work.control and env == bound
            runtime = next(key for key, path in executables.items() if str(path) == argv[0])
            assert argv[1] == "plugin"
            action = argv[2]
            if action == "marketplace":
                verb = argv[3]
                if verb == "remove":
                    assert argv[4] == "mir-yoke"
                    failed = {
                        "marketplace-still-listed": claude,
                        "codex-marketplace-still-listed": codex,
                    }.get(fault)
                    if runtime == failed:
                        return subprocess.CompletedProcess(argv, 1, "", "fixture failure")
                    if markets.pop(runtime, None) is None:
                        return subprocess.CompletedProcess(argv, 1, "", "fixture absent")
                    enabled[runtime].intersection_update({foreign})
                elif verb == "add":
                    markets[runtime] = argv[4]
                else:
                    assert verb == "list" and argv[4:] == ["--json"]
                    payload = fixture_marketplace_listing(
                        runtime, markets.get(runtime), foreign_source=str(work.outside)
                    )
                    if fault == "marketplace-list-shape" and runtime == codex:
                        payload = []
                    if fault == "marketplace-list-row" and runtime == claude:
                        payload = [{"name": 7, "source": "github", "repo": "fixture/unnamed"}]
                    if fault == "marketplace-other-source":
                        other = {
                            "name": "fixture-remote",
                            "source": "github",
                            "repo": "fixture/remote",
                        }
                        if runtime == codex:
                            other = {
                                "name": "fixture-remote",
                                "marketplaceSource": {"sourceType": "git"},
                            }
                            payload["marketplaces"].append(other)
                        else:
                            payload.append(other)
                    return subprocess.CompletedProcess(argv, 0, json.dumps(payload), "")
            elif action in ("uninstall", "remove"):
                if fault == "oserror" and runtime == claude:
                    raise OSError("fixture failure")
                name = argv[3].removesuffix("@mir-yoke")
                existed = name in enabled[runtime]
                enabled[runtime].discard(name)
                if runtime == codex and cache(runtime, name).is_dir():
                    shutil.rmtree(cache(runtime, name))
                return subprocess.CompletedProcess(argv, int(runtime == claude and not existed))
            elif action in ("install", "add"):
                failed_runtime = {"command": claude, "codex-command": codex}.get(fault)
                name = argv[3].removesuffix("@mir-yoke")
                enabled[runtime].add(name)
                shutil.copytree(
                    Path(markets[runtime]) / "plugins" / name,
                    cache(runtime, name),
                    dirs_exist_ok=True,
                )
                if runtime == failed_runtime:
                    return subprocess.CompletedProcess(argv, 1, "", "fixture failure")
                if runtime == claude and fault in {"cache", "legacy-cache"}:
                    put(cache(runtime, name), "fixture.txt", "changed")
            else:
                assert action == "list" and argv[3:] == ["--json"]
                # Existing registration faults target the final read, after the removal checks.
                after_removal = trace[-2][0][2] in {"uninstall", "remove"}
                list_fault = None if after_removal else fault
                if list_fault == "list-json" and runtime == claude:
                    return subprocess.CompletedProcess(argv, 0, "{", "")
                if list_fault == "list-shape" and runtime == claude:
                    return subprocess.CompletedProcess(argv, 0, "{}", "")
                actual = enabled[runtime].copy()
                if runtime == claude and list_fault == "extra":
                    actual.add("fixture-extra")
                if runtime == claude:
                    rows = [
                        {
                            "id": f"{name}@{'other' if name == foreign else 'mir-yoke'}",
                            "version": version,
                            "enabled": True,
                            "scope": "project" if list_fault == "scope" else "user",
                            "installPath": str(cache(runtime, name)),
                        }
                        for name in sorted(actual)
                    ]
                    if list_fault == "disabled-candidate":
                        rows.append({"id": f"{PEER}@mir-yoke", "enabled": False, "scope": "user"})
                    if list_fault == "no-identity":
                        rows.append({"enabled": True, "scope": "user"})
                    if list_fault == "name-id-conflict":
                        rows.append(
                            {
                                "name": "fixture-alias",
                                "id": f"{PEER}@mir-yoke",
                                "enabled": False,
                            }
                        )
                    if list_fault == "qualified-plugin-id":
                        rows.append(
                            {
                                "id": "fixture-extra",
                                "pluginId": "fixture-extra@mir-yoke",
                                "enabled": False,
                            }
                        )
                    if list_fault == "marketplace-conflict":
                        rows.append({"id": f"{foreign}@other", "marketplaceName": "mir-yoke"})
                    entries = fixture_plugin_listing(runtime, rows, source=markets.get(runtime))
                    if list_fault == "second-list-no-identity":
                        entries = {"installed": [], "plugins": [{"enabled": True}]}
                    if list_fault == "second-list-candidate":
                        entries = {
                            "installed": [],
                            "plugins": [{"id": f"{PEER}@mir-yoke", "enabled": False}],
                        }
                else:
                    source = str(work.outside) if list_fault == "source" else markets.get(runtime)
                    config = (
                        f'[marketplaces.mir-yoke]\nsource_type = "local"\n'
                        f"source = {json.dumps(source)}\n"
                        if source
                        else ""
                    )
                    config += "".join(
                        f'[plugins."{name}@{"other" if name == foreign else "mir-yoke"}"]\n'
                        "enabled = true\n"
                        for name in sorted(actual)
                    )
                    if list_fault == "codex-extra-enabled":
                        config += '\n[plugins."fixture-extra@mir-yoke"]\nenabled = true\n'
                    rows = [
                        {
                            "name": name,
                            "marketplaceName": "other" if name == foreign else "mir-yoke",
                            "version": version,
                            "enabled": True,
                        }
                        for name in sorted(actual)
                    ]
                    entries = fixture_plugin_listing(
                        runtime, rows, source=source or str(work.outside)
                    )
                    if list_fault in {"codex-survivor-enabled", "codex-survivor-disabled"}:
                        is_enabled = list_fault == "codex-survivor-enabled"
                        config += (
                            '\n[plugins."fixture-extra@mir-yoke"]\n'
                            f"enabled = {json.dumps(is_enabled)}\n"
                        )
                        entries["installed"].append(
                            {"name": "fixture-extra", "version": version, "enabled": is_enabled}
                        )
                    put(homes[codex], "config.toml", config)
                return subprocess.CompletedProcess(argv, 0, json.dumps(entries), "")
            return subprocess.CompletedProcess(argv, 0, "", "")

        def verify(identifier, kind, tree):
            checks.append((identifier, kind, tree))
            assert identifier == approval_id and kind == "cache"
            if module._tree_digest(tree["root"]) != digest:
                raise HostApprovalRefusal("mismatch", CORE)
            return VerifiedHostApproval(approval_id=identifier)

        if not legacy:
            monkeypatch.setattr(client, "verify_bytes", verify, raising=False)
        inputs = fixture_operation_inputs(
            work,
            manager,
            homes={**homes, codex: work.outside} if fault == "home" else homes,
            executables={**executables, codex: Path("fixture-x")}
            if fault == "cli"
            else executables,
            environment=environment,
            runner=run,
        )
        return manager._restore_converted_runtime_registration(
            plan, (CORE,) if legacy else packages, client=client, inputs=inputs
        )

    return SimpleNamespace(**locals())


def test_converted_runtime_restores_approved_prior(runtime_recovery):
    state = runtime_recovery
    assert state.restore() == module._ConvertedRecovery(True, ())
    active = str(state.manager.active_path)
    assert [argv for argv, _, _ in state.trace] == [
        [
            str(state.executables[state.claude]),
            "plugin",
            "marketplace",
            "add",
            active,
            "--scope",
            "user",
        ],
        [
            str(state.executables[state.claude]),
            "plugin",
            "uninstall",
            f"{PEER}@mir-yoke",
            "--scope",
            "user",
        ],
        [str(state.executables[state.claude]), "plugin", "list", "--json"],
        [
            str(state.executables[state.claude]),
            "plugin",
            "uninstall",
            f"{CORE}@mir-yoke",
            "--scope",
            "user",
        ],
        [str(state.executables[state.claude]), "plugin", "list", "--json"],
        [
            str(state.executables[state.claude]),
            "plugin",
            "install",
            f"{CORE}@mir-yoke",
            "--scope",
            "user",
        ],
        [str(state.executables[state.claude]), "plugin", "list", "--json"],
        [str(state.executables[state.codex]), "plugin", "marketplace", "add", active, "--json"],
        [str(state.executables[state.codex]), "plugin", "remove", f"{PEER}@mir-yoke", "--json"],
        [str(state.executables[state.codex]), "plugin", "list", "--json"],
        [str(state.executables[state.codex]), "plugin", "remove", f"{CORE}@mir-yoke", "--json"],
        [str(state.executables[state.codex]), "plugin", "list", "--json"],
        [str(state.executables[state.codex]), "plugin", "add", f"{CORE}@mir-yoke", "--json"],
        [str(state.executables[state.codex]), "plugin", "list", "--json"],
    ]
    assert state.enabled == dict.fromkeys(state.homes, {CORE, state.foreign})
    assert state.markets == dict.fromkeys(state.homes, active)
    assert state.checks == [
        (
            state.approval_id,
            "cache",
            {"root": state.cache(runtime, CORE), "plugin_paths": {CORE: ""}},
        )
        for runtime in state.homes
    ]


def test_converted_runtime_restores_legacy_prior(runtime_recovery):
    state = runtime_recovery
    assert state.restore(legacy=True) == module._ConvertedRecovery(True, ())
    assert state.enabled == dict.fromkeys(state.homes, {PEER, state.foreign})
    assert not state.checks


def test_converted_runtime_restores_empty_prior(runtime_recovery):
    state = runtime_recovery
    extra = "fixture-extra"
    for runtime, enabled in state.enabled.items():
        enabled.add(extra)
        for name in (CORE, extra):
            put(state.cache(runtime, name), "fixture.txt", "cached")
    assert state.restore(empty=True) == module._ConvertedRecovery(True, ())
    groups = (
        (state.claude, "uninstall", ["--scope", "user"]),
        (state.codex, "remove", ["--json"]),
    )
    assert [argv for argv, _, _ in state.trace] == [
        [str(state.executables[runtime]), *args]
        for runtime, verb, options in groups
        for args in (
            ["plugin", verb, f"{PEER}@mir-yoke", *options],
            ["plugin", "list", "--json"],
            ["plugin", verb, f"{CORE}@mir-yoke", *options],
            ["plugin", "list", "--json"],
            ["plugin", "marketplace", "remove", "mir-yoke", *options],
            ["plugin", "marketplace", "list", "--json"],
            ["plugin", "list", "--json"],
        )
    ]
    assert not state.markets and not state.checks
    assert state.enabled == dict.fromkeys(state.homes, {state.foreign})
    config = (state.homes[state.codex] / "config.toml").read_text()
    assert config == f'[plugins."{state.foreign}@other"]\nenabled = true\n'
    assert state.cache(state.claude, CORE).is_dir()
    assert not state.cache(state.codex, CORE).exists()
    assert all(state.cache(runtime, extra).is_dir() for runtime in state.homes)


def test_converted_runtime_restores_nonempty_prior_after_absent_removals(runtime_recovery):
    state = runtime_recovery
    for enabled in state.enabled.values():
        enabled.difference_update({CORE, PEER})
    assert state.restore() == module._ConvertedRecovery(True, ())
    assert state.enabled == dict.fromkeys(state.homes, {CORE, state.foreign})


def test_converted_runtime_restores_after_absent_marketplace_removals(runtime_recovery):
    state = runtime_recovery
    state.markets.clear()
    for enabled in state.enabled.values():
        enabled.intersection_update({state.foreign})
    assert state.restore(empty=True) == module._ConvertedRecovery(True, ())
    assert state.enabled == dict.fromkeys(state.homes, {state.foreign})


def test_converted_runtime_accepts_other_marketplace_source_kinds(runtime_recovery):
    result = runtime_recovery.restore(empty=True, fault="marketplace-other-source")
    assert result == module._ConvertedRecovery(True, ())


@pytest.mark.parametrize(
    ("fault", "runtime_index"),
    [
        ("marketplace-still-listed", 0),
        ("codex-marketplace-still-listed", 1),
        ("marketplace-list-shape", 1),
        ("marketplace-list-row", 0),
    ],
)
def test_converted_runtime_requires_marketplace_absence(runtime_recovery, fault, runtime_index):
    state = runtime_recovery
    result = state.restore(empty=True, fault=fault)
    assert result == module._ConvertedRecovery(False, (Path(module._RUNTIMES[runtime_index]),))


@pytest.mark.parametrize(
    ("fault", "runtime_index"), [("command", 0), ("codex-command", 1), ("oserror", 0)]
)
def test_converted_runtime_continues_after_other_runtime_fails(
    runtime_recovery, fault, runtime_index
):
    state = runtime_recovery
    failed, healthy = module._RUNTIMES[runtime_index], module._RUNTIMES[1 - runtime_index]
    result = state.restore(fault=fault)
    assert result == module._ConvertedRecovery(False, (Path(failed),))
    failed_commands = [
        argv for argv, _, _ in state.trace if argv[0] == str(state.executables[failed])
    ]
    assert (
        failed_commands[-1][2]
        == {"command": "install", "codex-command": "add", "oserror": "uninstall"}[fault]
    )
    assert state.enabled[healthy] == {CORE, state.foreign}
    assert [tree["root"] for _, _, tree in state.checks] == [state.cache(healthy, CORE)]


@pytest.mark.parametrize(
    ("fault", "runtime_index"),
    [
        ("extra", 0),
        ("scope", 0),
        ("source", 1),
        ("list-json", 0),
        ("list-shape", 0),
        ("cache", 0),
        ("disabled-candidate", 0),
        ("codex-extra-enabled", 1),
    ],
)
def test_converted_runtime_reports_unverified_registration(runtime_recovery, fault, runtime_index):
    result = runtime_recovery.restore(fault=fault)
    assert result == module._ConvertedRecovery(False, (Path(module._RUNTIMES[runtime_index]),))


def test_converted_runtime_reports_extra_registration_without_runtime_prior(runtime_recovery):
    state = runtime_recovery
    result = state.restore(prior_runtime=state.codex, fault="extra")
    assert result == module._ConvertedRecovery(False, (Path(state.claude),))


def test_converted_runtime_reports_unidentified_registration_with_empty_prior(runtime_recovery):
    state = runtime_recovery
    result = state.restore(empty=True, fault="no-identity")
    assert result == module._ConvertedRecovery(False, (Path(state.claude),))


@pytest.mark.parametrize(
    "fault",
    [
        "second-list-no-identity",
        "second-list-candidate",
        "name-id-conflict",
        "marketplace-conflict",
    ],
)
def test_converted_runtime_reports_ambiguous_registration(runtime_recovery, fault):
    state = runtime_recovery
    result = state.restore(empty=True, fault=fault)
    assert result == module._ConvertedRecovery(False, (Path(state.claude),))


def test_converted_runtime_reports_qualified_plugin_id_without_prior(runtime_recovery):
    state = runtime_recovery
    result = state.restore(prior_runtime=state.codex, fault="qualified-plugin-id")
    assert result == module._ConvertedRecovery(False, (Path(state.claude),))


@pytest.mark.parametrize("fault", ["codex-survivor-enabled", "codex-survivor-disabled"])
def test_converted_runtime_reports_persistent_codex_survivor_without_prior(runtime_recovery, fault):
    state = runtime_recovery
    result = state.restore(prior_runtime=state.claude, fault=fault)
    assert result == module._ConvertedRecovery(False, (Path(state.codex),))


def test_converted_runtime_reports_legacy_digest_mismatch(runtime_recovery):
    result = runtime_recovery.restore(legacy=True, fault="legacy-cache")
    assert result == module._ConvertedRecovery(False, (Path(runtime_recovery.claude),))


@pytest.mark.parametrize("fault", ["cli", "home"])
def test_converted_runtime_rejects_invalid_bindings_before_commands(runtime_recovery, fault):
    state = runtime_recovery
    with pytest.raises(CapabilityError) as error:
        state.restore(fault=fault)
    assert error.value.member == (state.codex if fault == "cli" else "runtime-binding")
    assert not state.trace and not state.checks


def test_converted_journals_owned_parent_before_failed_replace(
    converted_guard, recovery_files, monkeypatch
):
    _, manager, _ = converted_guard
    target = recovery_files["new-command"]
    state = capture_recovery(manager, recovery_files)

    def fail_replace(*_args, **_kwargs):
        assert state.created == {
            parent: module._directory_identity(parent) for parent in target.parents[:2]
        }
        raise OSError("fixture replace failure")

    with monkeypatch.context() as patch:
        patch.setattr(os, "replace", fail_replace)
        with pytest.raises(OSError, match="fixture replace failure"):
            module._write_converted_file(state, target, b"candidate")
    assert not state.touched and not state.temps
    result = manager._restore_converted_state(state)
    assert result.pending == tuple(target.parents[:2])
    assert manager._restore_converted_state(state, remove_created=True).complete
    assert all(not parent.exists() for parent in target.parents[:2])


@pytest.mark.parametrize("cleanup_effect", [False, True], ids=["survives", "removed"])
def test_converted_journals_replace_before_temp_cleanup_failure(
    converted_guard, recovery_files, monkeypatch, cleanup_effect
):
    _, manager, _ = converted_guard
    target = recovery_files["agent"]
    state = capture_recovery(manager, recovery_files)
    replace_file = os.replace
    unlink_file = os.unlink

    def replace_then_fail(source, dest, **kwargs):
        replace_file(source, dest, **kwargs)
        parent = kwargs["dst_dir_fd"]
        os.link(dest, source, src_dir_fd=parent, dst_dir_fd=parent)
        raise CapabilityError("fixture replace failure", reason="mismatch", member="fixture")

    def fail_unlink(*args, **kwargs):
        if cleanup_effect:
            unlink_file(*args, **kwargs)
        raise OSError("fixture cleanup failure")

    with monkeypatch.context() as patch:
        patch.setattr(os, "replace", replace_then_fail)
        patch.setattr(os, "unlink", fail_unlink)
        with pytest.raises(CapabilityError) as error:
            module._write_converted_file(state, target, b"candidate")
    assert (error.value.reason, error.value.member) == ("mismatch", "fixture")
    assert state.touched == [target]
    assert target.read_bytes() == b"candidate"
    temps = tuple(state.temps)
    assert len(temps) == (0 if cleanup_effect else 1)
    for temp in temps:
        assert temp.parent == target.parent and temp.read_bytes() == b"candidate"
        info = temp.stat()
        assert state.temps[temp] == (info.st_dev, info.st_ino)
    with monkeypatch.context() as patch, manager._converted_apply_guard():
        patch.setattr(os, "unlink", fail_unlink)
        result = manager._restore_converted_state(state)
    assert result.complete is cleanup_effect and result.pending == temps
    for temp in temps:
        assert temp.read_bytes() == b"candidate"


def test_converted_journals_replace_before_parent_fsync_failure(
    converted_guard, recovery_files, monkeypatch
):
    _, manager, _ = converted_guard
    target = recovery_files["agent"]
    state = capture_recovery(manager, recovery_files)
    fsync = os.fsync

    def fail_directory_sync(fd):
        if stat.S_ISDIR(os.fstat(fd).st_mode):
            raise OSError("fixture parent fsync failure")
        fsync(fd)

    with monkeypatch.context() as patch:
        patch.setattr(os, "fsync", fail_directory_sync)
        with pytest.raises(OSError, match="fixture parent fsync failure"):
            module._write_converted_file(state, target, b"candidate")
    assert state.touched == [target] and not state.temps
    assert target.read_bytes() == b"candidate"
    assert manager._restore_converted_state(state).complete
    assert target.read_bytes() == state.files[target][0]


def test_converted_checked_write_refuses_changed_capture(
    converted_guard, recovery_files, monkeypatch
):
    _, manager, _ = converted_guard
    target = recovery_files["agent"]
    state = capture_recovery(manager, recovery_files)
    target.write_bytes(b"changed fixture")
    monkeypatch.setattr(os, "replace", unexpected)
    with pytest.raises(CapabilityError, match="captured file changed"):
        module._write_converted_file(state, target, b"candidate")
    assert target.read_bytes() == b"changed fixture"
    assert not (state.touched or state.temps or state.created)


def test_converted_restore_refuses_replaced_parent_without_unlink(
    converted_guard, recovery_files, monkeypatch
):
    work, manager, _ = converted_guard
    target = recovery_files["command"]
    state = capture_recovery(manager, recovery_files)
    target.write_bytes(b"candidate")
    state.touched.append(target)
    open_file = os.open
    parked = work.root / "parked-commands"

    def swap_parent(path, flags, *args, **kwargs):
        if path == target.parent.name and flags & os.O_DIRECTORY and not parked.exists():
            target.parent.rename(parked)
            put(target.parent, target.name, "foreign fixture")
        return open_file(path, flags, *args, **kwargs)

    monkeypatch.setattr(os, "open", swap_parent)
    result = manager._restore_converted_state(state)
    assert result.pending == (target,)
    assert target.read_bytes() == b"foreign fixture"
    assert (parked / target.name).read_bytes() == b"candidate"


def test_converted_mkdir_effect_with_failed_identity_probe(
    converted_guard, recovery_files, monkeypatch
):
    _, manager, _ = converted_guard
    target = recovery_files["new-command"]
    state = capture_recovery(manager, recovery_files)
    created = target.parents[1]
    mkdir, stat_entry = os.mkdir, os.stat
    journaled_before_mkdir = []

    def record_mkdir(path, *args, **kwargs):
        if path == created.name:
            journaled_before_mkdir.append(created in getattr(state, "uncertain", ()))
        return mkdir(path, *args, **kwargs)

    def fail_stat(path, *args, **kwargs):
        if path == created.name and kwargs.get("dir_fd") is not None:
            raise OSError("fixture mkdir identity failure")
        return stat_entry(path, *args, **kwargs)

    with monkeypatch.context() as patch:
        patch.setattr(os, "mkdir", record_mkdir)
        patch.setattr(os, "stat", fail_stat)
        with pytest.raises(OSError, match="fixture mkdir identity failure"):
            module._write_converted_file(state, target, b"candidate")
    assert journaled_before_mkdir == [True]
    assert state.uncertain == {created: None}
    assert manager._restore_converted_state(
        state, remove_created=True
    ) == module._ConvertedRecovery(False, (created,), True)
    assert created.is_dir() and not list(created.iterdir())


def test_converted_mkdir_raising_after_its_effect_is_uncertain(
    converted_guard, recovery_files, monkeypatch
):
    _, manager, _ = converted_guard
    target = recovery_files["new-command"]
    state = capture_recovery(manager, recovery_files)
    created = target.parents[1]
    mkdir = os.mkdir

    def mkdir_then_fail(path, *args, **kwargs):
        mkdir(path, *args, **kwargs)
        if path == created.name:
            raise OSError("fixture mkdir failure after effect")

    with monkeypatch.context() as patch:
        patch.setattr(os, "mkdir", mkdir_then_fail)
        with pytest.raises(OSError, match="fixture mkdir failure after effect"):
            module._write_converted_file(state, target, b"candidate")
    assert state.uncertain == {created: module._directory_identity(created)}
    assert not state.created
    assert manager._restore_converted_state(
        state, remove_created=True
    ) == module._ConvertedRecovery(False, (created,), True)
    assert created.is_dir()


def test_converted_exclusive_open_effect_with_failed_fstat(
    converted_guard, recovery_files, monkeypatch
):
    _, manager, _ = converted_guard
    target = recovery_files["agent"]
    state = capture_recovery(manager, recovery_files)
    open_entry, fstat = os.open, os.fstat
    opened = {}
    journaled_before_fstat = []

    def record_open(path, flags, *args, **kwargs):
        fd = open_entry(path, flags, *args, **kwargs)
        if flags & os.O_EXCL:
            opened[fd] = target.with_name(path)
        return fd

    def fail_fstat(fd):
        if fd in opened:
            journaled_before_fstat.append(opened[fd] in getattr(state, "uncertain", ()))
            raise OSError("fixture temp identity failure")
        return fstat(fd)

    with monkeypatch.context() as patch:
        patch.setattr(os, "open", record_open)
        patch.setattr(os, "fstat", fail_fstat)
        with pytest.raises(OSError, match="fixture temp identity failure"):
            module._write_converted_file(state, target, b"candidate")
    [(fd, temp)] = opened.items()
    with pytest.raises(OSError):
        fstat(fd)
    assert journaled_before_fstat == [True]
    assert state.uncertain == {temp: None} and not state.temps
    assert manager._restore_converted_state(
        state, remove_created=True
    ) == module._ConvertedRecovery(False, (temp,), True)
    assert temp.read_bytes() == b""


def test_converted_replace_effect_with_failed_destination_probe(
    converted_guard, recovery_files, monkeypatch
):
    _, manager, _ = converted_guard
    target = recovery_files["agent"]
    state = capture_recovery(manager, recovery_files)
    replace, identity = os.replace, module._converted_entry_identity

    def replace_then_fail(source, dest, **kwargs):
        replace(source, dest, **kwargs)
        raise OSError("fixture replace failure")

    def fail_probe(parent, name):
        if name == target.name:
            raise OSError("fixture destination probe failure")
        return identity(parent, name)

    with monkeypatch.context() as patch:
        patch.setattr(os, "replace", replace_then_fail)
        patch.setattr(module, "_converted_entry_identity", fail_probe)
        with pytest.raises(OSError, match="fixture replace failure") as error:
            module._write_converted_file(state, target, b"candidate")
    assert any("fixture destination probe failure" in note for note in error.value.__notes__)
    assert state.uncertain == {target: None} and not (state.touched or state.temps)
    # The same target may already be journaled from an earlier confirmed write.
    state.touched.append(target)
    assert manager._restore_converted_state(state) == module._ConvertedRecovery(
        False, (target,), True
    )
    assert target.read_bytes() == b"candidate"


def test_converted_unlink_effect_with_failed_identity_probe(
    converted_guard, recovery_files, monkeypatch
):
    _, manager, _ = converted_guard
    target = recovery_files["agent"]
    state = capture_recovery(manager, recovery_files)
    unlink, identity = os.unlink, module._converted_entry_identity
    removed = {}
    first = OSError("fixture file fsync failure")

    def fail_fsync(fd):
        raise first

    def unlink_then_fail(name, *, dir_fd):
        removed[target.with_name(name)] = identity(dir_fd, name)
        unlink(name, dir_fd=dir_fd)
        raise OSError("fixture unlink failure")

    def fail_probe(parent, name):
        if target.with_name(name) in removed:
            raise OSError("fixture unlink probe failure")
        return identity(parent, name)

    with monkeypatch.context() as patch:
        patch.setattr(os, "fsync", fail_fsync)
        patch.setattr(os, "unlink", unlink_then_fail)
        patch.setattr(module, "_converted_entry_identity", fail_probe)
        with pytest.raises(OSError) as error:
            module._write_converted_file(state, target, b"candidate")
    assert error.value is first
    assert first.__notes__ == [
        "OSError('fixture unlink failure')",
        "OSError('fixture unlink probe failure')",
    ]
    (temp,) = removed
    assert removed[temp] is not None and not temp.exists()
    assert state.uncertain == removed and not (state.temps or state.touched)
    assert manager._restore_converted_state(state) == module._ConvertedRecovery(
        False, (temp,), True
    )


@pytest.mark.parametrize("tree", ["active", "backup"])
def test_converted_restore_protects_tree_with_aliased_descendant(
    converted_guard, recovery_files, monkeypatch, tree
):
    work, manager, _ = converted_guard
    active = manager.active_path
    backup = manager.capability_home / ".active.previous"
    put(active, "fixture", "prior active")
    state = capture_recovery(manager, recovery_files)
    state.published = publish_recovery(manager, work)
    state.moved = True
    root = active if tree == "active" else backup
    entry = root / "fixture"
    protected = root.with_name(root.name.upper()) / entry.name
    info = entry.stat()
    state.uncertain[protected] = (info.st_dev, info.st_ino)
    with monkeypatch.context() as patch:
        patch.setattr(module, "_rmtree", unexpected)
        patch.setattr(os, "replace", unexpected)
        assert manager._restore_converted_state(state) == module._ConvertedRecovery(
            False, (active, backup, protected)
        )
    assert module._directory_identity(active) == state.published
    assert module._directory_identity(backup) == state.active


def test_converted_restore_skips_derivatives_with_protected_entry(
    converted_guard, recovery_files, monkeypatch
):
    work, manager, _ = converted_guard
    put(work.project, "scripts/generate_codex_derivatives.py", "fixture only")
    put(work.project, "src/fixture/CLAUDE.md", "fixture source")
    derivative = put(work.project, "src/fixture/AGENTS.md", "prior derivative")
    state = manager._capture_converted_state([CONFIG], derivatives=True)
    target = recovery_files["config"]
    target.write_bytes(b"uncertain config")
    state.uncertain[target] = None
    state.derivatives_attempted = True
    derivative.write_text("candidate derivative")
    monkeypatch.setattr(manager, "command_runner", unexpected)

    result = manager._restore_converted_state(state)
    assert state.derivatives is not None and derivative in state.derivatives
    assert result == module._ConvertedRecovery(False, (target, *state.derivatives), True)
    assert derivative.read_text() == "candidate derivative"


def _keep_converted_temp(source, dest, *, src_dir_fd, dst_dir_fd):
    os.link(source, dest, src_dir_fd=src_dir_fd, dst_dir_fd=dst_dir_fd)


def test_converted_successful_temp_unlink_needs_no_probe(
    converted_guard, recovery_files, monkeypatch
):
    _, manager, _ = converted_guard
    target = recovery_files["command"]
    state = capture_recovery(manager, recovery_files)
    unlink, identity = os.unlink, module._converted_entry_identity
    removed = []

    def record_unlink(name, *, dir_fd):
        unlink(name, dir_fd=dir_fd)
        removed.append(name)

    def fail_probe(parent, name):
        if name in removed:
            raise OSError("fixture redundant probe failure")
        return identity(parent, name)

    with monkeypatch.context() as patch:
        patch.setattr(os, "replace", _keep_converted_temp)
        patch.setattr(os, "unlink", record_unlink)
        patch.setattr(module, "_converted_entry_identity", fail_probe)
        module._write_converted_file(state, target, b"candidate")
    assert len(removed) == 1
    assert not (state.temps or state.uncertain)


def test_converted_stream_close_failure_preserves_first_flush_failure(
    converted_guard, recovery_files, monkeypatch
):
    _, manager, _ = converted_guard
    target = recovery_files["agent"]
    state = capture_recovery(manager, recovery_files)
    fdopen = os.fdopen
    flush_error = OSError("fixture flush failure")

    def fail_flush():
        raise flush_error

    def open_stream(fd, mode, **kwargs):
        stream = fdopen(fd, mode, **kwargs)
        if mode == "wb":
            close, flush = stream.close, stream.flush

            def fail_close():
                stream.flush = flush
                close()
                raise OSError("fixture stream close failure")

            stream.flush = fail_flush
            stream.close = fail_close
        return stream

    with monkeypatch.context() as patch:
        patch.setattr(os, "fdopen", open_stream)
        with pytest.raises(OSError) as error:
            module._write_converted_file(state, target, b"candidate")
    assert error.value is flush_error
    assert any("fixture stream close failure" in note for note in error.value.__notes__)


def test_converted_descriptor_close_failure_raised_when_first(
    converted_guard, recovery_files, monkeypatch
):
    _, manager, _ = converted_guard
    target = recovery_files["agent"]
    state = capture_recovery(manager, recovery_files)
    close = os.close
    errors = []

    def fail_close(fd):
        is_directory = stat.S_ISDIR(os.fstat(fd).st_mode)
        close(fd)
        if is_directory:
            error = OSError("fixture descriptor close failure")
            errors.append(error)
            raise error

    with monkeypatch.context() as patch:
        patch.setattr(os, "close", fail_close)
        with pytest.raises(OSError) as error:
            module._write_converted_file(state, target, b"candidate")
    assert error.value is errors[0]
    assert state.touched == [target]
    assert len(error.value.__notes__) == len(errors) - 1


def test_converted_cleanup_failure_raised_inside_caller_except(
    converted_guard, recovery_files, monkeypatch
):
    _, manager, _ = converted_guard
    target = recovery_files["command"]
    state = capture_recovery(manager, recovery_files)
    cleanup_error = OSError("fixture cleanup failure")

    def fail_unlink(*args, **kwargs):
        raise cleanup_error

    with monkeypatch.context() as patch:
        patch.setattr(os, "replace", _keep_converted_temp)
        patch.setattr(os, "unlink", fail_unlink)
        try:
            raise ValueError("fixture caller failure")
        except ValueError:
            with pytest.raises(OSError) as error:
                module._write_converted_file(state, target, b"candidate")
    assert error.value is cleanup_error
    assert state.touched == [target] and len(state.temps) == 1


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


@pytest.mark.parametrize(
    "fault",
    [
        "account",
        "claude",
        "codex",
        "state",
        "capability",
        "active",
        "project",
        "symlink",
        "identity",
        "active-identity",
        "export",
        "view",
        "cached",
        "relative",
        "missing-stage",
        "cross-device",
    ],
)
def test_converted_operation_inputs_reject_protected_scratch_before_allocation(
    converted_guard, monkeypatch, fault
):
    work, manager, _ = converted_guard
    stage = work.capability / "stage"
    stage.mkdir()
    for root in (manager.active_path, work.account / ".claude", work.account / ".codex"):
        root.mkdir()
    roots = {
        "account": work.account,
        "claude": work.account / ".claude",
        "codex": work.account / ".codex",
        "state": work.state,
        "capability": work.capability,
        "active": manager.active_path,
        "project": work.project,
        "relative": Path("fixture-relative"),
    }
    options = {}
    if fault == "symlink":
        roots[fault] = work.outside / "alias"
        roots[fault].symlink_to(work.export_root, target_is_directory=True)
    if fault in {"identity", "active-identity", "cross-device"}:
        identity = module._directory_identity
        changed = stage if fault == "cross-device" else work.outside
        device, inode = identity(stage)
        alias = {
            "identity": identity(work.state),
            "active-identity": identity(manager.active_path),
            "cross-device": (device + 1, inode),
        }[fault]
        monkeypatch.setattr(
            module, "_directory_identity", lambda p: alias if p == changed else identity(p)
        )
        if fault != "cross-device":
            roots[fault] = changed
    if fault in roots:
        variable = {"claude": "TEMP", "codex": "TMP"}.get(fault, "TMPDIR")
        options["environment"] = {variable: str(roots[fault])}
    if fault in {"export", "view", "cached"}:
        options[
            {"export": "export_parent", "view": "view_parent", "cached": "cached_temp"}[fault]
        ] = work.capability
    if fault == "missing-stage":
        options["stage_parent"] = work.capability / "missing"
    for name in ("mkdtemp", "gettempdir", "TemporaryDirectory"):
        monkeypatch.setattr(module.tempfile, name, unexpected)
    with pytest.raises(CapabilityError) as caught:
        fixture_operation_inputs(work, manager, **options)
    expected = {
        "export": "export-parent",
        "view": "view-parent",
        "cross-device": "stage-parent",
        "missing-stage": "stage-parent",
    }
    assert (caught.value.reason, caught.value.member) == (
        "invalid",
        expected.get(fault, "scratch-parent"),
    )


@pytest.mark.parametrize("fault", ["version-prefix", "unprobed", "prior-only", "unknown-runtime"])
def test_converted_operation_inputs_refuse_unapproved_cli_version_or_runtime(
    converted_guard, fault
):
    work, manager, _ = converted_guard
    claude, codex = module._RUNTIMES
    observed = []

    def observe(runtime, path):
        observed.append((runtime, path))
        if fault == "version-prefix" and runtime == claude:
            return f"{_FIXTURE_CLI_VERSIONS[runtime]}-fixture"
        if fault == "unprobed" and runtime == claude:
            return None
        if fault == "prior-only" and runtime == codex:
            return None
        return _FIXTURE_CLI_VERSIONS[runtime]

    with pytest.raises(CapabilityError) as caught:
        if fault == "unknown-runtime":
            runtime = "fixture-runtime"
            fixture_operation_inputs(
                work,
                manager,
                runtimes=(runtime,),
                executables={runtime: put(work.control, "unknown-cli", "fixture executable")},
                observe_version=unexpected,
            )
        fixture_operation_inputs(
            work, manager, runtimes=(claude,), prior_runtimes=(codex,), observe_version=observe
        )
    assert caught.value.reason == "invalid"
    if fault == "unknown-runtime":
        assert caught.value.member == runtime
        return
    assert caught.value.member == (codex if fault == "prior-only" else claude)
    assert observed[-1][0] == caught.value.member


@pytest.mark.parametrize("location", ["control", "account", "runtime-home"])
def test_converted_runtime_binding_invokes_resolved_cli(converted_guard, location):
    work, manager, _ = converted_guard
    _, runtime = module._RUNTIMES
    home = work.account / ".codex"
    home.mkdir()
    root = {"control": work.control, "account": work.account, "runtime-home": home}[location]
    destination = put(root, "packages/version/bin/fixture-cli", "fixture executable")
    current = root / "packages/current"
    current.symlink_to("version", target_is_directory=True)
    entry = work.outside / "fixture-cli"
    entry.symlink_to(current / "bin/fixture-cli")
    observed, commands = [], []

    def observe(name, path):
        observed.append((name, path))
        return _FIXTURE_CLI_VERSIONS[name]

    def run(argv, **kwargs):
        commands.append(argv)
        return subprocess.CompletedProcess(argv, 0, '{"installed":[]}', "")

    inputs = fixture_operation_inputs(
        work,
        manager,
        executables={runtime: entry},
        runtimes=(runtime,),
        observe_version=observe,
        runner=run,
    )
    assert observed == [(runtime, destination)]
    _, list_runtime, _, _ = manager._converted_runtime_binding((runtime,), inputs)
    list_runtime(runtime, (), ())
    assert commands == [[str(destination), "plugin", "list", "--json"]]


@pytest.mark.parametrize("fault", ["retarget", "replace"])
def test_converted_runtime_binding_rechecks_linked_cli_before_next_command(converted_guard, fault):
    work, manager, _ = converted_guard
    runtime, _ = module._RUNTIMES
    (work.account / ".claude").mkdir()
    destination = put(work.control, "original/fixture-cli", "fixture executable")
    alternative = put(work.control, "alternative/fixture-cli", "fixture executable")
    current = work.control / "current"
    current.symlink_to(destination.parent, target_is_directory=True)
    entry = work.outside / "fixture-cli"
    entry.symlink_to(current / destination.name)
    commands = []

    def run(argv, **kwargs):
        commands.append(argv)
        if len(commands) == 1:
            if fault == "retarget":
                current.unlink()
                current.symlink_to(alternative.parent, target_is_directory=True)
            else:
                alternative.replace(destination)
        return subprocess.CompletedProcess(argv, 0, "[]", "")

    inputs = fixture_operation_inputs(
        work, manager, executables={runtime: entry}, runtimes=(runtime,), runner=run
    )
    _, list_runtime, _, _ = manager._converted_runtime_binding((runtime,), inputs)
    list_runtime(runtime, (), ())
    with pytest.raises(CapabilityError) as caught:
        list_runtime(runtime, (), ())
    assert (caught.value.reason, caught.value.member) == ("mismatch", runtime)
    assert commands == [[str(destination), "plugin", "list", "--json"]]


@pytest.mark.parametrize(
    "location", ["capability", "project", "state", "stage", "export", "view", "temp"]
)
def test_converted_operation_inputs_refuse_cli_in_owned_root(converted_guard, location):
    work, manager, _ = converted_guard
    runtime, _ = module._RUNTIMES
    temp = work.control / "temp"
    root = {
        "capability": work.capability,
        "project": work.project,
        "state": work.state,
        "stage": work.capability / "stage",
        "export": work.export_root,
        "view": work.outside,
        "temp": temp,
    }[location]
    executable = put(root, "bin/fixture-cli", "fixture executable")
    entry = work.control / "fixture-cli"
    entry.symlink_to(executable)
    with pytest.raises(CapabilityError, match="unsafe CLI location") as caught:
        fixture_operation_inputs(
            work,
            manager,
            executables={runtime: entry},
            runtimes=(runtime,),
            environment={"TMPDIR": str(temp)} if location == "temp" else {},
            observe_version=unexpected,
        )
    assert (caught.value.reason, caught.value.member) == ("invalid", runtime)


def test_converted_operation_inputs_refuse_cli_under_owned_root_alias(converted_guard, monkeypatch):
    work, manager, _ = converted_guard
    runtime, _ = module._RUNTIMES
    executable = put(work.control, "alias/bin/fixture-cli", "fixture executable")
    identity = module._directory_identity
    owned = identity(manager.project_root)
    monkeypatch.setattr(
        module,
        "_directory_identity",
        lambda p: owned if p == executable.parent.parent else identity(p),
    )
    with pytest.raises(CapabilityError, match="unsafe CLI location") as caught:
        fixture_operation_inputs(
            work,
            manager,
            executables={runtime: executable},
            runtimes=(runtime,),
            observe_version=unexpected,
        )
    assert (caught.value.reason, caught.value.member) == ("invalid", runtime)


@pytest.mark.parametrize("root_attribute", ["project_root", "_host_state_root"])
@pytest.mark.parametrize("alias", [False, True], ids=["equal", "identity-alias"])
def test_converted_operation_inputs_refuse_stage_over_protected_root(
    converted_guard, monkeypatch, root_attribute, alias
):
    work, manager, _ = converted_guard
    stage = work.capability / "stage"
    stage.mkdir()
    if alias:
        identity = module._directory_identity
        protected = identity(getattr(manager, root_attribute))
        monkeypatch.setattr(
            module, "_directory_identity", lambda p: protected if p == stage else identity(p)
        )
    else:
        monkeypatch.setattr(manager, root_attribute, stage)
    with pytest.raises(CapabilityError) as caught:
        fixture_operation_inputs(work, manager, observe_version=unexpected)
    assert (caught.value.reason, caught.value.member) == ("invalid", "stage-parent")


@pytest.mark.parametrize("phase", ["apply", "prior", "restore"])
@pytest.mark.parametrize("replace_after_first_command", [False, True])
def test_converted_runtime_rechecks_cli_at_every_plugin_command(
    converted_guard, phase, replace_after_first_command
):
    work, manager, client = converted_guard
    claude, codex = module._RUNTIMES
    for home in (".claude", ".codex"):
        (work.account / home).mkdir()
    commands = []

    def replace_cli():
        put(work.control, "replacement", "replacement").replace(inputs.executables[claude])

    def run(argv, **kwargs):
        runtime = claude if argv[0] == str(inputs.executables[claude]) else codex
        commands.append((runtime, argv))
        if runtime == claude and len(commands) == 1 and replace_after_first_command:
            replace_cli()
        if argv[2:] == ["marketplace", "list", "--json"]:
            return subprocess.CompletedProcess(argv, 0, '{"marketplaces":[]}', "")
        payload = "[]" if runtime == claude else '{"installed":[]}'
        return subprocess.CompletedProcess(argv, 0, payload, "")

    inputs = fixture_operation_inputs(
        work, manager, runtimes=(claude,), prior_runtimes=(codex,), runner=run
    )
    if not replace_after_first_command:
        replace_cli()
    if phase == "restore":
        plan = module._ConvertedRollbackPlan(None, (), ())
        result = manager._restore_converted_runtime_registration(
            plan, (CORE,), client=client, inputs=inputs
        )
        assert Path(claude) in result.pending
    else:
        with pytest.raises(CapabilityError) as caught:
            if phase == "apply":
                admission = SimpleNamespace(
                    plan=SimpleNamespace(
                        registration_union=(CORE,), registry='{"active_plugins":{}}'
                    )
                )
                candidate = replace(manager.config, required_runtimes=(claude,))
                manager._converted_install_and_verify(
                    admission,
                    candidate,
                    client=client,
                    inputs=inputs,
                    warmup=unexpected,
                    native_records={},
                )
            else:
                _, list_runtime, _, _ = manager._converted_runtime_binding((claude,), inputs)
                list_runtime(claude, (), ())
                list_runtime(claude, (), ())
        assert caught.value.member == claude
    assert sum(runtime == claude for runtime, _ in commands) == int(replace_after_first_command)


def test_converted_operation_inputs_and_runtime_binding_preserve_snapshot(
    converted_guard, monkeypatch
):
    work, manager, _ = converted_guard
    claude, codex = module._RUNTIMES
    for name in (".claude", ".codex"):
        (work.account / name).mkdir()
    environment = {
        "LC_ALL": "C",
        "HOME": str(work.outside),
        "TMPDIR": str(work.export_root),
        "CLAUDE_SESSION_ID": "fixture-claude-first",
        "CLAUDE_CODE_SESSION_ID": "fixture-claude-second",
        "CODEX_THREAD_ID": "",
        "CODEX_SESSION_ID": "fixture-codex-second",
        "GIT_TRACE": "fixture-forbidden",
    }
    calls = []

    def run(argv, *, cwd, env):
        calls.append((argv, cwd, env.copy()))
        env["LC_ALL"] = "fixture-changed"
        return subprocess.CompletedProcess(argv, 0, "[]", "")

    inputs = fixture_operation_inputs(work, manager, environment=environment, runner=run)
    environment.clear()
    monkeypatch.setenv("CLAUDE_SESSION_ID", "fixture-ambient")
    monkeypatch.setenv("CODEX_THREAD_ID", "fixture-ambient")
    monkeypatch.setenv("TMPDIR", str(work.capability))
    monkeypatch.setattr(module.tempfile, "tempdir", str(work.capability))
    with TemporaryDirectory(dir=inputs.export_parent) as scratch:
        assert Path(scratch).parent == work.export_root
        _, list_runtime, _, _ = manager._converted_runtime_binding((claude, codex), inputs)
        for runtime in (claude, codex):
            list_runtime(runtime, (), ())
    assert not Path(scratch).exists()
    assert inputs.sessions == {claude: "fixture-claude-first", codex: "fixture-codex-second"}
    assert inputs.view_parent == work.outside and inputs.stage_parent == work.capability / "stage"
    expected = {
        "LC_ALL": "C",
        "HOME": str(work.account),
        "CLAUDE_CONFIG_DIR": str(work.account / ".claude"),
        "CODEX_HOME": str(work.account / ".codex"),
    }
    assert calls == [
        ([str(inputs.executables[runtime]), "plugin", "list", "--json"], work.control, expected)
        for runtime in (claude, codex)
    ]


def test_converted_partial_restore_reports_only_pending_effects(
    converted_guard, recovery_files, monkeypatch
):
    work, manager, _ = converted_guard
    active = manager.active_path
    backup = manager.capability_home / ".active.previous"
    first, second = (recovery_files[key] for key in ("agent", "config"))
    put(active, "fixture", "prior active")
    replace, remove = os.replace, module._rmtree
    calls = []

    def replace_entry(source, target, **kwargs):
        calls.append(Path(target).name)
        if len(calls) == 4:
            raise OSError("fixture second file failure")
        replace(source, target, **kwargs)

    def remove_candidate(path):
        calls.append("remove candidate")
        remove(path)

    with manager._converted_apply_guard():
        state = capture_recovery(manager, recovery_files)
        state.published = publish_recovery(manager, work)
        state.moved = True
        for path in (first, second):
            path.write_bytes(b"candidate")
            path.chmod(0o600)
            state.touched.append(path)
        monkeypatch.setattr(os, "replace", replace_entry)
        monkeypatch.setattr(module, "_rmtree", remove_candidate)
        result = manager._restore_converted_state(state)
        assert result.pending == (second,) and not result.complete
        assert module._directory_identity(active) == state.active and not backup.exists()
        assert result.active_restored
        assert (first.read_bytes(), stat.S_IMODE(first.stat().st_mode)) == state.files[first]
        result = manager._restore_converted_state(state)
        assert result.complete and result.active_restored and not result.pending
        assert calls == ["remove candidate", active.name, first.name, second.name, second.name]


@pytest.mark.parametrize("effect", ["remove", "rename"])
def test_converted_restore_reconciles_tree_effect_after_error(
    converted_guard, recovery_files, monkeypatch, effect
):
    work, manager, _ = converted_guard
    active = manager.active_path
    backup = manager.capability_home / ".active.previous"
    put(active, "fixture", "prior active")
    remove, replace = module._rmtree, os.replace
    calls = []

    def remove_then_raise(path):
        calls.append("remove")
        remove(path)
        if effect == "remove":
            raise OSError("fixture post-removal failure")

    def rename_then_raise(source, target, **kwargs):
        calls.append("rename")
        replace(source, target, **kwargs)
        if effect == "rename":
            raise OSError("fixture post-rename failure")

    with manager._converted_apply_guard():
        state = capture_recovery(manager, recovery_files)
        state.published = publish_recovery(manager, work)
        state.moved = True
        monkeypatch.setattr(module, "_rmtree", remove_then_raise)
        monkeypatch.setattr(os, "replace", rename_then_raise)
        result = manager._restore_converted_state(state)
        assert result.pending == ((backup,) if effect == "remove" else ())
        assert result.active_restored is (effect == "rename")
        assert manager._restore_converted_state(state).complete
        assert calls == ["remove", "rename"]
        assert module._directory_identity(active) == state.active and not backup.exists()


def test_converted_restore_existing_file_refuses_swapped_parent(
    converted_guard, recovery_files, monkeypatch
):
    work, manager, _ = converted_guard
    target = recovery_files["agent"]
    open_entry = os.open
    parked = work.root / "parked-agents"

    def swap_parent(path, flags, *args, **kwargs):
        if path == target.parent.name and flags & os.O_DIRECTORY and not parked.exists():
            target.parent.rename(parked)
            put(target.parent, target.name, "foreign fixture")
        return open_entry(path, flags, *args, **kwargs)

    with manager._converted_apply_guard():
        state = capture_recovery(manager, recovery_files)
        target.write_bytes(b"candidate")
        state.touched.append(target)
        monkeypatch.setattr(os, "open", swap_parent)
        result = manager._restore_converted_state(state)
    assert result.pending == (target,) and not result.complete
    assert target.read_bytes() == b"foreign fixture"
    assert (parked / target.name).read_bytes() == b"candidate"


def test_converted_restore_retry_keeps_temp_survivor(converted_guard, recovery_files, monkeypatch):
    _, manager, _ = converted_guard
    target = recovery_files["agent"]
    state = capture_recovery(manager, recovery_files)
    target.write_bytes(b"candidate")
    state.touched.append(target)
    replace, unlink = os.replace, os.unlink
    survivors = []

    def replace_with_survivor(source, dest, **kwargs):
        replace(source, dest, **kwargs)
        parent = kwargs.get("dst_dir_fd")
        os.link(dest, source, src_dir_fd=parent, dst_dir_fd=parent)
        survivors.append(target.with_name(Path(source).name))

    def refuse_cleanup(path, *args, **kwargs):
        if survivors and Path(path).name == survivors[0].name:
            raise OSError("fixture temp still present")
        unlink(path, *args, **kwargs)

    with manager._converted_apply_guard():
        with monkeypatch.context() as patch:
            patch.setattr(os, "replace", replace_with_survivor)
            patch.setattr(os, "unlink", refuse_cleanup)
            first = manager._restore_converted_state(state)
            assert survivors and first.pending == tuple(survivors)
            patch.setattr(os, "replace", unexpected)
            assert manager._restore_converted_state(state).pending == tuple(survivors)
        assert manager._restore_converted_state(state).complete
    assert not survivors[0].exists()


@pytest.mark.parametrize("effect", ["replace", "unlink", "rmdir"])
def test_converted_restore_reconciles_file_and_parent_effects(
    converted_guard, recovery_files, monkeypatch, effect
):
    _, manager, _ = converted_guard
    target = recovery_files["agent" if effect == "replace" else "new-command"]
    action = getattr(os, effect)
    calls = []

    def act_then_fail(name, *args, **kwargs):
        action(name, *args, **kwargs)
        calls.append(Path(args[0]).name if effect == "replace" else name)
        raise OSError("fixture failure after effect")

    with manager._converted_apply_guard():
        state = capture_recovery(manager, recovery_files)
        if effect == "replace":
            target.write_bytes(b"candidate")
        else:
            module._write_converted_file(state, target, b"candidate")
        if effect == "replace":
            state.touched.append(target)
        with monkeypatch.context() as patch:
            patch.setattr(os, effect, act_then_fail)
            first = manager._restore_converted_state(state, remove_created=True)
        if effect == "replace":
            assert first.complete and first.active_restored
            assert (target.read_bytes(), stat.S_IMODE(target.stat().st_mode)) == state.files[target]
        else:
            assert first.pending == target.parents[(effect == "rmdir") : 2]
            assert not target.exists()
        with monkeypatch.context() as patch:

            def check_no_replay(name, *args, **kwargs):
                assert (Path(args[0]).name if effect == "replace" else name) not in calls
                return action(name, *args, **kwargs)

            patch.setattr(os, effect, check_no_replay)
            assert manager._restore_converted_state(state, remove_created=True).complete
        assert len(calls) == 1


def test_converted_restore_retry_keeps_discovered_derivative_path(
    converted_guard, recovery_files, monkeypatch
):
    work, manager, _ = converted_guard
    put(work.project, "scripts/generate_codex_derivatives.py", "fixture only")
    put(work.project, "src/fixture/CLAUDE.md", "prior source")
    put(work.project, "src/fixture/AGENTS.md", "prior output")
    target = recovery_files["agent"]
    discovered = work.project / "src/discovered/AGENTS.md"

    def regenerate(argv, **_):
        put(discovered.parent, "CLAUDE.md", "new source")
        put(discovered.parent, discovered.name, "new output")
        return subprocess.CompletedProcess(argv, 1)

    def fail_discovery(**_):
        raise OSError("fixture discovery unavailable")

    with manager._converted_apply_guard():
        state = manager._capture_converted_state(
            [target.relative_to(work.project).as_posix()], derivatives=True
        )
        state.derivatives_attempted = True
        target.write_bytes(b"candidate")
        state.touched.append(target)
        monkeypatch.setattr(manager, "command_runner", regenerate)
        first = manager._restore_converted_state(state)
        assert discovered in first.pending
        assert first.active_restored and not first.complete
        monkeypatch.setattr(manager, "_assert_derivative_paths_safe", fail_discovery)
        monkeypatch.setattr(os, "replace", unexpected)
        second = manager._restore_converted_state(state)
        assert discovered in second.pending
        assert second.active_restored and not second.complete


def test_converted_restore_keeps_orphan_derivative_pending(converted_guard, monkeypatch):
    work, manager, _ = converted_guard
    put(work.project, "scripts/generate_codex_derivatives.py", "fixture only")
    source = work.project / "src/discovered/CLAUDE.md"
    output = source.with_name("AGENTS.md")

    def regenerate(argv, **_):
        if output.exists():
            source.unlink(missing_ok=True)
            return subprocess.CompletedProcess(argv, 0)
        put(source.parent, source.name, "fixture source")
        put(output.parent, output.name, "fixture output")
        return subprocess.CompletedProcess(argv, 1)

    with manager._converted_apply_guard():
        state = manager._capture_converted_state([], derivatives=True)
        state.derivatives_attempted = True
        monkeypatch.setattr(manager, "command_runner", regenerate)
        first = manager._restore_converted_state(state)
        assert output in first.pending and not first.complete
        second = manager._restore_converted_state(state)
        assert not source.exists() and output.read_bytes() == b"fixture output"
        assert second.pending == (output,) and not second.complete
        assert state.derivative_pending == [output]
        output.unlink()
        monkeypatch.setattr(
            manager, "command_runner", lambda argv, **_: subprocess.CompletedProcess(argv, 0)
        )
        assert manager._restore_converted_state(state).complete


def test_converted_restore_unlink_probe_error_prevents_replay(
    converted_guard, recovery_files, monkeypatch
):
    _, manager, _ = converted_guard
    target = recovery_files["command"]
    unlink, identity = os.unlink, module._converted_entry_identity
    first_error = OSError("fixture post-unlink error")
    calls = []

    def unlink_then_fail(name, **kwargs):
        if name == target.name:
            assert not calls
            unlink(name, **kwargs)
            calls.append(name)
            raise first_error
        unlink(name, **kwargs)

    def fail_probe(parent, name):
        if name == target.name and calls:
            raise MemoryError("fixture unlink probe error")
        return identity(parent, name)

    with manager._converted_apply_guard():
        state = capture_recovery(manager, recovery_files)
        module._write_converted_file(state, target, b"candidate")
        info = target.stat()
        monkeypatch.setattr(os, "unlink", unlink_then_fail)
        monkeypatch.setattr(module, "_converted_entry_identity", fail_probe)
        with module._converted_file_parent(state, target) as parent:
            with pytest.raises(OSError) as error:
                with module._converted_restore_effect(state, target, parent) as remove:
                    assert remove
                    os.unlink(target.name, dir_fd=parent)
        assert error.value is first_error
        assert any("fixture unlink probe error" in note for note in error.value.__notes__)
        assert state.uncertain == {target: (info.st_dev, info.st_ino)}
        retry = manager._restore_converted_state(state)
        assert retry.pending == (target,) and not retry.complete
        assert calls == [target.name] and not target.exists()


@pytest.mark.skipif(
    os.name == "posix" and os.geteuid() == 0, reason="root can read a write-only candidate"
)
def test_converted_restore_replaces_write_only_candidate(converted_guard, recovery_files):
    _, manager, _ = converted_guard
    target = recovery_files["agent"]
    with manager._converted_apply_guard():
        state = capture_recovery(manager, recovery_files)
        module._write_converted_file(state, target, b"candidate", mode=0o200)
        assert stat.S_IMODE(target.stat().st_mode) == 0o200
        assert manager._restore_converted_state(state).complete
    assert (target.read_bytes(), stat.S_IMODE(target.stat().st_mode)) == state.files[target]


def test_converted_restore_refuses_non_regular_candidate(converted_guard, recovery_files):
    _, manager, _ = converted_guard
    target = recovery_files["agent"]
    with manager._converted_apply_guard():
        state = capture_recovery(manager, recovery_files)
        module._write_converted_file(state, target, b"candidate")
        decoy = target.with_name("decoy")
        decoy.write_bytes(b"decoy")
        target.unlink()
        target.symlink_to(decoy.name)
        result = manager._restore_converted_state(state)
    assert not result.complete and result.pending == (target,)
    assert target.is_symlink() and decoy.read_bytes() == b"decoy"


def test_converted_restore_skips_regeneration_after_restored_file_changes(
    converted_guard, recovery_files, monkeypatch
):
    work, manager, _ = converted_guard
    put(work.project, "scripts/generate_codex_derivatives.py", "fixture only")
    target = recovery_files["agent"]
    write = module._write_converted_file

    def write_then_change(state, path, *args, **kwargs):
        write(state, path, *args, **kwargs)
        if path == target:
            target.write_bytes(b"changed after restore")

    with manager._converted_apply_guard():
        state = manager._capture_converted_state(
            [target.relative_to(work.project).as_posix()], derivatives=True
        )
        state.derivatives_attempted = True
        state.derivative_pending = [work.project / "src/fixture/AGENTS.md"]
        target.write_bytes(b"candidate")
        state.touched.append(target)
        monkeypatch.setattr(module, "_write_converted_file", write_then_change)
        monkeypatch.setattr(manager, "command_runner", unexpected)
        result = manager._restore_converted_state(state)
    assert not result.complete and target in result.pending


def bound_stage_fixture(staged_checkpoint, **overrides):
    work, manager, client, admission, candidate = staged_checkpoint
    data = b"fixture native bytes"
    target = "aarch64-apple-darwin"
    url = f"https://example.invalid/fixture/download/native-{REMOTE[:12]}/fixture"
    pin = {"url": url, "size": len(data), "sha256": hashlib.sha256(data).hexdigest()}
    records = {
        MCP_NAME: {"plugin": MCP_NAME, "install_path": "bin/mir-mcp", "targets": {target: pin}}
    }
    calls = []

    def read(url_arg, size):
        assert (url_arg, size) == (url, len(data))
        calls.append("read")
        return data

    def probe(argv, *, cwd, env, **kwargs):
        assert argv == [str(cwd / "bin/mir-mcp"), "--mir-warmup"]
        assert (cwd / "bin/mir-mcp").read_bytes() == data
        assert env == {}
        calls.append("probe")
        env["FIXTURE"] = "changed"
        return subprocess.CompletedProcess(argv, 0)

    inputs = fixture_operation_inputs(
        work, manager, **({"target": target, "reader": read, "probe": probe} | overrides)
    )
    client.verify_bytes = lambda *args: calls.append("verify")

    def stage(**arguments):
        return manager._converted_stage(
            admission,
            candidate,
            export_tree=work.next_provider,
            client=client,
            native_records=records,
            enabled=True,
            source_commit=REMOTE,
            inputs=inputs,
            **arguments,
        )

    return inputs, stage, calls


@pytest.mark.parametrize("seam", ["target", "reader", "probe"])
def test_converted_stage_uses_bound_native_input(staged_checkpoint, monkeypatch, seam):
    _, manager, _, _, _ = staged_checkpoint
    inputs, stage, calls = bound_stage_fixture(staged_checkpoint)
    if seam == "target":
        monkeypatch.setattr(module, "host_target", lambda: "x86_64-pc-windows-msvc")
        monkeypatch.setattr(native, "host_target", module.host_target)
    elif seam == "reader":
        monkeypatch.setattr(native, "_read", unexpected)
    else:
        monkeypatch.setattr(manager, "command_runner", unexpected)
    with stage():
        assert calls == ["read", "verify", "probe", "verify"]
    assert inputs.probe_environment == {}


def test_converted_stage_prefers_bound_native_inputs_over_arguments(staged_checkpoint):
    _, stage, calls = bound_stage_fixture(staged_checkpoint)
    with stage(target="x86_64-pc-windows-msvc", reader=unexpected, probe=unexpected):
        assert calls == ["read", "verify", "probe", "verify"]


def test_converted_operation_inputs_keep_supplied_clock(converted_guard):
    work, manager, _ = converted_guard
    marker = object()
    inputs = fixture_operation_inputs(work, manager, clock=lambda tz: marker)
    assert inputs.clock(module.UTC) is marker


def test_converted_operation_inputs_hold_clock_after_ambient_change(converted_guard, monkeypatch):
    work, manager, _ = converted_guard
    marker = object()
    monkeypatch.setattr(module, "datetime", SimpleNamespace(now=lambda tz: marker))
    inputs = fixture_operation_inputs(work, manager)
    monkeypatch.setattr(module, "datetime", SimpleNamespace(now=unexpected))
    assert inputs.clock(module.UTC) is marker


def test_converted_preview_refuses_git_marker_created_after_construction(
    converted_guard, monkeypatch
):
    work, manager, _ = converted_guard
    marker = work.control / ".git"

    def run(*args, **kwargs):
        pytest.fail("attempted a Git child after the marker appeared")

    monkeypatch.setattr(manager.git, "_runner", run)
    lexists = os.path.lexists
    monkeypatch.setattr(
        os.path, "lexists", lambda path: lexists(marker if path == "/.git" else path)
    )
    marker.touch()
    with pytest.raises(CapabilityError, match="Git working directory"):
        manager.check()


def test_converted_export_refuses_parent_swapped_after_resolve(converted_guard, monkeypatch):
    work, manager, _ = converted_guard
    inputs = fixture_operation_inputs(work, manager)
    parent = inputs.export_parent

    def resolve(*args):
        parent.rename(work.control / "parked-export")
        parent.mkdir()
        return REMOTE

    manager.git = SimpleNamespace(resolve=resolve, export=unexpected)
    monkeypatch.setattr(module.tempfile, "TemporaryDirectory", unexpected)
    with pytest.raises(CapabilityError) as error:
        manager._execute("check", profile=None, apply=False, inputs=inputs)
    assert (error.value.reason, error.value.member) == ("mismatch", "export-parent")
    assert list(parent.iterdir()) == []


@pytest.mark.parametrize("which", ["stage", "view"])
def test_converted_stage_refuses_swapped_allocation_parent(staged_checkpoint, monkeypatch, which):
    work, manager, _, _, _ = staged_checkpoint
    inputs, stage, _ = bound_stage_fixture(staged_checkpoint)
    parent = getattr(inputs, f"{which}_parent")
    old_guard = manager._converted_apply_guard
    place_artifacts = native.place_artifacts_strict
    allocate = module.tempfile.mkdtemp

    def swap():
        parent.rename(work.control / "parked-parent")
        parent.mkdir()

    @contextmanager
    def guard(**kwargs):
        with old_guard(**kwargs):
            if which == "stage":
                swap()
            yield

    def place(*args, **kwargs):
        place_artifacts(*args, **kwargs)
        if which == "view" and args[1] == MCP_NAME:
            swap()

    def checked_allocation(*args, dir=None, **kwargs):
        assert dir != parent, "replacement received a scratch allocation"
        return allocate(*args, dir=dir, **kwargs)

    monkeypatch.setattr(manager, "_converted_apply_guard", guard)
    monkeypatch.setattr(native, "place_artifacts_strict", place)
    monkeypatch.setattr(module.tempfile, "mkdtemp", checked_allocation)
    with pytest.raises(CapabilityError) as error, stage():
        unexpected()
    assert (error.value.reason, error.value.member) == ("mismatch", f"{which}-parent")
    assert list(parent.iterdir()) == []


@pytest.mark.parametrize("missing", [False, True])
def test_converted_empty_prior_compensation_requires_both_runtimes(converted_guard, missing):
    work, manager, _ = converted_guard
    claude, codex = module._RUNTIMES
    executables = {claude: put(work.control, "fixture-c", "fixture executable")}
    if not missing:
        executables[codex] = put(work.control, "fixture-x", "fixture executable")

    def bind():
        return fixture_operation_inputs(
            work, manager, runtimes=(claude,), executables=executables, compensate=True
        )

    if missing:
        partial = fixture_operation_inputs(
            work, manager, runtimes=(claude,), executables=executables
        )
        plan = module._ConvertedRollbackPlan(None, (), ())
        recovery = manager._restore_converted_runtime_registration(
            plan, (), client=manager._preview_verifier, inputs=partial
        )
        assert recovery == module._ConvertedRecovery(False, tuple(map(Path, module._RUNTIMES)))
        with pytest.raises(CapabilityError) as error:
            bind()
        assert (error.value.reason, error.value.member) == ("missing", codex)
    else:
        assert tuple(bind().observations) == (claude, codex)


@pytest.mark.parametrize("entry", ["_converted_stage", "_converted_stage_guarded"])
@pytest.mark.parametrize(
    ("omitted", "pair"),
    [
        ("stage_parent", ("invalid", "stage-parent")),
        ("view_parent", ("invalid", "view-parent")),
        ("target", ("missing", "native")),
        ("reader", ("missing", "native")),
        ("probe", ("missing", "native")),
    ],
)
def test_converted_stage_refuses_omitted_input_before_effects(
    staged_checkpoint, monkeypatch, entry, omitted, pair
):
    work, manager, client, admission, candidate = staged_checkpoint
    inputs = fixture_operation_inputs(work, manager)
    args = dict(
        export_tree=work.next_provider,
        stage_parent=inputs.stage_parent,
        view_parent=inputs.view_parent,
        client=client,
        native_records={},
        target="aarch64-apple-darwin",
        enabled=True,
        reader=unexpected,
        source_commit=REMOTE,
        probe=unexpected,
    )
    del args[omitted]

    def guard():
        pytest.fail("attempted guard acquisition with an omitted stage input")

    def allocate(*args, **kwargs):
        pytest.fail("attempted scratch allocation with an omitted stage input")

    monkeypatch.setattr(manager, "_converted_apply_guard", guard)
    monkeypatch.setattr(native, "disposable_native_tree", allocate)
    monkeypatch.setattr(module.tempfile, "mkdtemp", allocate)
    if entry == "_converted_stage_guarded":
        args["acquire_guard"] = guard
    with (
        pytest.raises(CapabilityError) as error,
        getattr(manager, entry)(admission, candidate, **args),
    ):
        pytest.fail("entered stage with an omitted input")
    assert (error.value.reason, error.value.member) == pair


def test_converted_export_allocates_under_bound_parent_after_temp_change(
    converted_guard, monkeypatch
):
    work, manager, _ = converted_guard
    inputs = fixture_operation_inputs(work, manager)
    monkeypatch.setenv("TMPDIR", str(work.outside))
    monkeypatch.setattr(module.tempfile, "tempdir", str(work.outside))
    assert Path(module.tempfile.gettempdir()) != inputs.export_parent
    manager.git = SimpleNamespace(resolve=lambda *args: REMOTE, export=unexpected)

    class ReachedAllocator(Exception):
        pass

    def allocate(*, prefix, dir):
        assert prefix == "mir-capability-check-"
        assert dir == inputs.export_parent
        raise ReachedAllocator

    monkeypatch.setattr(module.tempfile, "TemporaryDirectory", allocate)
    with pytest.raises(ReachedAllocator):
        manager._execute("check", profile=None, apply=False, inputs=inputs)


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


def test_converted_refuses_unverified_prior_state_before_mutation_guarded(guarded_prior):
    state, install, _ = guarded_prior
    prior = state.capture()
    install(prior)
    state.manager.lock_path.write_bytes(b"{}")
    inputs = installed_prior_runtime_inputs(state, prior)
    with state.manager._converted_apply_guard() as lease, unchanged(state.work):
        with pytest.raises(CapabilityError, match="unverified prior state") as error:
            state.manager._capture_and_verify_converted_prior(
                prior, inputs=inputs, lease=lease, client=state.client
            )
    assert (error.value.reason, error.value.member) == ("invalid", "project-lock")


@pytest.mark.parametrize(
    ("spelling", "member"),
    [
        ("dot", "registry"),
        ("dotdot", "registry"),
        ("relative", "registry"),
        ("case", "bindings"),
        ("unicode", "bindings"),
        ("link", "project_locks"),
        ("separator", "verified_project_paths"),
    ],
)
def test_converted_prior_refuses_current_project_alias(
    guarded_prior, monkeypatch, spelling, member
):
    state, install, verify = guarded_prior
    prior = state.capture()
    project = state.manager.project_root
    key = str(project)
    link = project.with_name("linked-project")
    link.symlink_to(project, target_is_directory=True)
    monkeypatch.chdir(project.parent)
    alias = {
        "dot": key + "/.",
        "dotdot": key + "/../" + project.name,
        "relative": project.name,
        "case": key.upper(),
        "unicode": key.replace("k", "\u212a", 1),
        "link": str(link),
        "separator": key + "/",
    }[spelling]
    assert alias != key
    if member == "registry":
        rows = prior["registry"]["consumers"]
        rows[alias] = rows.pop(key)
        for name in ("bindings", "project_locks", "verified_project_paths"):
            prior[name][alias] = prior[name].pop(key)
        prior["project_locks"][key] = None
    else:
        prior[member][alias] = prior[member][key]
        if spelling == "link":
            prior[member] = MappingProxyType(prior[member])
        monkeypatch.setattr(state.manager, "_verify_converted_prior", unexpected)
    install(prior)
    with pytest.raises(CapabilityError) as error:
        verify(prior)
    assert (error.value.reason, error.value.member) == (
        "invalid",
        member if member in {"registry", "bindings"} else "project-lock",
    )
    assert state.calls == []


@pytest.mark.parametrize(
    ("member", "field", "value", "reason"),
    [
        ("registry", "schema_version", 4, "invalid"),
        ("registry", "active_commit", "bad-pin", "mismatch"),
        ("registry", "active_plugins", {}, "mismatch"),
        ("bindings", None, "bad-pin", "invalid"),
    ],
)
def test_converted_prior_document_refusal_matches_8b(guarded_prior, member, field, value, reason):
    state, install, verify = guarded_prior
    prior = state.capture()
    prior[member][field or str(state.manager.project_root)] = value
    install(prior)
    with pytest.raises(CapabilityError) as standalone:
        state.verify(prior)
    with pytest.raises(CapabilityError) as guarded:
        verify(prior)
    assert (standalone.value.reason, standalone.value.member) == (reason, member)
    assert (guarded.value.reason, guarded.value.member) == (reason, member)


def test_converted_prior_closes_raw_descriptor_when_wrapper_fails(guarded_prior, monkeypatch):
    state, install, verify = guarded_prior
    prior = state.capture()
    install(prior)
    descriptors = []

    def fail(fd, *_args, **_kwargs):
        assert os.path.samestat(os.fstat(fd), state.manager.lock_path.stat())
        descriptors.append(fd)
        raise OSError("fixture wrapper failure")

    with monkeypatch.context() as patch:
        patch.setattr(os, "fdopen", fail)
        with pytest.raises(CapabilityError, match="fixture wrapper failure"):
            verify(prior)
    (fd,) = descriptors
    try:
        os.fstat(fd)
    except OSError as error:
        assert error.errno == errno.EBADF
    else:
        os.close(fd)
        pytest.fail("raw descriptor is still open")


def test_converted_prior_types_final_recheck_oserror(guarded_prior, monkeypatch):
    state, install, verify = guarded_prior
    prior = state.capture()
    install(prior)
    directory = module._recovery_directory

    def fail_after_verdict(path):
        if state.calls:
            raise FileNotFoundError("fixture final recheck failure")
        return directory(path)

    monkeypatch.setattr(module, "_recovery_directory", fail_after_verdict)
    with pytest.raises(CapabilityError, match="fixture final recheck failure") as error:
        verify(prior)
    assert (error.value.reason, error.value.member) == ("invalid", "prior-state")
    assert len(state.calls) == 1


@pytest.mark.parametrize("relative", [CONFIG, "active.json", *module._MARKETPLACE_PATHS])
def test_converted_refuses_same_byte_replacement_during_verdict(
    guarded_prior, monkeypatch, relative
):
    state, install, verify = guarded_prior
    prior = state.capture()
    install(prior)
    manager = state.manager
    path = (
        manager.active_receipt_path if relative == "active.json" else manager.active_path / relative
    )
    spare = path.with_suffix(".fixture")
    spare.write_bytes(path.read_bytes())
    active = state.client.active
    replace_path = state.recovery_writers[1]

    def swap(*args):
        verdict = active(*args)
        replace_path(spare, path)
        return verdict

    monkeypatch.setattr(state.client, "active", swap)
    with pytest.raises(CapabilityError) as error:
        verify(prior)
    assert (error.value.reason, error.value.member) == ("mismatch", "prior-state")
    assert len(state.calls) == 1


def test_converted_legacy_prior_config_and_receipt_use_captured_bytes_guarded(
    guarded_legacy_prior, guarded_prior, monkeypatch
):
    state, install, verify = guarded_prior
    prior = guarded_legacy_prior
    install(prior)
    manager = state.manager
    reads = []
    recovery_file = module._recovery_file

    def read(path, **kwargs):
        assert kwargs["parent"] is not None
        reads.append(path.name)
        return recovery_file(path, **kwargs)

    monkeypatch.setattr(module, "_recovery_file", read)
    state_files, plan = verify(dict(prior, receipt=b"untrusted", active_config=b"untrusted"))
    assert state_files.files[manager.active_receipt_path][0] == prior["receipt"]
    assert state_files.file_identities[manager.active_receipt_path] == (
        manager.active_receipt_path.stat().st_dev,
        manager.active_receipt_path.stat().st_ino,
    )
    assert plan.plugins == tuple(sorted(json.loads(prior["receipt"])["plugins"].items()))
    state_files_read = [
        manager.lock_path.name,
        manager.registry_path.name,
        manager.consumer_bindings_path.name,
        manager.active_receipt_path.name,
        Path(CONFIG).name,
    ]
    assert [name for name in reads if name in state_files_read] == state_files_read
    assert state.calls == []


@pytest.mark.parametrize("fault", ["absent", "released", "foreign", "stale"])
def test_converted_prior_capture_refuses_invalid_lease_before_read(
    converted_guard, monkeypatch, fault
):
    work, manager, client = converted_guard
    with manager._converted_apply_guard() as lease:
        foreign = module._ConvertedGuardLease(copy(manager), lease.check)
        if fault == "stale":
            (work.capability / ".apply.lock").rename(work.capability / ".old-apply.lock")
            (work.capability / ".apply.lock").mkdir()
            monkeypatch.setattr(manager, "_capture_converted_state", unexpected)
            try:
                with pytest.raises(CapabilityError, match="lock changed"):
                    manager._capture_and_verify_converted_prior(
                        {}, inputs=None, client=client, lease=lease
                    )
            finally:
                (work.capability / ".apply.lock").rmdir()
                (work.capability / ".old-apply.lock").rename(work.capability / ".apply.lock")
            return

        if fault == "foreign":
            monkeypatch.setattr(manager, "_capture_converted_state", unexpected)
            with pytest.raises(CapabilityError, match="invalid apply lease"):
                manager._capture_and_verify_converted_prior(
                    {}, inputs=None, client=client, lease=foreign
                )
            return

    monkeypatch.setattr(manager, "_capture_converted_state", unexpected)
    with pytest.raises(CapabilityError, match="invalid apply lease"):
        kwargs = {"lease": lease} if fault == "released" else {}
        manager._capture_and_verify_converted_prior({}, inputs=None, client=client, **kwargs)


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


@pytest.mark.parametrize(
    ("survivor", "listed", "configured"),
    [
        (None, None, None),
        ("marketplace", None, None),
        ("plugin", None, None),
        ("codex-enabled", True, True),
        ("codex-disabled", False, False),
        ("codex-persistent", None, False),
        ("codex-unbound", True, None),
    ],
)
def test_converted_prior_observes_empty_runtime(guarded_prior, survivor, listed, configured):
    state, install, _ = guarded_prior
    prior = state.capture(empty=True)
    install(prior)
    manager = state.manager
    claude = module._RUNTIMES[0]
    calls = []
    inputs = prior_runtime_inputs(
        state,
        {claude} if survivor == "marketplace" else set(),
        {claude: (CORE,)} if survivor == "plugin" else {},
        calls,
        codex_rows=[] if listed is None else [{"name": "fixture-extra", "enabled": listed}],
        codex_plugins={} if configured is None else {"fixture-extra": configured},
    )
    with manager._converted_apply_guard() as lease, unchanged(state.work):
        if survivor is None:
            _, plan = manager._capture_and_verify_converted_prior(
                prior, inputs=inputs, lease=lease, client=state.client
            )
            assert plan == module._ConvertedRollbackPlan(None, (), ())
        else:
            with pytest.raises(CapabilityError) as error:
                manager._capture_and_verify_converted_prior(
                    prior, inputs=inputs, lease=lease, client=state.client
                )
            expected = ("invalid", "prior")
            if listed != configured:
                expected = ("mismatch", "runtime-registration")
            assert (error.value.reason, error.value.member) == expected
    assert set(calls) == {
        (runtime, args)
        for runtime in module._RUNTIMES
        for args in (("plugin", "marketplace", "list", "--json"), ("plugin", "list", "--json"))
    }
    assert state.calls == []


@pytest.mark.parametrize(
    "fault", ["persistent-source", "listed-source", "enabled-set", "disabled", "extra"]
)
def test_converted_prior_reconciles_bound_codex_config(guarded_prior, fault):
    state, install, _ = guarded_prior
    prior = state.capture()
    install(prior)
    manager = state.manager
    enabled = fault != "disabled"
    market_source = str(state.work.outside if fault == "listed-source" else manager.active_path)
    rows = fixture_plugin_listing(
        module._RUNTIMES[1],
        [{"name": CORE, "marketplaceName": "mir-yoke", "enabled": enabled}],
        source=market_source,
    )["installed"]
    configured = {CORE: enabled and fault != "enabled-set"}
    if fault == "extra":
        rows.append({"name": "fixture-extra", "enabled": True})
        configured["fixture-extra"] = True
    inputs = prior_runtime_inputs(
        state,
        module._RUNTIMES,
        dict.fromkeys(module._RUNTIMES, (CORE,)),
        [],
        codex_rows=rows,
        codex_plugins=configured,
        codex_source=str(state.work.outside) if fault == "persistent-source" else None,
    )
    with manager._converted_apply_guard() as lease, unchanged(state.work):
        with pytest.raises(CapabilityError) as error:
            manager._capture_and_verify_converted_prior(
                prior, inputs=inputs, lease=lease, client=state.client
            )
    assert (error.value.reason, error.value.member) == ("mismatch", "runtime-registration")
    assert state.calls == []


@pytest.mark.parametrize(
    ("runtime", "field", "reported"),
    [
        (module._RUNTIMES[1], "source", {"source": "local", "path": f"./plugins/{PEER}"}),
        (module._RUNTIMES[1], "source", {"source": "local", "path": None}),
        (module._RUNTIMES[0], "source", f"./plugins/{PEER}"),
        (module._RUNTIMES[0], "installPath", f"./plugins/{PEER}"),
    ],
)
def test_converted_prior_refuses_reported_plugin_source(guarded_prior, runtime, field, reported):
    state, install, _ = guarded_prior
    prior = state.capture()
    install(prior)
    manager = state.manager
    claude, codex = module._RUNTIMES
    row = {"name": CORE, "marketplaceName": "mir-yoke", "enabled": True}
    if runtime == codex:
        rows = fixture_plugin_listing(codex, [row], source=str(manager.active_path))["installed"]
        rows[0][field] = reported
        override = {"codex_rows": rows}
    else:
        override = {"claude_rows": [{**row, "scope": "user", field: reported}]}
    inputs = prior_runtime_inputs(
        state, module._RUNTIMES, dict.fromkeys(module._RUNTIMES, (CORE,)), [], **override
    )
    with manager._converted_apply_guard() as lease, unchanged(state.work):
        with pytest.raises(CapabilityError) as error:
            manager._capture_and_verify_converted_prior(
                prior, inputs=inputs, lease=lease, client=state.client
            )
    assert (error.value.reason, error.value.member) == ("invalid", runtime)
    assert state.calls == []


@pytest.mark.parametrize("runtime", module._RUNTIMES)
def test_converted_prior_refuses_conflicting_name_qualifier(guarded_prior, runtime):
    state, install, _ = guarded_prior
    prior = state.capture(empty=True)
    install(prior)
    manager = state.manager
    field = "claude_rows" if runtime == module._RUNTIMES[0] else "codex_rows"
    row = {"name": "fixture-extra@mir-yoke", "marketplaceName": "other", "enabled": False}
    inputs = prior_runtime_inputs(state, set(), {}, [], **{field: [row]})
    with manager._converted_apply_guard() as lease, unchanged(state.work):
        with pytest.raises(CapabilityError) as error:
            manager._capture_and_verify_converted_prior(
                prior, inputs=inputs, lease=lease, client=state.client
            )
    assert (error.value.reason, error.value.member) == ("invalid", runtime)
    assert state.calls == []


@pytest.mark.parametrize(
    "fault",
    ["invalid-utf8", "invalid-toml", "missing-claude-source", "missing-codex-source", "status"],
)
def test_converted_prior_refuses_malformed_runtime_observation(guarded_prior, fault):
    state, install, _ = guarded_prior
    prior = state.capture()
    install(prior)
    manager = state.manager
    claude, codex = module._RUNTIMES
    runtime = claude if fault == "missing-claude-source" else codex
    row = {"name": CORE, "marketplaceName": "mir-yoke", "enabled": True, "status": "disabled"}
    inputs = prior_runtime_inputs(
        state,
        module._RUNTIMES,
        dict.fromkeys(module._RUNTIMES, (CORE,)),
        [],
        codex_rows=[row] if fault == "status" else None,
        missing_market_source=runtime if fault.startswith("missing-") else None,
    )
    if fault in ("invalid-utf8", "invalid-toml"):
        path = state.work.account / ".codex/config.toml"
        path.write_bytes(b"\xff" if fault == "invalid-utf8" else b"[plugins\n")
    with manager._converted_apply_guard() as lease, unchanged(state.work):
        with pytest.raises(CapabilityError) as error:
            manager._capture_and_verify_converted_prior(
                prior, inputs=inputs, lease=lease, client=state.client
            )
    assert (error.value.reason, error.value.member) == ("invalid", runtime)
    assert state.calls == []


@pytest.mark.parametrize("relative", ["fixture\0leaf", "fixture\0parent/leaf"])
def test_converted_prior_refuses_nul_in_changed_project_path(guarded_prior, relative):
    state, install, _ = guarded_prior
    prior = state.capture(empty=True)
    install(prior)
    manager = state.manager
    inputs = prior_runtime_inputs(state, set(), {}, [])
    with manager._converted_apply_guard() as lease, unchanged(state.work):
        with pytest.raises(CapabilityError) as error:
            manager._capture_and_verify_converted_prior(
                prior,
                inputs=inputs,
                lease=lease,
                client=state.client,
                changed_project_paths=[relative],
            )
    assert (error.value.reason, error.value.member) == ("invalid", "project-path")
    assert state.calls == []


@pytest.mark.parametrize(
    ("fault", "expected"),
    [
        ("digest", ("mismatch", "active-config")),
        ("missing-mode", ("missing", "prior")),
        ("missing-locks", ("missing", "prior")),
        ("receipt", ("invalid", "active-receipt")),
    ],
)
def test_converted_prior_envelope_precedes_evidence(guarded_prior, monkeypatch, fault, expected):
    state, install, verify = guarded_prior
    prior = state.capture()
    install(prior)
    manager = state.manager
    if fault == "digest":
        (manager.active_path / CONFIG).write_bytes(b"\xff")
    elif fault == "missing-mode":
        prior.pop("host_mode")
    elif fault == "missing-locks":
        prior.pop("project_locks")
    else:
        manager.active_receipt_path.write_bytes(b"\xff")
    monkeypatch.setattr(manager, "_observe_prior_runtime", unexpected)
    with pytest.raises(CapabilityError) as error:
        verify(prior)
    assert (error.value.reason, error.value.member) == expected
    assert state.calls == []


@pytest.mark.parametrize("fault", ["plugin-swap", "extra-key", "source", "name"])
def test_converted_prior_binds_marketplace_and_plugin_evidence(guarded_prior, monkeypatch, fault):
    state, install, _ = guarded_prior
    prior = state.capture()
    install(prior)
    manager = state.manager
    restrict_prior_marketplaces(manager, {CORE})
    calls = []
    inputs = prior_runtime_inputs(
        state, module._RUNTIMES, dict.fromkeys(module._RUNTIMES, (CORE,)), calls
    )
    prior["runtime_registration"] = {}
    if fault == "plugin-swap":
        active = state.client.active
        plugin = manager.active_path / "plugins" / CORE
        spare = manager.active_path / "spare-plugin"
        shutil.copytree(plugin, spare)

        def swap(*args):
            result = active(*args)
            plugin.rename(manager.active_path / "parked-plugin")
            spare.rename(plugin)
            return result

        monkeypatch.setattr(state.client, "active", swap)
        expected = ("mismatch", "prior-state")
    else:
        relative = module._MARKETPLACE_PATHS[1 if fault == "source" else 0]
        path = manager.active_path / relative
        document = json.loads(path.read_bytes())
        entry = document["plugins"][0]
        if fault == "source":
            entry["source"]["path"] = f"./plugins/{PEER}"
        elif fault == "name":
            entry.update(name=PEER, source=f"./plugins/{PEER}")
        else:
            entry["fixture-extra"] = True
        put(path.parent, path.name, document)
        expected = ("invalid", relative)

    with manager._converted_apply_guard() as lease, pytest.raises(CapabilityError) as error:
        manager._capture_and_verify_converted_prior(
            prior, inputs=inputs, lease=lease, client=state.client
        )
    assert (error.value.reason, error.value.member) == expected
    if fault == "plugin-swap":
        assert state.calls[0][2]["plugin_paths"][CORE] == f"plugins/{CORE}"
    elif fault == "name":
        assert len(state.calls) == 1
    else:
        assert state.calls == []


@pytest.fixture
def guarded_legacy_prior(legacy_prior, guarded_prior, request):
    state, _, _ = guarded_prior
    prior = legacy_prior(registry_schema=getattr(request, "param", None))
    manager = state.manager
    marketplace_pins = {
        path: {"sha256": module._file_digest(manager.active_path / path)}
        for path in module._MARKETPLACE_PATHS
    }
    prior["legacy_marketplaces"] = {path: pin["sha256"] for path, pin in marketplace_pins.items()}
    receipt = json.loads(prior["receipt"])
    receipt["marketplaces"] = marketplace_pins
    prior["receipt"] = json.dumps(receipt).encode()
    key = str(manager.project_root)
    lock = json.loads(prior["project_locks"][key])
    if lock["schema_version"] == 2:
        lock["marketplaces"] = marketplace_pins
    for field in ("project_locks", "verified_project_paths", "verified_active_trees"):
        prior[field][key] = json.dumps(lock).encode()
    return prior


@pytest.mark.parametrize(
    "fault",
    [
        "supplied-digest",
        "file-change",
        "native-change",
        "lock-json",
        "lock-native",
        "missing-native",
    ],
)
def test_converted_prior_derives_plugin_digests(guarded_prior, monkeypatch, fault):
    state, install, verify = guarded_prior
    prior = state.capture()
    manager = state.manager
    plugin = manager.active_path / "plugins" / PEER
    if fault != "file-change":
        contents = "fixture native"
        path = put(plugin, "bin/fixture", contents)
        path.chmod(0o700)
        record = {
            "plugin": PEER,
            "install_path": "bin/fixture",
            "targets": {
                "aarch64-apple-darwin": {
                    "url": "fixture",
                    "sha256": hashlib.sha256(contents.encode()).hexdigest(),
                    "size": len(contents),
                },
            },
        }
        key = str(manager.project_root)
        lock = json.loads(prior["project_locks"][key])
        lock["native_artifacts"] = {"fixture": record}
        if fault == "lock-native":
            lock["native_artifacts"]["fixture"] = []
        contents = b"{" if fault == "lock-json" else json.dumps(lock).encode()
        for field in ("project_locks", "verified_project_paths"):
            prior[field][key] = contents
        monkeypatch.setattr(module, "host_target", lambda: "aarch64-apple-darwin")
    else:
        (path,) = (plugin / "skills").glob("*/SKILL.md")
    install(prior)
    if fault in {"lock-json", "lock-native", "missing-native"}:
        if fault == "missing-native":
            path.unlink()
            path.parent.rmdir()
        with pytest.raises(CapabilityError) as error:
            verify(prior)
        member = "materialized-plugins" if fault == "missing-native" else "project-lock"
        assert (error.value.reason, error.value.member) == ("invalid", member)
        assert state.calls == []
        return
    if fault == "supplied-digest":
        prior["materialized_plugins"][PEER] = "0" * 64
        _, plan = verify(prior)
        assert plan.approval_id == state.approval_id
    else:
        active = state.client.active

        def change(*args):
            result = active(*args)
            with path.open("ab") as stream:
                stream.write(b" changed")
            return result

        monkeypatch.setattr(state.client, "active", change)
        with pytest.raises(CapabilityError) as error:
            verify(prior)
        assert (error.value.reason, error.value.member) == ("mismatch", "prior-state")
    assert len(state.calls) == 1


@pytest.mark.parametrize("fixture_evidence", ["absent", "inconsistent", "optional-native"])
def test_converted_prior_derives_legacy_evidence(
    guarded_legacy_prior, guarded_prior, monkeypatch, fixture_evidence
):
    state, install, _ = guarded_prior
    prior = guarded_legacy_prior
    manager = state.manager
    receipt = json.loads(prior["receipt"])
    provider = state.work.provider
    schema4(provider, hooks=True)
    plugin = Path("plugins") / PEER
    shutil.copytree(provider / plugin / "hooks", manager.active_path / plugin / "hooks")
    config = json.loads(prior["active_config"])
    config["plugins"][PEER] = json.loads((provider / CONFIG).read_bytes())["plugins"][PEER]
    prior["active_config"] = json.dumps(config).encode()
    receipt["config_sha256"] = hashlib.sha256(prior["active_config"]).hexdigest()
    pin = module._tree_digest(manager.active_path / plugin)
    receipt["materialized_plugins"][PEER] = pin
    acknowledgements = {PEER: pin}
    put(
        manager.project_root,
        "config/capability-acknowledgements.local.json",
        {"active_package_digest_acknowledgements": acknowledgements},
    )
    target = "aarch64-apple-darwin"
    monkeypatch.setattr(module, "host_target", lambda: target)
    binary = put(manager.active_path / plugin, "bin/fixture", "fixture native")
    binary.chmod(0o700)
    receipt["native_artifacts"] = {
        "fixture": {
            "plugin": PEER,
            "install_path": "bin/fixture",
            "targets": {
                target: {
                    "url": "fixture",
                    "sha256": module._file_digest(binary),
                    "size": binary.stat().st_size,
                },
            },
        },
    }
    if fixture_evidence == "optional-native":
        binary.unlink()
        binary.parent.rmdir()
    prior["receipt"] = json.dumps(receipt).encode()
    install(prior)
    expected = prior["runtime_registration"]
    for field in (
        "runtime_registration",
        "materialized_plugins",
        "legacy_marketplaces",
        "legacy_native",
        "local_hook_acks",
    ):
        prior.pop(field)
    if fixture_evidence == "inconsistent":
        unrelated = {**receipt["native_artifacts"]["fixture"], "install_path": "bin/other"}
        prior.update(
            legacy_marketplaces=dict.fromkeys(module._MARKETPLACE_PATHS, "e" * 64),
            legacy_native={"fixture": unrelated},
            local_hook_acks={PEER: "f" * 64},
        )
    inputs = prior_runtime_inputs(
        state, expected, {runtime: row[2] for runtime, row in expected.items()}, []
    )
    with manager._converted_apply_guard() as lease, unchanged(state.work):
        _, plan = manager._capture_and_verify_converted_prior(
            prior, inputs=inputs, lease=lease, client=state.client
        )
    assert plan.approval_id is None
    assert plan.registration == tuple(sorted(expected.items()))
    assert plan.plugins == tuple(sorted(receipt["plugins"].items()))
    assert plan.acknowledgements == tuple(acknowledgements.items())
    assert state.calls == []
    if fixture_evidence == "inconsistent":
        binary.write_bytes(b"changed native")
        with manager._converted_apply_guard() as lease, pytest.raises(CapabilityError) as error:
            manager._capture_and_verify_converted_prior(
                prior, inputs=inputs, lease=lease, client=state.client
            )
        assert (error.value.reason, error.value.member) == ("invalid", "materialized-plugins")


@pytest.mark.parametrize("guarded_legacy_prior", [3], indirect=True)
def test_converted_legacy_prior_ignores_peer_native_pins(guarded_legacy_prior, guarded_prior):
    state, install, verify = guarded_prior
    prior = guarded_legacy_prior
    current = str(state.work.project)
    peer = str(state.work.root / "fixture-peer")
    binding = "b" * 64
    rows = prior["registry"]["consumers"]
    rows[peer] = {**rows[current], "binding": binding}
    prior["bindings"][peer] = binding
    lock = json.loads(prior["project_locks"][current])
    lock["consumer_binding"] = binding
    record = {
        "plugin": PEER,
        "install_path": "bin/fixture",
        "targets": {"aarch64-apple-darwin": {"url": "fixture", "sha256": "a" * 64, "size": 1}},
    }
    plans = []
    for records in ({}, {"fixture": record}):
        contents = json.dumps({**lock, "native_artifacts": records}).encode()
        prior["project_locks"][peer] = prior["verified_project_paths"][peer] = contents
        prior["verified_active_trees"][peer] = contents
        install(prior)
        _, plan = verify(prior)
        plans.append(plan)
    assert plans[0] == plans[1]
    assert plans[0].plugins == tuple(sorted(prior["registry"]["active_plugins"].items()))
    assert state.calls == []


def test_converted_guarded_prior_refuses_malformed_legacy_native_lock(
    guarded_legacy_prior, guarded_prior
):
    state, install, verify = guarded_prior
    prior = guarded_legacy_prior
    key = str(state.work.project)
    lock = json.loads(prior["project_locks"][key])
    lock["native_artifacts"] = {"fixture-bin": []}
    for field in ("project_locks", "verified_project_paths", "verified_active_trees"):
        prior[field][key] = json.dumps(lock).encode()
    install(prior)
    with pytest.raises(CapabilityError) as error:
        verify(prior)
    assert (error.value.reason, error.value.member) == ("invalid", "project-lock")
    assert state.calls == []


@pytest.mark.parametrize("invalid_id", [False, True])
@pytest.mark.parametrize("malformed_lock", [False, True], ids=["valid-lock", "invalid-native-map"])
def test_converted_guarded_prior_older_peer_and_current_refusal_order(
    guarded_prior, invalid_id, malformed_lock
):
    state, install, verify = guarded_prior
    prior = state.capture()
    current = str(state.work.project)
    peer = str(state.work.root / "fixture-peer")
    row = prior["registry"]["consumers"][current]
    binding = "b" * 64
    prior["registry"]["consumers"][peer] = {**row, "commit": LOCKED, "binding": binding}
    prior["bindings"][peer] = binding
    lock = json.loads(prior["project_locks"][current])
    lock["source"]["commit"] = LOCKED
    lock["consumer_binding"] = binding
    prior["project_locks"][peer] = prior["verified_project_paths"][peer] = json.dumps(lock).encode()
    if malformed_lock:
        current_lock = json.loads(prior["project_locks"][current])
        current_lock["native_artifacts"] = []
        for field in ("project_locks", "verified_project_paths"):
            prior[field][current] = json.dumps(current_lock).encode()
    if invalid_id:
        receipt = json.loads(prior["receipt"])
        receipt["approval_id"] = "invalid"
        prior["receipt"] = json.dumps(receipt).encode()
    install(prior)
    if not invalid_id and not malformed_lock:
        _, plan = verify(prior)
        assert plan.approval_id == state.approval_id
        return
    with pytest.raises(CapabilityError) as error:
        verify(prior)
    expected = ("invalid", "approval-id") if invalid_id else ("invalid", "project-lock")
    assert (error.value.reason, error.value.member) == expected
    assert state.calls == []


@pytest.mark.parametrize("historical", [True, False], ids=["historical-digest", "current-digest"])
def test_converted_guarded_prior_schema1_digest(legacy_prior, guarded_prior, historical):
    state, install, verify = guarded_prior
    prior = legacy_prior(1)
    plugin = state.manager.active_path / "plugins" / CORE
    put(plugin, "skills/fixture.pyo", "historical digest includes this file")
    historical_digest = module._legacy_tree_digest(plugin)
    current_digest = module._tree_digest(plugin)
    assert historical_digest != current_digest
    digest = historical_digest if historical else current_digest
    key = str(state.work.project)
    prior["registry"]["consumers"][key]["plugins"][CORE] = digest
    receipt = json.loads(prior["receipt"])
    receipt["plugins"][CORE] = digest
    prior["receipt"] = json.dumps(receipt).encode()
    lock = json.loads(prior["project_locks"][key])
    lock["plugins"][CORE]["sha256"] = digest
    for field in ("project_locks", "verified_project_paths", "verified_active_trees"):
        prior[field][key] = json.dumps(lock).encode()
    install(prior)
    if historical:
        _, plan = verify(prior)
        assert plan.plugins == ((CORE, historical_digest),)
    else:
        with pytest.raises(CapabilityError) as error:
            verify(prior)
        assert (error.value.reason, error.value.member) == ("mismatch", "materialized-plugins")
    assert state.calls == []


def test_converted_prior_refuses_tampered_legacy_evidence(guarded_legacy_prior, guarded_prior):
    state, install, verify = guarded_prior
    prior = guarded_legacy_prior
    install(prior)
    path = state.manager.active_path / module._MARKETPLACE_PATHS[0]
    with path.open("ab") as stream:
        stream.write(b" ")
    with pytest.raises(CapabilityError) as error:
        verify(prior)
    assert (error.value.reason, error.value.member) == ("mismatch", "materialized-plugins")
    assert state.calls == []


@pytest.mark.parametrize("fault", [None, "cache", "folder", "unmanaged-cache"])
def test_converted_prior_checks_recorded_claude_row_paths(guarded_prior, fault):
    state, install, _ = guarded_prior
    prior = state.capture()
    install(prior)
    manager, work = state.manager, state.work
    claude, _ = module._RUNTIMES
    registration = prior["runtime_registration"]
    cache = work.account / ".claude" / "plugins" / "cache" / "mir-yoke"
    rows = [
        {
            "id": f"{name}@mir-yoke",
            "version": "1.0.0",
            "scope": "user",
            "enabled": True,
            "installPath": str(cache / name / "1.0.0"),
            "readFromFolder": str(manager.active_path / "plugins" / name),
        }
        for name in registration[claude][2]
    ]
    if fault == "cache":
        rows[0]["installPath"] = str(work.outside / "cache" / "1.0.0")
    elif fault == "folder":
        rows[0]["readFromFolder"] = str(manager.active_path / "plugins" / PEER)
    elif fault == "unmanaged-cache":
        rows[0]["installPath"] = str(cache.with_name("other") / rows[0]["id"] / "1.0.0")
    inputs = prior_runtime_inputs(
        state,
        registration,
        {runtime: row[2] for runtime, row in registration.items()},
        [],
        claude_rows=rows,
    )
    with manager._converted_apply_guard() as lease:
        if fault is None:
            manager._capture_and_verify_converted_prior(
                prior, inputs=inputs, lease=lease, client=state.client
            )
            return
        with pytest.raises(CapabilityError) as error:
            manager._capture_and_verify_converted_prior(
                prior, inputs=inputs, lease=lease, client=state.client
            )
    assert (error.value.reason, error.value.member) == ("invalid", claude)


def test_converted_prior_refuses_tree_digest_other_than_receipt(guarded_prior):
    state, install, verify = guarded_prior
    prior = state.capture()
    install(prior)
    manager = state.manager
    plugin = manager.active_path / "plugins" / CORE
    leaf = next(path for path in sorted(plugin.rglob("*.md")) if path.is_file())
    leaf.write_bytes(leaf.read_bytes() + b"\nchanged after the receipt\n")
    with pytest.raises(CapabilityError) as error:
        verify(prior)
    assert (error.value.reason, error.value.member) == ("mismatch", "materialized-plugins")


def test_converted_prior_refuses_case_alias_absent_on_case_sensitive_volume(
    guarded_prior, monkeypatch
):
    state, install, verify = guarded_prior
    prior = state.capture()
    key = str(state.manager.project_root)
    alias = key.upper()
    prior["bindings"][alias] = prior["bindings"][key]
    install(prior)
    stat = os.stat

    def case_sensitive_stat(path, *args, **kwargs):
        if path == alias:
            raise FileNotFoundError(path)
        return stat(path, *args, **kwargs)

    monkeypatch.setattr(os, "stat", case_sensitive_stat)
    monkeypatch.setattr(state.manager, "_verify_converted_prior", unexpected)
    with pytest.raises(CapabilityError) as error:
        verify(prior)
    assert (error.value.reason, error.value.member) == ("invalid", "bindings")


def test_converted_prior_refuses_unparsable_registry_typed(guarded_prior):
    state, install, verify = guarded_prior
    prior = state.capture()
    install(prior)
    state.manager.registry_path.write_bytes(b"{")
    with pytest.raises(CapabilityError) as error:
        verify(prior)
    assert (error.value.reason, error.value.member) == ("invalid", "registry")


def lagging_row(prior, key, plugins, *, binding="b" * 64, commit=LOCKED):
    row = {"commit": commit, "profile": "retired-profile", "plugins": plugins, "binding": binding}
    prior["registry"]["consumers"][key] = row
    prior["bindings"][key] = binding
    return row


@pytest.mark.parametrize("unreadable", [False, True], ids=["absent", "unreadable"])
def test_converted_prior_accepts_lagging_peer_row_without_its_lock(
    guarded_prior, monkeypatch, unreadable
):
    state, install, verify = guarded_prior
    prior = state.capture()
    peer = state.work.root / "lagging-peer"
    lagging_row(prior, str(peer), {CORE: "0" * 64})
    if unreadable:
        put(peer, LOCK, "unreadable lock").chmod(0)
        prior["project_locks"][str(peer)] = b"unreadable lock"
    install(prior)
    open_file = os.open

    def reject_peer_read(path, *args, **kwargs):
        if Path(path).name == "lagging-peer" or Path(path) == peer / LOCK:
            pytest.fail("opened a lagging peer lock or its directory")
        return open_file(path, *args, **kwargs)

    monkeypatch.setattr(os, "open", reject_peer_read)
    _, plan = verify(prior)
    assert dict(plan.plugins) == {CORE: prior["materialized_plugins"][CORE]}


def test_converted_prior_refuses_participating_peer_drift(prior_checkpoint):
    state = prior_checkpoint
    prior = state.capture()
    current = str(state.work.project)
    rows = prior["registry"]["consumers"]
    peer, stale = (str(state.work.root / name) for name in ("current-peer", "lagging-peer"))
    row = rows[peer] = {**rows[current], "binding": "c" * 64}
    prior["bindings"][peer] = row["binding"]
    lagging_row(prior, stale, {CORE: "0" * 64})
    lock = json.loads(prior["project_locks"][current])
    lock.update(consumer_binding=row["binding"], profile="infra_runtime")
    for field in ("project_locks", "verified_project_paths"):
        prior[field].update({peer: json.dumps(lock).encode(), stale: b"{}"})
    with pytest.raises(CapabilityError) as error:
        state.verify(prior)
    assert (error.value.reason, error.value.member) == ("invalid", "project-lock")


def test_converted_plan_keeps_lagging_names_present_in_inventory(converted_plan):
    work, manager, candidate = converted_plan
    captures = planning_inputs(work, schema=3)
    captures["registry"]["active_commit"] = ACTIVE
    peer = str(work.root / "lagging-peer")
    row = lagging_row(captures, peer, {PEER: "old digest"})
    hashes = {CORE: "a" * 64, PEER: "d" * 64}
    plan = manager._converted_registration_plan(
        candidate, REMOTE, "code_app", [CORE], hashes, **captures
    )
    registry = json.loads(plan.registry)
    assert registry["active_plugins"] == hashes
    assert plan.registration_union == (PEER, CORE)
    assert plan.lagging_dropped == ()
    assert json.dumps(registry["consumers"][peer]) == json.dumps(row)
    assert json.loads(plan.bindings)[peer] == row["binding"]


def test_converted_plan_drops_and_names_absent_lagging_plugin(converted_plan):
    work, manager, candidate = converted_plan
    captures = planning_inputs(work, schema=3)
    captures["registry"]["active_commit"] = ACTIVE
    peer = str(work.root / "lagging-peer")
    row = lagging_row(captures, peer, {"retired-z": "old", "retired-a": "old"})
    plan = manager._converted_registration_plan(
        candidate, REMOTE, "code_app", [CORE], {CORE: "a" * 64}, **captures
    )
    assert plan.registration_union == (CORE,)
    assert plan.lagging_dropped == ("retired-a", "retired-z")
    assert json.dumps(json.loads(plan.registry)["consumers"][peer]) == json.dumps(row)


@pytest.mark.parametrize("order", [(0, 1), (1, 0)])
def test_converted_caller_catch_up_uses_own_lock_with_lagging_peers(prior_checkpoint, order):
    state = prior_checkpoint
    prior = state.capture()
    current = str(state.work.project)
    keys = [str(state.work.root / f"lagging-peer-{index}") for index in range(3)]
    old_locks = {}
    config = load_capability_config(state.manager.active_path / CONFIG)
    old_config = replace(config, source_url=NEXT_ORIGIN, source_ref="fixture-old")
    hashes = prior["materialized_plugins"]
    for index, key in enumerate(keys):
        row = lagging_row(prior, key, {CORE: "0" * 64}, binding=str(index + 1) * 64)
        row["profile"] = "code_app"
        old_locks[key] = captured_enrollment(old_config, row, binding=row["binding"])
    current_lock = prior["project_locks"][current]
    for index in order:
        key = keys[index]
        manager = copy(state.manager)
        manager.project_root = Path(key)
        captures = {field: prior[field] for field in ("registry", "bindings")}
        captured_locks = {current: current_lock, key: old_locks[key]}
        captures.update(
            project_locks=captured_locks,
            verified_project_paths=captured_locks.copy(),
            verified_active_trees=captured_locks.copy(),
        )
        for peer in keys:
            if prior["registry"]["consumers"][peer]["commit"] == ACTIVE:
                captured_locks[peer] = captured_enrollment(
                    config, prior["registry"]["consumers"][peer], binding=prior["bindings"][peer]
                )
                captures["verified_project_paths"][peer] = captured_locks[peer]
        assert manager._verify_converted_prior(prior | captures, client=state.client).plugins
        with pytest.raises(CapabilityError) as error:
            absent_locks = {**captured_locks, key: None}
            absent = captures | {
                "project_locks": absent_locks,
                "verified_project_paths": absent_locks,
            }
            CapabilityManager._converted_registration_plan(
                manager, config, ACTIVE, "code_app", [CORE], hashes, **absent
            )
        assert (error.value.reason, error.value.member) == ("invalid", "current-enrollment")
        plan = CapabilityManager._converted_registration_plan(
            manager, config, ACTIVE, "code_app", [CORE], hashes, **captures
        )
        prior["registry"] = json.loads(plan.registry)
        assert prior["registry"]["consumers"][key]["commit"] == ACTIVE
        assert json.loads(plan.bindings) == prior["bindings"]
    assert prior["registry"]["consumers"][keys[2]]["commit"] == LOCKED


def test_converted_planned_registry_verifies_on_next_prior(guarded_prior):
    state, install, verify = guarded_prior
    prior = state.capture()
    current = str(state.work.project)
    peer = str(state.work.root / "lagging-peer")
    captures = planning_inputs(state.work, schema=3)
    captures["registry"]["active_commit"] = LOCKED
    lagging_row(captures, peer, {PEER: "0" * 64})
    peer_row = captures["registry"]["consumers"][peer]
    peer_row["profile"] = "code_app"
    captures["project_locks"][peer] = captures["verified_project_paths"][peer] = b"{}"
    config = load_capability_config(state.manager.active_path / CONFIG)
    plan = CapabilityManager._converted_registration_plan(
        state.manager, config, ACTIVE, "code_app", [CORE], prior["materialized_plugins"], **captures
    )
    prior["registry"], prior["bindings"] = json.loads(plan.registry), json.loads(plan.bindings)
    lock = captured_enrollment(
        config, prior["registry"]["consumers"][current], binding=prior["bindings"][current]
    )
    prior["project_locks"][current] = prior["verified_project_paths"][current] = lock
    receipt = json.loads(prior["receipt"])
    receipt["plugins"] = prior["registry"]["active_plugins"]
    prior["receipt"] = json.dumps(receipt).encode()
    for runtime in prior["runtime_registration"]:
        market, root, _ = prior["runtime_registration"][runtime]
        prior["runtime_registration"][runtime] = market, root, plan.registration_union
    install(prior)
    _, rollback = verify(prior)
    assert dict(rollback.plugins) == receipt["plugins"]
    assert plan.registration_union == (PEER, CORE)


def test_converted_lagging_plugin_outside_new_inventory_does_not_trip_marketplace_gate(
    guarded_prior,
):
    state, install, verify = guarded_prior
    prior = state.capture()
    lagging_row(prior, str(state.work.root / "lagging-peer"), {"retired": "0" * 64})
    install(prior)
    # The exported catalogs list all available packages, including an unselected one.
    for relative in module._MARKETPLACE_PATHS:
        shutil.copyfile(state.work.provider / relative, state.manager.active_path / relative)
    _, plan = verify(prior)
    assert dict(plan.plugins) == {CORE: prior["materialized_plugins"][CORE]}
    assert all(registration[2] == (CORE,) for _, registration in plan.registration)


def test_converted_legacy_lagging_peer_result_is_unchanged(legacy_prior, prior_checkpoint):
    prior = legacy_prior(registry_schema=3)
    peer = str(prior_checkpoint.work.root / "lagging-peer")
    lagging_row(prior, peer, {PEER: "0" * 64})
    with pytest.raises(CapabilityError) as error:
        prior_checkpoint.verify(prior)
    assert (error.value.reason, error.value.member) == ("invalid", "project-lock")


@pytest.mark.parametrize("fault", [None, "binding", "digest", "float-schema"])
def test_converted_prior_checks_lagging_caller_own_lock(prior_checkpoint, fault):
    state = prior_checkpoint
    prior = state.capture()
    current = str(state.work.project)
    key = str(state.work.root / "lagging-caller")
    config = load_capability_config(state.manager.active_path / CONFIG)
    old_config = replace(config, source_url=NEXT_ORIGIN, source_ref="fixture-old")
    row = lagging_row(prior, key, {CORE: "0" * 64}, binding="1" * 64)
    row["profile"] = "code_app"
    lock = json.loads(captured_enrollment(old_config, row, binding=row["binding"]))
    if fault == "binding":
        lock["consumer_binding"] = "2" * 64
    elif fault == "digest":
        lock["plugins"][CORE]["sha256"] = "3" * 64
    elif fault == "float-schema":
        lock["schema_version"] = 2.0
    manager = copy(state.manager)
    manager.project_root = Path(key)
    locks = {current: prior["project_locks"][current], key: json.dumps(lock).encode()}
    captures = {
        "project_locks": locks,
        "verified_project_paths": locks.copy(),
        "verified_active_trees": locks.copy(),
    }
    if fault is None:
        assert manager._verify_converted_prior(prior | captures, client=state.client).plugins
        return
    with pytest.raises(CapabilityError) as error:
        manager._verify_converted_prior(prior | captures, client=state.client)
    assert (error.value.reason, error.value.member) == ("invalid", "current-enrollment")


def test_converted_prior_refuses_lagging_row_aliasing_current_project(guarded_prior):
    state, install, verify = guarded_prior
    prior = state.capture()
    project = state.manager.project_root
    link = project.with_name("linked-lagging-project")
    link.symlink_to(project, target_is_directory=True)
    lagging_row(prior, str(link), {CORE: "0" * 64})
    install(prior)
    with pytest.raises(CapabilityError) as error:
        verify(prior)
    assert (error.value.reason, error.value.member) == ("invalid", "registry")
    assert state.calls == []


@pytest.mark.parametrize(
    ("fault", "pair"),
    [
        ("missing-lock", ("missing", "peer-project-lock")),
        ("unverified-path", ("invalid", "project-paths")),
        ("lock-profile", ("invalid", "project-lock")),
        ("digest", ("mismatch", "registry")),
        (None, None),
    ],
)
def test_converted_plan_reactivates_peer_at_planned_commit(prior_checkpoint, fault, pair):
    state = prior_checkpoint
    prior = state.capture()
    current = str(state.work.project)
    peer = str(state.work.root / "returning-peer")
    config = load_capability_config(state.manager.active_path / CONFIG)
    captures = planning_inputs(state.work, schema=3)
    captures["registry"]["active_commit"] = REMOTE
    row = lagging_row(captures, peer, prior["registry"]["active_plugins"].copy(), commit=ACTIVE)
    row["profile"] = "code_app"
    if fault == "digest":
        row["plugins"][CORE] = "0" * 64
    lock = captured_enrollment(config, row, binding=row["binding"])
    if fault == "lock-profile":
        lock = json.dumps(json.loads(lock) | {"profile": "infra_runtime"}).encode()
    if fault != "missing-lock":
        captures["project_locks"][peer] = lock
    if fault not in ("missing-lock", "unverified-path"):
        captures["verified_project_paths"][peer] = lock
    hashes = prior["materialized_plugins"]
    args = (state.manager, config, ACTIVE, "code_app", [CORE], hashes)
    if pair:
        with pytest.raises(CapabilityError) as error:
            CapabilityManager._converted_registration_plan(*args, **captures)
        assert (error.value.reason, error.value.member) == pair
        return
    plan = CapabilityManager._converted_registration_plan(*args, **captures)
    prior["registry"], prior["bindings"] = json.loads(plan.registry), json.loads(plan.bindings)
    assert prior["registry"]["consumers"][peer] == row
    caller = captured_enrollment(
        config, prior["registry"]["consumers"][current], binding=prior["bindings"][current]
    )
    locks = {current: caller, peer: lock}
    prior.update(project_locks=locks, verified_project_paths=locks, verified_active_trees=locks)
    assert dict(state.verify(prior).plugins) == prior["registry"]["active_plugins"]


@pytest.mark.parametrize("fault", ["missing-binding", "different-binding", None])
def test_converted_plan_checks_outgoing_peer_binding(converted_plan, fault):
    work, manager, candidate = converted_plan
    captures = planning_inputs(work, schema=3)
    captures["registry"]["active_commit"] = ACTIVE
    peer = str(work.root / "outgoing-peer")
    row = lagging_row(captures, peer, {"retired-plugin": "0" * 64}, commit=ACTIVE)
    captures["project_locks"][peer] = captures["verified_project_paths"][peer] = b"{}"
    if fault == "missing-binding":
        del captures["bindings"][peer]
    elif fault == "different-binding":
        captures["bindings"][peer] = "0" * 64
    args = (candidate, REMOTE, "code_app", [CORE], {CORE: "a" * 64})
    if fault:
        with pytest.raises(CapabilityError) as error:
            manager._converted_registration_plan(*args, **captures)
        assert (error.value.reason, error.value.member) == ("invalid", "bindings")
        return
    plan = manager._converted_registration_plan(*args, **captures)
    assert json.loads(plan.registry)["consumers"][peer] == row
    assert plan.lagging_dropped == ("retired-plugin",)


def test_converted_plan_uses_pre_slice_outcome_for_older_candidate(converted_plan):
    work, manager, candidate = converted_plan
    captures = planning_inputs(work, schema=3)
    captures["registry"]["active_commit"] = ACTIVE
    key = str(work.project)
    row = lagging_row(captures, key, {CORE: "0" * 64})
    row["profile"] = "code_app"
    lock = captured_enrollment(candidate, row, binding=row["binding"])
    for field in ("project_locks", "verified_project_paths", "verified_active_trees"):
        captures[field][key] = lock
    older = replace(candidate, source_schema_version=2)
    with pytest.raises(CapabilityError, match="global consumer registry is invalid") as error:
        manager._converted_registration_plan(
            older, REMOTE, "code_app", [CORE], {CORE: "a" * 64}, **captures
        )
    assert (error.value.reason, error.value.member) == (None, None)


@pytest.mark.parametrize("field", ["url", "ref"])
def test_converted_plan_checks_participating_caller_source(converted_plan, field):
    work, manager, candidate = converted_plan
    captures = planning_inputs(work, schema=3)
    captures["registry"]["active_commit"] = ACTIVE
    key = str(work.project)
    row = lagging_row(captures, key, {CORE: "a" * 64}, commit=ACTIVE)
    row["profile"] = "code_app"
    lock = json.loads(captured_enrollment(candidate, row, binding=row["binding"]))
    lock["source"][field] = NEXT_ORIGIN if field == "url" else "fixture-old"
    for capture_field in ("project_locks", "verified_project_paths", "verified_active_trees"):
        captures[capture_field][key] = json.dumps(lock).encode()
    with pytest.raises(CapabilityError) as error:
        manager._converted_registration_plan(
            candidate, ACTIVE, "code_app", [CORE], {CORE: "a" * 64}, **captures
        )
    assert (error.value.reason, error.value.member) == ("invalid", "current-enrollment")


@pytest.mark.parametrize("pin", [ACTIVE, REMOTE], ids=["same-commit", "return"])
def test_converted_plan_keeps_path_attestation_pair_for_peer(prior_checkpoint, pin):
    state = prior_checkpoint
    prior = state.capture()
    peer = str(state.work.root / "attested-peer")
    config = load_capability_config(state.manager.active_path / CONFIG)
    captures = planning_inputs(state.work, schema=3)
    captures["registry"]["active_commit"] = pin
    row = lagging_row(captures, peer, prior["registry"]["active_plugins"].copy(), commit=ACTIVE)
    row["profile"] = "code_app"
    captures["project_locks"][peer] = captured_enrollment(config, row, binding=row["binding"])
    captures["verified_project_paths"].pop(peer, None)
    hashes = prior["materialized_plugins"]
    with pytest.raises(CapabilityError) as error:
        CapabilityManager._converted_registration_plan(
            state.manager, config, ACTIVE, "code_app", [CORE], hashes, **captures
        )
    assert (error.value.reason, error.value.member) == ("invalid", "project-paths")


class ConvertedGuardClock:
    def __init__(self):
        self.now = 10.0
        self.sleeps = []

    def monotonic(self):
        return self.now

    def sleep(self, delay):
        assert delay > 0
        assert len(self.sleeps) < 5, "guard wait did not stop"
        self.sleeps.append(delay)
        self.now += delay


def test_converted_guard_waits_then_acquires_after_peer_release(converted_guard, monkeypatch):
    work, manager, _ = converted_guard
    lock = work.capability / ".apply.lock"
    lock.mkdir()
    clock = ConvertedGuardClock()
    parent_fds = []
    mkdir = os.mkdir

    def anchored_mkdir(path, *args, dir_fd=None, **kwargs):
        assert path == lock.name
        assert os.path.samestat(os.fstat(dir_fd), work.capability.stat())
        parent_fds.append(dir_fd)
        return mkdir(path, *args, dir_fd=dir_fd, **kwargs)

    def release_peer(delay):
        clock.sleep(delay)
        assert lock.is_dir()
        if len(clock.sleeps) == 2:
            lock.rmdir()

    monkeypatch.setattr(os, "mkdir", anchored_mkdir)
    with manager._converted_apply_guard(
        wait_bound=1, monotonic=clock.monotonic, sleep=release_peer
    ):
        assert lock.is_dir()
    assert len(parent_fds) == 3
    assert len(set(parent_fds)) == 1
    assert len(clock.sleeps) == 2
    assert clock.sleeps[1] > clock.sleeps[0]
    assert not lock.exists()


def test_converted_guard_busy_after_bound_keeps_occupied_guard(converted_guard, monkeypatch):
    work, manager, _ = converted_guard
    lock = work.capability / ".apply.lock"
    lock.write_bytes(b"fixture peer guard")
    original = lock.stat()
    clock = ConvertedGuardClock()
    bound = 0.031
    attempts = []
    mkdir, open_fd = os.mkdir, os.open

    def track_mkdir(path, *args, **kwargs):
        assert path == lock.name
        assert clock.monotonic() < 10 + bound
        attempts.append(path)
        return mkdir(path, *args, **kwargs)

    def open_read_only(path, flags, *args, **kwargs):
        assert not flags & (os.O_ACCMODE | os.O_CREAT | os.O_TRUNC)
        return open_fd(path, flags, *args, **kwargs)

    with monkeypatch.context() as patch:
        patch.setattr(os, "mkdir", track_mkdir)
        patch.setattr(os, "open", open_read_only)
        for operation in ("rmdir", "unlink", "remove", "rename", "replace"):
            patch.setattr(os, operation, unexpected)
        with (
            pytest.raises(CapabilityError, match=r"\.apply\.lock") as error,
            manager._converted_apply_guard(
                wait_bound=bound, monotonic=clock.monotonic, sleep=clock.sleep
            ),
        ):
            unexpected()
    assert (error.value.reason, error.value.member) == ("busy", "apply-lock")
    assert sum(clock.sleeps) == pytest.approx(bound)
    assert len(attempts) == len(clock.sleeps) > 1
    assert os.path.samestat(lock.stat(), original)
    assert lock.read_bytes() == b"fixture peer guard"


def test_converted_guard_non_contention_error_stays_invalid_without_wait(
    converted_guard, monkeypatch
):
    work, manager, _ = converted_guard
    clock = ConvertedGuardClock()
    failure = PermissionError("fixture mkdir denied")

    def denied(path, *, dir_fd):
        assert path == ".apply.lock"
        assert os.path.samestat(os.fstat(dir_fd), work.capability.stat())
        raise failure

    monkeypatch.setattr(os, "mkdir", denied)
    with (
        pytest.raises(CapabilityError) as error,
        manager._converted_apply_guard(wait_bound=1, monotonic=clock.monotonic, sleep=unexpected),
    ):
        unexpected()
    assert (error.value.reason, error.value.member) == ("invalid", "apply-lock")
    assert error.value.__cause__ is failure


def test_converted_guard_rechecks_home_identity_between_attempts(converted_guard):
    work, manager, _ = converted_guard
    lock = work.capability / ".apply.lock"
    lock.mkdir()
    parked = work.root / "parked"
    clock = ConvertedGuardClock()

    def swap_home(delay):
        clock.sleep(delay)
        work.capability.rename(parked)
        (parked / lock.name).rmdir()
        work.capability.mkdir()
        lock.write_bytes(b"fixture replacement guard")

    with (
        pytest.raises(CapabilityError) as error,
        manager._converted_apply_guard(wait_bound=1, monotonic=clock.monotonic, sleep=swap_home),
    ):
        unexpected()
    assert (error.value.reason, error.value.member) == ("mismatch", "capability-home")
    assert len(clock.sleeps) == 1
    assert not (parked / lock.name).exists()
    assert lock.read_bytes() == b"fixture replacement guard"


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


def assert_prepared(fixture, commit, fetches, *, union=(CORE,)):
    [(verified, admission, export)] = fixture.continued
    capture, plan = verified
    assert plan.approval_id == fixture.state.approval_id
    assert capture.active is not None
    assert admission.inputs["fetched_commit"] == commit
    assert admission.plan.registration_union == tuple(sorted(union))
    assert fixture.state.work.fetches == fetches
    assert fixture.trace[0][0] == "prior"
    assert fixture.trace[-2:] == [("admit", commit), ("continue", commit)]
    assert not export.exists() and not fixture.guard.exists()
    return json.loads(admission.plan.registry)


def test_converted_locked_sync_apply_preflight(prepared_candidate):
    fixture = prepared_candidate
    work = fixture.state.work
    prior = fixture.enroll(fixture.state.capture())
    config = json.loads((work.project / CONFIG).read_bytes())
    config["source"] = {"url": NEXT_ORIGIN, "ref": "fixture-other"}
    put(work.project, CONFIG, config)
    git_calls = []

    def git(argv, **kwargs):
        git_calls.append(argv)
        return work.run(argv, **kwargs)

    fixture.prepare(prior, "sync", git=git)
    assert_prepared(fixture, ACTIVE, [ACTIVE])
    assert work.resolutions == [ORIGIN]
    assert git_calls[0][4:6] == ["refs/heads/main", "refs/tags/main"]
    assert [argv[-1] for argv in git_calls if argv[1:3] == ["remote", "add"]] == [ORIGIN]
    assert fixture.state.manager.config.source_schema_version == 1


def test_converted_provider_update_apply_preflight(prepared_candidate):
    fixture = prepared_candidate
    prior = fixture.enroll(fixture.state.capture())
    fixture.prepare(prior, "update")
    assert_prepared(fixture, REMOTE, [REMOTE, REMOTE], union=(CORE, PEER))


@pytest.mark.parametrize("prepared", [True, False], ids=["prepared", "standalone"])
def test_converted_candidate_ref_change_uses_only_guarded_enrollment(prepared_candidate, prepared):
    fixture = prepared_candidate
    state, work = fixture.state, fixture.state.work
    prior = fixture.enroll(state.capture())
    config = json.loads((work.next_provider / CONFIG).read_bytes())
    config["source"]["ref"] = "fixture-next"
    path = put(work.next_provider, CONFIG, config)
    key = str(work.project)
    if prepared:
        fixture.prepare(prior, "update")
        registry = assert_prepared(fixture, REMOTE, [REMOTE, REMOTE], union=(CORE, PEER))
        assert registry["consumers"][key]["binding"] == prior["bindings"][key]
        return

    candidate = load_capability_config(path, skip_inline_acknowledgements=True)
    captures = {key: prior[key] for key in module._ConvertedCaptures.__annotations__}
    captures["verified_active_trees"] = {key: prior["project_locks"][key]}
    matching = replace(candidate, source_ref="main")
    args = (REMOTE, "code_app", [CORE, PEER], prior["materialized_plugins"])
    plan = state.manager._converted_registration_plan(matching, *args, **captures)
    assert plan.registration_union == (PEER, CORE)
    with pytest.raises(CapabilityError) as error:
        state.manager._converted_registration_plan(candidate, *args, **captures)
    assert (error.value.reason, error.value.member) == ("invalid", "current-enrollment")


@pytest.mark.parametrize(
    ("fault", "pair"),
    [
        ("collision", ("collision", "standalone-skills")),
        ("missing-path", ("missing", "AGENTS.md")),
        ("agent", ("diverged", ".claude/agents/fixture-0.md")),
        ("command", ("diverged", COMMAND)),
    ],
)
def test_converted_prepared_preflight_refuses_project_conflicts(
    prepared_candidate, monkeypatch, fault, pair
):
    fixture = prepared_candidate
    work = fixture.state.work
    prior = fixture.enroll(fixture.state.capture(empty=True))
    if fault == "collision":
        put(work.project, f".claude/skills/{CORE}/SKILL.md", "# Collision\n")
    elif fault == "missing-path":
        (work.project / pair[1]).unlink()
    else:
        put(work.project, pair[1], "# Changed locally\n")

    monkeypatch.setattr(CapabilityManager, "_converted_guarded_admission", unexpected)
    with pytest.raises(CapabilityError) as error:
        fixture.prepare(prior, "update")
    assert (error.value.reason, error.value.member) == pair
    assert work.fetches == [REMOTE, REMOTE]
    assert not fixture.continued and not any(event == "admit" for event, _ in fixture.trace)


def test_converted_prepared_locked_sync_propagates_missing_plugin(prepared_candidate, monkeypatch):
    fixture = prepared_candidate
    prior = fixture.state.capture()
    config = json.loads(prior["active_config"])
    config["profiles"]["packs"]["code_app"]["plugins"].append(PEER)
    data = json.dumps(config).encode()
    receipt = json.loads(prior["receipt"])
    receipt["config_sha256"] = hashlib.sha256(data).hexdigest()
    prior.update(active_config=data, receipt=json.dumps(receipt).encode())
    fixture.enroll(prior)

    monkeypatch.setattr(CapabilityManager, "_converted_guarded_admission", unexpected)
    with pytest.raises(CapabilityError) as error:
        fixture.prepare(prior, "sync")
    assert (error.value.reason, error.value.member) == ("missing", PEER)
    assert not fixture.state.work.fetches
    assert not fixture.continued and not any(event == "admit" for event, _ in fixture.trace)


@pytest.mark.parametrize("operation", ["update", "sync"])
@pytest.mark.parametrize("order", [(0, 1), (1, 0)])
def test_converted_active_commit_peer_catch_up_apply_preflight(
    prepared_candidate, operation, order
):
    fixture = prepared_candidate
    prior = fixture.enroll(fixture.state.capture(), lagging=True, peers=order)
    fixture.prepare(prior, operation)
    registry = assert_prepared(fixture, ACTIVE, [ACTIVE])
    key = str(fixture.state.work.project)
    assert registry["consumers"][key]["commit"] == ACTIVE
    assert {k: v for k, v in registry["consumers"].items() if k != key} == {
        k: v for k, v in prior["registry"]["consumers"].items() if k != key
    }


def test_converted_current_caller_applies_with_two_lagging_peers(prepared_candidate, monkeypatch):
    fixture = prepared_candidate
    prior = fixture.enroll(fixture.state.capture(), peers=(0, 1))
    open_file = os.open

    def reject_lagging_peer(path, *args, **kwargs):
        assert not any(part in {"lagging-0", "lagging-1"} for part in Path(path).parts)
        return open_file(path, *args, **kwargs)

    monkeypatch.setattr(os, "open", reject_lagging_peer)
    fixture.prepare(prior, "update")
    registry = assert_prepared(fixture, REMOTE, [REMOTE, REMOTE], union=(CORE, PEER))
    assert registry["consumers"][str(fixture.state.work.project)]["commit"] == REMOTE


@pytest.mark.parametrize("fault", ["fetch-head", "native-record"])
def test_converted_apply_refuses_bad_candidate_before_verifier(prepared_candidate, fault):
    fixture = prepared_candidate
    work = fixture.state.work
    prior = fixture.enroll(fixture.state.capture(empty=True))
    if fault == "native-record":
        put(work.next_provider, LOCK, {"native_artifacts": {"broken": []}})

    def git(argv, **kwargs):
        if fault == "fetch-head" and "fetch" in argv and argv[-1] == REMOTE:
            work.fetches.append(REMOTE)
            return subprocess.CompletedProcess(argv, 1, "", "fixture fetch refused")
        return work.run(argv, **kwargs)

    with pytest.raises(CapabilityError) as error:
        fixture.prepare(prior, "sync", git=git)
    if fault == "fetch-head":
        assert "does not match required commit" in str(error.value)
        assert work.fetches == [REMOTE, "main"]
        assert fixture.trace[-1] == ("git", "rev-parse")
    else:
        assert (error.value.reason, error.value.member) == ("invalid", "native-artifacts")
    assert fixture.state.calls == [] and not fixture.continued
    assert not any(event == "admit" for event, _ in fixture.trace)
    assert not work.scratch.exists() and not fixture.guard.exists()


@pytest.mark.parametrize(
    "member", ["registry_path", "active_receipt_path", "active-config", "lock_path"]
)
def test_converted_apply_refuses_changed_selector_snapshot(prepared_candidate, member):
    fixture = prepared_candidate
    manager, work = fixture.state.manager, fixture.state.work
    prior = fixture.enroll(fixture.state.capture(), lagging=True)
    path = manager.active_path / CONFIG if member == "active-config" else getattr(manager, member)

    def git(argv, **kwargs):
        if "checkout" in argv:
            path.write_bytes(path.read_bytes() + b"\n")
        return work.run(argv, **kwargs)

    with pytest.raises(CapabilityError) as error:
        fixture.prepare(prior, "sync", git=git)
    assert (error.value.reason, error.value.member) == ("mismatch", "prior-state")
    assert not fixture.continued and not any(event == "admit" for event, _ in fixture.trace)
    assert not work.scratch.exists() and not fixture.guard.exists()


def test_converted_waiting_apply_reselects_after_peer_commit(prepared_candidate):
    fixture = prepared_candidate
    state = fixture.state
    work, manager = state.work, state.manager
    prior = state.capture()
    current = str(work.project)
    peer = str(work.root / "advancing-peer")
    registry = prior["registry"]
    row = {**registry["consumers"][current], "binding": "b" * 64}
    registry["consumers"][peer] = row
    prior["bindings"][peer] = row["binding"]
    config = load_capability_config(manager.active_path / CONFIG)
    lock = captured_enrollment(config, row, binding=row["binding"])
    prior["project_locks"][peer] = prior["verified_project_paths"][peer] = lock
    peer_lock = put(Path(peer), LOCK, lock.decode())
    fixture.enroll(prior)
    state.client.preview = lambda proof: fixture.trace.append(("preview", proof["fetched_commit"]))
    preview_manager = work.manager(state.client, git=GitClient(work.run))
    result = preview_manager.update()
    assert result["ready_to_apply"] and result["required_commit"] == REMOTE
    assert work.fetches == [REMOTE, REMOTE]
    work.fetches.clear()
    before = deepcopy(prior)
    clock = ConvertedGuardClock()
    landed = "d" * 40
    state.metadata["export_commit"] = landed
    fixture.guard.mkdir()

    def peer_lands(delay):
        clock.sleep(delay)
        registry = json.loads(manager.registry_path.read_bytes())
        row = registry["consumers"][peer]
        row["commit"] = landed
        registry["active_commit"] = landed
        peer_lock.write_bytes(captured_enrollment(config, row, binding=row["binding"]))
        receipt = json.loads(manager.active_receipt_path.read_bytes())
        receipt.update(commit=landed, export_commit=landed)
        put(work.capability, manager.active_receipt_path.name, receipt)
        put(work.capability, manager.registry_path.name, registry)
        put(
            work.capability,
            manager.consumer_bindings_path.name,
            {"schema_version": 1, "consumers": prior["bindings"]},
        )
        fixture.guard.rmdir()

    fixture.prepare(prior, "update", wait_bound=1, monotonic=clock.monotonic, sleep=peer_lands)
    assert len(clock.sleeps) == 1 and prior == before
    assert fixture.trace.pop(0) == ("preview", REMOTE)
    assert_prepared(fixture, landed, [landed])


def test_converted_preview_does_not_authorize_prepared_apply(prepared_candidate):
    fixture = prepared_candidate
    state, work = fixture.state, fixture.state.work
    prior = fixture.enroll(state.capture(empty=True))
    state.client.preview = lambda proof: fixture.trace.append(("preview", proof["fetched_commit"]))
    preview_manager = work.manager(state.client, git=GitClient(work.run))
    result = preview_manager.sync()
    assert result["ready_to_apply"] and "approval_id" not in result
    with pytest.raises(CapabilityError, match="converted apply"):
        preview_manager.sync(apply=True)
    with pytest.raises(CapabilityError) as error:
        fixture.prepare(prior, "sync", refuse=True)
    assert (error.value.reason, error.value.member) == ("mismatch", "fixture-selection")
    assert fixture.trace[0] == ("preview", REMOTE)
    assert fixture.trace[1][0] == "prior"
    assert fixture.trace[-1] == ("admit", REMOTE)
    assert work.fetches == [REMOTE, REMOTE]
    assert not fixture.continued and not work.scratch.exists() and not fixture.guard.exists()


def test_converted_prepared_refuses_peer_lock_aliasing_caller_lock(prepared_candidate):
    fixture = prepared_candidate
    work = fixture.state.work
    prior = fixture.state.capture()
    current = str(work.project)
    peer = str(work.root / "linked-peer")
    row = prior["registry"]["consumers"][current]
    prior["registry"]["consumers"][peer] = dict(row)
    prior["bindings"][peer] = row["binding"]
    fixture.enroll(prior)
    (Path(peer) / LOCK).parent.mkdir(parents=True)
    os.link(work.project / LOCK, Path(peer) / LOCK)
    with pytest.raises(CapabilityError) as error:
        fixture.prepare(prior, "update")
    assert (error.value.reason, error.value.member) == ("invalid", "project-lock")
    assert not any(step[0] == "admit" for step in fixture.trace)
    assert not fixture.continued


def test_converted_prepared_ignores_supplied_lock_maps(prepared_candidate):
    fixture = prepared_candidate
    prior = fixture.enroll(fixture.state.capture())
    stray = str(fixture.state.work.root / "unregistered-root")
    prior["project_locks"][stray] = prior["verified_project_paths"][stray] = b"{}"
    fixture.prepare(prior, "update")
    assert fixture.continued


@pytest.fixture
def prepared_publication(prepared_candidate, monkeypatch):
    fixture = prepared_candidate
    work, manager, client = fixture.state.work, fixture.state.manager, fixture.state.client
    trace, published, captured = [], [], []
    backup = work.capability / ".active.previous"
    stage_parent = work.capability / "stage"
    guard = CapabilityManager._converted_apply_guard
    calls = []
    exported_tree = None

    def acquire(owner, **kwargs):
        calls.append(owner)
        assert not fixture.guard.exists()
        return guard(owner, **kwargs)

    def verify(approval_id, copy, tree):
        assert fixture.guard.is_dir() and approval_id == "f" * 64
        assert tree["plugin_paths"] == {name: f"plugins/{name}" for name in (CORE, PEER)}
        trace.append(copy)
        assert (tree["root"] == manager.active_path) == (copy == "published")
        if copy == "published":
            for name, relative in tree["plugin_paths"].items():
                if module._tree_digest(tree["root"] / relative) != module._tree_digest(
                    exported_tree / relative
                ):
                    raise HostApprovalRefusal("mismatch", name)

    def inherit(path):
        assert path == manager.active_path and fixture.guard.is_dir()
        assert captured[0].published == module._directory_identity(path)
        trace.append("acl")

    publication = SimpleNamespace(reader=unexpected, probe=unexpected)

    def run(verified, admission, export, *, inputs, lease=None, **evidence):
        nonlocal exported_tree
        exported_tree = export
        captured.append(verified[0])
        owner = lease.owner if lease is not None else manager
        published.append(
            owner._converted_publish_candidate(
                verified[0], admission, export, inputs=inputs, lease=lease, **evidence
            )
        )

    publication.run = run
    monkeypatch.setattr(CapabilityManager, "_converted_apply_guard", acquire)
    monkeypatch.setattr(client, "verify_bytes", verify, raising=False)
    monkeypatch.setattr(module, "make_tree_inherit_parent", inherit)
    monkeypatch.setattr(os, "replace", fixture.state.recovery_writers[1])
    return SimpleNamespace(
        fixture=fixture,
        run=lambda prior, operation="update": fixture.prepare(
            prior, operation, publication=publication
        ),
        publication=publication,
        work=work,
        manager=manager,
        client=client,
        stage_parent=stage_parent,
        backup=backup,
        trace=trace,
        published=published,
        captured=captured,
        calls=calls,
    )


def test_converted_prepared_publication_borrows_lease(prepared_publication):
    route = prepared_publication
    prior = route.fixture.enroll(route.fixture.state.capture(empty=True))
    route.run(prior)
    assert len(route.calls) == 1 and route.calls[0] is not route.manager
    assert route.trace == ["staged", "acl", "published"]
    assert not route.fixture.guard.exists() and not route.backup.exists()
    assert not list(route.stage_parent.iterdir())
    assert route.captured[0].published == module._directory_identity(route.manager.active_path)


@pytest.mark.parametrize("shape", ["directory", "file", "dangling"])
def test_converted_prepared_publication_refuses_backup(prepared_publication, monkeypatch, shape):
    route = prepared_publication
    prior = route.fixture.enroll(route.fixture.state.capture())
    if shape == "directory":
        put(route.backup, "survivor", "fixture")
    elif shape == "file":
        route.backup.write_text("fixture")
    else:
        route.backup.symlink_to(route.work.root / "missing")
    before = recovery_tree(route.backup)
    active = snapshot(route.manager.active_path)
    monkeypatch.setattr(os, "replace", unexpected)
    with pytest.raises(CapabilityError, match=r"\.active\.previous") as error:
        route.run(prior)
    assert (error.value.reason, error.value.member) == ("invalid", "active-backup")
    assert recovery_tree(route.backup) == before
    assert snapshot(route.manager.active_path) == active
    assert not list(route.stage_parent.iterdir())


@pytest.mark.parametrize(
    ("fault", "pair"),
    [
        ("move", ("invalid", "active-backup")),
        ("move-after", ("invalid", "active-backup")),
        ("publish", ("invalid", "published")),
        ("publish-after", ("invalid", "published")),
        ("acl", ("invalid", "published")),
        ("verifier", ("mismatch", PEER)),
        ("config", ("mismatch", CONFIG)),
        ("plugins", ("mismatch", PEER)),
        ("marketplace", ("mismatch", module._MARKETPLACE_PATHS[0])),
    ],
)
def test_converted_prepared_publication_restores_checkpoint(
    prepared_publication, monkeypatch, fault, pair
):
    route = prepared_publication
    prior = route.fixture.enroll(route.fixture.state.capture())
    active, backup = route.manager.active_path, route.backup
    before, identity = recovery_tree(active), module._directory_identity(active)
    rename, inherit, verify = os.replace, module.make_tree_inherit_parent, route.client.verify_bytes
    events = []

    def replace_tree(source, target):
        if target == backup:
            events.append("move")
            assert not route.captured[0].moved
            step = "move"
        elif source != backup and target == active:
            events.append("publish")
            assert route.captured[0].moved
            assert route.captured[0].published is None
            step = "publish"
        else:
            assert source == backup and target == active
            assert route.fixture.guard.is_dir() and list(route.stage_parent.iterdir())
            events.append("restore")
            step = "restore"
        if fault == step:
            raise OSError("fixture rename refusal")
        rename(source, target)
        if fault == step + "-after":
            raise OSError("fixture rename applied before error")

    def acl(path):
        inherit(path)
        if fault == "acl":
            raise OSError("fixture ACL refusal")

    def verdict(approval_id, copy, tree):
        if copy == "published" and fault == "plugins":
            put(active, f"plugins/{PEER}/skills/{PEER}/SKILL.md", "fixture changed")
        verify(approval_id, copy, tree)
        if copy == "published":
            if fault == "verifier":
                raise HostApprovalRefusal(*pair)
            if fault in {"config", "marketplace"}:
                path = active / pair[1]
                path.write_bytes(path.read_bytes() + b"\n")

    monkeypatch.setattr(os, "replace", replace_tree)
    monkeypatch.setattr(module, "make_tree_inherit_parent", acl)
    monkeypatch.setattr(route.client, "verify_bytes", verdict)
    with pytest.raises(CapabilityError) as error:
        route.run(prior)
    assert (error.value.reason, error.value.member) == pair
    assert events == {
        "move": ["move"],
        "move-after": ["move", "restore"],
    }.get(fault, ["move", "publish", "restore"])
    assert recovery_tree(active) == before and module._directory_identity(active) == identity
    assert not backup.exists() and not list(route.stage_parent.iterdir())
    assert not route.fixture.guard.exists() and not route.published


def test_converted_stage_refusal_removes_owned_view_only(prepared_publication, monkeypatch):
    from mir.core.capabilities import native

    route = prepared_publication
    prior = route.fixture.enroll(route.fixture.state.capture())
    data = b"fixture artifact"
    url = "https://example.invalid/fixture"
    record = {
        "plugin": CORE,
        "install_path": "bin/fixture",
        "targets": {
            "aarch64-apple-darwin": {
                "url": url,
                "sha256": hashlib.sha256(data).hexdigest(),
                "size": len(data),
            }
        },
    }
    put(route.work.next_provider, LOCK, {"native_artifacts": {"fixture": record}})
    foreign_stage = put(route.stage_parent, "apply-foreign/keep", "fixture stage")
    foreign_view = put(route.work.export_root, "native-check-foreign/keep", "fixture view")
    allocated, reads = [], []
    allocate = native.tempfile.mkdtemp

    def allocate_owned(*args, **kwargs):
        path = allocate(*args, **kwargs)
        if kwargs.get("prefix", "").startswith(("apply-", "native-check-")):
            allocated.append(Path(path))
        return path

    def read(location, size):
        reads.append((location, size))
        return data

    def refuse(_approval, copy, tree):
        assert copy == "staged" and tree["root"].parent == allocated[-2]
        assert (tree["root"] / f"plugins/{CORE}/bin/fixture").read_bytes() == data
        raise HostApprovalRefusal("mismatch", CORE)

    route.publication.reader = read
    monkeypatch.setattr(native.tempfile, "mkdtemp", allocate_owned)
    monkeypatch.setattr(route.client, "verify_bytes", refuse)
    active = snapshot(route.manager.active_path)
    with pytest.raises(CapabilityError) as error:
        route.run(prior)
    assert (error.value.reason, error.value.member) == ("mismatch", CORE)
    assert reads == [(url, len(data))]
    assert len(allocated) == 2 and all(not path.exists() for path in allocated)
    assert foreign_stage.read_text() == "fixture stage"
    assert foreign_view.read_text() == "fixture view"
    assert snapshot(route.manager.active_path) == active and not route.backup.exists()


def test_converted_published_inventory_verifies_on_next_prior(
    prepared_publication, guarded_prior, monkeypatch
):
    route = prepared_publication
    state, _, verify = guarded_prior
    prior = route.fixture.enroll(state.capture())
    peer = str(route.work.root / "lagging-peer")
    row = lagging_row(prior, peer, {"retired": "0" * 64})
    put(route.work.capability, "consumers.json", prior["registry"])
    route.manager.consumer_bindings_path.write_text(
        json.dumps({"schema_version": 1, "consumers": prior["bindings"]})
    )
    state_paths = (
        route.manager.active_receipt_path,
        route.manager.registry_path,
        route.manager.consumer_bindings_path,
        route.manager.lock_path,
    )
    before = [path.read_bytes() for path in state_paths]
    route.run(prior, "sync")
    assert before == [path.read_bytes() for path in state_paths]
    ((_, admission, _),) = route.fixture.continued
    (checkpoint,) = route.published
    assert admission.plan.registration_union == (CORE,)
    assert checkpoint["config"] == (route.work.provider / CONFIG).read_bytes()
    assert checkpoint["plugins"].keys() == {CORE, PEER}
    assert checkpoint["marketplaces"] == {
        path: module._file_digest(route.work.provider / path) for path in module._MARKETPLACE_PATHS
    }
    registry = json.loads(admission.plan.registry)
    assert registry["consumers"][peer] == row
    put(route.work.capability, "consumers.json", registry)
    receipt = json.loads(prior["receipt"])
    receipt.update(
        config_sha256=hashlib.sha256(checkpoint["config"]).hexdigest(),
        materialized_plugins=checkpoint["plugins"],
        plugins=registry["active_plugins"],
    )
    put(route.work.capability, "active.json", receipt)
    assert route.manager.active_path.is_dir() and route.backup.is_dir()
    # The test projects the later state writes. The snapshot keeps the published catalogs.
    _, rollback = verify(prior)
    assert dict(rollback.plugins) == receipt["plugins"]


def test_converted_prepared_publication_uses_mcp_source_pin(prepared_publication, monkeypatch):
    from tempfile import mkstemp

    route = prepared_publication
    prior = route.fixture.enroll(route.fixture.state.capture(empty=True))
    export = route.work.next_provider
    config = json.loads((export / CONFIG).read_bytes())
    config.pop("active_package_digest_acknowledgements")
    candidate = add_fixture_mcp(export, config)
    target = "aarch64-apple-darwin"
    data = b"fixture MCP artifact"
    url = f"https://example.invalid/fixture/download/native-{LOCKED[:12]}/fixture"
    pin = {"url": url, "size": len(data), "sha256": hashlib.sha256(data).hexdigest()}
    record = {"plugin": MCP_NAME, "install_path": "bin/mir-mcp", "targets": {target: pin}}
    put(export, LOCK, {"source": {"commit": LOCKED}, "native_artifacts": {MCP_NAME: record}})
    events = []

    def read(location, size):
        assert (location, size) == (url, len(data))
        return data

    def verify(approval_id, copy, tree):
        assert approval_id == "f" * 64 and route.fixture.guard.is_dir()
        assert tree["plugin_paths"] == candidate.plugins
        plugin = tree["root"] / candidate.plugins[MCP_NAME]
        assert (plugin / "bin/mir-mcp").read_bytes() == data
        for runtime in ("claude", "codex"):
            declaration = json.loads((plugin / f".mcp.{runtime}.json").read_bytes())
            assert declaration["mcpServers"][MCP_NAME]["command"].endswith("/bin/mir-mcp")
        events.append(copy)

    def probe(argv, *, cwd, env, **kwargs):
        assert route.fixture.guard.is_dir() and env == {}
        assert cwd.is_relative_to(route.stage_parent)
        assert argv == [str(cwd / "bin/mir-mcp"), "--mir-warmup"]
        events.append("probe")
        return subprocess.CompletedProcess(argv, 0)

    route.publication.reader, route.publication.probe = read, probe
    monkeypatch.setattr(module.tempfile, "mkstemp", mkstemp, raising=False)
    monkeypatch.setattr(module, "_atomic_write_bytes", route.fixture.state.recovery_writers[0])
    monkeypatch.setattr(route.client, "verify_bytes", verify)
    route.run(prior)
    ((_, admission, _),) = route.fixture.continued
    assert admission.inputs["fetched_commit"] == REMOTE != LOCKED
    assert events == ["staged", "probe", "staged", "published"]
    assert route.published and not list(route.stage_parent.iterdir())


@pytest.mark.parametrize("step", ["move", "publish"])
@pytest.mark.parametrize("failures", [1, 2, None], ids=["retry", "late", "pending"])
def test_converted_prepared_publication_recovers_unobservable_rename(
    prepared_publication, monkeypatch, step, failures
):
    persistent = failures is None
    route = prepared_publication
    prior = route.fixture.enroll(route.fixture.state.capture())
    active, backup = route.manager.active_path, route.backup
    destination = backup if step == "move" else active
    before, identity = recovery_tree(active), module._directory_identity(active)
    replace_tree, lstat = os.replace, Path.lstat
    attempts, faults = [], []
    renamed = False

    def replace(source, target):
        nonlocal renamed
        assert route.fixture.guard.is_dir() and list(route.stage_parent.iterdir())
        attempts.append((source, target))
        replace_tree(source, target)
        if not renamed and target == destination:
            renamed = True
            raise OSError("fixture rename applied before error")

    def observe(path):
        if renamed and path == destination and (persistent or len(faults) < failures):
            faults.append(path)
            raise PermissionError("fixture destination unobservable")
        return lstat(path)

    with monkeypatch.context() as patch:
        patch.setattr(os, "replace", replace)
        patch.setattr(Path, "lstat", observe)
        with pytest.raises(CapabilityError, match="fixture rename applied") as error:
            route.run(prior)
    member = "active-backup" if step == "move" else "published"
    assert (error.value.reason, error.value.member) == ("invalid", member)
    assert faults and not route.published
    assert not list(route.stage_parent.iterdir()) and not route.fixture.guard.exists()
    if persistent:
        assert destination in route.captured[0].uncertain
        assert any(
            "publication recovery incomplete" in note and str(destination) in note
            for note in error.value.__notes__
        )
        assert (backup, active) not in attempts
        assert recovery_tree(backup) == before
    else:
        assert not route.captured[0].uncertain
        assert attempts[-1] == (backup, active)
        assert recovery_tree(active) == before and module._directory_identity(active) == identity
        assert not backup.exists()


@pytest.mark.parametrize("surface", ["active", "staged"])
def test_converted_prepared_publication_refuses_changed_identity_before_rename(
    prepared_publication, monkeypatch, surface
):
    route = prepared_publication
    prior = route.fixture.enroll(route.fixture.state.capture())
    active = route.manager.active_path
    before = snapshot(active)
    staged = None
    staged_reads = []
    verify = route.client.verify_bytes
    directory, recovery_directory = module._directory_identity, module._recovery_directory

    def verdict(approval_id, copy, tree):
        nonlocal staged
        verify(approval_id, copy, tree)
        if copy == "staged":
            staged = tree["root"]

    def stage_identity(path):
        if surface == "staged" and path == staged:
            staged_reads.append(path)
            if len(staged_reads) == 2:
                return (-1, -1)
        return directory(path)

    def active_identity(path):
        if surface == "active" and staged is not None and path == active:
            return (-1, -1)
        return recovery_directory(path)

    monkeypatch.setattr(route.client, "verify_bytes", verdict)
    monkeypatch.setattr(module, "_directory_identity", stage_identity)
    monkeypatch.setattr(module, "_recovery_directory", active_identity)
    monkeypatch.setattr(os, "replace", unexpected)
    with pytest.raises(CapabilityError) as error:
        route.run(prior)
    member = "published" if surface == "active" else "staged"
    assert (error.value.reason, error.value.member) == ("mismatch", member)
    assert snapshot(active) == before and not route.backup.exists()
    assert not route.published and not list(route.stage_parent.iterdir())


def test_converted_prepared_publication_refuses_drift_from_captured_digest(
    prepared_publication, monkeypatch
):
    route = prepared_publication
    prior = route.fixture.enroll(route.fixture.state.capture())
    publish = CapabilityManager._converted_publish_candidate

    def changed_export(owner, state, admission, export, **kwargs):
        put(export, f"plugins/{PEER}/skills/{PEER}/SKILL.md", "changed after checkpoint")
        return publish(owner, state, admission, export, **kwargs)

    monkeypatch.setattr(CapabilityManager, "_converted_publish_candidate", changed_export)
    monkeypatch.setattr(os, "replace", unexpected)
    with pytest.raises(CapabilityError, match="plugin drift") as error:
        route.run(prior)
    assert (error.value.reason, error.value.member) == ("mismatch", PEER)
    assert not route.trace and not route.published and not list(route.stage_parent.iterdir())


def test_converted_prepared_publication_refuses_changed_identity_after_verifier(
    prepared_publication, monkeypatch
):
    route = prepared_publication
    prior = route.fixture.enroll(route.fixture.state.capture())
    active = route.manager.active_path
    before, identity = recovery_tree(active), module._directory_identity(active)
    verify, directory = route.client.verify_bytes, module._directory_identity
    verified = False

    def verdict(approval_id, copy, tree):
        nonlocal verified
        verify(approval_id, copy, tree)
        verified = copy == "published"

    def published_identity(path):
        return (-1, -1) if verified and path == active else directory(path)

    monkeypatch.setattr(module, "_directory_identity", published_identity)
    monkeypatch.setattr(route.client, "verify_bytes", verdict)
    with pytest.raises(CapabilityError, match="active changed") as error:
        route.run(prior)
    assert (error.value.reason, error.value.member) == ("mismatch", "published")
    assert route.trace == ["staged", "acl", "published"]
    assert recovery_tree(active) == before and directory(active) == identity
    assert not route.backup.exists() and not route.published


@pytest.mark.parametrize("fault", [None, "missing", "alias", "changed", "unstable"])
def test_converted_prepared_reads_peers_at_rewound_commit(prepared_candidate, monkeypatch, fault):
    fixture = prepared_candidate
    state, work = fixture.state, fixture.state.work
    prior = state.capture()
    peer = work.root / "returning-peer"
    other = work.root / "unselected-peer"
    row = lagging_row(prior, str(peer), prior["registry"]["active_plugins"].copy(), commit=LOCKED)
    row["profile"] = "code_app"
    lagging_row(prior, str(other), {CORE: "0" * 64}, commit=REMOTE)
    fixture.enroll(prior)
    config = load_capability_config(work.provider / CONFIG)
    path = peer / LOCK
    path.parent.mkdir(parents=True)
    original = captured_enrollment(config, row, binding=row["binding"])
    if fault == "alias":
        os.link(state.manager.lock_path, path)
    elif fault != "missing":
        path.write_bytes(original)
    other_lock = put(other, LOCK, "{}")
    peer_parent, other_parent = path.parent.stat(), other_lock.parent.stat()
    root, other_root = work.root.stat(), other.stat()
    before = state.manager.registry_path.read_bytes()
    events, guards, probes, reads, mutations, off_commit, planned = [], [], [], [], [], [], []
    opened = set()
    entry_identity, open_file, stream_for = module._converted_entry_identity, os.open, os.fdopen
    plan = CapabilityManager._converted_registration_plan

    def git(argv, **options):
        result = work.run(argv, **options)
        if argv[1] == "ls-remote":
            events.append("selected")
            result.stdout = f"{LOCKED}\trefs/heads/main\n"
        return result

    def observe(parent, name, **kwargs):
        pin = entry_identity(parent, name, **kwargs)
        if name == path.name and os.path.samestat(os.fstat(parent), peer_parent):
            guards.append(fixture.guard.is_dir())
            events.append("probe")
            probes.append(pin)
        return pin

    def open_selected(name, *args, **kwargs):
        parent = kwargs.get("dir_fd")
        if parent is not None:
            info = os.fstat(parent)
            if (
                (name == other.name and os.path.samestat(info, root))
                or (name == other_lock.parent.name and os.path.samestat(info, other_root))
                or (name == path.name and os.path.samestat(info, other_parent))
            ):
                off_commit.append(name)
        elif isinstance(name, (str, Path)) and other.name in Path(name).parts:
            off_commit.append(name)
        fd = open_file(name, *args, **kwargs)
        if name == path.name and parent is not None and os.path.samestat(info, peer_parent):
            guards.append(fixture.guard.is_dir())
            events.append("open")
            opened.add(fd)
        return fd

    def stream(fd, *args, **kwargs):
        handle = stream_for(fd, *args, **kwargs)
        if fd not in opened:
            return handle
        opened.remove(fd)

        def read():
            data = handle.read()
            reads.append(data)
            if fault == "unstable" or (fault == "changed" and len(reads) == 1):
                with path.open("ab") as output:
                    output.write(b"\n")
                mutations.append(True)
            return data

        return SimpleNamespace(read=read, close=handle.close)

    def plan_candidate(owner, *args, **kwargs):
        events.append("plan")
        planned.append(kwargs)
        return plan(owner, *args, **kwargs)

    monkeypatch.setattr(os, "open", open_selected)
    monkeypatch.setattr(os, "fdopen", stream)
    monkeypatch.setattr(module, "_converted_entry_identity", observe)
    monkeypatch.setattr(CapabilityManager, "_converted_registration_plan", plan_candidate)
    if fault in {"alias", "unstable"}:
        with pytest.raises(CapabilityError) as error:
            fixture.prepare(prior, "update", git=git)
        assert (error.value.reason, error.value.member) == ("invalid", "project-lock")
        assert planned == [] and not fixture.continued
        assert all(step != "admit" for step, _ in fixture.trace)
    else:
        fixture.prepare(prior, "update", git=git)
        registry = assert_prepared(fixture, LOCKED, [LOCKED, LOCKED], union=row["plugins"])
        expected = row | {"detached": True} if fault == "missing" else row
        assert registry["consumers"][str(peer)] == expected
        assert registry["consumers"][str(other)] == prior["registry"]["consumers"][str(other)]
        assert {key for key, value in registry["consumers"].items() if "detached" in value} == (
            {str(peer)} if fault == "missing" else set()
        )
        [(_, admission, _)] = fixture.continued
        assert admission.inputs["registration_union"] == sorted(row["plugins"])
        assert [event for event in fixture.trace if event[0] == "admit"] == [("admit", LOCKED)]
        [captured] = planned
        for field in ("project_locks", "verified_project_paths"):
            if fault == "missing":
                assert str(peer) not in captured[field]
            else:
                assert captured[field][str(peer)] == reads[-1]

    assert guards and all(guards)
    assert off_commit == []
    assert state.manager.registry_path.read_bytes() == before
    assert events == [
        "selected",
        *{
            None: ["probe", "open", "probe", "probe", "plan"],
            "missing": ["probe", "probe", "plan"],
            "alias": ["probe"],
            "changed": ["probe", "open", "probe", "open", "probe", "probe", "plan"],
            "unstable": ["probe", "open", "probe", "open", "probe"],
        }[fault],
    ]
    assert (probes == [None, None]) if fault == "missing" else all(probes)
    if fault == "changed":
        assert probes[0] != probes[1] == probes[2] == probes[3]
    assert (
        reads
        == {
            None: [original],
            "missing": [],
            "alias": [],
            "changed": [original, original + b"\n"],
            "unstable": [original, original + b"\n"],
        }[fault]
    )
    assert len(mutations) == {"changed": 1, "unstable": 2}.get(fault, 0)


@pytest.mark.parametrize(
    "layout",
    [
        "absent-root",
        "absent-ancestor",
        "shared-ancestor",
        "appears",
        "early",
        "swapped-ancestor",
        "symlink",
    ],
)
def test_converted_prepared_rechecks_absent_peer_checkout(prepared_candidate, monkeypatch, layout):
    fixture = prepared_candidate
    state, work = fixture.state, fixture.state.work
    prior = state.capture()
    holder = work.root / "holder"
    missing = (holder if layout == "swapped-ancestor" else work.root) / "returning"
    peer = missing if layout in {"absent-root", "appears", "early"} else missing / "peer"
    row = lagging_row(prior, str(peer), prior["registry"]["active_plugins"].copy(), commit=LOCKED)
    row["profile"] = "code_app"
    expected = {str(peer): row}
    if layout == "shared-ancestor":
        sibling = missing / "sibling"
        expected[str(sibling)] = lagging_row(
            prior, str(sibling), row["plugins"].copy(), commit=LOCKED
        )
        expected[str(sibling)]["profile"] = "code_app"
    fixture.enroll(prior)
    if layout == "swapped-ancestor":
        holder.mkdir()
    if layout == "symlink":
        missing.symlink_to(work.root / "absent-target", target_is_directory=True)
    parent_info, root_info = missing.parent.stat(), work.root.stat()
    before = {
        path: path.read_bytes()
        for path in (
            state.manager.registry_path,
            state.manager.active_receipt_path,
            state.manager.consumer_bindings_path,
            state.manager.lock_path,
        )
    }
    entry_identity, stat_entry, open_entry = module._converted_entry_identity, os.stat, os.open
    plan = CapabilityManager._converted_registration_plan
    probes, guards, swaps, holder_pins, descendant_probes, descendant_opens, planned = (
        [],
        [],
        [],
        [],
        [],
        [],
        [],
    )

    def git(argv, **options):
        result = work.run(argv, **options)
        if argv[1] == "ls-remote":
            result.stdout = f"{LOCKED}\trefs/heads/main\n"
        return result

    def target(parent, name):
        return (
            name == missing.name
            and parent is not None
            and os.path.samestat(os.fstat(parent), parent_info)
        )

    def stat_relative(name, *args, **kwargs):
        if kwargs.get("follow_symlinks") is False and target(kwargs.get("dir_fd"), name):
            guards.append(fixture.guard.is_dir())
            try:
                info = stat_entry(name, *args, **kwargs)
            except FileNotFoundError:
                probes.append(None)
                if layout == "early" and len(probes) == 1:
                    peer.mkdir(parents=True)
                    swaps.append("early")
                raise
            probes.append(info)
            return info
        return stat_entry(name, *args, **kwargs)

    def appear(parent, name, **kwargs):
        if name in {"peer", "sibling"}:
            descendant_probes.append(name)
        identity = entry_identity(parent, name, **kwargs)
        if name == holder.name and os.path.samestat(os.fstat(parent), root_info):
            holder_pins.append(identity)
        if target(parent, name) and identity is None and not swaps:
            if layout == "appears":
                peer.mkdir(parents=True)
                swaps.append("appears")
            elif layout == "swapped-ancestor":
                holder.rename(holder.with_name("holder.old"))
                holder.mkdir()
                swaps.append("swapped-ancestor")
        return identity

    def observe_open(name, *args, **kwargs):
        if isinstance(name, (str, Path)) and (
            Path(name).is_relative_to(missing) or name in {missing.name, "peer", "sibling"}
        ):
            descendant_opens.append(name)
        return open_entry(name, *args, **kwargs)

    def plan_candidate(owner, *args, **kwargs):
        planned.append(kwargs)
        return plan(owner, *args, **kwargs)

    monkeypatch.setattr(os, "stat", stat_relative)
    monkeypatch.setattr(os, "open", observe_open)
    monkeypatch.setattr(module, "_converted_entry_identity", appear)
    monkeypatch.setattr(CapabilityManager, "_converted_registration_plan", plan_candidate)
    if layout.startswith("absent-") or layout == "shared-ancestor":
        fixture.prepare(prior, "update", git=git)
        registry = assert_prepared(fixture, LOCKED, [LOCKED, LOCKED], union=row["plugins"])
        caller = str(work.project)
        consumers = prior["registry"]["consumers"] | {
            caller: prior["registry"]["consumers"][caller] | {"commit": LOCKED}
        }
        assert registry["consumers"] == consumers | {
            key: data | {"detached": True} for key, data in expected.items()
        }
        [(_, admission, _)] = fixture.continued
        assert admission.inputs["registration_union"] == sorted(row["plugins"])
        assert [event for event in fixture.trace if event[0] == "admit"] == [("admit", LOCKED)]
        [captured] = planned
        assert all(
            expected.keys().isdisjoint(captured[field])
            for field in ("project_locks", "verified_project_paths")
        )
        assert probes == [None] * (2 * len(expected))
        assert swaps == []
    else:
        with pytest.raises(CapabilityError) as error:
            fixture.prepare(prior, "update", git=git)
        assert (error.value.reason, error.value.member) == ("invalid", "project-lock")
        assert planned == [] and not fixture.continued
        assert all(step != "admit" for step, _ in fixture.trace)
        if layout == "symlink":
            [sample] = probes
            assert stat.S_ISLNK(sample.st_mode) and swaps == []
        else:
            assert swaps == [layout]
            assert len(probes) == 2 and probes[0] is None
            if layout == "swapped-ancestor":
                assert probes[1] is None
                first, final = holder_pins
                assert first == (parent_info.st_dev, parent_info.st_ino) and final != first
            else:
                assert stat.S_ISDIR(probes[1].st_mode)

    assert guards and all(guards)
    assert descendant_probes == descendant_opens == []
    assert peer.is_dir() == (layout in {"appears", "early"})
    assert all(path.read_bytes() == data for path, data in before.items())


def test_converted_prepared_refuses_exact_peer_lock_path_alias(prepared_candidate, monkeypatch):
    fixture = prepared_candidate
    state, work = fixture.state, fixture.state.work
    prior = state.capture()
    peer = work.project / "nested-peer"
    row = lagging_row(prior, str(peer), prior["registry"]["active_plugins"].copy(), commit=LOCKED)
    row["profile"] = "code_app"
    fixture.enroll(prior)
    path = put(peer, LOCK, (work.project / CONFIG).read_text())
    monkeypatch.setattr(state.manager, "config_path", path)
    peer_parent = module._directory_identity(path.parent)
    read_file = module._recovery_file
    events = []

    def git(argv, **options):
        result = work.run(argv, **options)
        if argv[1] == "ls-remote":
            events.append("selected")
            result.stdout = f"{LOCKED}\trefs/heads/main\n"
        return result

    def read(name, *, parent=None, **kwargs):
        if parent is not None and name.name == path.name:
            info = os.fstat(parent)
            if (info.st_dev, info.st_ino) == peer_parent:
                assert fixture.guard.is_dir()
                events.append("read")
        return read_file(name, parent=parent, **kwargs)

    monkeypatch.setattr(module, "_recovery_file", read)
    monkeypatch.setattr(CapabilityManager, "_converted_registration_plan", unexpected)
    with pytest.raises(CapabilityError) as error:
        fixture.prepare(prior, "update", git=git)
    assert (error.value.reason, error.value.member) == ("invalid", "project-lock")
    assert events == ["read", "selected"]
    assert not fixture.continued and all(step != "admit" for step, _ in fixture.trace)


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
def published_runtime(prepared_publication, monkeypatch):
    route = prepared_publication
    work, manager = route.work, route.manager
    claude, codex = module._RUNTIMES
    data = b"fixture warmup"
    target = "x86_64-pc-windows-msvc"
    url = "https://example.invalid/fixture"
    pin = {"url": url, "size": len(data), "sha256": hashlib.sha256(data).hexdigest()}
    record = {"plugin": CORE, "install_path": "bin/fixture", "targets": {target: pin}}
    put(
        work.next_provider,
        LOCK,
        {"source": {"commit": LOCKED}, "native_artifacts": {"tool": record}},
    )

    def exercise(prior, *, fault=None, operation="update"):
        current = prior["runtime_registration"]
        prior_names = current[claude][2] if current else ()
        fake = published_runtime_fixture(work, manager, run_prior=prior_names, fault=fault)
        old_id = module._directory_identity(manager.active_path)
        protected = (
            manager.active_receipt_path,
            manager.registry_path,
            manager.consumer_bindings_path,
            manager.lock_path,
        )
        before = [path.read_bytes() if path.exists() else None for path in protected]

        def continued(verified, admission, export, *, inputs, lease, **evidence):
            inputs = inputs._replace(runner=fake.run, target=target, probe=probe)
            owner = lease.owner
            route.captured.append(verified[0])
            monkeypatch.setattr(
                owner, "_read_preview_file", CapabilityManager._read_preview_file.__get__(owner)
            )
            route.published.append(
                owner._converted_publish_candidate(
                    verified[0],
                    admission,
                    export,
                    lease=lease,
                    inputs=inputs,
                    prior=verified[1],
                    **evidence,
                )
            )

        def verify(identifier, kind, tree):
            assert route.fixture.guard.is_dir()
            if kind != "cache":
                assert kind in {"staged", "published"}
                fake.events.append((kind,))
                if operation == "update":
                    assert (
                        tree["root"] / "plugins" / CORE / "bin/fixture.exe"
                    ).read_bytes() == data
                return
            (name,) = tree["plugin_paths"]
            path = tree["root"]
            assert tree["plugin_paths"][name] == ""
            rollback = module._directory_identity(manager.active_path) == old_id
            assert identifier == (route.fixture.state.approval_id if rollback else "f" * 64)
            assert recovery_tree(path) == recovery_tree(manager.active_path / "plugins" / name)
            fake.events.append(("cache", path, rollback))
            if fault == "replace-cache" and not rollback and path == fake.cache(codex, CORE):
                first = fake.cache(claude, CORE)
                moved = first.rename(first.with_name("original"))
                shutil.copytree(moved, first)
            if fault == "cache-refusal" and not rollback and path == fake.cache(codex, CORE):
                raise HostApprovalRefusal("mismatch", CORE)

        def probe(argv, *, cwd, env, **kwargs):
            assert route.fixture.guard.is_dir() and env == {}
            rollback = module._directory_identity(manager.active_path) == old_id
            fake.events.append(("warmup", cwd, rollback))
            if rollback:
                return subprocess.CompletedProcess(argv, 0)
            assert argv == [str(cwd / "bin/fixture.exe"), "--mir-warmup"]
            assert (cwd / "bin/fixture.exe").read_bytes() == data
            return subprocess.CompletedProcess(argv, int(fault == "warmup"))

        remove_tree = module._rmtree

        def remove_for_recovery(path, **kwargs):
            if fault == "active-restore" and path == manager.active_path:
                raise OSError("fixture active recovery failure")
            return remove_tree(path, **kwargs)

        route.publication.reader = lambda location, size: data
        route.publication.run = continued
        monkeypatch.setattr(route.client, "verify_bytes", verify)
        monkeypatch.setattr(module, "_rmtree", remove_for_recovery)
        error = None
        try:
            route.run(prior, operation)
        except CapabilityError as exc:
            error = exc
        assert before == [path.read_bytes() if path.exists() else None for path in protected]
        return fake, old_id, error

    return route, exercise


@pytest.mark.parametrize("fault", [None, "replace-cache", "cache-refusal", "foreign-source"])
def test_converted_published_runtime_checks_all_cache_bytes_before_warmup(published_runtime, fault):
    route, exercise = published_runtime
    prior = route.fixture.enroll(route.fixture.state.capture(empty=True))
    runtime, old_id, error = exercise(prior, fault=fault)
    kinds = [event[0] for event in runtime.events]
    assert kinds[:3] == ["staged", "published", "mutate"]
    if fault is None:
        assert error is None
        assert kinds[-6:] == ["cache"] * 4 + ["warmup"] * 2
        assert route.published[0]["registration"]["evidence"].keys() == runtime.names.keys()
    else:
        assert error is not None and "warmup" not in kinds
        assert module._directory_identity(route.manager.active_path) == old_id
        assert all(not names for names in runtime.names.values())
        assert all(source is None for source in runtime.markets.values())


def test_converted_runtime_registration_rolls_back_only_attempted_runtimes(published_runtime):
    route, exercise = published_runtime
    prior = route.fixture.enroll(route.fixture.state.capture())
    runtime, old_id, error = exercise(prior, fault="first-argv")
    claude, codex = module._RUNTIMES
    assert (error.reason, error.member) == ("invalid", claude)
    mutations = [event for event in runtime.events if event[0] == "mutate"]
    assert [event[1:3] for event in mutations] == [(claude, False)] + [(claude, True)] * 4
    assert runtime.names == {claude: {CORE}, codex: {CORE}}
    assert ("cache", runtime.cache(claude, CORE), True) in runtime.events
    assert not any(event[0] == "warmup" for event in runtime.events)
    assert module._directory_identity(route.manager.active_path) == old_id


def test_converted_runtime_restore_requires_recovered_active_identity(published_runtime):
    route, exercise = published_runtime
    prior = route.fixture.enroll(route.fixture.state.capture())
    runtime, old_id, error = exercise(prior, fault="active-restore")
    claude, _ = module._RUNTIMES
    assert (error.reason, error.member) == ("invalid", claude)
    assert [event[1:3] for event in runtime.events if event[0] == "mutate"] == [(claude, False)]
    assert not runtime.names[claude]
    assert any(claude in note for note in error.__notes__)
    assert module._directory_identity(route.backup) == old_id


def test_converted_runtime_warmup_failure_compensates_without_warming_prior(published_runtime):
    route, exercise = published_runtime
    prior = route.fixture.enroll(route.fixture.state.capture())
    runtime, old_id, error = exercise(prior, fault="warmup")
    assert (error.reason, error.member) == ("invalid", CORE)
    assert [event[2] for event in runtime.events if event[0] == "warmup"] == [False]
    assert all(names == {CORE} for names in runtime.names.values())
    assert [event[2] for event in runtime.events if event[0] == "cache"][-2:] == [True, True]
    assert module._directory_identity(route.manager.active_path) == old_id


def test_converted_runtime_registration_keeps_lagging_peer_name(published_runtime, guarded_prior):
    route, exercise = published_runtime
    state, _, _ = guarded_prior
    prior = state.capture()
    lagging_row(prior, str(route.work.root / "lagging-fixture"), {PEER: "0" * 64})
    prior["registry"]["active_plugins"][PEER] = prior["materialized_plugins"][PEER]
    receipt = json.loads(prior["receipt"])
    receipt["plugins"] = prior["registry"]["active_plugins"]
    prior["receipt"] = json.dumps(receipt).encode()
    for runtime, (market, root, _) in prior["runtime_registration"].items():
        prior["runtime_registration"][runtime] = market, root, tuple(sorted((CORE, PEER)))
    route.fixture.enroll(prior)
    runtime, _, error = exercise(prior, operation="sync")
    assert error is None
    for names in runtime.names.values():
        assert names == {CORE, PEER}


def test_converted_runtime_first_upgrade_restores_verified_legacy_mcp_only(
    legacy_prior, prior_checkpoint, recovery_files, monkeypatch
):
    prior = legacy_prior(acks="mcp-only")
    work, manager, client = (
        prior_checkpoint.work,
        prior_checkpoint.manager,
        prior_checkpoint.client,
    )
    config = json.loads(prior["active_config"])
    candidate = add_fixture_mcp(manager.active_path, config)
    digest = module._tree_digest(manager.active_path / candidate.plugins[MCP_NAME])
    old_digest = "c" * 64
    prior["receipt"] = prior["receipt"].replace(old_digest.encode(), digest.encode())
    for key in ("project_locks", "verified_project_paths", "verified_active_trees"):
        prior[key] = {
            path: data.replace(old_digest.encode(), digest.encode())
            for path, data in prior[key].items()
        }
    prior["registry"] = json.loads(json.dumps(prior["registry"]).replace(old_digest, digest))
    prior["materialized_plugins"][MCP_NAME] = digest
    manager.active_receipt_path.write_bytes(prior["receipt"])
    (manager.active_path / CONFIG).write_bytes(prior["active_config"])
    plan = prior_checkpoint.verify(prior)
    assert plan.approval_id is None and (MCP_NAME, digest) in plan.acknowledgements
    old_names = tuple(dict(plan.plugins))
    runtime = published_runtime_fixture(work, manager, run_prior=old_names)
    monkeypatch.setattr(os, "replace", prior_checkpoint.recovery_writers[1])
    monkeypatch.setattr(
        manager, "_read_preview_file", CapabilityManager._read_preview_file.__get__(manager)
    )
    monkeypatch.setattr(client, "verify_bytes", unexpected, raising=False)
    inputs = fixture_operation_inputs(
        work, manager, runner=runtime.run, target="aarch64-apple-darwin", probe=unexpected
    )
    with manager._converted_apply_guard():
        captured = capture_recovery(manager, recovery_files)
        captured.published = publish_recovery(manager, work)
        captured.moved = True
        assert manager._restore_converted_state(captured).active_restored
        result = manager._restore_converted_runtime_registration(
            plan, (CORE,), client=client, inputs=inputs, attempted=module._RUNTIMES
        )
    assert result.complete
    assert all(names == set(old_names) for names in runtime.names.values())
    for key in runtime.names:
        assert module._tree_digest(runtime.cache(key, MCP_NAME)) == digest


@pytest.fixture
def runtime_runner_hook(monkeypatch):
    """Wrap the bound runner while keeping the publication fixture's state and trace."""
    factory = published_runtime_fixture

    def bind(hook):
        def wrap(work, manager, **kwargs):
            runtime = factory(work, manager, **kwargs)
            run = runtime.run

            def hooked(argv, **options):
                return hook(runtime, argv, lambda: run(argv, **options))

            runtime.run = hooked
            return runtime

        monkeypatch.setattr(sys.modules[__name__], "published_runtime_fixture", wrap)

    return bind


def replace_fixture_lease(guard):
    guard.rename(guard.with_name("fixture-old-lock"))
    guard.mkdir()


@pytest.mark.parametrize("loss", ["forward", "before-recovery", "during-recovery"])
def test_review_runtime_lease_fences_mutations(published_runtime, runtime_runner_hook, loss):
    route, exercise = published_runtime
    claude, codex = module._RUNTIMES

    def hook(runtime, argv, run):
        result = run()
        if argv[2:4] == ["marketplace", "add"]:
            _, owner, rollback, *_ = runtime.events[-1]
            if loss == "forward" and not rollback and owner == claude:
                replace_fixture_lease(route.fixture.guard)
            if loss in {"before-recovery", "during-recovery"} and not rollback and owner == codex:
                if loss == "before-recovery":
                    replace_fixture_lease(route.fixture.guard)
                raise OSError("fixture forward failure")
            if loss == "during-recovery" and rollback:
                replace_fixture_lease(route.fixture.guard)
        return result

    runtime_runner_hook(hook)
    prior = route.fixture.enroll(route.fixture.state.capture())
    runtime, old_id, error = exercise(prior)
    assert error is not None
    mutations = [event[1:3] for event in runtime.events if event[0] == "mutate"]
    expected = [(claude, False)]
    if loss != "forward":
        expected += [(claude, False)] * 4 + [(codex, False)]
    if loss == "during-recovery":
        expected += [(claude, True)]
    assert mutations == expected
    notes = " ".join(error.__notes__)
    pending = (claude,) if loss == "forward" else (claude, codex)
    assert f"runtime recovery pending: {tuple(map(Path, pending))}" in notes
    assert module._directory_identity(route.manager.active_path) == old_id


def test_review_runtime_lease_fences_each_warmup(published_runtime, monkeypatch):
    route, exercise = published_runtime
    publish = CapabilityManager._converted_publish_candidate

    def wrap(owner, *args, inputs, **kwargs):
        def probe(argv, *, cwd, **options):
            result = inputs.probe(argv, cwd=cwd, **options)
            if cwd.is_relative_to(route.work.account):
                replace_fixture_lease(route.fixture.guard)
            return result

        return publish(owner, *args, inputs=inputs._replace(probe=probe), **kwargs)

    monkeypatch.setattr(CapabilityManager, "_converted_publish_candidate", wrap)
    prior = route.fixture.enroll(route.fixture.state.capture())
    runtime, _, error = exercise(prior)
    assert error is not None
    assert sum(event[0] == "warmup" for event in runtime.events) == 1
    assert not any(event[0] == "mutate" and event[2] for event in runtime.events)


@pytest.mark.parametrize("runtime_index", [0, 1], ids=["claude", "codex"])
@pytest.mark.parametrize("replacement", ["home", "executable"])
def test_review_runtime_recovery_retains_forward_pins(
    published_runtime, runtime_runner_hook, runtime_index, replacement
):
    route, exercise = published_runtime
    affected = module._RUNTIMES[runtime_index]
    survivor = module._RUNTIMES[1 - runtime_index]

    def hook(runtime, argv, run):
        result = run()
        if Path(argv[0]).name == "fixture-x" and argv[2] == "add" and not runtime.events[-1][2]:
            if replacement == "home":
                home = runtime.cache(affected, CORE).parents[4]
                home.rename(home.with_name("fixture-old-home"))
                home.mkdir()
            else:
                executable = route.work.control / ("fixture-c", "fixture-x")[runtime_index]
                executable.rename(executable.with_name("fixture-old-cli"))
                executable.write_text("replacement fixture executable")
            raise OSError("fixture forward failure")
        return result

    runtime_runner_hook(hook)
    prior = route.fixture.enroll(route.fixture.state.capture())
    runtime, old_id, error = exercise(prior)
    assert error is not None
    assert {event[1] for event in runtime.events if event[0] == "mutate" and event[2]} == {survivor}
    assert f"runtime recovery pending: {(Path(affected),)}" in error.__notes__
    assert ("cache", runtime.cache(survivor, CORE), True) in runtime.events
    assert module._directory_identity(route.manager.active_path) == old_id


@pytest.mark.parametrize("drift", [None, "source", "scope", "enabled"])
def test_review_runtime_final_reads_follow_all_mutations(
    published_runtime, runtime_runner_hook, drift
):
    route, exercise = published_runtime
    claude, codex = module._RUNTIMES
    changed = False

    def hook(runtime, argv, run):
        nonlocal changed
        result = run()
        owner = {"fixture-c": claude, "fixture-x": codex}[Path(argv[0]).name]
        if owner == codex and argv[2] == "add" and not runtime.events[-1][2]:
            changed = True
        elif not route.backup.exists():
            changed = False
        if argv[2:] == ["marketplace", "list", "--json"]:
            runtime.events.append(("source", owner))
            if changed and owner == claude and drift == "source":
                rows = json.loads(result.stdout)
                rows[0]["path"] = str(route.work.outside)
                result.stdout = json.dumps(rows)
        elif argv[2:] == ["list", "--json"]:
            runtime.events.append(("members", owner))
            if changed and owner == claude and drift in {"scope", "enabled"}:
                rows = json.loads(result.stdout)
                for row in rows:
                    if row["id"].endswith("@mir-yoke"):
                        row[drift] = False if drift == "enabled" else "project"
                result.stdout = json.dumps(rows)
        return result

    runtime_runner_hook(hook)
    prior = route.fixture.enroll(route.fixture.state.capture())
    runtime, _, error = exercise(prior)
    assert (error is None) == (drift is None)
    if drift is None:
        last_update = max(i for i, event in enumerate(runtime.events) if event[0] == "mutate")
        first_cache = next(i for i, event in enumerate(runtime.events) if event[0] == "cache")
        assert set(runtime.events[last_update + 1 : first_cache]) == {
            (read, owner) for read in ("source", "members") for owner in (claude, codex)
        }
    else:
        assert not any(event[0] == "cache" and not event[2] for event in runtime.events)
        assert not route.published


def test_review_runtime_cache_walk_rejects_junction(published_runtime, monkeypatch):
    route, exercise = published_runtime
    junction = route.work.account / ".codex/plugins/cache/mir-yoke" / CORE
    is_junction = Path.is_junction
    monkeypatch.setattr(Path, "is_junction", lambda path: path == junction or is_junction(path))
    prior = route.fixture.enroll(route.fixture.state.capture(empty=True))
    runtime, _, error = exercise(prior)
    assert error is not None and error.member == CORE
    assert not any(event[0] == "warmup" for event in runtime.events)
    assert not any(
        event[:2] == ("cache", runtime.cache(module._RUNTIMES[1], CORE)) for event in runtime.events
    )


@pytest.mark.parametrize("altered", [None, "cache", "native"])
def test_review_runtime_schema1_recovery_uses_raw_cache_digest(converted_guard, altered):
    work, manager, client = converted_guard
    claude, codex = module._RUNTIMES
    provider(manager.active_path)
    source = manager.active_path / "plugins" / CORE
    binary = put(source, "bin/fixture", "fixture native")
    target = "aarch64-apple-darwin"
    pin = {
        "url": "https://example.invalid/fixture",
        "sha256": module._file_digest(binary),
        "size": binary.stat().st_size,
    }
    records = {"fixture": {"plugin": CORE, "install_path": "bin/fixture", "targets": {target: pin}}}
    digest = module._legacy_tree_digest(source)
    plan = module._ConvertedRollbackPlan(
        None,
        ((CORE, digest),),
        tuple(
            (owner, ("mir-yoke", str(manager.active_path), (CORE,))) for owner in module._RUNTIMES
        ),
        legacy=(1, records),
    )
    runtime = published_runtime_fixture(work, manager, run_prior=(CORE,))

    def run(argv, **kwargs):
        result = runtime.run(argv, **kwargs)
        if altered and Path(argv[0]).name == "fixture-c" and argv[2] == "install":
            name = "bin/fixture" if altered == "native" else f"skills/{CORE}/SKILL.md"
            put(runtime.cache(claude, CORE), name, "changed fixture")
        return result

    inputs = fixture_operation_inputs(work, manager, runner=run, target=target, probe=unexpected)
    with manager._converted_apply_guard():
        recovery = manager._restore_converted_runtime_registration(
            plan, (CORE,), client=client, inputs=inputs, attempted=module._RUNTIMES
        )
    assert module._legacy_tree_digest(runtime.cache(codex, CORE)) == digest
    assert recovery.pending == ((Path(claude),) if altered else ())
    assert recovery.complete == (altered is None)


@pytest.mark.parametrize("effect", ["warmup-error", "replaced-cache", "remove-order"])
def test_review_runtime_direct_registration_keeps_callback_contract(converted_guard, effect):
    work, manager, client = converted_guard
    claude, codex = module._RUNTIMES
    provider(manager.active_path)
    runtime = published_runtime_fixture(work, manager)
    names = (CORE, PEER)
    admission = SimpleNamespace(
        approval_id="fixture",
        plan=SimpleNamespace(
            registration_union=names,
            registry=json.dumps({"active_plugins": dict.fromkeys(names, "fixture")}),
        ),
    )
    inputs = fixture_operation_inputs(work, manager, runner=runtime.run)
    candidate = replace(manager.config, required_runtimes=module._RUNTIMES)
    warmed = []
    failure = OSError("fixture warmup")

    def verify(_, kind, tree):
        assert kind == "cache"
        path = tree["root"]
        if effect == "replaced-cache" and path == runtime.cache(codex, CORE):
            first = runtime.cache(claude, CORE)
            moved = first.rename(first.with_name("fixture-original"))
            shutil.copytree(moved, first)

    def warm(path, name, records):
        warmed.append((path, name))
        if effect == "warmup-error":
            raise failure

    client.verify_bytes = verify

    def register():
        return manager._converted_install_and_verify(
            admission, candidate, client=client, inputs=inputs, warmup=warm, native_records={}
        )

    with manager._converted_apply_guard():
        if effect == "warmup-error":
            with pytest.raises(OSError) as error:
                register()
            assert error.value is failure
        else:
            register()
            assert warmed == [
                (runtime.cache(owner, name), name) for owner in module._RUNTIMES for name in names
            ]
    if effect == "remove-order":
        removed = [event[4][0] for event in runtime.events if event[3] in {"uninstall", "remove"}]
        assert removed == [f"{name}@mir-yoke" for _ in module._RUNTIMES for name in names]


def test_review_runtime_windows_probes_get_fresh_environment(converted_guard):
    work, manager, client = converted_guard
    claude = module._RUNTIMES[0]
    provider(manager.active_path)
    runtime = published_runtime_fixture(work, manager)
    target = "x86_64-pc-windows-msvc"
    records = {}
    for name in ("first", "second"):
        binary = put(manager.active_path / "plugins" / CORE, f"bin/{name}.exe", "fixture")
        pin = {"size": binary.stat().st_size, "sha256": module._file_digest(binary)}
        records[name] = {
            "plugin": CORE,
            "install_path": f"bin/{name}",
            "targets": {target: pin},
        }
    seen = []

    def probe(argv, *, env, **kwargs):
        seen.append((Path(argv[0]).name, env.copy()))
        env["fixture"] = "changed"
        return subprocess.CompletedProcess(argv, 0)

    inputs = fixture_operation_inputs(work, manager, runner=runtime.run, target=target, probe=probe)
    candidate = replace(manager.config, required_runtimes=(claude,))
    plan = SimpleNamespace(
        registration_union=(CORE,), registry='{"active_plugins":{"mir-core":"fixture"}}'
    )
    admission = SimpleNamespace(approval_id="fixture", plan=plan)
    client.verify_bytes = lambda *_: None
    with manager._converted_apply_guard():
        manager._converted_install_and_verify(
            admission, candidate, client=client, inputs=inputs, native_records=records
        )
    assert seen == [("first.exe", {}), ("second.exe", {})]


@pytest.mark.parametrize("replacement", ["terminal-argv", "first-verdict", "last-verdict"])
def test_converted_runtime_compensation_rechecks_forward_pins(converted_guard, replacement):
    work, manager, client = converted_guard
    claude, codex = module._RUNTIMES
    provider(manager.active_path)
    names = tuple(sorted((CORE, PEER)))
    runtime = published_runtime_fixture(work, manager, run_prior=names)
    plan = module._ConvertedRollbackPlan(
        "fixture",
        tuple((name, "fixture") for name in names),
        tuple((owner, ("mir-yoke", str(manager.active_path), names)) for owner in runtime.names),
    )
    proofs = []

    def run(argv, **kwargs):
        result = runtime.run(argv, **kwargs)
        if (
            replacement == "terminal-argv"
            and Path(argv[0]).name == "fixture-c"
            and argv[2:4] == ["marketplace", "list"]
        ):
            cli = Path(argv[0])
            cli.rename(cli.with_name("fixture-old-cli"))
            cli.write_text("fixture replacement")
        return result

    def verify(_, kind, tree):
        assert kind == "cache"
        path = tree["root"]
        proofs.append(path)
        if (replacement, path) in {
            ("first-verdict", runtime.cache(claude, names[0])),
            ("last-verdict", runtime.cache(claude, names[-1])),
        }:
            home = work.account / ".claude"
            moved = home.rename(home.with_name("fixture-old-home"))
            shutil.copytree(moved, home)

    client.verify_bytes = verify
    inputs = fixture_operation_inputs(work, manager, runner=run)
    with manager._converted_apply_guard() as lease:
        binding = manager._converted_runtime_binding(module._RUNTIMES, inputs, lease=lease)
        result = manager._restore_converted_runtime_registration(
            plan,
            names,
            client=client,
            inputs=inputs,
            attempted=module._RUNTIMES,
            binding=binding,
            lease=lease,
        )
    count = {"terminal-argv": 0, "first-verdict": 1, "last-verdict": 2}[replacement]
    assert proofs == [
        *(runtime.cache(claude, name) for name in names[:count]),
        *(runtime.cache(codex, name) for name in names),
    ]
    assert result.pending == (Path(claude),)


def runtime_registration_fixture(converted_guard, *, runtimes=None, run_prior=()):
    work, manager, client = converted_guard
    provider(manager.active_path)
    runtime = published_runtime_fixture(work, manager, run_prior=run_prior)
    candidate = replace(manager.config, required_runtimes=runtimes or module._RUNTIMES)
    plan = SimpleNamespace(
        registration_union=(CORE,), registry='{"active_plugins":{"mir-core":"fixture"}}'
    )
    prior = module._ConvertedRollbackPlan(None, tuple((name, "fixture") for name in run_prior), ())
    client.verify_bytes = lambda *_: None
    return (
        manager,
        client,
        runtime,
        candidate,
        SimpleNamespace(approval_id="fixture", plan=plan),
        prior,
    )


@pytest.mark.parametrize("fault", ["directory", "lease"])
def test_converted_runtime_checks_each_windows_probe(converted_guard, fault):
    claude = module._RUNTIMES[0]
    manager, client, runtime, candidate, admission, prior = runtime_registration_fixture(
        converted_guard, runtimes=(claude,)
    )
    work = converted_guard[0]
    target = "x86_64-pc-windows-msvc"
    records = {}
    for name in ("first", "second"):
        binary = put(manager.active_path / "plugins" / CORE, f"bin/{name}.exe", "fixture")
        pin = {"size": binary.stat().st_size, "sha256": module._file_digest(binary)}
        records[name] = {"plugin": CORE, "install_path": f"bin/{name}", "targets": {target: pin}}
    seen = []

    def check_lease():
        if fault == "lease" and seen:
            raise CapabilityError("fixture lease lost")

    def probe(argv, *, cwd, **kwargs):
        seen.append(Path(argv[0]).name)
        if fault == "directory" and len(seen) == 1:
            moved = cwd.rename(cwd.with_name("fixture-verified-cache"))
            shutil.copytree(moved, cwd)
        return subprocess.CompletedProcess(argv, 0)

    inputs = fixture_operation_inputs(work, manager, runner=runtime.run, target=target, probe=probe)
    lease = SimpleNamespace(check=check_lease)
    with manager._converted_apply_guard(), pytest.raises(CapabilityError):
        manager._converted_install_and_verify(
            admission,
            candidate,
            client=client,
            inputs=inputs,
            native_records=records,
            prior=prior,
            lease=lease,
        )
    assert seen == ["first.exe"]


def test_converted_runtime_direct_registration_calls_falsey_warmup(converted_guard):
    claude = module._RUNTIMES[0]
    manager, client, runtime, candidate, admission, _ = runtime_registration_fixture(
        converted_guard, runtimes=(claude,)
    )
    failure = OSError("fixture warmup failure")

    class Warmup:
        def __bool__(self):
            return False

        def __call__(self, path, name, records):
            assert (path, name, records) == (runtime.cache(claude, CORE), CORE, {})
            raise failure

    inputs = fixture_operation_inputs(converted_guard[0], manager, runner=runtime.run)
    with manager._converted_apply_guard(), pytest.raises(OSError) as caught:
        manager._converted_install_and_verify(
            admission, candidate, client=client, inputs=inputs, native_records={}, warmup=Warmup()
        )
    assert caught.value is failure


def test_converted_runtime_direct_registration_knows_union_only_bare_name(converted_guard):
    claude = module._RUNTIMES[0]
    manager, client, runtime, candidate, admission, _ = runtime_registration_fixture(
        converted_guard, runtimes=(claude,)
    )
    candidate = replace(candidate, plugins={})

    def run(argv, **kwargs):
        result = runtime.run(argv, **kwargs)
        if argv[2] == "list" and CORE not in runtime.names[claude]:
            # The uninstall left a bare row for a name known only to the admission.
            row = {"name": CORE, "version": "1.0.0", "enabled": True, "scope": "user"}
            result.stdout = json.dumps(fixture_plugin_listing(claude, [row], source=None))
        return result

    inputs = fixture_operation_inputs(converted_guard[0], manager, runner=run)
    with manager._converted_apply_guard(), pytest.raises(CapabilityError) as caught:
        manager._converted_install_and_verify(
            admission, candidate, client=client, inputs=inputs, native_records={}, warmup=unexpected
        )
    assert caught.value.member == claude
    assert not any(event[3] == "install" for event in runtime.events)


@pytest.mark.parametrize("fault", ["junction-after-verdict", "missing-identity", "lease"])
def test_converted_runtime_cache_proof_and_warmup_boundaries(converted_guard, monkeypatch, fault):
    work = converted_guard[0]
    claude = module._RUNTIMES[0]
    manager, client, runtime, candidate, admission, prior = runtime_registration_fixture(
        converted_guard, runtimes=(claude,)
    )
    path = runtime.cache(claude, CORE)
    identity = module._directory_identity
    is_junction = Path.is_junction
    observed, verdicts, warmed = [], [], []

    def identify(candidate_path):
        if candidate_path == path:
            observed.append(candidate_path)
            if fault == "missing-identity" and len(observed) == 2:
                return None
        return identity(candidate_path)

    def verify(_, kind, tree):
        assert kind == "cache" and tree["root"] == path
        verdicts.append(path)

    def check_lease():
        if fault == "lease" and verdicts:
            raise CapabilityError("fixture lease lost")

    def warm(*args):
        warmed.append(args)

    monkeypatch.setattr(module, "_directory_identity", identify)
    monkeypatch.setattr(
        Path,
        "is_junction",
        lambda part: (
            (fault == "junction-after-verdict" and part == path.parent and bool(verdicts))
            or is_junction(part)
        ),
    )
    client.verify_bytes = verify
    lease = SimpleNamespace(check=check_lease)
    inputs = fixture_operation_inputs(work, manager, runner=runtime.run)
    with manager._converted_apply_guard(), pytest.raises(CapabilityError):
        manager._converted_install_and_verify(
            admission,
            candidate,
            client=client,
            inputs=inputs,
            native_records={},
            prior=prior,
            lease=lease,
            warmup=warm,
        )
    assert verdicts == ([] if fault == "missing-identity" else [path])
    assert warmed == []


def test_converted_runtime_removes_prior_only_managed_plugin_and_keeps_foreign_rows(
    converted_guard,
):
    work = converted_guard[0]
    names = (PEER,)
    manager, client, runtime, candidate, admission, prior = runtime_registration_fixture(
        converted_guard, run_prior=names
    )
    candidate = replace(candidate, plugins={CORE: candidate.plugins[CORE]})
    foreign = {owner: {PEER} for owner in runtime.names}
    prior = prior._replace(
        approval_id="fixture",
        registration=tuple(
            (owner, ("mir-yoke", str(manager.active_path), names)) for owner in runtime.names
        ),
    )
    # Seed stored state for a same-name plugin from another marketplace.
    for owner in runtime.names:
        shutil.copytree(manager.active_path / "plugins" / PEER, runtime.cache(owner, PEER))

    def run(argv, **kwargs):
        owner = module._RUNTIMES[int(Path(argv[0]).name == "fixture-x")]
        if argv[2] in {"remove", "uninstall"}:
            name, _, market = argv[3].partition("@")
            if market in {"", "other"}:
                foreign[owner].discard(name)
            if market == "other":
                return subprocess.CompletedProcess(argv, 0)
        result = runtime.run(argv, **kwargs)
        if argv[2] == "list":
            payload = json.loads(result.stdout)
            stored = [
                {"name": name, "enabled": True, "version": "1.0.0", "marketplaceName": "other"}
                for name in sorted(foreign[owner])
            ]
            if owner == module._RUNTIMES[0]:
                payload.extend(dict(row, id=f"{row['name']}@other", scope="user") for row in stored)
            else:
                payload["installed"].extend(
                    fixture_plugin_listing(owner, stored, source="fixture-other")["installed"]
                )
            result.stdout = json.dumps(payload)
        return result

    inputs = fixture_operation_inputs(work, manager, runner=run)
    with manager._converted_apply_guard() as lease:
        attempted = set()
        binding = manager._converted_runtime_binding(
            module._RUNTIMES, inputs, attempted=attempted, lease=lease
        )
        manager._converted_install_and_verify(
            admission,
            candidate,
            client=client,
            inputs=inputs,
            native_records={},
            prior=prior,
            binding=binding,
            lease=lease,
        )
        assert all(registered == {CORE} for registered in runtime.names.values())
        assert all(rows == {PEER} for rows in foreign.values())
        assert not any(runtime.cache(owner, PEER).exists() for owner in runtime.names)
        recovered = manager._restore_converted_runtime_registration(
            prior,
            (CORE,),
            client=client,
            inputs=inputs,
            attempted=module._RUNTIMES,
            binding=binding,
            lease=lease,
        )
    assert recovered.complete and attempted == set(module._RUNTIMES)
    assert all(registered == {PEER} for registered in runtime.names.values())
    assert all(rows == {PEER} for rows in foreign.values())


def test_converted_runtime_compensation_checks_lease_before_preflight(converted_guard, monkeypatch):
    work, manager, client = converted_guard
    inputs = fixture_operation_inputs(work, manager)
    prior = module._ConvertedRollbackPlan(None, (), ())
    seen = []

    def check_lease():
        raise CapabilityError("fixture lease lost")

    def preflight(**kwargs):
        seen.append(kwargs)

    monkeypatch.setattr(manager, "_assert_capability_home_safe", preflight)
    result = manager._restore_converted_runtime_registration(
        prior,
        (CORE,),
        client=client,
        inputs=inputs,
        attempted=module._RUNTIMES,
        lease=SimpleNamespace(check=check_lease),
    )
    assert result.pending == tuple(map(Path, module._RUNTIMES))
    assert seen == []


def test_converted_runtime_compensation_refuses_home_never_pinned(converted_guard):
    work = converted_guard[0]
    claude, codex = module._RUNTIMES
    manager, client, runtime, candidate, admission, prior = runtime_registration_fixture(
        converted_guard, runtimes=(codex, claude)
    )
    home = work.account / ".claude"
    home.rmdir()
    commands = []

    def run(argv, **kwargs):
        commands.append((Path(argv[0]).name, *argv[1:]))
        if Path(argv[0]).name == "fixture-c" and not home.exists():
            home.mkdir()
            raise OSError("fixture first mutation created an unpinned home")
        return runtime.run(argv, **kwargs)

    inputs = fixture_operation_inputs(work, manager, runner=run)
    with manager._converted_apply_guard() as lease:
        attempted = set()
        binding = manager._converted_runtime_binding(
            module._RUNTIMES, inputs, attempted=attempted, lease=lease
        )
        with pytest.raises(CapabilityError) as caught:
            manager._converted_install_and_verify(
                admission,
                candidate,
                client=client,
                inputs=inputs,
                native_records={},
                prior=prior,
                binding=binding,
                lease=lease,
            )
        assert caught.value.member == claude and attempted == {claude, codex}
        forward = len(commands)
        recovered = manager._restore_converted_runtime_registration(
            prior,
            (CORE,),
            client=client,
            inputs=inputs,
            attempted=module._RUNTIMES,
            binding=binding,
            lease=lease,
        )
    assert recovered.pending == (Path(claude),)
    assert {exe for exe, *_ in commands[forward:]} == {"fixture-x"}
    assert runtime.names[codex] == set() and runtime.markets[codex] is None


def test_converted_runtime_publication_rechecks_lease_after_registration(
    published_runtime, monkeypatch
):
    route, exercise = published_runtime
    install = CapabilityManager._converted_install_and_verify
    entered = []

    def register(owner, *args, **kwargs):
        result = install(owner, *args, **kwargs)
        entered.append(result)
        replace_fixture_lease(route.fixture.guard)
        return result

    monkeypatch.setattr(CapabilityManager, "_converted_install_and_verify", register)
    prior = route.fixture.enroll(route.fixture.state.capture())
    runtime, old_id, error = exercise(prior)
    assert entered and error is not None
    assert not route.published and module._directory_identity(route.manager.active_path) == old_id
    assert not any(event[0] == "mutate" and event[2] for event in runtime.events)
    assert f"runtime recovery pending: {tuple(map(Path, module._RUNTIMES))}" in error.__notes__


def test_converted_runtime_stage_rechecks_lease_before_mcp_probe(prepared_publication, monkeypatch):
    from tempfile import mkstemp

    route = prepared_publication
    prior = route.fixture.enroll(route.fixture.state.capture(empty=True))
    export = route.work.next_provider
    config = json.loads((export / CONFIG).read_bytes())
    config.pop("active_package_digest_acknowledgements")
    add_fixture_mcp(export, config)
    data = b"fixture MCP artifact"
    target = "aarch64-apple-darwin"
    url = f"https://example.invalid/fixture/download/native-{LOCKED[:12]}/fixture"
    pin = {"url": url, "size": len(data), "sha256": hashlib.sha256(data).hexdigest()}
    record = {"plugin": MCP_NAME, "install_path": "bin/mir-mcp", "targets": {target: pin}}
    put(export, LOCK, {"source": {"commit": LOCKED}, "native_artifacts": {MCP_NAME: record}})
    events = []

    def verify(_, kind, tree):
        events.append(kind)
        if len(events) == 1:
            assert kind == "staged"
            replace_fixture_lease(route.fixture.guard)

    def probe(argv, **kwargs):
        events.append("probe")
        return subprocess.CompletedProcess(argv, 0)

    def continued(verified, admission, export, *, inputs, lease, **evidence):
        route.captured.append(verified[0])
        lease.owner._converted_publish_candidate(
            verified[0],
            admission,
            export,
            lease=lease,
            inputs=inputs,
            prior=verified[1],
            **evidence,
        )

    route.publication.run = continued
    route.publication.reader = lambda *_: data
    route.publication.probe = probe
    monkeypatch.setattr(module.tempfile, "mkstemp", mkstemp, raising=False)
    monkeypatch.setattr(module, "_atomic_write_bytes", route.fixture.state.recovery_writers[0])
    monkeypatch.setattr(route.client, "verify_bytes", verify)
    with pytest.raises(CapabilityError) as caught:
        route.run(prior)
    assert caught.value.member == "apply-lock"
    assert events == ["staged"]
    assert not list(route.stage_parent.iterdir())


@pytest.mark.parametrize("loss", ["forward-uninstall", "second-runtime-recovery"])
def test_converted_runtime_lease_loss_fences_next_read_and_keeps_recovered_peer(
    published_runtime, runtime_runner_hook, loss
):
    route, exercise = published_runtime
    claude, codex = module._RUNTIMES
    commands = []

    def hook(runtime, argv, run):
        argv = (Path(argv[0]).name, *argv[1:])
        commands.append(argv)
        result = run()
        if loss == "forward-uninstall" and argv[0] == "fixture-c" and argv[2] == "uninstall":
            replace_fixture_lease(route.fixture.guard)
        if loss == "second-runtime-recovery" and argv[:4] == (
            "fixture-x",
            "plugin",
            "marketplace",
            "add",
        ):
            if runtime.events[-1][2]:
                replace_fixture_lease(route.fixture.guard)
            else:
                raise OSError("fixture forward failure")
        return result

    runtime_runner_hook(hook)
    prior = route.fixture.enroll(route.fixture.state.capture())
    runtime, _, error = exercise(prior)
    assert error is not None
    if loss == "forward-uninstall":
        assert [cmd[2:4] for cmd in commands] == [
            ("marketplace", "add"),
            ("uninstall", f"{PEER}@mir-yoke"),
        ]
        pending = (claude,)
    else:
        assert commands[-1][:4] == ("fixture-x", "plugin", "marketplace", "add")
        assert ("cache", runtime.cache(claude, CORE), True) in runtime.events
        pending = (codex,)
    assert f"runtime recovery pending: {tuple(map(Path, pending))}" in error.__notes__


@pytest.fixture
def managed_publication(published_runtime, monkeypatch):
    route, exercise = published_runtime
    work = route.work
    agent, removed, local, kept = load_capability_config(work.provider / CONFIG).agents
    source = provider(work.root / "legacy-source")
    put(work.project, CONFIG, source.read_text()).chmod(0o640)
    candidate = json.loads((work.next_provider / CONFIG).read_bytes())
    candidate["source"]["url"] = ORIGIN
    candidate["agents"]["provider_local"] = [local, kept]
    for pack in candidate["profiles"]["packs"].values():
        if pack["agents"][0] in (local, kept):
            extra = pack["agents"][0].replace(".md", "-new.md")
            candidate["agents"]["allowlist"].append(extra)
            pack["agents"] = [extra]
            put(work.next_provider, extra, "candidate inventory")
    put(work.next_provider, CONFIG, candidate)
    put(work.next_provider, agent, "candidate agent")
    prior = route.fixture.enroll(route.fixture.state.capture())
    removed_path = put(work.project, removed, (work.next_provider / removed).read_text())
    local_path = put(work.project, local, "previously managed agent")
    kept_path = put(work.project, kept, "provider-local agent")
    lock = json.loads(route.manager.lock_path.read_bytes())
    lock["agents"][local] = {"project_path": local, "sha256": module._file_digest(local_path)}
    lock_bytes = json.dumps(lock).encode()
    route.manager.lock_path.write_bytes(lock_bytes)
    key = str(work.project)
    for field in ("project_locks", "verified_project_paths"):
        prior[field][key] = lock_bytes
    agent_path = work.project / agent
    for path in (agent_path, removed_path, local_path):
        path.chmod(0o641)
    command = work.project / COMMAND
    command.unlink()
    command.parent.rmdir()
    derivative = put(work.project, ".codex/agents/fixture.toml", "prior derivative")
    interpreter = put(work.control, "fixture-python", "fixture interpreter")
    script = put(work.control, "fixture-generator.py", "fixture generator")
    calls = []
    publish = CapabilityManager._converted_publish_candidate
    install = CapabilityManager._converted_install_and_verify
    old_identity = module._directory_identity(route.manager.active_path)
    before = recovery_tree(work.project)
    fixture = SimpleNamespace(
        route=route,
        prior=prior,
        calls=calls,
        runtime_calls=[],
        before=before,
        agent=agent_path,
        removed=removed_path,
        local=local_path,
        kept=kept_path,
        command=command,
        derivative=derivative,
        after_warmup=lambda _export: None,
        generator_effect=lambda _forward: None,
        update_config=True,
        fault="forward",
        interpreter=interpreter,
        script=script,
    )

    def apply(owner, state, admission, export, *, inputs, lease, **kwargs):
        run = inputs.runner
        monkeypatch.setattr(owner, "_regenerate_agent_derivatives", unexpected)
        monkeypatch.setattr(owner, "which", unexpected)
        env = dict(inputs.environment)

        def registered(*args, **options):
            registered_result = install(owner, *args, **options)
            assert not calls and recovery_tree(work.project) == fixture.before
            fixture.after_warmup(export)
            return registered_result

        def dispatch(argv, **options):
            if argv[0] in {str(path) for path in inputs.executables.values()}:
                fixture.runtime_calls.append(tuple(argv))
                return run(argv, **options)
            assert route.fixture.guard.is_dir()
            assert argv == [str(interpreter), str(script)]
            assert options["cwd"] == work.project and options["env"] == env
            assert options.get("shell", False) is False
            assert options["stdin"] == subprocess.DEVNULL
            options["env"]["FIXTURE_LEAK"] = "refuse"
            assert state.derivatives_attempted
            identity = module._directory_identity(owner.active_path)
            assert identity != old_identity
            forward = not calls
            calls.append("forward" if forward else "reverse")
            if forward:
                assert agent_path.read_text() == "candidate agent"
                assert command.read_bytes() == (work.next_provider / COMMAND).read_bytes()
                assert all(
                    stat.S_IMODE(path.stat().st_mode) == 0o600 for path in (agent_path, command)
                )
                assert not removed_path.exists()
                if fixture.update_config:
                    assert not local_path.exists()
                    assert module._recovery_file(work.project / CONFIG) == (
                        (work.next_provider / CONFIG).read_bytes(),
                        0o600,
                    )
                else:
                    for path in (local_path, work.project / CONFIG):
                        assert (
                            recovery_tree(work.project)[path.relative_to(work.project)]
                            == (fixture.before[path.relative_to(work.project)])
                        )
                assert kept_path.read_text() == "provider-local agent"
                derivative.write_text("candidate derivative")
            else:
                for path in (agent_path, removed_path, local_path, work.project / CONFIG):
                    assert module._recovery_file(path) == (
                        fixture.before[path.relative_to(work.project)][1],
                        stat.S_IMODE(fixture.before[path.relative_to(work.project)][0]),
                    )
                assert not command.exists()
                if fixture.fault not in {"manifest", "forward-manifest"}:
                    derivative.write_text("prior derivative")
            fixture.generator_effect(forward)
            return subprocess.CompletedProcess(
                argv, int(forward and fixture.fault in {"forward", "forward-manifest"})
            )

        monkeypatch.setattr(owner, "_converted_install_and_verify", registered)
        result = publish(
            owner,
            state,
            admission,
            export,
            inputs=inputs._replace(runner=dispatch, generator=(interpreter, script)),
            lease=lease,
            **kwargs,
        )
        if fixture.fault == "manifest":
            result = owner._restore_converted_state(state, remove_created=True)
            assert not result.complete and result.active_restored
            assert result.pending == (derivative.parent,)
        return result

    monkeypatch.setattr(CapabilityManager, "_converted_publish_candidate", apply)
    fixture.exercise = lambda **options: exercise(prior, **options)
    return fixture


@pytest.mark.parametrize("fault", ["unlink", "capture", "replace"])
def test_converted_managed_writes_restore_modes_and_remove_owned_parents(
    managed_publication, monkeypatch, fault
):
    fixture = managed_publication
    write = module._write_converted_file
    unlink, replace_file = os.unlink, os.replace

    def checked_write(state, path, payload, **kwargs):
        if not kwargs.get("restore"):
            assert {
                fixture.agent,
                fixture.removed,
                fixture.local,
                fixture.command,
            } <= state.files.keys()
            assert fixture.route.work.project / CONFIG in state.files
        return write(state, path, payload, **kwargs)

    def fail_capture(path, **kwargs):
        if path == fixture.command:
            raise OSError("fixture capture fault")
        return recover_file(path, **kwargs)

    def fail_unlink(path, **kwargs):
        result = unlink(path, **kwargs)
        if path == fixture.local.name and same_parent(kwargs["dir_fd"], fixture.local):
            raise OSError("fixture unlink fault after effect")
        return result

    def fail_replace(src, dst, **kwargs):
        result = replace_file(src, dst, **kwargs)
        if dst == fixture.command.name and same_parent(kwargs["dst_dir_fd"], fixture.command):
            raise OSError("fixture replace fault after effect")
        return result

    def same_parent(fd, path):
        info = os.fstat(fd)
        return (info.st_dev, info.st_ino) == module._directory_identity(path.parent)

    recover_file = module._recovery_file
    monkeypatch.setattr(module, "_write_converted_file", checked_write)
    if fault == "capture":
        monkeypatch.setattr(module, "_recovery_file", fail_capture)
    elif fault == "unlink":
        monkeypatch.setattr(os, "unlink", fail_unlink)
    else:
        monkeypatch.setattr(os, "replace", fail_replace)
    _, old_identity, error = fixture.exercise()
    assert f"fixture {fault} fault" in str(error)
    assert not fixture.calls and not fixture.command.parent.exists()
    assert recovery_tree(fixture.route.work.project) == fixture.before
    assert module._directory_identity(fixture.route.manager.active_path) == old_identity


def test_converted_derivative_dispatch_is_bound_in_apply_and_recovery(managed_publication):
    fixture = managed_publication
    _, old_identity, error = fixture.exercise()
    assert "derivative regeneration failed" in str(error)
    assert fixture.calls == ["forward", "reverse"]
    assert not getattr(error, "__notes__", ())
    assert recovery_tree(fixture.route.work.project) == fixture.before
    assert module._directory_identity(fixture.route.manager.active_path) == old_identity


@pytest.mark.parametrize(
    "fault", ["forward-manifest", "manifest"], ids=["forward-failure", "transaction"]
)
def test_converted_restore_verifies_derivative_manifest_for_managed_publication(
    managed_publication, fault
):
    fixture = managed_publication
    fixture.fault = fault
    _, old_identity, error = fixture.exercise()
    assert fixture.calls == ["forward", "reverse"]
    assert module._directory_identity(fixture.route.manager.active_path) == old_identity
    if fault == "forward-manifest":
        assert error is not None
        assert any(str(fixture.derivative.parent) in note for note in error.__notes__)
        assert len(error.__notes__) == 1
    else:
        assert error is None and fixture.derivative.read_text() == "candidate derivative"


def test_converted_managed_divergent_agent_refused_before_write(managed_publication, monkeypatch):
    fixture = managed_publication
    fixture.after_warmup = lambda _export: fixture.local.write_text("local edit")
    monkeypatch.setattr(module, "_write_converted_file", unexpected)
    _, old_identity, error = fixture.exercise()
    assert "project-local agent diverged" in str(error)
    assert fixture.local.read_text() == "local edit" and not fixture.calls
    assert module._directory_identity(fixture.route.manager.active_path) == old_identity


@pytest.mark.parametrize(
    "layout", ["sibling", "disjoint", "crossing", "case-variant", "identity", "managed"]
)
def test_converted_managed_publication_leaves_peer_files_untouched(
    managed_publication, monkeypatch, layout
):
    fixture = managed_publication
    work = fixture.route.work
    crossing = layout in {"crossing", "case-variant", "identity"}
    parent = (
        work.project / "src"
        if crossing
        else (work.project / "projects" if layout == "disjoint" else work.root)
    )
    peer = parent / "lagging-fixture"
    if layout == "managed":
        peer = fixture.agent.parent
        crossing = True
    for path in (
        fixture.agent,
        fixture.removed,
        fixture.local,
        fixture.command,
        work.project / CONFIG,
    ):
        put(peer, path.relative_to(work.project), "peer data")
    put(peer, "CLAUDE.md", "peer source")
    put(peer, "AGENTS.md", "peer derivative")
    key = peer
    if layout == "case-variant":
        key = work.project / "SRC" / peer.name
        monkeypatch.setattr(module, "_converted_path_key", lambda path: Path(str(path).casefold()))
    elif layout == "identity":
        alias = work.project / "fixture-alias"
        key = alias / peer.name
        identity = module._directory_identity
        monkeypatch.setattr(
            module,
            "_directory_identity",
            lambda path: identity(parent if path == alias else path),
        )
    lagging_row(fixture.prior, str(key), {CORE: "0" * 64})
    put(work.capability, "consumers.json", fixture.prior["registry"])
    fixture.route.manager.consumer_bindings_path.write_text(
        json.dumps({"schema_version": 1, "consumers": fixture.prior["bindings"]})
    )
    before = snapshot(peer)
    fixture.before = recovery_tree(work.project)
    recover_file = module._recovery_file

    def read(path, **kwargs):
        assert not path.is_relative_to(peer)
        return recover_file(path, **kwargs)

    monkeypatch.setattr(module, "_recovery_file", read)
    if crossing:
        monkeypatch.setattr(CapabilityManager, "_assert_derivative_paths_safe", unexpected)
    fixture.fault = None
    runtime, _, error = fixture.exercise()
    if crossing:
        assert (error.reason, error.member) == ("invalid", str(key))
        assert not fixture.calls and not runtime.events and not fixture.route.trace
    else:
        assert error is None and fixture.calls == ["forward"]
    assert snapshot(peer) == before


@pytest.mark.parametrize("restore_old", [True, False], ids=["restored", "still-missing"])
def test_converted_update_binds_both_required_path_sets(managed_publication, restore_old):
    fixture = managed_publication
    work = fixture.route.work
    old = put(work.project, "fixture-old/output", "prior output")
    new = put(work.project, "fixture-new/output", "earlier candidate output")
    for config_path, required in ((work.project / CONFIG, old), (work.next_provider / CONFIG, new)):
        config = json.loads(config_path.read_bytes())
        config["required_project_paths"].append(required.relative_to(work.project).as_posix())
        put(config_path.parent.parent, CONFIG, config)
    fixture.before = recovery_tree(work.project)

    def generate(forward):
        if forward:
            old.unlink()
            new.write_text("candidate output")
        else:
            if restore_old:
                old.write_text("prior output")
            new.write_text("earlier candidate output")

    fixture.generator_effect = generate
    _, _, error = fixture.exercise()
    assert "derivative regeneration failed" in str(error)
    assert fixture.calls == ["forward", "reverse"]
    notes = getattr(error, "__notes__", ())
    if restore_old:
        assert not notes and recovery_tree(work.project) == fixture.before
    else:
        assert any(str(old) in note for note in notes)
        assert all(str(new) not in note for note in notes)


def test_converted_before_effect_unlink_is_not_pending(managed_publication, monkeypatch):
    fixture = managed_publication
    unlink, write = os.unlink, module._write_converted_file
    rejected = []

    def reject_unlink(name, **kwargs):
        if name == fixture.local.name and (fd := kwargs.get("dir_fd")) is not None:
            info = os.fstat(fd)
            if (info.st_dev, info.st_ino) == module._directory_identity(fixture.local.parent):
                raise PermissionError("fixture unlink denied before effect")
        return unlink(name, **kwargs)

    def reject_restore(state, path, payload, **kwargs):
        if path == fixture.local and kwargs.get("restore"):
            rejected.append(path)
            raise PermissionError("fixture replacement denied")
        return write(state, path, payload, **kwargs)

    monkeypatch.setattr(os, "unlink", reject_unlink)
    monkeypatch.setattr(module, "_write_converted_file", reject_restore)
    _, _, error = fixture.exercise()
    assert "fixture unlink denied before effect" in str(error)
    assert not rejected and not getattr(error, "__notes__", ())
    assert recovery_tree(fixture.route.work.project) == fixture.before


@pytest.mark.parametrize("leaf", ["absent", "symlink"])
def test_converted_update_requires_canonical_source_config(managed_publication, monkeypatch, leaf):
    fixture = managed_publication
    work = fixture.route.work
    canonical = work.project / CONFIG
    alternate = canonical.rename(canonical.with_name("fixture-alternate.json"))
    if leaf == "symlink":
        canonical.symlink_to(alternate)
    monkeypatch.setattr(fixture.route.manager, "config_path", alternate)
    fixture.before = recovery_tree(work.project)
    fixture.fault = None
    runtime, _, error = fixture.exercise()
    reason = "invalid" if leaf == "symlink" else "missing"
    assert (error.reason, error.member) == (reason, "source-config")
    assert not runtime.events and not fixture.route.trace and not fixture.calls
    assert recovery_tree(work.project) == fixture.before


def test_converted_reverse_interrupt_preserves_first_failure(managed_publication):
    fixture = managed_publication

    def interrupt(forward):
        if not forward:
            raise KeyboardInterrupt("fixture reverse interruption")

    fixture.generator_effect = interrupt
    try:
        runtime, old_identity, error = fixture.exercise()
    except KeyboardInterrupt:
        pytest.fail("reverse interruption displaced the forward failure")
    assert "derivative regeneration failed" in str(error)
    assert any(str(fixture.derivative.parent) in note for note in error.__notes__)
    assert fixture.calls == ["forward", "reverse"]
    assert module._directory_identity(fixture.route.manager.active_path) == old_identity
    assert any(event[:1] == ("mutate",) and event[2] for event in runtime.events)


@pytest.mark.parametrize("member", ["interpreter", "script"])
def test_converted_generator_content_pin_after_warmup(managed_publication, member):
    fixture = managed_publication
    path = getattr(fixture, member)

    def drift(_export):
        info = path.stat()
        path.write_bytes(path.read_bytes().upper())
        os.utime(path, ns=(info.st_atime_ns, info.st_mtime_ns))
        after = path.stat()
        assert (after.st_ino, after.st_size, after.st_mtime_ns) == (
            info.st_ino,
            info.st_size,
            info.st_mtime_ns,
        )

    fixture.after_warmup = drift
    _, _, error = fixture.exercise()
    assert (error.reason, error.member) == ("mismatch", "derivatives")
    assert not fixture.calls
    assert recovery_tree(fixture.route.work.project) == fixture.before


def test_converted_managed_export_drift_after_warmup(managed_publication):
    fixture = managed_publication
    relative = fixture.agent.relative_to(fixture.route.work.project)
    fixture.after_warmup = lambda export: (export / relative).write_text("changed export")
    _, _, error = fixture.exercise()
    assert (error.reason, error.member) == ("mismatch", str(relative))
    assert not fixture.calls and recovery_tree(fixture.route.work.project) == fixture.before


def test_converted_refuses_changed_captured_removal(managed_publication, monkeypatch):
    fixture = managed_publication
    write = module._write_converted_file

    def drift(state, path, payload, **kwargs):
        if path == fixture.agent and not kwargs.get("restore"):
            fixture.removed.write_text("changed captured removal")
        return write(state, path, payload, **kwargs)

    monkeypatch.setattr(module, "_write_converted_file", drift)
    _, _, error = fixture.exercise()
    assert "captured removal changed" in str(error)
    assert fixture.removed.read_text() == "changed captured removal" and not fixture.calls


def test_converted_bound_restore_failure_leaves_runtimes_pending(managed_publication, monkeypatch):
    fixture = managed_publication
    active = fixture.route.manager.active_path
    calls = []

    def obstruct(forward):
        if forward:
            return
        calls.extend(fixture.runtime_calls)
        remove = module._rmtree

        def reject(path, **kwargs):
            if path == active:
                raise OSError("fixture active restore denied")
            return remove(path, **kwargs)

        monkeypatch.setattr(module, "_rmtree", reject)

    fixture.generator_effect = obstruct
    _, old_identity, error = fixture.exercise()
    assert "derivative regeneration failed" in str(error)
    assert fixture.calls == ["forward", "reverse"]
    assert module._directory_identity(active) != old_identity
    assert calls and fixture.runtime_calls == calls
    assert any("runtime recovery pending" in note for note in error.__notes__)


def test_converted_schema_two_update_preserves_config_and_local_agent(managed_publication):
    fixture = managed_publication
    work = fixture.route.work
    config = json.loads((work.project / CONFIG).read_bytes())
    config["schema_version"] = 2
    for metadata in config["plugins"].values():
        metadata["package_kind"] = "skills"
    put(work.project, CONFIG, config)
    fixture.before = recovery_tree(work.project)
    fixture.update_config = False
    fixture.fault = None
    _, _, error = fixture.exercise()
    assert error is None and fixture.calls == ["forward"]


def test_converted_reverse_reports_new_source_root_derivative(managed_publication):
    fixture = managed_publication
    generated = fixture.route.work.project / "src" / "fixture-new" / "AGENTS.md"

    def effect(forward):
        if forward:
            generated.parent.mkdir(parents=True)
            generated.write_text("generated derivative")

    fixture.generator_effect = effect
    _, old_identity, error = fixture.exercise()
    assert error is not None and fixture.calls == ["forward", "reverse"]
    assert any(str(generated) in note for note in error.__notes__)
    assert module._directory_identity(fixture.route.manager.active_path) == old_identity


def test_converted_managed_untracked_target_diverges_before_write(managed_publication, monkeypatch):
    fixture = managed_publication
    work = fixture.route.work
    extra = next(work.next_provider.rglob("*-new.md")).relative_to(work.next_provider)
    fixture.after_warmup = lambda _export: put(work.project, extra.as_posix(), "local untracked")
    monkeypatch.setattr(module, "_write_converted_file", unexpected)
    _, old_identity, error = fixture.exercise()
    assert (error.reason, error.member) == ("diverged", extra.as_posix())
    assert not fixture.calls
    assert module._directory_identity(fixture.route.manager.active_path) == old_identity


def test_converted_managed_lease_lost_before_generator(managed_publication, monkeypatch):
    fixture = managed_publication
    config = fixture.route.work.project / CONFIG
    write = module._write_converted_file

    def write_then_lose(state, path, payload, **kwargs):
        result = write(state, path, payload, **kwargs)
        if path == config and not kwargs.get("restore"):
            replace_fixture_lease(fixture.route.fixture.guard)
        return result

    monkeypatch.setattr(module, "_write_converted_file", write_then_lose)
    _, _, error = fixture.exercise()
    assert error is not None and "forward" not in fixture.calls


def test_converted_managed_config_removed_after_warmup(managed_publication, monkeypatch):
    fixture = managed_publication
    fixture.after_warmup = lambda _export: (fixture.route.work.project / CONFIG).unlink()
    monkeypatch.setattr(module, "_write_converted_file", unexpected)
    _, _, error = fixture.exercise()
    assert (error.reason, error.member) == ("missing", "source-config")
    assert not fixture.calls


def test_converted_generator_refuses_linked_footprint_target(managed_publication):
    fixture = managed_publication
    work = fixture.route.work

    def link(_export):
        target = work.project / "AGENTS.md"
        target.unlink(missing_ok=True)
        target.symlink_to(work.root / "fixture-link-target")

    fixture.after_warmup = link
    _, _, error = fixture.exercise()
    assert error is not None and "forward" not in fixture.calls


def test_converted_reverse_reports_removed_orphan_derivative(managed_publication):
    fixture = managed_publication
    work = fixture.route.work
    orphan = put(work.project, "src/fixture-orphan/AGENTS.md", "orphan derivative")
    fixture.before = recovery_tree(work.project)

    def effect(forward):
        if forward:
            orphan.unlink()

    fixture.generator_effect = effect
    _, _, error = fixture.exercise()
    assert error is not None and fixture.calls == ["forward", "reverse"]
    assert any(str(orphan) in note for note in error.__notes__)


@pytest.fixture
def converted_documents(converted_guard, monkeypatch):
    from mir.core.capabilities.host_approval import (
        AccountContext,
        Candidate,
        approval_id,
        validate_bytes,
    )

    work, manager, client = converted_guard
    export = work.next_provider
    raw = json.loads(schema4(export).read_bytes())
    raw["source"]["ref"] = "fixture-release"
    raw["profiles"]["packs"]["code_app"]["plugins"] = [CORE]
    candidate = add_fixture_mcp(export, raw)
    candidate = replace(candidate, active_digest_acknowledgements={PEER: "9" * 64})
    profile, pack = candidate.resolve_profile("code_app")
    pack = replace(pack, plugins=(*pack.plugins, MCP_NAME))
    hashes = {
        name: module._validate_plugin(
            export / path, name, package_kind=candidate.plugin_kinds[name]
        )
        for name, path in candidate.plugins.items()
    }
    checkpoint = {
        "config": (export / CONFIG).read_bytes(),
        "plugins": hashes,
        "marketplaces": module._validate_marketplaces(export, candidate),
        "managed": (
            {path: module._file_digest(export / path) for path in pack.agents},
            {path: module._file_digest(export / path) for path in pack.commands},
            pack,
            True,
            REMOTE,
        ),
    }
    captures = planning_inputs(work, schema=3)
    captures["registry"]["active_commit"] = LOCKED
    peer = str(work.root / "lagging-peer")
    lagging_row(captures, peer, {PEER: "0" * 64, "retired": "1" * 64})
    record = json.loads((FIXTURES / "mac-approved.json").read_bytes())
    target = record["target"]
    assets = [
        {
            "name": name,
            "asset_name": f"{name}-{target}",
            "build_commit": commit,
            "native_tag": f"native-{commit[:12]}",
            "plugin": plugin,
            "install_path": f"bin/{name}",
            "sha256": digest,
            "size": 123,
        }
        for name, plugin, commit, digest in (
            (MCP_NAME, MCP_NAME, ACTIVE, "4" * 64),
            ("project-hooks", CORE, LOCKED, "5" * 64),
        )
    ]
    metadata = {
        "provider": candidate.source_url,
        "export_commit": REMOTE,
        "source_commit": LOCKED,
        "release_kind": "native-prerelease",
        "release_tag": f"native-{LOCKED[:12]}",
    }
    facts = Candidate(
        assets=assets, plugin_trees=hashes, registration_union=sorted(hashes), **metadata
    )
    record.update(metadata, assets=assets, plugin_trees=hashes, registration_union=sorted(hashes))
    data = (json.dumps(record, sort_keys=True, separators=(",", ":")) + "\n").encode("ascii")
    approved_id = approval_id(data)
    account = AccountContext(str(work.state), record["host_id"], record["account_id"], target)
    provenance = module._ConvertedProvenance(
        approved_id, validate_bytes(data, approved_id, account, facts)
    )
    client.admit = lambda _: replace(admission_verdict(work), approval_id=approved_id)

    def admit(captured):
        return manager._converted_guarded_admission(
            candidate,
            profile,
            pack.plugins,
            hashes,
            client=client,
            capture=lambda: captured,
            export_tree=export,
            export_lock=export / LOCK,
            export_proof=(candidate.source_url, REMOTE),
        )

    admission = admit(captures)
    timestamp = module.datetime(2026, 2, 3, 4, 5, 6, tzinfo=module.UTC)
    claude, codex = module._RUNTIMES
    inputs = fixture_operation_inputs(
        work,
        manager,
        clock=lambda tz: timestamp,
        environment={module._SESSION_ENV[claude][0]: "fixture-session-current"},
    )
    current = str(work.project)
    previous = {
        "commit": REMOTE,
        "discovery": {current: {codex: "stale"}, peer: {codex: {"status": "verified"}}},
        "installation_sessions": {
            current: {codex: "stale"},
            peer: {claude: "fixture-session-peer"},
        },
    }
    native_records = {
        asset["name"]: {
            "plugin": asset["plugin"],
            "install_path": asset["install_path"],
            "targets": {
                target: {
                    "url": f"https://example.invalid/{asset['native_tag']}/{asset['asset_name']}",
                    "sha256": asset["sha256"],
                    "size": asset["size"],
                }
            },
        }
        for asset in assets
    }

    def build(**overrides):
        with unchanged(work), monkeypatch.context() as patch:
            patch.setattr(module, "datetime", SimpleNamespace(now=unexpected))
            patch.setattr(module, "_consumer_key", unexpected)
            patch.setattr(Path, "open", unexpected)
            patch.setattr(Path, "resolve", unexpected)
            patch.setattr(os, "open", unexpected)
            patch.setattr(os, "getenv", unexpected)
            patch.setattr(type(os.environ), "__getitem__", unexpected)
            return manager._converted_apply_documents(
                **(
                    dict(
                        candidate=candidate,
                        admission=admission,
                        provenance=provenance,
                        checkpoint=checkpoint,
                        native_records=native_records,
                        previous_receipt=previous,
                        timestamp=inputs.clock(module.UTC),
                        sessions=inputs.sessions,
                    )
                    | overrides
                )
            )

    return SimpleNamespace(
        admit=admit,
        build=build,
        work=work,
        manager=manager,
        candidate=candidate,
        admission=admission,
        provenance=provenance,
        checkpoint=checkpoint,
        metadata=metadata,
        native_records=native_records,
        previous=previous,
        timestamp=timestamp.isoformat(),
        current=current,
        peer=peer,
        peer_row=deepcopy(captures["registry"]["consumers"][peer]),
    )


def test_converted_schema3_receipt_projects_verified_release_and_full_build_pins(
    converted_documents,
):
    case = converted_documents
    receipt = json.loads(case.build()["receipt"])
    assert type(receipt["schema_version"]) is int and receipt["schema_version"] == 3
    assert {key: receipt[key] for key in case.metadata} == case.metadata
    assert receipt["approval_id"] == case.admission.approval_id
    assert receipt["source_url"] == case.metadata["provider"]
    assert receipt["commit"] == REMOTE
    assert receipt["native_artifacts"] == case.native_records
    assert receipt["native_build_commits"] == {MCP_NAME: ACTIVE, "project-hooks": LOCKED}
    assert receipt["materialized_root"] == str(case.manager.active_path)
    assert receipt["config_sha256"] == hashlib.sha256(case.checkpoint["config"]).hexdigest()
    assert receipt["materialized_plugins"] == case.checkpoint["plugins"]
    assert receipt["plugins"] == json.loads(case.admission.plan.registry)["active_plugins"]
    assert receipt["marketplaces"] == {
        path: {"sha256": digest} for path, digest in case.checkpoint["marketplaces"].items()
    }
    mcp = receipt["mcp_packages"][MCP_NAME]
    assert mcp["sha256"] == receipt["materialized_plugins"][MCP_NAME]
    assert mcp["launchers"] == module.MCP_LAUNCHERS
    assert receipt["updated_at"] == case.timestamp
    assert all("acknowledgement" not in key for key in receipt)


@pytest.mark.parametrize("same_commit", [True, False])
def test_converted_receipt_keeps_peer_discovery_and_invalidates_current_consumer(
    converted_documents, same_commit
):
    case = converted_documents
    claude, _ = module._RUNTIMES
    previous = {**case.previous, "commit": REMOTE if same_commit else LOCKED}
    before = deepcopy(previous)
    receipt = json.loads(case.build(previous_receipt=previous)["receipt"])
    assert receipt["discovery"] == (
        {case.peer: before["discovery"][case.peer]} if same_commit else {}
    )
    sessions = {case.current: {claude: "fixture-session-current"}}
    if same_commit:
        sessions[case.peer] = before["installation_sessions"][case.peer]
    assert receipt["installation_sessions"] == sessions
    assert previous == before


def test_converted_apply_documents_preserve_lock_and_ledger_schemas(converted_documents):
    case = converted_documents
    docs = case.build()
    lock, ledger = json.loads(docs["project_lock"]), json.loads(docs["ledger"])
    receipt = json.loads(docs["receipt"])
    assert docs["registry"] == case.admission.plan.registry
    assert type(lock["schema_version"]) is int and lock["schema_version"] == 2
    assert lock["source"] == {
        "url": case.candidate.source_url,
        "ref": "fixture-release",
        "commit": REMOTE,
    }
    assert lock["profile"] == "code_app"
    assert lock["marketplaces"] == receipt["marketplaces"]
    assert lock["registration"] == {"status": "restart-required"}
    assert lock["synced_at"] == case.timestamp
    assert lock["native_artifacts"] == case.native_records
    hashes = case.checkpoint["plugins"]
    assert lock["plugins"] == {
        CORE: {
            "path": case.candidate.plugins[CORE],
            "package_kind": "skills",
            "sha256": hashes[CORE],
        },
        MCP_NAME: {
            "path": MCP_METADATA["path"],
            "package_kind": "mcp-stdio",
            "sha256": hashes[MCP_NAME],
            "mcp": {
                **MCP_METADATA,
                "runtimes": list(case.candidate.required_runtimes),
                "launchers": module.MCP_LAUNCHERS,
                "schema_source": "mir_mcp.py",
            },
        },
    }
    agents, commands, pack, _, _ = case.checkpoint["managed"]
    assert lock["agents"] == {
        path: {"sha256": agents[path], "project_path": path} for path in pack.agents
    }
    assert lock["commands"] == {
        path: {
            "sha256": commands[path],
            "project_path": path,
            "codex_skill": case.candidate.commands[path],
        }
        for path in pack.commands
    }
    assert ledger == {"schema_version": 1, "consumers": json.loads(case.admission.plan.bindings)}
    assert lock["consumer_binding"] == ledger["consumers"][case.current]
    assert ledger["consumers"][case.peer] == case.peer_row["binding"]

    registry = json.loads(docs["registry"])
    registry["schema_version"] = 2
    unmigrated = case.admission.plan._replace(registry=json.dumps(registry).encode())
    with pytest.raises(CapabilityError) as error:
        case.build(admission=case.admission._replace(plan=unmigrated))
    assert (error.value.reason, error.value.member) == ("mismatch", "registry")


@pytest.mark.parametrize("document", ["receipt", "project_lock", "ledger"])
def test_converted_documents_match_legacy_json_bytes(converted_documents, tmp_path, document):
    data = converted_documents.build()[document]
    path = tmp_path / "legacy.json"
    module._atomic_write_json(path, json.loads(data))
    assert data == path.read_bytes()


@pytest.mark.parametrize("schema", [1, 2])
def test_converted_documents_follow_admitted_legacy_registry_migration(converted_documents, schema):
    case = converted_documents
    captured = planning_inputs(case.work, schema=schema)
    old_row = {"commit": LOCKED, "profile": "code_app", "plugins": {CORE: "a" * 64}}
    captured["registry"].update(active_commit=LOCKED, consumers={case.current: old_row})
    old_lock = captured_enrollment(case.candidate, old_row)
    captured["project_locks"][case.current] = old_lock
    captured["verified_project_paths"][case.current] = old_lock

    admission = case.admit(captured)
    docs = case.build(admission=admission)
    assert docs["registry"] == admission.plan.registry
    registry = json.loads(docs["registry"])
    binding = registry["consumers"][case.current]["binding"]
    assert registry["schema_version"] == 3
    assert registry["consumers"] == {
        case.current: {
            "commit": REMOTE,
            "profile": "code_app",
            "plugins": {name: case.checkpoint["plugins"][name] for name in (CORE, MCP_NAME)},
            "binding": binding,
        }
    }
    assert json.loads(docs["ledger"]) == {"schema_version": 1, "consumers": {case.current: binding}}
    assert json.loads(docs["project_lock"])["consumer_binding"] == binding
    assert captured["registry"]["consumers"] == {case.current: old_row}
    assert captured["bindings"] == {}


@pytest.mark.parametrize(
    ("member", "change"),
    [
        ("provider", {"provider": FETCH_ORIGIN}),
        ("export_commit", {"export_commit": LOCKED}),
    ],
)
def test_converted_receipt_refuses_provenance_mismatch(converted_documents, member, change):
    case = converted_documents
    with pytest.raises(CapabilityError) as error:
        case.build(
            provenance=case.provenance._replace(
                approval=replace(case.provenance.approval, **change)
            )
        )
    assert (error.value.reason, error.value.member) == ("mismatch", member)


def test_converted_receipt_refuses_different_admitted_approval_id(converted_documents):
    case = converted_documents
    other_id = "0" * 64
    assert other_id != case.admission.approval_id
    with pytest.raises(CapabilityError) as error:
        case.build(admission=case.admission._replace(approval_id=other_id))
    assert (error.value.reason, error.value.member) == ("mismatch", "approval_id")


def test_converted_receipt_refuses_missing_native_build_pin(converted_documents):
    case = converted_documents
    records = case.native_records | {
        "unapproved": {**case.native_records[MCP_NAME], "install_path": "bin/unapproved"}
    }
    with pytest.raises(CapabilityError) as error:
        case.build(native_records=records)
    assert (error.value.reason, error.value.member) == ("missing", "native_artifacts.unapproved")


@pytest.mark.parametrize(
    ("field", "value"),
    [
        ("plugin", CORE),
        ("install_path", "bin/another"),
        ("sha256", "9" * 64),
        ("size", 124),
    ],
)
def test_converted_receipt_refuses_disagreeing_native_record(converted_documents, field, value):
    case = converted_documents
    records = deepcopy(case.native_records)
    record = records[MCP_NAME]
    target = case.provenance.approval.target
    if field in {"sha256", "size"}:
        record["targets"][target][field] = value
    else:
        record[field] = value
    with pytest.raises(CapabilityError) as error:
        case.build(native_records=records)
    assert (error.value.reason, error.value.member) == ("mismatch", f"native_artifacts.{MCP_NAME}")


def test_converted_receipt_records_only_the_approved_native_target(converted_documents):
    case = converted_documents
    records = deepcopy(case.native_records)
    target = case.provenance.approval.target
    record = records[MCP_NAME]
    record["targets"]["x86_64-pc-windows-msvc"] = {**record["targets"][target], "size": 7}
    docs = case.build(native_records=records)
    for document in (docs["receipt"], docs["project_lock"]):
        emitted = json.loads(document)["native_artifacts"][MCP_NAME]
        assert emitted == {
            **case.native_records[MCP_NAME],
            "targets": {target: record["targets"][target]},
        }


def test_converted_receipt_refuses_missing_native_target_pin(converted_documents):
    case = converted_documents
    records = deepcopy(case.native_records)
    targets = records[MCP_NAME]["targets"]
    pin = targets.pop(case.provenance.approval.target)
    targets["x86_64-pc-windows-msvc"] = pin
    with pytest.raises(CapabilityError) as error:
        case.build(native_records=records)
    assert (error.value.reason, error.value.member) == ("missing", f"native_artifacts.{MCP_NAME}")


def test_converted_apply_documents_round_trip_with_lagging_peer(converted_documents):
    case = converted_documents
    manager = case.manager
    docs = case.build()
    shutil.copytree(case.work.next_provider, manager.active_path)
    manager.lock_path.parent.mkdir(exist_ok=True)
    for path, data in (
        (manager.active_receipt_path, docs["receipt"]),
        (manager.registry_path, docs["registry"]),
        (manager.consumer_bindings_path, docs["ledger"]),
        (manager.lock_path, docs["project_lock"]),
    ):
        path.write_bytes(data)
    manager.consumer_bindings_path.chmod(0o600)
    registry = json.loads(manager.registry_path.read_bytes())
    assert registry["consumers"][case.peer] == case.peer_row
    assert not (Path(case.peer) / LOCK).exists()
    registration = ("mir-yoke", str(manager.active_path), case.admission.plan.registration_union)
    locks = {case.current: manager.lock_path.read_bytes()}
    captured = dict(
        host_mode="converted",
        active_exists=True,
        receipt=manager.active_receipt_path.read_bytes(),
        active_config=(manager.active_path / CONFIG).read_bytes(),
        registry=registry,
        bindings=manager._load_consumer_bindings(),
        project_locks=locks,
        verified_project_paths=locks.copy(),
        materialized_plugins=case.checkpoint["plugins"],
        runtime_registration=dict.fromkeys(case.candidate.required_runtimes, registration),
    )
    calls = []

    def active(approval, metadata, tree):
        assert approval == case.admission.approval_id
        assert metadata == case.metadata
        assert tree == {"root": manager.active_path, "plugin_paths": case.candidate.plugins}
        calls.append(approval)

    rollback = manager._verify_converted_prior(captured, client=SimpleNamespace(active=active))
    assert calls == [case.admission.approval_id]
    assert dict(rollback.plugins) == case.checkpoint["plugins"]


def test_converted_receipt_lists_build_commits_only_for_emitted_records(converted_documents):
    case = converted_documents
    docs = case.build(native_records={})
    receipt = json.loads(docs["receipt"])
    assert receipt["native_build_commits"] == {} and "native_artifacts" not in receipt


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


@pytest.mark.parametrize(
    "fault, index",
    [(None, None), ("restore", 3), ("unlock", None)]
    + [(when, index) for when in ("before", "after") for index in range(4)],
)
def test_converted_root_lock_covers_all_four_writes_and_rollback(
    private_transaction, monkeypatch, fault, index
):
    case = private_transaction
    bound = case.configure(case.fixture.enroll(case.state.capture()))
    manager = case.state.manager
    failed = case.paths[index] if index is not None else None
    writes, restored = [], []
    write, replace_path, flock = module._write_converted_file, os.replace, fcntl.flock
    bind = CapabilityManager._bind_converted_derivatives
    restore_runtime = CapabilityManager._restore_converted_runtime_registration
    prior_active = recovery_tree(manager.active_path)

    with competing_root_lock(case.state.work.state) as exclusive:

        def locked():
            with pytest.raises(BlockingIOError):
                exclusive()
            assert case.fixture.guard.is_dir()

        def check(state, path, payload, **options):
            if options.get("restore"):
                locked()
                restored.append(("state" if path in case.paths else "managed", path))
            elif path in case.paths:
                locked()
                assert case.backup.is_dir()
                writes.append(path)
            return write(state, path, payload, **options)

        def replace_then_fail(source, target, **options):
            if source == case.backup and target == manager.active_path:
                locked()
                restored.append(("active", target))
            if failed is not None and target == failed.name:
                if restored and fault == "restore":
                    raise OSError("fixture restore refused")
                if not restored and fault == "before":
                    raise OSError("fixture state replacement refused")
                if not restored and fault in {"after", "restore"}:
                    replace_path(source, target, **options)
                    raise OSError("fixture replace reported failure")
            replace_path(source, target, **options)

        def bind_generator(owner, *args, **kwargs):
            regenerate = bind(owner, *args, **kwargs)

            def run():
                if restored:
                    locked()
                    restored.append(("derivatives", None))
                return regenerate()

            return run

        def restore(owner, *args, **kwargs):
            locked()
            assert recovery_tree(manager.active_path) == prior_active
            restored.append(("runtime", None))
            return restore_runtime(owner, *args, **kwargs)

        def unlock(fd, operation):
            flock(fd, operation)
            if fault == "unlock" and operation == fcntl.LOCK_UN:
                raise OSError("fixture post-commit unlock refused")

        monkeypatch.setattr(module, "_write_converted_file", check)
        monkeypatch.setattr(os, "replace", replace_then_fail)
        monkeypatch.setattr(CapabilityManager, "_bind_converted_derivatives", bind_generator)
        monkeypatch.setattr(CapabilityManager, "_restore_converted_runtime_registration", restore)
        monkeypatch.setattr(fcntl, "flock", unlock)
        previous = [module._recovery_file(path) for path in case.paths]
        result = bound.apply()
        exclusive()

    assert writes == list(case.paths[: index + 1] if index is not None else case.paths)
    if index is not None:
        members = ("receipt", "registry", "ledger", "project_lock")
        assert (result["applied"], result["reason"], result["member"]) == (
            False,
            "invalid",
            members[index],
        )
        count = index + (fault != "before")
        expected = [("state", path) for path in case.paths[:count]]
        if fault != "restore":
            expected.extend(
                [
                    ("managed", bound.agent),
                    ("managed", manager.project_root / COMMAND),
                    ("derivatives", None),
                ]
            )
        assert restored == [*expected, ("active", manager.active_path), ("runtime", None)]
        assert result["recovery"].complete == (fault != "restore")
        if fault == "restore":
            assert failed in result["recovery"].pending
        else:
            assert [module._recovery_file(path) for path in case.paths] == previous
    else:
        assert not restored and result["applied"] and result["cleanup"].complete
        assert not case.backup.exists()
        assert all(
            module._recovery_file(path) != before
            for path, before in zip(case.paths, previous, strict=True)
        )
        if fault == "unlock":
            assert result["member"] == "root-lock"
            assert any(
                "fixture post-commit unlock refused" in note for note in result["diagnostics"]
            )


def test_converted_selection_change_restores_previous_state_private_transaction(
    private_transaction, monkeypatch
):
    case = private_transaction
    bound = case.configure(case.fixture.enroll(case.state.capture()))
    manager = case.state.manager
    before = recovery_tree(manager.active_path), recovery_tree(manager.project_root)
    prior_state = [module._recovery_file(path) for path in case.paths]
    install = CapabilityManager._converted_install_and_verify
    write = module._write_converted_file

    def no_state_write(state, path, *args, **kwargs):
        assert path not in case.paths
        return write(state, path, *args, **kwargs)

    monkeypatch.setattr(module, "_write_converted_file", no_state_write)
    with competing_root_lock(case.state.work.state) as exclusive:
        restore = CapabilityManager._restore_converted_runtime_registration

        def change(owner, *args, **kwargs):
            result = install(owner, *args, **kwargs)
            case.state.selection.write_text("fixture replacement selection")
            return result

        def recover(owner, *args, **kwargs):
            assert case.fixture.guard.is_dir()
            with pytest.raises(BlockingIOError):
                exclusive()
            assert recovery_tree(manager.active_path) == before[0]
            return restore(owner, *args, **kwargs)

        monkeypatch.setattr(CapabilityManager, "_converted_install_and_verify", change)
        monkeypatch.setattr(CapabilityManager, "_restore_converted_runtime_registration", recover)
        result = bound.apply()
        exclusive()
    assert (result["applied"], result["reason"], result["member"]) == (
        False,
        "mismatch",
        "selection",
    )
    assert result["recovery"].complete
    assert case.state.selection.read_text() == "fixture replacement selection"
    assert before == (recovery_tree(manager.active_path), recovery_tree(manager.project_root))
    assert [module._recovery_file(path) for path in case.paths] == prior_state
    assert all(names == {CORE} for names in bound.runtime.names.values())
    assert [event for event, _ in case.events if event == "derivatives"] == ["derivatives"] * 2


def test_converted_success_never_opens_pointer_for_write(private_transaction, monkeypatch):
    case = private_transaction
    bound = case.configure(case.fixture.enroll(case.state.capture()))
    monkeypatch.setattr(module, "_account_pointer_parent", unexpected)
    monkeypatch.setattr(CapabilityManager, "_publish_account_pointer", unexpected)
    result = bound.apply()
    assert result["account_pointer"] == {"status": "unchanged"}
    assert result["registration_status"] == "restart-required" and result["applied"]


@pytest.mark.parametrize("failure", ["backup", "stage", "guard", "export", None])
def test_converted_success_names_owned_cleanup_survivor(private_transaction, monkeypatch, failure):
    case = private_transaction
    bound = case.configure(case.fixture.enroll(case.state.capture()))
    guard, stage = case.fixture.guard, bound.inputs.stage_parent
    foreign = put(stage, "apply-foreign/keep", "fixture")
    remove, rmdir = module._rmtree, os.rmdir
    survivors = []

    def stop(path, **kwargs):
        path = Path(path)
        assert not path.is_relative_to(foreign.parent)
        if (
            (path == case.backup and failure == "backup")
            or (path.parent == stage and failure == "stage")
            or (path == case.state.work.scratch and failure == "export")
        ):
            assert case.fixture.guard.is_dir()
            assert json.loads(case.paths[-1].read_bytes())["source"]["commit"] == REMOTE
            survivors.append(path)
            raise OSError("fixture cleanup failure")
        return remove(path, **kwargs)

    def stop_guard(path, **kwargs):
        if path == guard.name and failure == "guard":
            survivors.append(guard)
            raise OSError("fixture guard teardown failure")
        return rmdir(path, **kwargs)

    monkeypatch.setattr(module, "_rmtree", stop)
    monkeypatch.setattr(os, "rmdir", stop_guard)
    result = bound.apply()
    assert result["applied"] and foreign.read_text() == "fixture"
    assert result["cleanup"].pending == tuple(survivors)
    assert result["cleanup"].complete == (failure is None)
    assert all(path.exists() for path in survivors)


def test_converted_first_upgrade_restores_verified_legacy_mcp_only_receipt_transaction(
    private_transaction, legacy_prior, guarded_prior, monkeypatch
):
    from tempfile import mkstemp

    case = private_transaction
    prior = legacy_prior(registry_schema=3, acks="mcp-only")
    state, install, _ = guarded_prior
    manager = state.manager
    active = manager.active_path
    hook = active / "plugins" / PEER
    old_hooks = prior["materialized_plugins"][PEER]
    put(hook, "hooks/hooks.json", module._HOOKS_SCHEMA)
    launcher = Path(__file__).resolve().parents[1] / (
        "plugins/mir-lifecycle-hooks/hooks/windows_hook.py"
    )
    shutil.copyfile(launcher, hook / "hooks/windows_hook.py")
    candidate = add_fixture_mcp(active, json.loads(prior["active_config"]))
    put(state.work.project, CONFIG, (active / CONFIG).read_text())
    pins = {
        name: module._tree_digest(active / candidate.plugins[name]) for name in (PEER, MCP_NAME)
    }

    def fix(body):
        return body.replace("c" * 64, pins[MCP_NAME]).replace(old_hooks, pins[PEER])

    prior["materialized_plugins"].update(pins)
    prior["registry"] = json.loads(fix(json.dumps(prior["registry"])))
    key = str(state.work.project)
    prior["project_locks"][key] = fix(prior["project_locks"][key].decode()).encode()
    receipt = json.loads(fix(prior["receipt"].decode()))
    receipt["marketplaces"] = {
        path: {"sha256": digest}
        for path, digest in module._validate_marketplaces(manager.active_path, candidate).items()
    }
    prior["receipt"] = module._converted_json(receipt)
    install(prior)
    lock = json.loads(manager.lock_path.read_bytes())
    lock["marketplaces"] = receipt["marketplaces"]
    for relative, record in lock["agents"].items():
        target = put(state.work.project, relative, (active / relative).read_text())
        record["sha256"] = module._file_digest(target)
    manager.lock_path.write_bytes(module._converted_json(lock))
    put(
        state.work.project,
        "config/capability-acknowledgements.local.json",
        {
            "active_package_digest_acknowledgements": {PEER: pins[PEER]},
        },
    )
    bound = case.configure(prior)
    monkeypatch.setattr(module.tempfile, "mkstemp", mkstemp, raising=False)
    monkeypatch.setattr(module, "_atomic_write_bytes", state.recovery_writers[0])

    write = module._write_converted_file

    def refuse(state, path, data, **options):
        if path == manager.lock_path and not options.get("restore"):
            assert json.loads(manager.active_receipt_path.read_bytes())["schema_version"] == 3
            raise OSError("fixture project lock refused")
        return write(state, path, data, **options)

    monkeypatch.setattr(module, "_write_converted_file", refuse)
    result = bound.apply()
    assert (result["reason"], result["member"]) == ("invalid", "project_lock"), result
    assert result["recovery"].complete
    assert manager.active_receipt_path.read_bytes() == prior["receipt"]
    assert all(MCP_NAME in names for names in bound.runtime.names.values())


def test_converted_multi_target_transaction_with_lagging_caller(private_transaction):
    case = private_transaction
    prior = case.state.capture()
    peer = case.state.work.root / "fixture-lagging"
    row = lagging_row(prior, str(peer), prior["registry"]["active_plugins"].copy())
    row["profile"] = "code_app"
    config_bytes = (case.state.work.project / CONFIG).read_bytes()
    put(peer, CONFIG, config_bytes.decode())
    config = load_capability_config(peer / CONFIG)
    peer_lock = captured_enrollment(config, row, binding=row["binding"])
    peer_lock_path = put(peer, LOCK, peer_lock.decode())
    bound = case.configure(case.fixture.enroll(prior), native=True)
    result = bound.apply()
    assert result["applied"], result
    receipt, registry, ledger, lock = (json.loads(path.read_bytes()) for path in case.paths)
    assert registry["consumers"][str(peer)] == row
    assert ledger["consumers"][str(peer)] == row["binding"]
    assert peer_lock_path.read_bytes() == peer_lock
    assert receipt["native_artifacts"] == lock["native_artifacts"]
    assert list(receipt["native_artifacts"]["project-hooks"]["targets"]) == ["aarch64-apple-darwin"]
    assert receipt["updated_at"] == "2026-02-03T00:00:00+00:00"
    manager, client = case.state.manager, case.state.client
    calls = []

    def active(approval_id, metadata, tree):
        calls.append(approval_id)
        assert approval_id == bound.approved and metadata == bound.metadata
        return VerifiedHostApproval(approval_id=approval_id)

    client.active = active
    peer_manager = CapabilityManager(peer, host_approval_client=client)
    for caller in (manager, peer_manager):
        with caller._converted_apply_guard() as lease:
            _, plan = caller._capture_and_verify_converted_prior(
                prior,
                client=client,
                inputs=bound.inputs,
                lease=lease,
                continuation=lambda *a, **k: None,
            )
        assert plan.approval_id == bound.approved
    assert calls == [bound.approved] * 2


def test_converted_transaction_keeps_commit_when_real_marker_raises(
    private_transaction, monkeypatch
):
    case = private_transaction
    bound = case.configure(case.fixture.enroll(case.state.capture()))
    enter = CapabilityManager._converted_commit_with_lease

    @contextmanager
    def fail_after_mark(owner, *args, **kwargs):
        with enter(owner, *args, **kwargs) as mark:

            def mark_then_fail():
                mark()
                raise OSError("fixture fault after marker")

            yield mark_then_fail

    monkeypatch.setattr(CapabilityManager, "_converted_commit_with_lease", fail_after_mark)
    previous = [path.read_bytes() for path in case.paths]
    result = bound.apply()
    assert result["applied"], result
    assert result["cleanup"].complete and not case.backup.exists()
    assert all(
        path.read_bytes() != before for path, before in zip(case.paths, previous, strict=True)
    )
    assert bound.agent.read_text() == "candidate agent"
    assert case.state.manager.active_path.is_dir()
    assert not case.fixture.guard.exists() and not list(bound.inputs.stage_parent.iterdir())


@pytest.mark.parametrize("drift", ["agent", "agent-mode", "removed-command", "created-parent"])
def test_converted_transaction_refuses_derivative_managed_drift(
    private_transaction, monkeypatch, drift
):
    case = private_transaction
    bound = case.configure(case.fixture.enroll(case.state.capture()), drift=drift)
    writes = []
    write = module._write_converted_file

    def record(state, path, data, **options):
        if path in case.paths:
            writes.append(path)
        return write(state, path, data, **options)

    monkeypatch.setattr(module, "_write_converted_file", record)
    previous = [path.read_bytes() for path in case.paths]
    result = bound.apply()
    assert not result["applied"] and result["reason"] == "mismatch", result
    assert not writes
    assert [path.read_bytes() for path in case.paths] == previous
    if drift == "created-parent":
        assert (case.state.work.project / COMMAND).parent in result["recovery"].pending


@pytest.mark.parametrize("prefix", ["apply-", "native-check-"])
def test_converted_transaction_reports_unidentified_allocation(
    private_transaction, monkeypatch, prefix
):
    case = private_transaction
    bound = case.configure(case.fixture.enroll(case.state.capture()))
    allocated = []
    mkdtemp, lstat = native.tempfile.mkdtemp, Path.lstat

    def allocate(*args, **kwargs):
        path = mkdtemp(*args, **kwargs)
        if kwargs["prefix"] == prefix and not allocated:
            allocated.append(Path(path))
        return path

    def observe(path):
        if allocated == [path]:
            raise OSError("fixture allocation identity unavailable")
        return lstat(path)

    monkeypatch.setattr(native.tempfile, "mkdtemp", allocate)
    monkeypatch.setattr(Path, "lstat", observe)
    result = bound.apply()
    assert not result["applied"], result
    assert allocated and allocated[0] in result["recovery"].pending
    assert not result["recovery"].complete


def test_converted_transaction_reports_unobservable_guard(private_transaction, monkeypatch):
    case = private_transaction
    bound = case.configure(case.fixture.enroll(case.state.capture()))
    guard = case.fixture.guard
    rmdir, lstat = os.rmdir, os.lstat

    def remove(path, **options):
        if path == guard.name:
            raise OSError("fixture guard teardown failed")
        return rmdir(path, **options)

    def observe(path, **options):
        if path == guard:
            raise OSError("fixture guard observation failed")
        return lstat(path, **options)

    monkeypatch.setattr(os, "rmdir", remove)
    monkeypatch.setattr(os, "lstat", observe)
    result = bound.apply()
    assert result["applied"]
    assert result["cleanup"].pending == (guard,)


@pytest.fixture
def converted_retirement(private_transaction):
    case = private_transaction
    prior = case.fixture.enroll(case.state.capture())
    project = case.state.work.project
    lock = json.loads((project / LOCK).read_bytes())
    removed = ".claude/agents/retired.md"
    kept = ".claude/commands/retired.md"
    for kind, path in (("agents", removed), ("commands", kept)):
        target = put(project, path, "previous delivery")
        lock.setdefault(kind, {})[path] = {
            "project_path": path, "sha256": module._file_digest(target)
        }
    lock["commands"][kept]["codex_skill"] = f"{CORE}:{CORE}"
    (project / kept).write_bytes(b"changed locally")
    data = json.dumps(lock).encode()
    (project / LOCK).write_bytes(data)
    for field in ("project_locks", "verified_project_paths"):
        prior[field][str(project)] = data

    return case.configure(prior), project, removed, kept


def test_converted_transaction_retires_only_unchanged_files(converted_retirement):
    bound, project, removed, kept = converted_retirement
    result = bound.apply()
    assert result["applied"], result
    assert result["agent_changes"][removed] == "remove"
    assert result["command_changes"][kept] == "kept-locally-changed"
    assert not (project / removed).exists()
    assert (project / kept).read_bytes() == b"changed locally"
    current = json.loads((project / LOCK).read_bytes())
    assert removed not in current["agents"] and kept not in current["commands"]


def test_converted_transaction_restores_retired_agent(
    converted_retirement, private_transaction, monkeypatch
):
    bound, project, removed, _ = converted_retirement
    target = project / removed
    target.chmod(0o640)
    mode = stat.S_IMODE(target.stat().st_mode)
    body = target.read_bytes()
    before = (project / LOCK).read_bytes()
    write = module._write_converted_file
    observed = []

    # Converted registration precedes removal. Fail the first subsequent state write.
    def fail_receipt(state, path, data, **options):
        if path == private_transaction.paths[0] and not options.get("restore"):
            observed.append(not target.exists())
            raise OSError("injected receipt failure")
        return write(state, path, data, **options)

    monkeypatch.setattr(module, "_write_converted_file", fail_receipt)
    result = bound.apply()
    assert observed == [True], result
    assert not result["applied"] and result["member"] == "receipt", result
    assert (project / LOCK).read_bytes() == before
    assert target.is_file(), "removed agent missing after rollback"
    assert target.read_bytes() == body
    assert stat.S_IMODE(target.stat().st_mode) == mode
    assert result["recovery"].complete


def test_converted_transaction_retains_prepared_output(private_transaction):
    case = private_transaction
    bound = case.configure(case.fixture.enroll(case.state.capture()))
    result = bound.apply()
    assert result["applied"] and not result["dry_run"], result
    assert result["profile"] == "code_app"
    assert result["plugins"] == [CORE, PEER]
    assert (result["locked_commit"], result["remote_commit"], result["required_commit"]) == (
        ACTIVE,
        REMOTE,
        REMOTE,
    )
    assert (
        result["agent_changes"][bound.agent.relative_to(case.state.work.project).as_posix()]
        == "update"
    )
    assert "command_changes" in result and "supported" in result["runtime_support"]


def test_converted_transaction_keeps_first_cause_and_backup_when_compensation_raises(
    private_transaction, monkeypatch
):
    case = private_transaction
    bound = case.configure(case.fixture.enroll(case.state.capture()))
    write = module._write_converted_file
    calls = []

    def fail(state, path, data, **options):
        if path == case.paths[-1]:
            error = CapabilityError(
                "fixture write refused", reason="mismatch", member="fixture-member"
            )
            error.add_note("fixture write diagnosis")
            raise error
        return write(state, path, data, **options)

    def refuse(owner, state):
        calls.append(state)
        assert case.fixture.guard.is_dir()
        raise OSError("fixture compensation interrupted")

    monkeypatch.setattr(module, "_write_converted_file", fail)
    monkeypatch.setattr(CapabilityManager, "_restore_converted_state", refuse)
    result = bound.apply()
    assert len(calls) == 1
    assert (result["applied"], result["reason"], result["member"]) == (
        False,
        "mismatch",
        "fixture-member",
    )
    assert "fixture write diagnosis" in result["diagnostics"]
    assert any("fixture compensation interrupted" in note for note in result["diagnostics"])
    assert not result["recovery"].complete
    assert case.backup.is_dir() and case.backup in result["recovery"].pending
    assert set(case.paths[:-1]) <= set(result["recovery"].pending)


def test_converted_scratch_normal_exit_reports_cleanup_inside_caller_except(tmp_path):
    pending = {}

    def refuse(_path):
        raise OSError("fixture scratch removal refused")

    try:
        raise ValueError("fixture caller error")
    except ValueError as caller:
        with pytest.raises(OSError, match="fixture scratch removal refused"):
            with module._converted_scratch(
                tmp_path, prefix="fixture-", pending=pending, remove=refuse
            ) as (path, _):
                assert path.is_dir()
        assert tuple(pending) == (path,)
        assert not getattr(caller, "__notes__", ())


def test_converted_transaction_keeps_partial_report_when_runtime_restore_raises(
    private_transaction, monkeypatch
):
    case = private_transaction
    bound = case.configure(case.fixture.enroll(case.state.capture()))
    write = module._write_converted_file
    bind = CapabilityManager._bind_converted_derivatives
    state_written = False

    def write_then_refuse(state, path, data, **options):
        nonlocal state_written
        write(state, path, data, **options)
        if path == case.paths[0] and not options.get("restore"):
            state_written = True
            raise OSError("fixture first state write reported failure")

    def bind_generator(owner, *args, **kwargs):
        regenerate = bind(owner, *args, **kwargs)

        def run():
            regenerated = regenerate()
            if state_written:
                bound.agent.write_text("fixture reverse generator changed managed agent")
            return regenerated

        return run

    def refuse_runtime(owner, *args, attempted, **kwargs):
        assert attempted == module._RUNTIMES
        raise OSError("fixture runtime compensation refused")

    monkeypatch.setattr(module, "_write_converted_file", write_then_refuse)
    monkeypatch.setattr(CapabilityManager, "_bind_converted_derivatives", bind_generator)
    monkeypatch.setattr(
        CapabilityManager, "_restore_converted_runtime_registration", refuse_runtime
    )
    result = bound.apply()

    assert state_written and not result["applied"]
    assert result["member"] == "receipt"
    assert any("fixture runtime compensation refused" in note for note in result["diagnostics"])
    recovery = result["recovery"]
    assert set(recovery.pending) == {bound.agent, *map(Path, module._RUNTIMES)}
    assert not recovery.complete and recovery.active_restored


def test_converted_direct_publication_raises_runtime_restore_error_with_pending_note(
    managed_publication, monkeypatch
):
    fixture = managed_publication

    def drift(forward):
        if not forward:
            fixture.agent.write_text("fixture reverse generator changed managed agent")

    def refuse_runtime(*_args, **_kwargs):
        raise OSError("fixture runtime compensation refused")

    fixture.generator_effect = drift
    monkeypatch.setattr(
        CapabilityManager, "_restore_converted_runtime_registration", refuse_runtime
    )
    with pytest.raises(OSError, match="fixture runtime compensation refused") as caught:
        fixture.exercise()

    publication = caught.value.__context__
    assert "derivative regeneration failed" in str(publication)
    assert any(
        note.startswith("publication recovery incomplete: ") and repr(fixture.agent) in note
        for note in publication.__notes__
    )


def test_converted_transaction_keeps_prepare_refusal_after_export_cleanup_failure(
    private_transaction, monkeypatch
):
    case = private_transaction
    bound = case.configure(case.fixture.enroll(case.state.capture()))
    remove = shutil.rmtree

    def refuse_admission(_proof):
        raise HostApprovalRefusal("mismatch", "fixture-selection")

    def remove_then_refuse(path, *args, **kwargs):
        remove(path, *args, **kwargs)
        if path == case.state.work.scratch:
            raise OSError("fixture export cleanup refused")

    monkeypatch.setattr(case.state.client, "admit", refuse_admission)
    monkeypatch.setattr(shutil, "rmtree", remove_then_refuse)
    result = bound.apply()

    assert (result["applied"], result["reason"], result["member"]) == (
        False,
        "mismatch",
        "fixture-selection",
    )
    assert any("fixture export cleanup refused" in note for note in result["diagnostics"])
    assert str(HostApprovalRefusal("mismatch", "fixture-selection")) in result["diagnostics"]
    assert result["recovery"].complete and not result["recovery"].pending


def test_converted_transaction_retains_prepared_output_on_preflight_refusal(
    private_transaction, monkeypatch
):
    case = private_transaction
    bound = case.configure(case.fixture.enroll(case.state.capture()))
    (case.state.work.project / "AGENTS.md").unlink()
    monkeypatch.setattr(case.state.client, "admit", unexpected)
    result = bound.apply()

    assert (result["applied"], result["reason"], result["member"]) == (
        False,
        "missing",
        "AGENTS.md",
    )
    assert result["profile"] == "code_app" and result["plugins"] == [CORE, PEER]
    assert (result["locked_commit"], result["remote_commit"], result["required_commit"]) == (
        ACTIVE,
        REMOTE,
        REMOTE,
    )
    assert result["missing_project_paths"] == ["AGENTS.md"]
    assert result["agent_changes"][bound.agent.relative_to(case.state.work.project).as_posix()] == (
        "update"
    )
    assert COMMAND in result["command_changes"]


def _no_state_writes(case, monkeypatch):
    writes, write = [], module._write_converted_file

    def record(state, path, data, **options):
        if path in case.paths:
            writes.append(path)
        return write(state, path, data, **options)

    monkeypatch.setattr(module, "_write_converted_file", record)
    return writes


@pytest.mark.parametrize("field", ["generator", "clock", "sessions"])
def test_converted_transaction_refuses_incomplete_inputs(private_transaction, monkeypatch, field):
    case = private_transaction
    bound = case.configure(case.fixture.enroll(case.state.capture()))
    monkeypatch.setattr(case.state.client, "admit", unexpected)
    result = bound.apply(**{field: None})
    assert (result["applied"], result["reason"], result["member"]) == (False, "missing", "inputs")
    assert not case.fixture.guard.exists()


def test_converted_transaction_refuses_changed_source_commit(private_transaction, monkeypatch):
    case = private_transaction
    bound = case.configure(case.fixture.enroll(case.state.capture()))
    writes = _no_state_writes(case, monkeypatch)
    previous = [path.read_bytes() for path in case.paths]
    result = bound.apply(approval=replace(bound.approval, source_commit="f" * 40))
    assert (result["applied"], result["reason"], result["member"]) == (
        False,
        "mismatch",
        "source_commit",
    )
    assert not writes and [path.read_bytes() for path in case.paths] == previous


def test_converted_transaction_refuses_replaced_published_root(private_transaction, monkeypatch):
    case = private_transaction
    bound = case.configure(case.fixture.enroll(case.state.capture()))
    active = case.state.manager.active_path
    commit = case.state.client.commit

    def replace_published(**evidence):
        verdict = commit(**evidence)
        parked = active.with_name("fixture-parked")
        active.rename(parked)
        shutil.copytree(parked, active, symlinks=True)
        return verdict

    monkeypatch.setattr(case.state.client, "commit", replace_published)
    writes = _no_state_writes(case, monkeypatch)
    result = bound.apply()
    assert not result["applied"] and result["reason"] == "mismatch", result
    assert not writes


def test_converted_transaction_applies_with_created_managed_parent(private_transaction):
    case = private_transaction
    bound = case.configure(case.fixture.enroll(case.state.capture()), drift="new-parent")
    result = bound.apply()
    assert result["applied"], result
    assert (case.state.work.project / COMMAND).is_file()


def test_converted_transaction_reports_guard_unobservable_after_creation(
    private_transaction, monkeypatch
):
    case = private_transaction
    bound = case.configure(case.fixture.enroll(case.state.capture()))
    guard, stat = case.fixture.guard, os.stat

    def observe(path, *args, **kwargs):
        if path == guard.name and kwargs.get("dir_fd") is not None:
            raise OSError("fixture guard identity unavailable")
        return stat(path, *args, **kwargs)

    monkeypatch.setattr(os, "stat", observe)
    result = bound.apply()
    assert not result["applied"], result
    assert guard in result["recovery"].pending and not result["recovery"].complete


def test_converted_transaction_reports_surviving_export_directory(private_transaction, monkeypatch):
    case = private_transaction
    bound = case.configure(case.fixture.enroll(case.state.capture()))
    exports = []
    remove = shutil.rmtree

    def refuse_admission(proof):
        exports.append(proof["export_tree"].parent)
        raise HostApprovalRefusal("mismatch", "fixture-selection")

    def refuse_export_cleanup(path, *args, **kwargs):
        if Path(path) in exports:
            assert case.fixture.guard.is_dir()
            raise OSError("fixture export removal refused")
        return remove(path, *args, **kwargs)

    monkeypatch.setattr(case.state.client, "admit", refuse_admission)
    monkeypatch.setattr(shutil, "rmtree", refuse_export_cleanup)
    result = bound.apply()

    assert (result["applied"], result["reason"], result["member"]) == (
        False,
        "mismatch",
        "fixture-selection",
    )
    assert any(
        note.startswith("scratch cleanup pending: ") and "fixture export removal refused" in note
        for note in result["diagnostics"]
    )
    (export,) = exports
    assert export.is_dir() and export.parent == bound.inputs.export_parent
    assert result["recovery"].pending == (export,) and not result["recovery"].complete


@pytest.mark.parametrize("converted_guard", ["FixtureProject"], indirect=True)
def test_converted_transaction_binds_one_current_key(private_transaction, monkeypatch):
    case = private_transaction
    manager, client = case.state.manager, case.state.client
    prior = case.fixture.enroll(case.state.capture())
    bound = case.configure(prior)
    raw = str(manager.project_root)
    normalized = raw.lower()
    assert manager.project_root.name == "FixtureProject" and normalized != raw
    _, registry, ledger, lock = case.paths
    for path in (registry, ledger):
        document = json.loads(path.read_bytes())
        rows = document["consumers"]
        rows[normalized] = rows.pop(raw)
        path.write_bytes(module._converted_json(document))
    prior_binding = json.loads(lock.read_bytes())["consumer_binding"]
    normcase, key_reads = os.path.normcase, []

    def normalize(path):
        if path == raw:
            key_reads.append(path)
            return normalized
        return normcase(path)

    def verify_active(approval_id, metadata, tree):
        assert approval_id == bound.approved and metadata == bound.metadata
        assert tree["root"] == manager.active_path
        return VerifiedHostApproval(approval_id=approval_id)

    monkeypatch.setattr(os.path, "normcase", normalize)
    result = bound.apply()
    assert result["applied"], result.get("diagnostics", result)
    assert key_reads == [raw]
    receipt, registry, ledger, lock = (json.loads(path.read_bytes()) for path in case.paths)
    assert receipt["installation_sessions"].keys() == {normalized}
    assert registry["consumers"].keys() == ledger["consumers"].keys() == {normalized}
    assert (
        registry["consumers"][normalized]["binding"]
        == ledger["consumers"][normalized]
        == lock["consumer_binding"]
        == prior_binding
    )
    client.active = verify_active
    with manager._converted_apply_guard() as lease:
        _, plan = manager._capture_and_verify_converted_prior(
            prior,
            inputs=bound.inputs,
            client=client,
            lease=lease,
            continuation=lambda *_args, **_kwargs: None,
        )
    assert plan.approval_id == bound.approved and key_reads == [raw, raw]


def test_converted_transaction_keeps_managed_error_when_runtime_compensation_raises(
    private_transaction, monkeypatch
):
    case = private_transaction
    bound = case.configure(case.fixture.enroll(case.state.capture()))
    bind = CapabilityManager._bind_converted_derivatives
    attempts, exports = [], []
    remove = shutil.rmtree

    def bind_generator(owner, *args, **kwargs):
        regenerate = bind(owner, *args, **kwargs)
        results = iter((lambda: False, regenerate))
        return lambda: next(results)()

    def refuse_runtime(_owner, *_args, attempted, **_kwargs):
        assert case.fixture.guard.is_dir()
        attempts.append(attempted)
        raise OSError("fixture runtime compensation refused")

    def refuse_export_cleanup(path, *args, **kwargs):
        if Path(path) == case.state.work.scratch:
            exports.append(Path(path))
            raise OSError("fixture export removal refused after compensation")
        return remove(path, *args, **kwargs)

    monkeypatch.setattr(shutil, "rmtree", refuse_export_cleanup)
    monkeypatch.setattr(CapabilityManager, "_bind_converted_derivatives", bind_generator)
    monkeypatch.setattr(
        CapabilityManager, "_restore_converted_runtime_registration", refuse_runtime
    )
    monkeypatch.setattr(case.state.client, "commit", unexpected)
    result = bound.apply()

    assert attempts == [module._RUNTIMES]
    assert (result["applied"], result["member"]) == (False, "managed")
    assert "recovery failed: fixture runtime compensation refused" in result["diagnostics"]
    assert not result["recovery"].complete
    (export,) = exports
    assert set(result["recovery"].pending) == {export, *map(Path, module._RUNTIMES)}
    assert export.is_dir()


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


@pytest.fixture
def public_update_transaction(private_transaction, monkeypatch):
    case = private_transaction
    configure = case.configure

    def configure_public(prior, **kwargs):
        bound = configure(prior, **kwargs)
        manager = public_transaction_manager(case, prior, bound)
        bound.apply = lambda: apply_public_transaction(manager, "update")
        return bound

    monkeypatch.setattr(case, "configure", configure_public)
    return case


def test_converted_selection_change_restores_previous_state_apply(
    public_update_transaction, monkeypatch
):
    test_converted_selection_change_restores_previous_state_private_transaction(
        public_update_transaction, monkeypatch
    )


def test_converted_first_upgrade_restores_verified_legacy_mcp_only_receipt_apply(
    public_update_transaction, legacy_prior, guarded_prior, monkeypatch
):
    test_converted_first_upgrade_restores_verified_legacy_mcp_only_receipt_transaction(
        public_update_transaction, legacy_prior, guarded_prior, monkeypatch
    )


@pytest.mark.parametrize("operation", ["sync", "update"])
def test_converted_refuses_unverified_prior_state_before_mutation_apply(
    private_transaction, monkeypatch, operation
):
    case = private_transaction
    prior = case.fixture.enroll(case.state.capture())
    bound = case.configure(prior)
    manager = public_transaction_manager(case, prior, bound)
    manager.lock_path.write_bytes(b"{}")
    before = recovery_tree(manager.active_path), recovery_tree(manager.project_root)
    monkeypatch.setattr(CapabilityManager, "_converted_publish_candidate", unexpected)
    monkeypatch.setattr(case.state.client, "admit", unexpected)
    result = apply_public_transaction(manager, operation)
    assert (result["applied"], result["reason"], result["member"]) == (
        False,
        "invalid",
        "project-lock",
    )
    assert result["recovery"].complete and not case.state.work.fetches
    assert before == (recovery_tree(manager.active_path), recovery_tree(manager.project_root))


def accept_public_prior(case, bound):
    def active(identifier, metadata, tree):
        assert identifier == bound.approved and metadata == bound.metadata
        assert tree["root"] == case.state.manager.active_path
        return VerifiedHostApproval(approval_id=identifier)

    case.state.client.active = active


@pytest.mark.parametrize("operation", ["sync", "update"])
def test_converted_first_install_and_locked_sync_apply(private_transaction, monkeypatch, operation):
    case = private_transaction
    prior = case.fixture.enroll(case.state.capture(empty=True))
    bound = case.configure(prior)
    # The candidate declares an inline acknowledgement and the local file exists.
    source = case.state.work.next_provider / CONFIG
    config = json.loads(source.read_bytes())
    config["active_package_digest_acknowledgements"] = {PEER: "fixture invalid digest"}
    put(source.parent, source.name, config)
    if operation == "sync":
        put(case.state.work.project, CONFIG, config)
    manager = public_transaction_manager(case, prior, bound)
    ack = put(manager.project_root, "config/capability-acknowledgements.local.json", "{}")
    pointer = put(case.state.work.account, str(module._ACCOUNT_POINTER), "fixture pointer\n")
    open_file = os.open
    open_path = Path.open

    def no_ack_or_pointer(path, *args, **kwargs):
        assert Path(path).name not in {ack.name, pointer.name}
        return open_file(path, *args, **kwargs)

    def no_ack_or_pointer_path(path, *args, **kwargs):
        assert path not in {ack, pointer}
        return open_path(path, *args, **kwargs)

    monkeypatch.setattr(module, "load_consumer_acknowledgements", unexpected)
    monkeypatch.setattr(module, "_account_pointer_parent", unexpected)
    monkeypatch.setattr(CapabilityManager, "_publish_account_pointer", unexpected)
    monkeypatch.setattr(CapabilityManager, "_apply", unexpected)
    with monkeypatch.context() as patch:
        patch.setattr(os, "open", no_ack_or_pointer)
        patch.setattr(Path, "open", no_ack_or_pointer_path)
        result = apply_public_transaction(manager, operation)
        assert result["applied"] and result["required_commit"] == REMOTE, result
        assert result["account_pointer"] == {"status": "unchanged"} and result["cleanup"].complete
        print("Converted applied result keys:", sorted(result))

        accept_public_prior(case, bound)
        case.events.clear()
        result = apply_public_transaction(manager, "sync")
    assert result["applied"] and result["cleanup"].complete, result
    assert result["locked_commit"] == result["required_commit"] == REMOTE
    assert json.loads(manager.lock_path.read_bytes())["source"]["commit"] == REMOTE
    assert pointer.read_text() == "fixture pointer\n" and ack.read_text() == "{}"


def test_converted_fresh_helper_refusal_after_preview_then_reuse(private_transaction, monkeypatch):
    case = private_transaction
    prior = case.fixture.enroll(case.state.capture())
    bound = case.configure(prior)
    manager = public_transaction_manager(case, prior, bound)
    client = case.state.client
    admits = []
    client.preview = lambda proof: admits.append(("preview", proof["fetched_commit"]))
    assert manager.update()["ready_to_apply"]
    admit = client.admit

    def refuse(proof):
        assert case.fixture.guard.is_dir()
        admits.append(("admit", proof["fetched_commit"]))
        raise HostApprovalRefusal("mismatch", "fixture-selection")

    before = recovery_tree(manager.active_path), recovery_tree(manager.project_root)
    with monkeypatch.context() as patch:
        patch.setattr(client, "admit", refuse)
        patch.setattr(CapabilityManager, "_converted_publish_candidate", unexpected)
        result = apply_public_transaction(manager, "update")
    assert (result["applied"], result["reason"], result["member"]) == (
        False,
        "mismatch",
        "fixture-selection",
    )
    assert admits == [("preview", REMOTE), ("admit", REMOTE)]
    assert before == (recovery_tree(manager.active_path), recovery_tree(manager.project_root))
    assert client.admit is admit and result["recovery"].complete
    assert apply_public_transaction(manager, "update")["applied"]


def test_converted_lagging_peer_preview_and_apply_on_shared_home(private_transaction):
    case = private_transaction
    state, fixture = case.state, case.fixture
    work = state.work
    prior = state.capture()
    project_a, project_b = work.project, work.root / "fixture-lagging"
    row = lagging_row(prior, str(project_b), prior["registry"]["active_plugins"].copy())
    row["profile"] = "code_app"
    put(project_b, "AGENTS.md", "# Fixture\n")
    shutil.copytree(project_a / "config", project_b / "config")
    for path in load_capability_config(project_a / CONFIG).required_project_paths:
        if not (project_b / path).exists():
            put(project_b, path, (project_a / path).read_text())
    fixture.enroll(prior)
    config = load_capability_config(project_b / CONFIG)
    lock_b = json.loads(captured_enrollment(config, row, binding=row["binding"]))
    for path, record in lock_b["agents"].items():
        agent = put(project_b, path, (work.provider / path).read_text())
        record["sha256"] = module._file_digest(agent)
    lock_path_b = put(project_b, LOCK, lock_b)
    before_b = lock_path_b.read_bytes()
    bound_a = case.configure(prior, native=True)
    manager_a = public_transaction_manager(case, prior, bound_a)
    result_a = apply_public_transaction(manager_a, "update")
    assert result_a["applied"] and result_a["locked_commit"] == ACTIVE, result_a

    registry = json.loads(manager_a.registry_path.read_bytes())
    ledger = json.loads(manager_a.consumer_bindings_path.read_bytes())["consumers"]
    assert registry["consumers"][str(project_b)] == row
    assert ledger[str(project_b)] == row["binding"] and lock_path_b.read_bytes() == before_b
    row_a = registry["consumers"][str(project_a)]
    binding_a = ledger[str(project_a)]
    lock_a = manager_a.lock_path.read_bytes()
    accept_public_prior(case, bound_a)

    case.events.clear()
    prior_b = {
        "host_mode": "converted",
        "runtime_registration": {
            runtime: ("mir-yoke", str(manager_a.active_path), tuple(sorted(names)))
            for runtime, names in bound_a.runtime.names.items()
        },
    }
    bound_b = case.configure(prior_b, native=True, project=project_b)
    assert bound_b.approved == bound_a.approved
    manager_b = public_transaction_manager(case, prior_b, bound_b, project=project_b)
    previews = []
    state.client.preview = lambda proof: previews.append(proof["fetched_commit"])
    preview_b = manager_b.sync()
    assert preview_b["ready_to_apply"] and preview_b["required_commit"] == REMOTE, preview_b
    assert preview_b["locked_commit"] == LOCKED and previews == [REMOTE]
    result_b = apply_public_transaction(manager_b, "sync")
    assert result_b["applied"] and result_b["required_commit"] == preview_b["required_commit"]
    rows = json.loads(manager_b.registry_path.read_bytes())["consumers"]
    assert rows[str(project_a)] == row_a and rows[str(project_b)]["commit"] == REMOTE
    assert (
        json.loads(manager_b.consumer_bindings_path.read_bytes())["consumers"][str(project_a)]
        == binding_a
    )
    assert manager_a.lock_path.read_bytes() == lock_a
    with manager_a._converted_apply_guard() as lease:
        _, plan = manager_a._capture_and_verify_converted_prior(
            prior_b,
            inputs=bound_b.inputs,
            lease=lease,
            client=state.client,
            continuation=lambda *a, **k: None,
        )
    assert plan.approval_id == bound_a.approved


@pytest.mark.parametrize("operation", ["sync", "update"])
@pytest.mark.parametrize("missing", ["fixture", "inputs", "provenance", "captured"])
def test_converted_incomplete_fixture_keeps_bare_refusal(
    private_transaction, monkeypatch, operation, missing
):
    case = private_transaction
    prior = case.fixture.enroll(case.state.capture(empty=True))
    bound = case.configure(prior)
    complete = public_transaction_manager(case, prior, bound)._converted_operations
    options = (
        {}
        if missing == "fixture"
        else {"converted_operations": complete._replace(**{missing: None})}
    )
    manager = CapabilityManager(
        case.state.work.project,
        host_approval_client=case.state.client,
        git=GitClient(unexpected),
        **options,
    )
    monkeypatch.setattr(CapabilityManager, "_converted_transaction", unexpected)
    with pytest.raises(CapabilityError, match="converted apply requires guarded"):
        getattr(manager, operation)(apply=True)


@pytest.fixture
def legacy_public_apply(converted_guard, monkeypatch):
    work, _, _ = converted_guard
    monkeypatch.setattr(module, "sys_platform", lambda: "darwin")
    monkeypatch.setattr(module, "make_tree_inherit_parent", lambda _: None)
    monkeypatch.setattr(CapabilityManager, "_registration_plan", lambda *a, **k: {})
    monkeypatch.setattr(
        CapabilityManager, "_install_and_verify", lambda *a: {"status": "restart-required"}
    )
    monkeypatch.setattr(CapabilityManager, "_regenerate_agent_derivatives", lambda *a: True)
    monkeypatch.setattr(
        CapabilityManager, "_publish_account_pointer", lambda *a: {"status": "fixture"}
    )
    monkeypatch.setattr(CapabilityManager, "_converted_transaction", unexpected)
    schema1 = json.loads((work.project / CONFIG).read_bytes())
    put(work.next_provider, CONFIG, schema1)

    def run(argv, *, cwd, **kwargs):
        if argv[1] == "init":
            work.scratch = cwd.parent
        return work.run(["/usr/bin/git", *argv[1:]], cwd=cwd or Path("/"), **kwargs)

    def manager(**options):
        return CapabilityManager(
            work.project,
            user_home=work.account,
            account_home=work.account,
            capability_home=work.capability,
            git=GitClient(run),
            command_runner=unexpected,
            which=unexpected,
            **options,
        )

    return work, manager


@pytest.mark.parametrize("operation", ["sync", "update"])
@pytest.mark.parametrize("injected", [False, True], ids=["default", "legacy-with-fixture"])
def test_default_or_legacy_manager_never_dispatches_converted(
    legacy_public_apply, monkeypatch, operation, injected
):
    work, manager = legacy_public_apply
    apply = CapabilityManager._apply
    registration_keys = []

    def observe(owner, **kwargs):
        result = apply(owner, **kwargs)
        registration_keys.append(sorted(result))
        return result

    monkeypatch.setattr(CapabilityManager, "_apply", observe)
    options = {}
    if injected:
        options["converted_operations"] = module._ConvertedOperationsFixture(
            inputs=object(), provenance=object(), captured={}
        )
    outcome = getattr(manager(**options), operation)(apply=True)
    assert outcome["applied"] and outcome["dry_run"] is False and "ready_to_apply" not in outcome
    assert (work.project / LOCK).is_file()
    assert registration_keys == [["account_pointer", "status"]]
    if operation == "sync" and not injected:
        print("Legacy _apply result keys:", registration_keys[0])
        print("Legacy applied result keys:", sorted(outcome))


@pytest.mark.parametrize("operation", ["sync", "update"])
@pytest.mark.parametrize(
    "change",
    [
        (ProvenHostAbsence.PROVEN, VerifiedHostApproval(mode="converted")),
        (None, VerifiedHostApproval(mode="legacy")),
        (ProvenHostAbsence.PROVEN, None),
        (ProvenHostAbsence.PROVEN, SimpleNamespace(mode="legacy")),
        (ProvenHostAbsence.PROVEN, VerifiedHostApproval(mode="legacy", _state_root=b"/fixture")),
        None,
    ],
    ids=["converted", "revoked", "missing-mode", "untrusted", "inconsistent", "missing"],
)
def test_legacy_mac_mode_change_under_guard_refuses_before_mutation(
    legacy_public_apply, operation, change
):
    work, make_manager = legacy_public_apply
    stale = put(work.capability, ".active.stale-fixture/sentinel", "fixture prior payload")
    observations = []

    def missing():
        raise HostApprovalRefusal("helper_missing", "helper")

    def resolve():
        locked = (work.capability / ".apply.lock").is_dir()
        observations.append(locked)
        assert stale.read_text() == "fixture prior payload"
        assert not (work.capability / "tmp").exists() and not (work.project / LOCK).exists()
        return change if locked else (ProvenHostAbsence.PROVEN, VerifiedHostApproval(mode="legacy"))

    manager = make_manager(
        host_approval_client=SimpleNamespace(mode=missing),
        proven_host_absence=ProvenHostAbsence.PROVEN,
        legacy_mode_resolver=resolve,
    )
    before = recovery_tree(work.capability), recovery_tree(work.project)
    with pytest.raises(CapabilityError) as error:
        getattr(manager, operation)(apply=True)
    expected = (
        ("helper_missing", "helper") if change and change[0] is None else ("mismatch", "host-mode")
    )
    assert (error.value.reason, error.value.member) == expected
    assert observations == [False, True]
    assert before == (recovery_tree(work.capability), recovery_tree(work.project))


@pytest.mark.parametrize("platform", ["darwin", "linux", "win32"])
def test_legacy_absence_resolver_only_rechecks_synthetic_mac(
    legacy_public_apply, monkeypatch, platform
):
    work, make_manager = legacy_public_apply
    monkeypatch.setattr(module, "sys_platform", lambda: platform)
    calls = []

    def missing():
        raise HostApprovalRefusal("helper_missing", "helper")

    def resolve():
        calls.append((work.capability / ".apply.lock").is_dir())
        return ProvenHostAbsence.PROVEN, VerifiedHostApproval(mode="legacy")

    manager = make_manager(
        host_approval_client=SimpleNamespace(mode=missing),
        proven_host_absence=ProvenHostAbsence.PROVEN,
        legacy_mode_resolver=resolve,
    )
    assert manager.sync()["dry_run"] is True
    assert calls == ([False] if platform == "darwin" else [])
    assert manager.sync(apply=True)["applied"]
    assert calls == ([False, True] if platform == "darwin" else [])


@pytest.mark.parametrize(
    "option, message",
    [
        ({"profile": "fixture-unknown"}, "unknown capability profile 'fixture-unknown'"),
        ({"mcp": True}, "MCP opt-in requires schema 5 mir-mcp admission"),
    ],
    ids=["profile", "mcp"],
)
def test_converted_public_apply_forwards_profile_and_mcp(
    private_transaction, monkeypatch, option, message
):
    case = private_transaction
    prior = case.fixture.enroll(case.state.capture())
    bound = case.configure(prior)
    manager = public_transaction_manager(case, prior, bound)
    monkeypatch.setattr(case.state.client, "admit", unexpected)
    previous = [path.read_bytes() for path in case.paths]
    result = apply_public_transaction(manager, "update", **option)
    assert not result["applied"], result
    assert any(note.startswith(message) for note in result["diagnostics"]), result
    assert [path.read_bytes() for path in case.paths] == previous
