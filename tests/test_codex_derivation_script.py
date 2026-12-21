"""Codex derivative generator regressions."""

from __future__ import annotations

import json
import os
import shutil
import subprocess
import sys
import tomllib
from pathlib import Path, PureWindowsPath

import pytest

from scripts import verify_codex_sync

ROOT = Path(__file__).resolve().parents[1]


def test_common_roles_accept_repository_discovery_and_disclosure_boundaries():
    """Common policy survives repository discovery without maintainer bindings."""
    roles = {
        name: (ROOT / ".claude" / "agents" / f"{name}.md").read_text(encoding="utf-8")
        for name in (
            "main-orchestrator", "codex-final-reviewer", "executor-agent",
            "fleet-doc-steward", "cwe-auditor", "pipeline-validator", "quality-agent",
        )
    }
    for name, text in roles.items():
        assert "Repository discovery and disclosure" in text, name
        assert "repository-declared" in text, name
        assert "protected-data" in text, name
        assert "docs/decisions/role-policy.md" not in text, name
        assert "scripts/mir.sh" not in text, name
        assert "plugins/cache/" not in text, name
        if name not in {"main-orchestrator", "executor-agent"}:
            assert "disallowedTools: Write, Edit" in text, name
            assert "read-only" in text.lower(), name
    main = roles["main-orchestrator"]
    startup = main.split("## Startup Protocol", 1)[1].split("\n## ", 1)[0]
    assert startup.index("repository-owned discovery") < startup.index("catalog")
    dispatch = main.split("## Sub-agent dispatch policy", 1)[1].split("\n## ", 1)[0]
    assert "approved routing and capability contract" in dispatch
    assert "task-specific delegation" in dispatch
    assert "Monitoring and checkpoints are conditional" in roles["executor-agent"]
    assert "main-owned workflow cursor" in roles["executor-agent"]
    reviewer = roles["codex-final-reviewer"]
    assert "## Reporting extension point" in reviewer
    assert "severity vocabulary" in reviewer
    assert "When the subject is a mixed-runtime harness" in reviewer
    assert "repository-declared security policy" in roles["cwe-auditor"]
    assert "narrower local review inputs" in roles["pipeline-validator"]
    assert "specific review question" in roles["quality-agent"]


@pytest.fixture(scope="module")
def supplier_checkout(tmp_path_factory):
    """Disposable source checkout; keep the maintainer's derivatives untouched."""
    if sys.platform == "win32":
        pytest.skip("Native supplier in-place generation requires POSIX")
    root = tmp_path_factory.mktemp("supplier").resolve()
    paths = subprocess.check_output(["git", "ls-files", "-z"], cwd=ROOT).decode().split("\0")
    for relative in [*filter(None, paths), "config/mir-derivatives.json",
                     "native/handoff-packet/src/generate_derivatives/role_ownership.rs"]:
        if relative.startswith((".env", "secrets/", ".mir/memory.db")):
            continue
        source = ROOT / relative
        if source.is_file():
            target = root / relative
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(source, target)
    with pytest.MonkeyPatch.context() as patch:
        if not os.environ.get("CARGO_TARGET_DIR"):
            # Cargo's build cache is not a derivative: keep it out of the compared checkout.
            patch.setenv("CARGO_TARGET_DIR", str(tmp_path_factory.mktemp("supplier-target")))
        yield root


def supplier_command(root, entry="sh", *args):
    command = ["bash"] if entry == "sh" else [sys.executable]
    return subprocess.run(
        [*command, str(root / f"scripts/generate_codex_derivatives.{entry}"), *args],
        cwd=root.parent, capture_output=True, text=True, encoding="utf-8",
        env={key: value for key, value in os.environ.items()
             if key not in {"CODEX_DERIVATION_OUTPUT_ROOT", "CODEX_DERIVATION_PROFILE"}},
    )


def supplier_state(root):
    return {path.relative_to(root).as_posix():
            (path.lstat().st_mode, path.lstat().st_mtime_ns,
             path.read_bytes() if path.is_file() else None)
            for path in [root, *root.rglob("*")]}


def test_supplier_entry_refuses_when_the_profile_probe_fails(supplier_checkout, tmp_path):
    # An interpreter without tomllib must not turn an adopter into the supplier.
    fake = tmp_path / "python3"
    fake.write_text("#!/bin/sh\nexit 1\n", encoding="utf-8")
    fake.chmod(0o755)
    before = supplier_state(supplier_checkout)
    result = subprocess.run(
        ["bash", str(supplier_checkout / "scripts/generate_codex_derivatives.sh"), "--check"],
        cwd=supplier_checkout.parent, capture_output=True, text=True, encoding="utf-8",
        env={**os.environ, "PATH": f"{tmp_path}{os.pathsep}{os.environ['PATH']}"},
    )
    assert result.returncode == 2, result
    assert "cannot read .mir/repo-profile.toml" in result.stderr
    assert supplier_state(supplier_checkout) == before


@pytest.mark.parametrize("entry", ["sh", "py"])
def test_supplier_entry_uses_candidate_composition(supplier_checkout, entry):
    record = supplier_checkout / "config/mir-derivatives.json"
    original = record.read_bytes()
    try:
        record.write_bytes(original.replace(b'"sections"', b'"invalid!"'))
        before = supplier_state(supplier_checkout)
        result = supplier_command(supplier_checkout, entry)
        assert result.returncode != 0, "Supplier entry ignored the damaged composition record"
        assert "mir-derivatives.json" in result.stderr
        assert supplier_state(supplier_checkout) == before
    finally:
        record.write_bytes(original)


@pytest.mark.parametrize("entry", ["sh", "py"])
def test_supplier_check_reports_drift_without_writing(supplier_checkout, entry):
    assert supplier_command(supplier_checkout).returncode == 0
    target = supplier_checkout / "AGENTS.md"
    original = target.read_bytes()
    try:
        target.write_bytes(original + b"\nIntentional fixture drift.\n")
        before = supplier_state(supplier_checkout)
        result = supplier_command(supplier_checkout, entry, "--check")
        assert result.returncode == 1, result.stderr
        assert result.stdout == "changed AGENTS.md\n"
        assert supplier_state(supplier_checkout) == before
        # Even rejected check destinations cannot create inspected-project directories.
        result = subprocess.run(
            [*(["bash"] if entry == "sh" else [sys.executable]),
             str(supplier_checkout / f"scripts/generate_codex_derivatives.{entry}"), "--check"],
            env={**os.environ,
                 "CODEX_DERIVATION_OUTPUT_ROOT": str(supplier_checkout / "check-output")},
            capture_output=True, text=True, check=False,
        )
        assert result.returncode != 0
        assert supplier_state(supplier_checkout) == before
    finally:
        target.write_bytes(original)


def test_supplier_rebuilds_changed_candidate_source(supplier_checkout):
    source = supplier_checkout / "native/handoff-packet/src/generate_derivatives/mod.rs"
    original = source.read_bytes()
    marker = b"usage: fixture-candidate generate-derivatives"
    try:
        assert b"usage: mir generate-derivatives" in original
        source.write_bytes(original.replace(b"usage: mir generate-derivatives", marker))
        result = supplier_command(supplier_checkout, "sh", "--platform", "invalid")
        assert result.returncode == 2, result.stderr
        assert marker.decode() in result.stderr
    finally:
        source.write_bytes(original)


def test_supplier_cleans_stale_owned_files_in_place(supplier_checkout):
    stale = [supplier_checkout / relative for relative in (
        ".codex/agents/obsolete.toml", ".agents/skills/obsolete/SKILL.md",
        ".codex-sync/staging/.agents/skills/obsolete/SKILL.md",
    )]
    for path in stale:
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text("Obsolete fixture.\n", encoding="utf-8")
    manifest = json.loads((supplier_checkout / ".codex-sync/manifest.json").read_text())
    targets = {target for mapping in manifest["mappings"] for target in mapping["targets"]}
    targets.add(".codex-sync/manifest.json")
    targets.add(".agents/plugins/marketplace.json")
    before = {target: ((supplier_checkout / target).read_bytes(),
                       (supplier_checkout / target).stat().st_mode) for target in targets}
    result = supplier_command(supplier_checkout)
    assert result.returncode == 0, result.stderr
    # Q3: "separate tracked cleanup grants plus the old mapping; every legacy,
    # edited or unproved orphan is kept and named."
    assert stale[0].read_text() == "Obsolete fixture.\n"
    assert all(not path.exists() for path in stale[1:])
    assert not (supplier_checkout / ".agents/skills").exists()
    assert not (supplier_checkout / ".codex-sync/staging/.agents/skills").exists()
    assert before == {target: ((supplier_checkout / target).read_bytes(),
                               (supplier_checkout / target).stat().st_mode) for target in targets}
    checked = supplier_command(supplier_checkout, "sh", "--check")
    assert checked.returncode == 0, checked.stderr


def test_supplier_refuses_nonempty_output_without_writing(supplier_checkout, tmp_path):
    output = tmp_path.resolve() / "output"
    output.mkdir()
    (output / "sentinel").write_text("Keep fixture.\n", encoding="utf-8")
    before = supplier_state(output)
    result = subprocess.run(
        ["bash", str(supplier_checkout / "scripts/generate_codex_derivatives.sh")],
        env={**os.environ, "CODEX_DERIVATION_OUTPUT_ROOT": str(output)},
        capture_output=True, text=True, encoding="utf-8",
    )
    assert result.returncode == 3, result.stderr
    assert "output root must be an empty directory" in result.stderr
    assert supplier_state(output) == before


@pytest.mark.parametrize("invalid", [False, True])
def test_should_emit_utf8_bytes_under_cp949_locale(tmp_path, invalid):
    source = tmp_path / "fixture—"
    scripts = source / "scripts"
    scripts.mkdir(parents=True)
    copy_generators(scripts)
    (source / "CLAUDE.md").write_text("# Fixture\n", encoding="utf-8")
    if invalid:
        agent = source / ".claude/agents/invalid—.md"
        agent.parent.mkdir(parents=True)
        agent.write_text("---\ndisallowedTools: 'Write, Edit'\n---\n", encoding="utf-8")
    command = [sys.executable, str(scripts / "generate_codex_derivatives.py")]
    baseline = subprocess.run(
        command, capture_output=True,
        env={**os.environ, "PYTHONUTF8": "0", "PYTHONIOENCODING": "utf-8"},
    )
    legacy = subprocess.run(
        command, capture_output=True,
        env={**os.environ, "PYTHONUTF8": "0", "PYTHONIOENCODING": "cp949"},
    )
    assert baseline.returncode == (2 if invalid else 0)
    assert legacy.returncode == baseline.returncode, legacy.stderr
    assert legacy.stdout == baseline.stdout
    assert legacy.stderr == baseline.stderr


def test_should_decode_git_output_as_utf8_under_cp949_locale(monkeypatch):
    from mir.core.capabilities.manager import GitClient

    monkeypatch.setattr(subprocess, "_text_encoding", lambda: "cp949")
    result = GitClient()._run([
        sys.executable, "-c", "import os; os.write(1, b'\\xe2\\x80\\x94\\xff')",
    ])
    assert result == "—\ufffd"


def test_should_decode_generator_output_as_utf8_under_cp949_locale(tmp_path, monkeypatch):
    from mir.core.capabilities.manager import CapabilityManager

    scripts = tmp_path / "scripts"
    scripts.mkdir()
    (scripts / "generate_codex_derivatives.py").write_text(
        "import os\nos.write(1, b'\\xe2\\x80\\x94\\xff')\n", encoding="utf-8",
    )
    manager = CapabilityManager(
        tmp_path, capability_home=tmp_path / "capabilities", user_home=tmp_path / "user",
        codex_home=tmp_path / "codex",
    )
    monkeypatch.setattr(subprocess, "_text_encoding", lambda: "cp949")
    assert manager._regenerate_agent_derivatives()


def copy_generators(scripts: Path) -> None:
    for suffix in ("sh", "py"):
        shutil.copy2(ROOT / f"scripts/generate_codex_derivatives.{suffix}", scripts)
    profile = scripts.parent / ".mir/repo-profile.toml"
    profile.parent.mkdir(exist_ok=True)
    profile.write_text('[repo]\noverlay_archetype = "product_adopter"\n', encoding="utf-8")


@pytest.fixture(scope="module")
def portable_checkout(tmp_path_factory):
    root = tmp_path_factory.mktemp("portable").resolve()
    for relative in ("CLAUDE.md", "starter/CLAUDE.md", "config/project-hooks.json",
                     "templates/common-harness/scripts/render-hook-configs.py"):
        target = root / relative
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(ROOT / relative, target)
    shutil.copytree(ROOT / ".claude/agents", root / ".claude/agents")
    (root / "scripts").mkdir()
    copy_generators(root / "scripts")
    return root


@pytest.fixture(params=["python", "wrapper"])
def generator(request, portable_checkout):
    if request.param == "wrapper" and (sys.platform == "win32" or shutil.which("bash") is None):
        pytest.skip("Bash wrapper requires a POSIX host with Bash")

    def command(root):
        if root == ROOT:
            root = portable_checkout
        if request.param == "python":
            return [sys.executable, str(root / "scripts/generate_codex_derivatives.py")]
        return ["bash", str(root / "scripts/generate_codex_derivatives.sh")]

    return command


def test_should_generate_without_retired_hook_library_when_source_is_absent(tmp_path, generator):
    source = tmp_path / "source"
    scripts = source / "scripts"
    scripts.mkdir(parents=True)
    copy_generators(scripts)
    (source / "CLAUDE.md").write_text("# Fixture\n", encoding="utf-8")
    # Q2: "External output is fresh-only." Exercise cleanup in place.
    output = source
    stale = output / ".codex/hooks/lib/obsolete.py"
    stale.parent.mkdir(parents=True)
    stale.write_text("# Obsolete generated helper\n", encoding="utf-8")
    result = subprocess.run(
        generator(scripts.parent),
        env={**os.environ, "CODEX_DERIVATION_OUTPUT_ROOT": str(output)},
        capture_output=True, text=True, encoding="utf-8", check=False,
    )
    assert result.returncode == 0, result.stderr
    assert not (output / ".codex/hooks/lib").exists()
    manifest = json.loads((output / ".codex-sync/manifest.json").read_text(encoding="utf-8"))
    assert all(item["source"] != ".claude/hooks/lib" for item in manifest["mappings"])
    failures = []
    verify_codex_sync.validate_portable_hook_copy(
        failures, source_root=source, output_root=output,
    )
    assert failures == []


def test_generator_skips_non_agent_markdown_and_empty_targets(
    tmp_path: Path, generator, portable_checkout
) -> None:
    # Q2: "External output is fresh-only." Existing output is regenerated in place.
    source = tmp_path / "source"
    shutil.copytree(portable_checkout, source)
    tmp_path = source
    stale_agent = tmp_path / ".codex" / "agents" / "stale-agent.toml"
    stale_agent.parent.mkdir(parents=True, exist_ok=True)
    stale_agent.write_text('name = "stale-agent"\n', encoding="utf-8")
    stale_live = tmp_path / ".agents" / "skills" / "spec-architect"
    stale_live.parent.mkdir(parents=True, exist_ok=True)
    stale_live.write_text("../../.claude/skills/spec-architect", encoding="utf-8")
    stale_staging = (
        tmp_path
        / ".codex-sync"
        / "staging"
        / ".agents"
        / "skills"
        / "spec-architect"
    )
    stale_staging.mkdir(parents=True)
    (stale_staging / "obsolete.txt").write_text("stale\n", encoding="utf-8")

    env = os.environ.copy()
    env["CODEX_DERIVATION_OUTPUT_ROOT"] = str(tmp_path)
    completed = subprocess.run(
        generator(source),
        cwd=ROOT,
        env=env,
        capture_output=True,
        text=True, encoding="utf-8",
        check=False,
    )

    assert completed.returncode == 0, completed.stderr
    manifest = json.loads(
        (tmp_path / ".codex-sync" / "manifest.json").read_text(encoding="utf-8")
    )
    mappings = manifest["mappings"]
    assert all(mapping["source"] != ".claude/agents/README.md" for mapping in mappings)
    assert all(target != ".codex/agents/.toml" for item in mappings for target in item["targets"])
    assert "namespaced plugins" in manifest["notes"]

    claude_text = (ROOT / "CLAUDE.md").read_text(encoding="utf-8")
    agents_text = (tmp_path / "AGENTS.md").read_text(encoding="utf-8")
    assert claude_text in agents_text
    assert "## Codex closeout delta" not in agents_text
    assert "- Skills: `" not in agents_text
    assert "adopt it as your session contract" not in agents_text
    assert "## Codex Hook-Mirror Obligations" not in agents_text
    assert len(claude_text.splitlines()) <= 80
    assert len(agents_text.splitlines()) <= 90

    budgets = {
        entry["path"]: entry
        for entry in json.loads(
            (ROOT / "config" / "doc-size-guard.json").read_text(encoding="utf-8")
        )
    }
    assert len(claude_text.splitlines()) <= budgets["CLAUDE.md"]["max_lines"]
    assert len(agents_text.splitlines()) <= budgets["AGENTS.md"]["max_lines"]
    assert len(claude_text.encode()) <= budgets["CLAUDE.md"]["max_bytes"]
    assert len(agents_text.encode()) <= budgets["AGENTS.md"]["max_bytes"]

    assert not any(
        mapping["source"].startswith(".claude/skills/") for mapping in mappings
    )
    assert not (tmp_path / ".agents" / "skills").exists()
    assert not (tmp_path / ".codex-sync" / "staging" / ".agents" / "skills").exists()
    # Q3: "separate tracked cleanup grants plus the old mapping; every legacy,
    # edited or unproved orphan is kept and named."
    assert stale_agent.read_text() == 'name = "stale-agent"\n'
    assert completed.stderr.count(".codex/agents/stale-agent.toml") == 1
    generated_agents = {
        path.stem for path in (tmp_path / ".codex" / "agents").glob("*.toml")
    }
    source_agents = {
        path.stem
        for path in (ROOT / ".claude" / "agents").glob("*.md")
        if path.name != "README.md"
    }
    assert generated_agents == source_agents | {"stale-agent"}
    for source_path in (ROOT / ".claude" / "agents").glob("*.md"):
        if source_path.name != "README.md":
            assert "\nmodel: " in source_path.read_text(encoding="utf-8")

    generated_orchestrator = (
        tmp_path / ".codex" / "agents" / "main-orchestrator.toml"
    ).read_text(encoding="utf-8")
    assert "## Specialist Scope-Pattern Routing (catalog routing ADR)" in generated_orchestrator
    assert "eligible changed-file set is empty" in generated_orchestrator
    assert "## Post-Dispatch Evidence" in generated_orchestrator
    assert "Do not invent a monitoring service" in generated_orchestrator

    config = tomllib.loads((tmp_path / ".codex" / "config.toml").read_text(encoding="utf-8"))
    config_text = (tmp_path / ".codex" / "config.toml").read_text(encoding="utf-8")
    assert config_text.startswith(
        "# GENERATED FILE: edit scripts/generate_codex_derivatives.sh or .mcp.json"
    )
    assert "approval_policy" not in config
    assert "sandbox_mode" not in config
    assert "sandbox_workspace_write" not in config
    assert "default_permissions" not in config
    assert "agents" not in config
    assert config["features"]["hooks"] is True
    assert "multi_agent" not in config["features"]
    assert "codex_hooks" not in config["features"]
    executor = tomllib.loads(
        (tmp_path / ".codex" / "agents" / "executor-agent.toml").read_text(encoding="utf-8")
    )
    reviewer = tomllib.loads(
        (tmp_path / ".codex" / "agents" / "codex-final-reviewer.toml").read_text(encoding="utf-8")
    )
    governance_reviewer = tomllib.loads(
        (tmp_path / ".codex" / "agents" / "fleet-doc-steward.toml").read_text(encoding="utf-8")
    )
    assert "sandbox_mode" not in executor
    assert reviewer["sandbox_mode"] == "read-only"
    assert governance_reviewer["sandbox_mode"] == "read-only"
    for agent_path in (tmp_path / ".codex" / "agents").glob("*.toml"):
        agent = tomllib.loads(agent_path.read_text(encoding="utf-8"))
        assert "model" not in agent
        assert "model_reasoning_effort" not in agent

    generated_agent_texts = {
        agent_path.name: agent_path.read_text(encoding="utf-8")
        for agent_path in (tmp_path / ".codex" / "agents").glob("*.toml")
    }
    for stale_contract in (
        "tool_search",
        "multi_agent_v1",
        "max_threads=6",
        "agents.max_depth",
        "Project-wide Claude control plane",
        "mcp__codex__codex",
        "codex-reply",
        "spawn_agent",
    ):
        assert all(
            stale_contract not in agent_text
            for agent_text in generated_agent_texts.values()
        ), stale_contract

    codex_readme = (tmp_path / ".codex" / "README.md").read_text(encoding="utf-8")
    assert "Use `/hooks`" in codex_readme
    assert "tool_input.command" in codex_readme
    assert "does not select `sandbox_mode`" in codex_readme
    assert "does not select `approval_policy`" in codex_readme
    assert "agent routing defaults" in codex_readme
    assert "mechanically read-only reviewers" in codex_readme
    assert any(
        mapping["source"] == "scripts/generate_codex_derivatives.sh"
        and mapping["targets"] == [".codex/README.md"]
        for mapping in mappings
    )

    spec_architect_reference = (
        ROOT
        / "plugins"
        / "mir-core"
        / "skills"
        / "spec-architect"
        / "references"
        / "05-views.md"
    )
    assert spec_architect_reference.is_file()

    preserve = tomllib.loads((ROOT / ".mir-preserve.toml").read_text(encoding="utf-8"))
    for heading in preserve["claude_md_preserve"]["sections"]:
        assert heading in claude_text


def test_generator_derives_path_scoped_agents_and_manifest_entry(tmp_path: Path, generator) -> None:
    fixture = tmp_path / "fixture"
    scripts_dir = fixture / "scripts"
    scripts_dir.mkdir(parents=True)
    copy_generators(scripts_dir)
    (fixture / "CLAUDE.md").write_text("# Fixture\n", encoding="utf-8")
    (scripts_dir / "CLAUDE.md").write_text(
        "Read root CLAUDE.md before changing scripts.\n", encoding="utf-8"
    )

    completed = subprocess.run(
        generator(fixture),
        cwd=fixture,
        capture_output=True,
        text=True, encoding="utf-8",
        check=False,
    )

    assert completed.returncode == 0, completed.stderr
    generated = (scripts_dir / "AGENTS.md").read_text(encoding="utf-8")
    assert generated.startswith(
        "<!-- GENERATED FILE: edit scripts/CLAUDE.md and rerun "
        "scripts/generate_codex_derivatives.sh -->\n\n"
    )
    assert "Read root AGENTS.md before changing scripts." in generated
    manifest = json.loads(
        (fixture / ".codex-sync" / "manifest.json").read_text(encoding="utf-8")
    )
    assert any(
        mapping["source"] == "scripts/CLAUDE.md"
        and mapping["targets"] == ["scripts/AGENTS.md"]
        and mapping["notes"] == "Path-scoped Codex instructions"
        for mapping in manifest["mappings"]
    )


def test_should_not_infer_read_only_sandbox_from_agent_name(tmp_path: Path, generator) -> None:
    fixture = tmp_path / "fixture"
    scripts_dir = fixture / "scripts"
    agent_dir = fixture / ".claude" / "agents"
    scripts_dir.mkdir(parents=True)
    agent_dir.mkdir(parents=True)
    copy_generators(scripts_dir)
    (fixture / "CLAUDE.md").write_text("# Fixture\n", encoding="utf-8")
    (agent_dir / "fleet-doc-steward.md").write_text(
        "---\n"
        "name: fleet-doc-steward\n"
        "description: Name-only fixture\n"
        "---\n\n"
        "Remain within the supplied scope.\n",
        encoding="utf-8",
    )

    completed = subprocess.run(
        generator(fixture),
        cwd=fixture,
        capture_output=True,
        text=True, encoding="utf-8",
        check=False,
    )

    assert completed.returncode == 0, completed.stderr
    generated = tomllib.loads(
        (fixture / ".codex" / "agents" / "fleet-doc-steward.toml").read_text(
            encoding="utf-8"
        )
    )
    assert "sandbox_mode" not in generated


def test_generator_requires_exact_write_and_edit_tokens_for_read_only_sandbox(
    tmp_path: Path, generator) -> None:
    fixture = tmp_path / "fixture"
    scripts_dir = fixture / "scripts"
    agent_dir = fixture / ".claude" / "agents"
    scripts_dir.mkdir(parents=True)
    agent_dir.mkdir(parents=True)
    copy_generators(scripts_dir)
    (fixture / "CLAUDE.md").write_text("# Fixture\n", encoding="utf-8")
    for name, disallowed_tools in (
        ("writer-edit", "Writer, Edit"),
        ("write-notebook-edit", "Write, NotebookEdit"),
        ("quoted-edit-write", '"Edit, Bash, Write"'),
    ):
        (agent_dir / f"{name}.md").write_text(
            "---\n"
            f"name: {name}\n"
            "description: Exact-token fixture\n"
            f"disallowedTools: {disallowed_tools}\n"
            "---\n\n"
            "Remain within the supplied scope.\n",
            encoding="utf-8",
        )

    completed = subprocess.run(
        generator(fixture),
        cwd=fixture,
        capture_output=True,
        text=True, encoding="utf-8",
        check=False,
    )

    assert completed.returncode == 0, completed.stderr
    for name in ("writer-edit", "write-notebook-edit", "quoted-edit-write"):
        generated = tomllib.loads(
            (fixture / ".codex" / "agents" / f"{name}.toml").read_text(
                encoding="utf-8"
            )
        )
        if name == "quoted-edit-write":
            assert generated["sandbox_mode"] == "read-only"
        else:
            assert "sandbox_mode" not in generated


def test_generator_rejects_invalid_patterned_frontmatter_before_agent_output(
    tmp_path: Path, generator) -> None:
    cases = (
        (
            "single-quoted-tools",
            "name: single-quoted-tools\n"
            "description: Invalid tools fixture\n"
            "disallowedTools: 'Write, Edit'\n",
            "disallowedTools",
        ),
        (
            "commented-tools",
            "name: commented-tools\n"
            "description: Invalid tools fixture\n"
            "disallowedTools: Write, Edit # read only\n",
            "disallowedTools",
        ),
        (
            "single-quoted-name",
            "name: 'single-quoted-name'\n"
            "description: Invalid name fixture\n",
            "name",
        ),
    )
    for fixture_name, frontmatter, invalid_field in cases:
        fixture = tmp_path / fixture_name
        scripts_dir = fixture / "scripts"
        agent_dir = fixture / ".claude" / "agents"
        scripts_dir.mkdir(parents=True)
        agent_dir.mkdir(parents=True)
        copy_generators(scripts_dir)
        (fixture / "CLAUDE.md").write_text("# Fixture\n", encoding="utf-8")
        (agent_dir / f"{fixture_name}.md").write_text(
            f"---\n{frontmatter}---\n\nRemain within the supplied scope.\n",
            encoding="utf-8",
        )

        completed = subprocess.run(
            generator(fixture),
            cwd=fixture,
            capture_output=True,
            text=True, encoding="utf-8",
            check=False,
        )

        assert completed.returncode != 0
        assert f"invalid {invalid_field} frontmatter value" in completed.stderr
        assert not any((fixture / ".codex" / "agents").glob("*.toml"))


def test_generator_validates_all_agent_sources_before_replacing_agent_output(
    tmp_path: Path, generator) -> None:
    fixture = tmp_path / "fixture"
    scripts_dir = fixture / "scripts"
    agent_dir = fixture / ".claude" / "agents"
    output_agent_dir = fixture / ".codex" / "agents"
    scripts_dir.mkdir(parents=True)
    agent_dir.mkdir(parents=True)
    output_agent_dir.mkdir(parents=True)
    copy_generators(scripts_dir)
    (fixture / "CLAUDE.md").write_text("# Fixture\n", encoding="utf-8")
    (agent_dir / "a-valid.md").write_text(
        "---\n"
        "name: a-valid\n"
        "description: Valid fixture\n"
        "disallowedTools: Write, Edit\n"
        "---\n\n"
        "Remain within the supplied scope.\n",
        encoding="utf-8",
    )
    (agent_dir / "z-invalid.md").write_text(
        "---\n"
        "name: z-invalid\n"
        "description: Invalid fixture\n"
        "disallowedTools: 'Write, Edit'\n"
        "---\n\n"
        "Remain within the supplied scope.\n",
        encoding="utf-8",
    )
    preserved = output_agent_dir / "preserved.toml"
    preserved.write_text('name = "preserved"\n', encoding="utf-8")

    completed = subprocess.run(
        generator(fixture),
        cwd=fixture,
        capture_output=True,
        text=True, encoding="utf-8",
        check=False,
    )

    assert completed.returncode != 0
    assert "invalid disallowedTools frontmatter value" in completed.stderr
    assert preserved.read_text(encoding="utf-8") == 'name = "preserved"\n'
    assert not (output_agent_dir / "a-valid.toml").exists()


def test_verifier_rejects_nested_agents_drift(tmp_path: Path) -> None:
    source = tmp_path / "src" / "CLAUDE.md"
    source.parent.mkdir(parents=True)
    source.write_text("Read root CLAUDE.md.\n", encoding="utf-8")
    source.with_name("AGENTS.md").write_text(
        "<!-- GENERATED FILE: edit src/CLAUDE.md and rerun "
        "scripts/generate_codex_derivatives.sh -->\n\n"
        "Read root CLAUDE.md.\n",
        encoding="utf-8",
    )
    failures: list[str] = []

    verify_codex_sync.validate_nested_instruction_derivatives(failures, root=tmp_path)

    assert failures == [
        f"nested AGENTS derivative retains Claude-only path reference: {Path('src/AGENTS.md')}"
    ]


def test_verifier_rejects_legacy_raw_skill_provider(tmp_path: Path) -> None:
    raw_skill = tmp_path / ".agents" / "skills" / "example" / "SKILL.md"
    raw_skill.parent.mkdir(parents=True)
    raw_skill.write_text("# Example\n", encoding="utf-8")
    failures: list[str] = []

    verify_codex_sync.validate_plugin_skill_providers(failures, root=tmp_path)

    assert f"legacy raw skill provider remains: {Path('.agents/skills')}" in failures


def test_verifier_accepts_posix_source_marker_with_windows_relative_path(tmp_path, monkeypatch):
    source = tmp_path / "src/CLAUDE.md"
    source.parent.mkdir()
    source.write_text("# Fixture\n", encoding="utf-8")
    source.with_name("AGENTS.md").write_text(
        "<!-- GENERATED FILE: edit src/CLAUDE.md and rerun "
        "scripts/generate_codex_derivatives.sh -->\n\n# Fixture\n",
        encoding="utf-8",
    )
    relative_to = type(source).relative_to

    def windows_source_relative_to(path, *args):
        if path == source:
            return PureWindowsPath("src/CLAUDE.md")
        return relative_to(path, *args)

    monkeypatch.setattr(type(source), "relative_to", windows_source_relative_to)
    failures = []
    verify_codex_sync.validate_nested_instruction_derivatives(failures, root=tmp_path)
    assert failures == []


def test_should_validate_all_yoke_managed_runtime_surfaces() -> None:
    failures: list[str] = []

    verify_codex_sync.validate_managed_capability_surfaces(failures)

    assert failures == []


def test_generator_emits_real_portable_hook_library(tmp_path: Path, generator) -> None:
    source = tmp_path / "source"
    scripts = source / "scripts"
    scripts.mkdir(parents=True)
    copy_generators(scripts)
    (source / "CLAUDE.md").write_text("# Fixture\n", encoding="utf-8")
    library = source / ".claude/hooks/lib"
    library.mkdir(parents=True)
    (library / "portable.py").write_text("# Portable fixture\n", encoding="utf-8")
    output = tmp_path / "output"
    env = {**os.environ, "CODEX_DERIVATION_OUTPUT_ROOT": str(output)}
    completed = subprocess.run(
        generator(source),
        cwd=source,
        env=env,
        capture_output=True,
        text=True, encoding="utf-8",
        check=False,
    )
    assert completed.returncode == 0, completed.stderr
    target = output / ".codex" / "hooks" / "lib"
    assert target.is_dir()
    assert not target.is_symlink()
    failures: list[str] = []
    verify_codex_sync.validate_portable_hook_copy(
        failures, source_root=source, output_root=output
    )
    assert failures == []


@pytest.mark.parametrize("line_ending", ["\n", "\r\n"])
def test_generator_preserves_shell_body_and_frontmatter_rules(tmp_path, generator, line_ending):
    scripts = tmp_path / "scripts"
    scripts.mkdir()
    copy_generators(scripts)
    (tmp_path / "CLAUDE.md").write_bytes(
        line_ending.join(["---", "title: fixture", "---", "# Root", ""]).encode()
    )
    agents = tmp_path / ".claude/agents"
    agents.mkdir(parents=True)
    (agents / "sample.md").write_bytes(line_ending.join([
        "---", "name: sample", 'description: "A multiline', 'description"',
        "disallowedTools: Write, Edit", "---", "", '# Body with """', "last line",
    ]).encode())
    completed = subprocess.run(generator(tmp_path) + ["ignored-argument"],
                               capture_output=True, text=True, encoding="utf-8", check=False)
    assert completed.returncode == 0, completed.stderr
    body = (tmp_path / "AGENTS.md").read_bytes()
    if line_ending == "\r\n":
        assert b"---\r\ntitle: fixture\r\n" in body
    else:
        assert b"title: fixture" not in body
    agent = (tmp_path / ".codex/agents/sample.toml").read_bytes()
    assert b'description = "A multiline description"\n' in agent
    tomllib.loads(agent.decode("utf-8"))
    assert b'\\"""' in agent
    assert agent.endswith(b'last line\n"""\n')


def test_generator_missing_root_contract(tmp_path, generator):
    scripts = tmp_path / "scripts"
    scripts.mkdir()
    copy_generators(scripts)
    completed = subprocess.run(
        generator(tmp_path), capture_output=True, text=True, encoding="utf-8", check=False,
    )
    assert completed.returncode == 1
    assert completed.stderr == "ERROR: CLAUDE.md not found in repository root.\n"
    assert not (tmp_path / ".codex").exists()


@pytest.mark.parametrize("line_ending", ["\n", "\r\n"])
def test_generator_uses_adopter_catalog_and_optional_mcp(tmp_path, generator, line_ending):
    scripts = tmp_path / "scripts"
    scripts.mkdir()
    copy_generators(scripts)
    (tmp_path / "CLAUDE.md").write_text("# Fixture\n", encoding="utf-8")
    (tmp_path / ".mir").mkdir(exist_ok=True)
    (tmp_path / ".mir/repo-profile.toml").write_bytes(
        ('overlay_archetype = "product_adopter"' + line_ending).encode("utf-8"))
    (tmp_path / "config").mkdir()
    (tmp_path / "config/repo-agent-management.json").write_text(json.dumps({
        "catalog": {"agents": {"custom": {"source_path": "custom.md"}}}
    }), encoding="utf-8")
    (tmp_path / "custom.md").write_text(
        "---\nname: custom\ndescription: Custom\n---\nBody\n", encoding="utf-8")
    (tmp_path / ".mcp.json").write_text(json.dumps({"mcpServers": {
        "fixture": {"command": "python3", "args": ["server.py", "--stdio"]},
        "no-args": {"command": "local"},
    }}), encoding="utf-8")
    completed = subprocess.run(
        generator(tmp_path), capture_output=True, text=True, encoding="utf-8", check=False,
    )
    assert completed.returncode == 0, completed.stderr
    assert (tmp_path / ".codex/agents/custom.toml").is_file()
    config = tomllib.loads((tmp_path / ".codex/config.toml").read_text(encoding="utf-8"))
    assert config["mcp_servers"]["fixture"]["args"] == ["server.py", "--stdio"]
    assert config["mcp_servers"]["no-args"]["args"] == []
