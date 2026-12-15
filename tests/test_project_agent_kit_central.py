from __future__ import annotations

import json
import os
import subprocess
from pathlib import Path

import pytest
from jsonschema import Draft202012Validator, ValidationError

from tests.test_handoff_packet_native_parity import binary as binary

RECIPE = Path(__file__).resolve().parents[1] / "recipes/project-agent-kit"
DECLARATION_PATH = Path("harness/project-hooks.json")
DECLARATION_ASSET = RECIPE / "central" / DECLARATION_PATH
CENTRAL_HEADING = "## Central delivery (second form)"


@pytest.fixture
def validator() -> Draft202012Validator:
    schema = json.loads((RECIPE / "project-agent-kit.schema.json").read_text(encoding="utf-8"))
    Draft202012Validator.check_schema(schema)
    return Draft202012Validator(schema)


@pytest.fixture
def first_form() -> dict:
    return json.loads("""
{
  "schema_version": 3,
  "project_slug": "sample",
  "intent": {
    "purpose": "Summarize notes.",
    "context_probe": "notes",
    "purpose_sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
    "rendered_prompt_sha256": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
  },
  "provider": {
    "url": "https://github.com/youngjin39/mir-yoke",
    "revision": "cccccccccccccccccccccccccccccccccccccccc"
  },
  "common_harness": {
    "paths": {
      "config": "harness_a.toml",
      "database": ".mir/memory.db",
      "handoff": "tasks/handoffs/session-handoff-LATEST.md",
      "mir_wrapper": "scripts/mir.sh",
      "memory_sync_wrapper": "scripts/memory-sync.sh",
      "memory_sync_hook": ".githooks/pre-commit",
      "lifecycle_sources": [
        "harness/project-hooks.json",
        "scripts/render-hook-configs.py",
        ".claude/hooks/_lib/invocation_log.sh",
        ".claude/hooks/_lib/run-python.sh",
        ".claude/hooks/pre-compact.sh",
        ".claude/hooks/post-compact.sh",
        ".claude/hooks/compact-resume.sh"
      ],
      "generated_hooks": [".claude/settings.json", ".codex/hooks.json"]
    },
    "commands": {
      "memory_init": ["scripts/mir.sh", "migrate", "up", "--db", ".mir/memory.db"],
      "memory_sync": ["scripts/memory-sync.sh"],
      "memory_doctor": ["scripts/mir.sh", "memory", "doctor", "--project-root", ".", "--json"],
      "context_pull": [
        "scripts/mir.sh", "context", "pull", "notes", "--db", ".mir/memory.db",
        "--project-root", "."
      ],
      "hook_render": [
        "scripts/mir.sh", "run-python", "--project-root", ".", "--",
        "scripts/render-hook-configs.py"
      ],
      "hook_parity": [
        "scripts/mir.sh", "run-python", "--project-root", ".", "--",
        "scripts/render-hook-configs.py", "--check"
      ]
    }
  },
  "foundation": {
    "manifest": "pyproject.toml",
    "lockfile": "uv.lock",
    "compile_targets": ["src/harness_probe.py"],
    "smoke_tests": ["tests/test_harness_probe.py"]
  },
  "generation": {
    "canonical": [
      ".claude/skills/sample-code-review/SKILL.md", ".claude/agents/sample-code-reviewer.md"
    ],
    "generated": [
      ".agents/skills/sample-code-review/SKILL.md", ".codex/agents/sample-code-reviewer.toml"
    ]
  },
  "commands": {
    "generated_parity": ["python3", "scripts/generate_agent_derivatives.py", "--check"],
    "lint": ["scripts/verify.sh", "lint"],
    "build": ["scripts/verify.sh", "build"],
    "test": ["scripts/verify.sh", "test"]
  }
}
""")


@pytest.fixture
def central_form(first_form: dict) -> dict:
    record = json.loads(json.dumps(first_form))
    record["schema_version"] = 4
    common = record["common_harness"]
    common["delivery"] = "plugin"
    common["paths"]["lifecycle_sources"] = [DECLARATION_PATH.as_posix()]
    del common["paths"]["generated_hooks"]
    del common["commands"]["hook_render"]
    del common["commands"]["hook_parity"]
    return record


def test_central_declaration_has_exact_bytes() -> None:
    assert DECLARATION_ASSET.read_bytes() == (
        b'{"schema_version": 4, "delivery": "plugin", "jobs": "all", "except": []}\n'
    )


def test_native_post_compact_runs_only_with_the_declaration(tmp_path: Path, binary: Path) -> None:
    asset = DECLARATION_ASSET.read_bytes()
    subprocess.run(["git", "init", "--quiet"], cwd=tmp_path, check=True)
    declaration = tmp_path / DECLARATION_PATH
    declaration.parent.mkdir()
    declaration.write_bytes(asset)
    handoff = tmp_path / "tasks/handoffs/session-handoff-LATEST.md"
    handoff.parent.mkdir(parents=True)
    # A handoff without snapshot markers triggers the handler's validation output.
    handoff.write_text("# Handoff\n", encoding="utf-8")
    env = {key: os.environ[key] for key in ("SYSTEMROOT", "WINDIR") if key in os.environ}
    env.update(HOME=str(tmp_path), PATH="")
    options = {
        "cwd": tmp_path,
        "env": env,
        "input": b'{"source":"compact"}',
        "capture_output": True,
        "check": True,
        "timeout": 15,
    }
    command = [str(binary.with_name("project-hooks" + binary.suffix)), "plugin", "post-compact"]

    delivered = subprocess.run(command, **options)
    message = json.loads(delivered.stdout)
    assert message["continue"] is True
    assert message["systemMessage"].startswith(
        "[mir] PostCompact degraded: session-handoff-LATEST.md"
    )
    assert delivered.stderr == b""

    declaration.unlink()
    disabled = subprocess.run(command, **options)
    assert (disabled.stdout, disabled.stderr) == (b"", b"")


def test_native_plugin_serves_all_jobs_with_the_schema_four_asset(
    tmp_path: Path, binary: Path
) -> None:
    (tmp_path / ".git").mkdir()
    declaration = tmp_path / DECLARATION_PATH
    declaration.parent.mkdir()
    asset = DECLARATION_ASSET.read_bytes()
    declaration.write_bytes(asset)
    executable = binary.with_name("project-hooks" + binary.suffix)
    env = {key: os.environ[key] for key in ("SYSTEMROOT", "WINDIR") if key in os.environ}
    env.update(HOME=str(tmp_path), PATH="")
    jobs = ("pre-compact", "post-compact", "compact-resume")

    for job in jobs:
        subprocess.run(
            [str(executable), "plugin", job],
            cwd=tmp_path,
            env=env,
            input=b'{"source":"compact"}',
            capture_output=True,
            check=True,
            timeout=15,
        )

    telemetry = tmp_path / ".mir/runtime/hook-invocations.jsonl"
    assert [json.loads(line)["name"] for line in telemetry.read_bytes().splitlines()] == list(jobs)
    assert json.loads(asset)["schema_version"] == 4


def test_both_kit_forms_validate(
    validator: Draft202012Validator, first_form: dict, central_form: dict
) -> None:
    validator.validate(first_form)
    validator.validate(central_form)


def test_kit_forms_differ_only_in_version_and_common_harness(
    first_form: dict, central_form: dict
) -> None:
    assert (first_form["schema_version"], central_form["schema_version"]) == (3, 4)
    assert first_form["common_harness"] != central_form["common_harness"]
    local_keys = {"schema_version", "common_harness"}
    assert {key: value for key, value in first_form.items() if key not in local_keys} == {
        key: value for key, value in central_form.items() if key not in local_keys
    }


@pytest.mark.parametrize(
    ("section", "key"),
    [
        ("paths", "generated_hooks"),
        ("paths", "lifecycle_sources"),
        ("commands", "hook_render"),
        ("commands", "hook_parity"),
    ],
    ids=["generated-hooks", "seven-sources", "hook-render", "hook-parity"],
)
def test_central_form_rejects_first_form_fields(
    validator: Draft202012Validator, first_form: dict, central_form: dict, section: str, key: str
) -> None:
    central_form["common_harness"][section][key] = first_form["common_harness"][section][key]
    with pytest.raises(ValidationError):
        validator.validate(central_form)


@pytest.mark.parametrize("field", ["delivery", "lifecycle_sources"])
def test_first_form_rejects_central_fields(
    validator: Draft202012Validator, first_form: dict, central_form: dict, field: str
) -> None:
    first = first_form["common_harness"]
    central = central_form["common_harness"]
    if field == "lifecycle_sources":
        first, central = first["paths"], central["paths"]
    first[field] = central[field]
    with pytest.raises(ValidationError):
        validator.validate(first_form)


@pytest.mark.parametrize("record", ["first_form", "central_form"])
def test_kit_rejects_unsupported_versions(
    validator: Draft202012Validator, request: pytest.FixtureRequest, record: str
) -> None:
    example = request.getfixturevalue(record)
    example["schema_version"] = 5
    with pytest.raises(ValidationError):
        validator.validate(example)


@pytest.mark.parametrize(
    "field", ["delivery", "memory_init", "memory_sync", "memory_doctor", "context_pull"]
)
def test_central_form_requires_delivery_and_memory_commands(
    validator: Draft202012Validator, central_form: dict, field: str
) -> None:
    common = central_form["common_harness"]
    del (common if field == "delivery" else common["commands"])[field]
    with pytest.raises(ValidationError):
        validator.validate(central_form)


def test_recipe_describes_central_delivery() -> None:
    recipe = (RECIPE / "README.md").read_text(encoding="utf-8")
    before, separator, after = recipe.partition(CENTRAL_HEADING + "\n")
    assert separator
    assert "## Phase 4" in before
    central = " ".join(after.split("\n## ", 1)[0].split())
    assert "registers nine project jobs" in central
    assert "mir-project-hooks-plugin-v2" in central
    assert "`mir-init apply` converts a stock project" in central
    assert "The release observer and verifier accept a target created in this form" in central


def test_existing_stock_project_routes_to_central_conversion() -> None:
    opening = (RECIPE / "README.md").read_text(encoding="utf-8").split("\n## ", 1)[0]
    assert "`mir-init apply <target>`" in opening
    assert "(#central-delivery-second-form" in opening


@pytest.mark.parametrize("root", [False, True])
def test_schema_accepts_central_reviewer_inventory(validator, central_form, root):
    central_form["commands"]["generated_parity"] = [
        "scripts/mir.sh", "generate-derivatives", "--project-root", ".", "--composition", "--check"
    ]
    if root:
        central_form["generation"]["canonical"].insert(0, "CLAUDE.md")
        central_form["generation"]["generated"].insert(0, "AGENTS.md")
    validator.validate(central_form)


@pytest.mark.parametrize("mutation", ["order", "length", "correlation", "path", "argv"])
def test_schema_rejects_reviewer_inventory_drift(validator, central_form, mutation):
    generation = central_form["generation"]
    if mutation == "order":
        generation["canonical"].reverse()
    elif mutation == "length":
        generation["generated"].pop()
    elif mutation == "correlation":
        generation["canonical"].insert(0, "CLAUDE.md")
    elif mutation == "path":
        generation["canonical"][0] = "arbitrary.md"
    else:
        central_form["commands"]["generated_parity"] = [
            "scripts/mir.sh", "generate-derivatives", "--composition", "--check"
        ]
    with pytest.raises(ValidationError):
        validator.validate(central_form)


@pytest.mark.parametrize("root", [False, True])
def test_central_reviewer_observer_probes_execute_native_parity(tmp_path, binary, root):
    from scripts.observe_project_agent_kit import _mutation_probe, _reviewer_probes, _run_observed
    from tests.test_project_agent_kit_release_evidence import _central_reviewer_fixture

    target = tmp_path / "target"
    target.mkdir()
    kit = _central_reviewer_fixture(target, root)
    capability = tmp_path / "capability"
    console = capability / "active/plugins/mir-lifecycle-hooks/bin/mir"
    console.parent.mkdir(parents=True)
    import shutil

    shutil.copyfile(binary.with_name("mir"), console)
    console.chmod(0o755)
    environment = dict(os.environ, MIR_CAPABILITY_HOME=str(capability))
    argv = kit["commands"]["generated_parity"]
    assert _run_observed(target, argv, {}, environment)["exit_code"] == 0
    for relative, probe_argv in _reviewer_probes(kit).values():
        probe = _mutation_probe(target, relative, probe_argv, {}, environment)
        assert probe["exit_code"] != 0
        assert probe["mutation"] == f"missing:{relative}"
    assert _run_observed(target, argv, {}, environment)["exit_code"] == 0
