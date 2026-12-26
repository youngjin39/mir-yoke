"""Dual-runtime plugin packaging and single-provider regressions."""

from __future__ import annotations

import json
import re
import shutil
import subprocess
import sys
from pathlib import Path

import pytest

from mir.core.capabilities.manager import _tree_digest, _validate_plugin
from scripts import verify_plugin_cli_activation as activation
from scripts.verify_codex_sync import PLUGIN_SKILLS, validate_plugin_skill_providers
from scripts.verify_plugin_cli_activation import _validate_installed_path

ROOT = Path(__file__).resolve().parents[1]


def _json(path: Path) -> dict[str, object]:
    value = json.loads(path.read_text(encoding="utf-8"))
    assert isinstance(value, dict)
    return value


def test_common_skills_have_one_namespaced_provider() -> None:
    providers: dict[str, str] = {}
    for plugin_name, expected_skills in PLUGIN_SKILLS.items():
        skills_root = ROOT / "plugins" / plugin_name / "skills"
        actual = {path.parent.name for path in skills_root.glob("*/SKILL.md")}
        assert actual == expected_skills
        for skill in actual:
            assert skill not in providers
            providers[skill] = plugin_name

    assert len(providers) == 24
    assert not (ROOT / ".claude" / "skills").exists()
    assert not (ROOT / ".agents" / "skills").exists()


def test_dual_runtime_manifests_share_one_skill_tree() -> None:
    for plugin_name in PLUGIN_SKILLS:
        plugin_root = ROOT / "plugins" / plugin_name
        claude = _json(plugin_root / ".claude-plugin" / "plugin.json")
        codex = _json(plugin_root / ".codex-plugin" / "plugin.json")
        assert claude["name"] == codex["name"] == plugin_name
        assert claude["version"] == codex["version"] == "0.18.0"
        assert codex["skills"] == "./skills/"
        assert isinstance(codex["interface"]["defaultPrompt"], list)
        assert 1 <= len(codex["interface"]["defaultPrompt"]) <= 3
        assert "interface" not in claude
        forbidden = ("mcpServers", "apps", "scripts", "agents", "commands")
        if plugin_name == "mir-lifecycle-hooks":
            assert "hooks" not in claude
            assert "hooks" not in codex
        else:
            forbidden = ("hooks", *forbidden)
        for field in forbidden:
            assert field not in claude
            assert field not in codex
        assert len(list(plugin_root.glob("skills/*/SKILL.md"))) == len(
            PLUGIN_SKILLS[plugin_name]
        )
        assert not any(path.is_symlink() for path in plugin_root.rglob("*"))


def test_lifecycle_hook_plugin_uses_one_exact_shared_hook_file() -> None:
    plugin_root = ROOT / "plugins" / "mir-lifecycle-hooks"
    claude = _json(plugin_root / ".claude-plugin" / "plugin.json")
    codex = _json(plugin_root / ".codex-plugin" / "plugin.json")
    hooks = _json(plugin_root / "hooks" / "hooks.json")

    assert claude["name"] == codex["name"] == "mir-lifecycle-hooks"
    assert "hooks" not in claude
    assert "hooks" not in codex
    assert codex["skills"] == "./skills/"
    original_events = ["SessionStart", "UserPromptSubmit", "PreToolUse", "Stop"]
    assert list(hooks["hooks"]) == [
        *original_events, "PreCompact", "PostCompact", "SessionEnd", "StopFailure", "PostToolUse",
    ]
    for event in original_events:
        groups = hooks["hooks"][event]
        assert len(groups) == (2 if event in {"SessionStart", "PreToolUse"} else 1)
        assert len(groups[0]["hooks"]) == 2
        hook = groups[0]["hooks"][0]
        assert hook["type"] == "command"
        assert hook["timeout"] == (2 if event == "SessionStart" else 8)
        name = "runtime-continuity" if event == "SessionStart" else "handoff-packet"
        assert f'${{CLAUDE_PLUGIN_ROOT}}/bin/{name}' in hook["command"]
        base = "${CLAUDE_PLUGIN_ROOT}/bin/" + name
        unavailable = "exit 0"
        if event in {"PreToolUse", "Stop"}:
            unavailable = (
                f"printf '%s\\n' 'mir-lifecycle-hooks: native {name} unavailable for {event}' >&2; "
                "exit 0"
            )
        assert hook["command"] == (
            f'if [ "${{MIR_NATIVE_HOOKS:-1}}" != 0 ] && [ -f "{base}" ] && '
            f'[ -x "{base}" ] && [ ! -L "{base}" ] && '
            f'"{base}" --mir-warmup </dev/null >/dev/null 2>&1; then '
            f'( exec "{base}" ); _mir_status=$?; '
            f'case "$_mir_status" in 64|126|127) ;; *) exit "$_mir_status" ;; esac; fi; '
            f'{unavailable}'
        )
        assert set(hook) == {"type", "command", "commandWindows", "timeout"}
        assert list(groups[0]) == ["hooks"]
        assert "python3" not in hook["command"]
        assert ".exe" not in hook["command"]
        assert hook["commandWindows"] == (
            'python3 "${CLAUDE_PLUGIN_ROOT}\\hooks\\windows_hook.py" '
            f'{name} {event} ; exit $LASTEXITCODE'
        )
    # The guard supervisor: the same guarded form with its event argument and a silent fallback.
    guard = "${CLAUDE_PLUGIN_ROOT}/bin/guard-launcher"
    assert hooks["hooks"]["PreToolUse"][0]["hooks"][1] == {
        "type": "command",
        "command": (
            f'if [ "${{MIR_NATIVE_HOOKS:-1}}" != 0 ] && [ -f "{guard}" ] && '
            f'[ -x "{guard}" ] && [ ! -L "{guard}" ] && '
            f'"{guard}" --mir-warmup </dev/null >/dev/null 2>&1; then '
            f'( exec "{guard}" PreToolUse ); _mir_status=$?; '
            'case "$_mir_status" in 64|126|127) ;; *) exit "$_mir_status" ;; esac; fi; exit 0'
        ),
        "commandWindows": (
            'python3 "${CLAUDE_PLUGIN_ROOT}\\hooks\\windows_hook.py" '
            "guard-launcher PreToolUse ; exit $LASTEXITCODE"
        ),
        "timeout": 8,
        # Codex refuses the tool call when it cannot start or finish the guard.
        "onFailure": "block",
    }
    project_command = hooks["hooks"]["SessionStart"][1]["hooks"][0]["command"]
    for event, index, matcher, registrations in (
        ("SessionStart", 0, None, [(None, 2), ("session-start", 30)]),
        ("SessionStart", 1, "^compact$", [("compact-resume", 30)]),
        ("PreToolUse", 1, "^Bash$", [("pre-merge-gate", 90)]),
        ("UserPromptSubmit", 0, None, [(None, 8), ("prompt-submit", 30)]),
        ("Stop", 0, None, [(None, 8), ("stop-audit", 30)]),
        ("PreCompact", 0, None, [("pre-compact", 60)]),
        ("PostCompact", 0, None, [("post-compact", 60)]),
        ("SessionEnd", 0, None, [("session-end", 3)]),
        ("StopFailure", 0, None, [("stop-failure-audit", 30)]),
        ("PostToolUse", 0, "^(Bash|apply_patch|Edit|Write)$", [
            ("post-edit-check", 30), ("post-edit-memory-sync", 30),
        ]),
    ):
        groups = hooks["hooks"][event]
        assert len(groups) == (2 if event in {"SessionStart", "PreToolUse"} else 1)
        group = groups[index]
        assert list(group) == (["matcher", "hooks"] if matcher else ["hooks"])
        assert group.get("matcher") == matcher
        for hook, (argument, timeout) in zip(group["hooks"], registrations, strict=True):
            if argument is None:
                continue
            assert list(hook) == ["type", "command", "commandWindows", "timeout"]
            assert hook["type"] == "command"
            assert hook["timeout"] == timeout
            assert hook["command"] == project_command.replace("compact-resume", argument)
            assert hook["commandWindows"] == (
                'python3 "${CLAUDE_PLUGIN_ROOT}\\hooks\\windows_hook.py" '
                f'project-hooks {argument} ; exit $LASTEXITCODE'
            )
    from mir.core.capabilities.manager import _HOOKS_SCHEMA
    assert hooks == _HOOKS_SCHEMA
    assert not (plugin_root / "hooks" / "runtime_continuity.py").exists()
    assert not (plugin_root / "skills/runtime-continuity/scripts/handoff_packet.py").exists()
    assert _validate_plugin(plugin_root, "mir-lifecycle-hooks", package_kind="skills-hooks")


def test_should_package_portable_default_work_method_in_order(tmp_path: Path) -> None:
    isolated = tmp_path / "mir-lifecycle-hooks"
    shutil.copytree(ROOT / "plugins" / "mir-lifecycle-hooks", isolated)
    skill = isolated / "skills" / "runtime-continuity"
    reference = skill / "references" / "default-work-method.md"

    assert reference.is_file()
    text = reference.read_text(encoding="utf-8")
    steps = re.findall(r"^\| ([1-7]) \| ([^|]+) \|", text, flags=re.MULTILINE)
    assert [(number, name.strip()) for number, name in steps] == [
        ("1", "Method and intent"),
        ("2", "Design"),
        ("3", "TDD"),
        ("4", "Eval"),
        ("5", "Develop"),
        ("6", "Repeat"),
        ("7", "Finish"),
    ]
    for prefix in ("Users", "Volumes"):
        assert f"/{prefix}/" not in text
    assert re.search(r"\bADR[- ]?\d+", text, flags=re.IGNORECASE) is None
    assert "(references/default-work-method.md)" in (skill / "SKILL.md").read_text()
    design = (ROOT / "plugins" / "mir-core" / "skills" / "design" / "SKILL.md").read_text()
    assert "mir-lifecycle-hooks:runtime-continuity" in design
    assert "references/default-work-method.md" in design


def test_marketplaces_publish_identical_plugin_names() -> None:
    claude = _json(ROOT / ".claude-plugin" / "marketplace.json")
    codex = _json(ROOT / ".agents" / "plugins" / "marketplace.json")
    expected = set(PLUGIN_SKILLS) | {"mir-mcp"}
    assert {item["name"] for item in claude["plugins"]} == expected
    assert {item["name"] for item in codex["plugins"]} == expected

    failures: list[str] = []
    validate_plugin_skill_providers(failures)
    assert failures == []


def test_repository_has_no_tracked_worktree_symlinks() -> None:
    completed = subprocess.run(
        ["git", "ls-files", "-z"],
        cwd=ROOT,
        capture_output=True,
        check=True,
    )
    tracked = [Path(raw.decode()) for raw in completed.stdout.split(b"\0") if raw]
    assert [path for path in tracked if (ROOT / path).is_symlink()] == []

    index = subprocess.run(
        ["git", "ls-files", "-s"],
        cwd=ROOT,
        capture_output=True,
        text=True,
        check=True,
    ).stdout.splitlines()
    stale_symlink_entries = []
    for row in index:
        mode, _, _, relative = row.split(maxsplit=3)
        path = ROOT / relative
        if mode == "120000" and (path.is_symlink() or (path.exists() and not path.is_dir())):
            stale_symlink_entries.append(relative)
    assert stale_symlink_entries == []


def test_plugin_packages_are_self_contained_in_isolated_copy(tmp_path: Path) -> None:
    for plugin_name in PLUGIN_SKILLS:
        isolated = tmp_path / plugin_name
        shutil.copytree(ROOT / "plugins" / plugin_name, isolated)
        kind = "skills-hooks" if plugin_name == "mir-lifecycle-hooks" else "skills"
        assert _validate_plugin(isolated, plugin_name, package_kind=kind)
        text = "\n".join(path.read_text() for path in isolated.rglob("*.md"))
        assert "archive/skills/" not in text
        assert "memory_gc_runner.py" not in text


@pytest.mark.parametrize(
    ("plugin", "skill", "target", "marker"),
    [
        (
            "mir-lifecycle-hooks", "runtime-continuity",
            "handoff-packet.md#events-runtime-evidence-and-budgets",
            "twelve opt-in project entries",
        ),
        (
            "mir-lifecycle-hooks", "runtime-continuity",
            "handoff-packet.md#delivery-boundary", "bounded stderr diagnostics and exit 0",
        ),
        (
            "mir-content", "no-ai-slop",
            "words-and-patterns.md", "## Words to cut",
        ),
        (
            "mir-content", "no-ai-slop",
            "words-and-patterns.md", "## Patterns to cut",
        ),
        (
            "mir-core", "ontology",
            "checker.md#commands", "ontology_check.py contract",
        ),
        (
            "mir-core", "ontology",
            "checker.md#results", "Exit 0 means no errors",
        ),
        (
            "mir-core", "ontology",
            "checker.md#external-context", "federation_serve",
        ),
        (
            "mir-core", "repo-maintenance",
            "runtime-parity.md", "Codex hook trust",
        ),
        (
            "mir-core", "reference-app-profile",
            "platform-commands.md", "apkanalyzer manifest print",
        ),
        (
            "mir-core", "spec-architect",
            "00-completeness.md", "## The four layers",
        ),
        (
            "mir-core", "spec-architect",
            "01-methodology.md", "## §5.5 Scenario completeness",
        ),
        (
            "mir-core", "spec-architect",
            "02-ai-ready-gate.md", "## The eight gate items",
        ),
    ],
)
def test_skill_reference_is_reachable(tmp_path, plugin, skill, target, marker):
    root = tmp_path / skill
    shutil.copytree(ROOT / "plugins" / plugin / "skills" / skill, root)
    entry = (root / "SKILL.md").read_text(encoding="utf-8")
    assert f"](references/{target})" in entry
    filename, _, anchor = target.partition("#")
    content = (root / "references" / filename).read_text(encoding="utf-8")
    if anchor:
        sections = re.split(r"^## (.+)$", content, flags=re.MULTILINE)
        content = {
            title.lower().replace(",", "").replace(" ", "-"): body
            for title, body in zip(sections[1::2], sections[2::2], strict=True)
        }[anchor]
    assert marker in content


def test_bluebricks_relation_reference_survives_isolated_plugin_copy(tmp_path: Path) -> None:
    isolated = tmp_path / "mir-code"
    shutil.copytree(ROOT / "plugins" / "mir-code", isolated)

    reference = isolated / "skills" / "bluebricks" / "references" / "selective-relations.md"
    assert reference.is_file()
    assert _validate_plugin(isolated, "mir-code", package_kind="skills")


def test_activation_path_must_be_a_real_copy_inside_the_runtime_home(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    # Model the provider explicitly; repo-local pytest scratch is also supported.
    provider = tmp_path / "provider"
    monkeypatch.setattr("scripts.verify_plugin_cli_activation.ROOT", provider)
    runtime_home = tmp_path / "runtime-home"
    installed = runtime_home / "plugins" / "mir-core"
    installed.mkdir(parents=True)
    (installed / "plugin.json").write_text("{}\n", encoding="utf-8")

    assert _validate_installed_path(installed, runtime_home) == installed.resolve()

    outside = tmp_path / "provider-copy" / "mir-core"
    outside.mkdir(parents=True)
    with pytest.raises(RuntimeError, match="outside the isolated runtime home"):
        _validate_installed_path(outside, runtime_home)

    linked = runtime_home / "plugins" / "linked"
    linked.symlink_to(outside, target_is_directory=True)
    with pytest.raises(RuntimeError, match="symlinked installed path"):
        _validate_installed_path(linked, runtime_home)

    provider.mkdir()
    with pytest.raises(RuntimeError, match="resolves into the provider checkout"):
        _validate_installed_path(provider, tmp_path)


@pytest.mark.parametrize("scope", ["user", "project", "local", None])
def test_should_reject_non_user_claude_install_scope(tmp_path, monkeypatch, capsys, scope):
    provider = tmp_path / "provider"
    for relative in (".claude-plugin/marketplace.json", ".agents/plugins/marketplace.json"):
        path = provider / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text("{}")
    skill = provider / "plugins/mir-core/skills/ontology/SKILL.md"
    skill.parent.mkdir(parents=True)
    skill.write_text("Synthetic skill")
    monkeypatch.setattr(activation, "ROOT", provider)
    monkeypatch.setattr(activation, "PLUGIN_NAMES", ("mir-core",))
    monkeypatch.setattr(activation, "PLUGIN_SKILLS", {"mir-core": ("ontology",)})
    monkeypatch.setattr(activation.shutil, "which", lambda name: name)
    calls = []

    def synthetic_cli(argv, environment, cwd):
        calls.append((argv[0], cwd.name))
        if argv[1:4] == ["plugin", "list", "--json"]:
            runtime = argv[0]
            home = Path(environment["HOME" if runtime == "claude" else "CODEX_HOME"])
            installed = home / "plugins/mir-core"
            if not installed.exists():
                shutil.copytree(skill.parents[2], installed)
            entry = {"name": "mir-core", "enabled": True, "installPath": str(installed)}
            if runtime == "claude" and scope is not None:
                entry["scope"] = scope
            return json.dumps([entry])
        return ""

    monkeypatch.setattr(activation, "_run", synthetic_cli)
    # The public command would start the console that the package pins.
    monkeypatch.setattr(activation, "_tree_digest", _tree_digest)
    if scope == "user":
        assert activation.main() == 0
        assert json.loads(capsys.readouterr().out)["consumer_count"] == 2
        assert [(runtime, cwd) for runtime, cwd in calls if runtime != "git"][-4:] == [
            ("claude", "consumer-a"),
            ("codex", "consumer-a"),
            ("claude", "consumer-b"),
            ("codex", "consumer-b"),
        ]
    else:
        with pytest.raises(RuntimeError, match="claude.*user scope.*mir-core"):
            activation.main()


def test_activation_takes_the_digest_from_the_public_command(tmp_path, monkeypatch) -> None:
    calls = []
    monkeypatch.setattr(activation, "_run", lambda *call: calls.append(call[0]) or "abc\n")
    assert activation._tree_digest(tmp_path) == "abc"
    assert calls == [[sys.executable, "-m", "mir.cli", "capability", "digest", str(tmp_path)]]


def test_manifest_versions_match_repository_release() -> None:
    version = (ROOT / "VERSION").read_text(encoding="utf-8").strip()
    assert version == "0.18.0"
    for plugin_name in PLUGIN_SKILLS:
        plugin_root = ROOT / "plugins" / plugin_name
        assert _json(plugin_root / ".claude-plugin" / "plugin.json")["version"] == version
        assert _json(plugin_root / ".codex-plugin" / "plugin.json")["version"] == version
    marketplace = _json(ROOT / ".claude-plugin" / "marketplace.json")
    assert all(entry["version"] == version for entry in marketplace["plugins"])


def test_runtime_marketplace_manifest_shapes_are_distinct() -> None:
    claude = _json(ROOT / ".claude-plugin" / "marketplace.json")
    codex = _json(ROOT / ".agents" / "plugins" / "marketplace.json")
    assert isinstance(claude["owner"], dict)
    assert all(isinstance(entry["source"], str) for entry in claude["plugins"])
    assert "interface" in codex
    assert all(entry["source"]["source"] == "local" for entry in codex["plugins"])
    assert all(
        set(entry["policy"]) == {"installation", "authentication"}
        for entry in codex["plugins"]
    )


def test_should_keep_the_permission_aware_handoff_rule_where_the_session_line_points() -> None:
    ontology = (ROOT / "plugins/mir-core/skills/ontology/SKILL.md").read_text(encoding="utf-8")
    rule = "When commands are permitted, use `scripts/mir.sh ontology mapping --handoff"
    assert rule in ontology


def test_lifecycle_descriptions_include_opt_in_compact_delivery() -> None:
    plugin = ROOT / "plugins" / "mir-lifecycle-hooks"
    claude = _json(plugin / ".claude-plugin/plugin.json")
    codex = _json(plugin / ".codex-plugin/plugin.json")
    marketplace = _json(ROOT / ".claude-plugin/marketplace.json")
    entry = next(item for item in marketplace["plugins"] if item["name"] == claude["name"])
    assert claude["description"] == codex["description"]
    interface = codex["interface"]
    for description in (claude["description"], interface["longDescription"], entry["description"]):
        assert "four common" in description
        assert "twelve opt-in project jobs" in description
        assert "silent without a valid" in description
        assert "harness/project-hooks.json" in description
        assert "handoff file, logs and memory index" in description
    assert "opt-in project jobs" in interface["shortDescription"]
    assert "Portable, read-only session continuity guidance" not in claude["description"]
    assert "Shared read-only session continuity context" not in interface["shortDescription"]
    assert "target-independent lifecycle continuity context" not in interface["longDescription"]
    assert "Read-only session continuity hook and guidance" not in entry["description"]
