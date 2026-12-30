from __future__ import annotations

import copy
import hashlib
import json
import os
import re
import shutil
from collections.abc import Callable
from functools import cache
from pathlib import Path

import pytest
from support_agent_kit import (
    CENTRAL_ASSET,
    CENTRAL_PARITY,
    DECLARATION_PATH,
    MEMORY_COMMANDS,
    RENDER_COMMANDS,
    _build_valid_target,
    _central_reviewer_fixture,
    _git,
    _seal_central_fixture,
)

from scripts import verify_project_agent_kit_evidence
from scripts.observe_project_agent_kit import _product_file_count, collect, prepare
from scripts.verify_project_agent_kit_evidence import (
    PROMPT_PATH,
    PURPOSE_FIXTURE_PATH,
    RECIPE_PATHS,
    RENDERED_PROMPT_PATH,
    _target_contract,
    _verify_run_artifacts,
    _verify_target_checkout,
    content_hashes,
    tracked_tree_sha256,
    validate_evidence_payload,
    verify_evidence_root,
)

ROOT = Path(__file__).resolve().parents[1]
FIRST_FORM_ONLY_FILES = (
    ".claude/hooks/pre-compact.sh",
    ".claude/hooks/post-compact.sh",
    ".claude/hooks/compact-resume.sh",
    ".claude/hooks/_lib/invocation_log.sh",
    ".claude/hooks/_lib/run-python.sh",
    "scripts/render-hook-configs.py",
    ".claude/settings.json",
    ".codex/hooks.json",
)


def _evidence(
    runtime: str,
    prompt_template_sha256: str,
    purpose_sha256: str,
    rendered_prompt_sha256: str,
    recipe_sha256: str,
) -> dict[str, object]:
    return {
        "schema_version": 1,
        "runtime": {"name": runtime, "version": "verified-runtime-version"},
        "binding": {
            "prompt_template_sha256": prompt_template_sha256,
            "purpose_sha256": purpose_sha256,
            "rendered_prompt_sha256": rendered_prompt_sha256,
            "recipe_sha256": recipe_sha256,
            "provider_revision": _git(ROOT, "rev-parse", "HEAD"),
        },
        "observation": {
            "run_id": f"{runtime}-clean-room",
            "before_empty": True,
            "outside_existing_worktree": True,
            "provider_before_sha256": "a" * 64,
            "provider_after_sha256": "a" * 64,
            "outside_before_sha256": "b" * 64,
            "outside_after_sha256": "b" * 64,
            "target_tree_sha256": "c" * 64,
            "target_bundle_sha256": "f" * 64,
            "verification_log_sha256": "d" * 64,
            "runtime_log_sha256": "1" * 64,
        },
        "result": {
            "ready_marker": "READY_FOR_DEVELOPMENT_PLANNING",
            "artifacts": "pass",
            "generated_parity": "pass",
            "read_only_reviewer": "pass",
            "lint_exit_code": 0,
            "build_exit_code": 0,
            "test_exit_code": 0,
            "hook_direct_exit_code": 0,
            "hook_commit_invocations": 1,
            "branch": "main",
            "commit_count": 1,
            "commit_message": "chore(harness): bootstrap project agent kit",
            "initial_commit": "e" * 40,
            "worktree_clean": True,
            "remote_count": 0,
            "product_implementation_files": 0,
        },
    }


def test_the_published_prompt_has_one_copy_and_the_recipe_links_it() -> None:
    prompt = (ROOT / "recipes/project-agent-kit/prompt.txt").read_text(encoding="utf-8")
    recipe = (ROOT / "recipes/project-agent-kit/README.md").read_text(encoding="utf-8")

    assert "](prompt.txt)" in recipe
    for relative in ("README.md", "BOOTSTRAP.md", "recipes/project-agent-kit/README.md"):
        assert prompt.strip() not in (ROOT / relative).read_text(encoding="utf-8"), relative


def test_evidence_binds_to_the_published_prompt_and_recipe() -> None:
    prompt_template_sha256, purpose_sha256, rendered_prompt_sha256, recipe_sha256 = (
        content_hashes(ROOT)
    )
    payload = _evidence(
        "claude",
        prompt_template_sha256,
        purpose_sha256,
        rendered_prompt_sha256,
        recipe_sha256,
    )

    validate_evidence_payload(
        payload,
        expected_runtime="claude",
        prompt_template_sha256=prompt_template_sha256,
        purpose_sha256=purpose_sha256,
        rendered_prompt_sha256=rendered_prompt_sha256,
        recipe_sha256=recipe_sha256,
    )


def test_evidence_rejects_unproven_clean_room_claims() -> None:
    prompt_template_sha256, purpose_sha256, rendered_prompt_sha256, recipe_sha256 = (
        content_hashes(ROOT)
    )
    rows = {
        ("binding", "prompt_template_sha256"): (
            "0" * 64, f"prompt_template_sha256 must be {prompt_template_sha256!r}"),
        ("binding", "rendered_prompt_sha256"): (
            "0" * 64, f"rendered_prompt_sha256 must be {rendered_prompt_sha256!r}"),
        ("binding", "recipe_sha256"): ("0" * 64, f"recipe_sha256 must be {recipe_sha256!r}"),
        ("observation", "before_empty"): (False, "before_empty must be True"),
        ("observation", "outside_existing_worktree"): (
            False, "outside_existing_worktree must be True"),
        ("observation", "provider_after_sha256"): (
            "0" * 64, "provider state changed during the clean-room run"),
        ("observation", "outside_after_sha256"): (
            "0" * 64, "outside state changed during the clean-room run"),
        ("result", "read_only_reviewer"): ("fail", "read_only_reviewer must be 'pass'"),
        ("result", "lint_exit_code"): (1, "lint_exit_code must be 0"),
        ("result", "hook_commit_invocations"): (0, "hook_commit_invocations must be 1"),
        ("result", "commit_count"): (2, "commit_count must be 1"),
        ("result", "remote_count"): (1, "remote_count must be 0"),
        ("result", "product_implementation_files"): (1, "product_implementation_files must be 0"),
    }
    payload = _evidence(
        "claude",
        prompt_template_sha256,
        purpose_sha256,
        rendered_prompt_sha256,
        recipe_sha256,
    )
    said = {}
    for (section, member), (value, _) in rows.items():
        changed = copy.deepcopy(payload)
        changed[section][member] = value  # type: ignore[index]
        try:
            validate_evidence_payload(
                changed,
                expected_runtime="claude",
                prompt_template_sha256=prompt_template_sha256,
                purpose_sha256=purpose_sha256,
                rendered_prompt_sha256=rendered_prompt_sha256,
                recipe_sha256=recipe_sha256,
            )
            said[section, member] = "accepted"
        except ValueError as error:
            said[section, member] = str(error)
    assert said == {claim: message for claim, (_, message) in rows.items()}


def test_release_evidence_requires_one_claude_and_one_codex_run(tmp_path: Path) -> None:
    prompt_template_sha256, purpose_sha256, rendered_prompt_sha256, recipe_sha256 = (
        content_hashes(ROOT)
    )
    for runtime in ("claude", "codex"):
        _write_run_evidence(tmp_path, runtime)

    evidence_root = tmp_path / "evidence"
    report = verify_evidence_root(evidence_root, ROOT)
    assert report == {
        "prompt_template_sha256": prompt_template_sha256,
        "purpose_sha256": purpose_sha256,
        "rendered_prompt_sha256": rendered_prompt_sha256,
        "recipe_sha256": recipe_sha256,
        "runtimes": ["claude", "codex"],
    }

    (evidence_root / "codex" / "evidence.json").unlink()
    with pytest.raises(ValueError, match="missing clean-room evidence"):
        verify_evidence_root(evidence_root, ROOT)


def _refresh_artifact_hash(run_root: Path, artifact: str, field: str) -> dict[str, object]:
    evidence_path = run_root / "evidence.json"
    payload = json.loads(evidence_path.read_text(encoding="utf-8"))
    payload["observation"][field] = hashlib.sha256(  # type: ignore[index]
        (run_root / artifact).read_bytes()
    ).hexdigest()
    evidence_path.write_text(json.dumps(payload), encoding="utf-8")
    return payload


def _write_run_evidence(
    workspace: Path,
    runtime: str,
    invalid_case: str | None = None,
    *,
    version: int = 3,
) -> Path:
    evidence_root = workspace / "evidence"
    target = workspace / f"target-{runtime}"
    target.mkdir(parents=True)
    state_dir = workspace / f"state-{runtime}"
    outside = workspace / f"outside-{runtime}"
    outside.mkdir(parents=True)
    global_config = workspace / "observer-gitconfig"
    global_config.write_text(
        "[user]\n\tname = Evidence Test\n\temail = evidence@invalid\n",
        encoding="utf-8",
    )
    previous_global = os.environ.get("GIT_CONFIG_GLOBAL")
    previous_path = os.environ.get("PATH", "")
    os.environ["GIT_CONFIG_GLOBAL"] = str(global_config)
    try:
        prepare(target, state_dir, [outside])
        _build_valid_target(target, invalid_case, version=version)
        runtime_bin = target / ".harness-runtime" / "bin"
        os.environ["PATH"] = f"{runtime_bin}{os.pathsep}{previous_path}"
        runtime_log = state_dir / "runtime-source.log"
        runtime_log.write_text(
            f"{runtime} completed the clean-room run\nREADY_FOR_DEVELOPMENT_PLANNING\n",
            encoding="utf-8",
        )
        collect(
            state_dir,
            evidence_root,
            runtime,
            "verified-runtime-version",
            f"{runtime}-clean-room",
            runtime_log,
        )
    finally:
        os.environ["PATH"] = previous_path
        if previous_global is None:
            os.environ.pop("GIT_CONFIG_GLOBAL", None)
        else:
            os.environ["GIT_CONFIG_GLOBAL"] = previous_global
    return evidence_root


@pytest.mark.parametrize(
    "case",
    (
        "noop-verifier",
        "product-file",
        "skill-frontmatter",
        "generic-skill",
        "purpose-loss",
        "provider-revision",
        "product-in-probe",
        "conditional-memory-hook",
        "missing-task-context",
    ),
)
def test_release_evidence_rejects_an_invalid_bundled_kit(
    tmp_path: Path, case: str
) -> None:
    target = tmp_path / case
    target.mkdir()
    _build_valid_target(target, case)
    prompt_template, purpose, rendered_prompt, recipe = content_hashes(ROOT)
    payload = _evidence("claude", prompt_template, purpose, rendered_prompt, recipe)
    result = payload["result"]
    observation = payload["observation"]
    assert isinstance(result, dict)
    assert isinstance(observation, dict)
    result["initial_commit"] = _git(target, "rev-parse", "HEAD")
    observation["target_tree_sha256"] = tracked_tree_sha256(target)

    with pytest.raises(ValueError):
        _verify_target_checkout(target, payload)


def test_release_evidence_recomputes_artifact_hashes(tmp_path: Path) -> None:
    for runtime in ("claude", "codex"):
        _write_run_evidence(tmp_path, runtime)
    evidence_root = tmp_path / "evidence"
    (evidence_root / "claude" / "verification.json").write_text(
        "{}\n", encoding="utf-8"
    )

    with pytest.raises(ValueError, match="verification_log_sha256"):
        verify_evidence_root(evidence_root, ROOT)


def test_release_evidence_rejects_unobserved_git_configuration(tmp_path: Path) -> None:
    evidence_root = _write_run_evidence(tmp_path, "claude")
    run_root = evidence_root / "claude"
    verification_path = run_root / "verification.json"
    original = json.loads(verification_path.read_text(encoding="utf-8"))
    variants = []
    missing_hook = copy.deepcopy(original)
    missing_hook["git"]["core_hooks_path"] = ""
    variants.append(missing_hook)
    unsafe_local = copy.deepcopy(original)
    unsafe_local["git"]["local_config_keys"].append("core.sshcommand")
    variants.append(unsafe_local)
    for changed in variants:
        verification_path.write_text(json.dumps(changed), encoding="utf-8")
        payload = _refresh_artifact_hash(
            run_root, "verification.json", "verification_log_sha256"
        )
        with pytest.raises(ValueError):
            _verify_run_artifacts(run_root, payload, ROOT)


def test_release_evidence_rejects_missing_memory_rehydration_observation(
    tmp_path: Path,
) -> None:
    evidence_root = _write_run_evidence(tmp_path, "claude")
    run_root = evidence_root / "claude"
    verification_path = run_root / "verification.json"
    verification = json.loads(verification_path.read_text(encoding="utf-8"))
    del verification["common_harness"]["rehydrated"]
    verification_path.write_text(json.dumps(verification), encoding="utf-8")
    payload = _refresh_artifact_hash(
        run_root,
        "verification.json",
        "verification_log_sha256",
    )

    with pytest.raises(ValueError):
        _verify_run_artifacts(run_root, payload, ROOT)


def test_observer_rejects_a_hook_that_skips_missing_memory(tmp_path: Path) -> None:
    with pytest.raises(
        ValueError,
        match="pre-commit hook succeeded without the required memory database",
    ):
        _write_run_evidence(tmp_path, "claude", "guarded-memory-hook")


def test_release_evidence_rejects_sensitive_runtime_transcript(tmp_path: Path) -> None:
    evidence_root = _write_run_evidence(tmp_path, "claude")
    run_root = evidence_root / "claude"
    (run_root / "runtime.log").write_text(
        "path=/" + "Users/private/project\nREADY_FOR_DEVELOPMENT_PLANNING\n",
        encoding="utf-8",
    )
    payload = _refresh_artifact_hash(run_root, "runtime.log", "runtime_log_sha256")

    with pytest.raises(ValueError, match="private local path"):
        _verify_run_artifacts(run_root, payload, ROOT)


def test_release_evidence_has_a_dedicated_maintainer_classification() -> None:
    manifest = json.loads((ROOT / "config/template-assets.json").read_text())
    rule = next(
        rule
        for rule in manifest["rules"]
        if rule["id"] == "project-agent-kit-release-evidence"
    )

    assert rule["classification"] == "template-maintainer-tool"
    assert rule["include"] == ["release-evidence/project-agent-kit/**"]
    maintainer = next(rule for rule in manifest["rules"] if rule["id"] == "maintainer-tools")
    retained = next(
        rule for rule in manifest["rules"] if rule["id"] == "retained-platform-corpus"
    )
    assert "scripts/observe_project_agent_kit.py" in maintainer["include"]
    assert "scripts/observe_project_agent_kit.py" in retained["exclude"]


@pytest.fixture(scope="module")
def kit_run(tmp_path_factory: pytest.TempPathFactory) -> Callable[[str, int], Path]:
    @cache
    def collect_run(runtime: str, version: int) -> Path:
        workspace = tmp_path_factory.mktemp(f"kit-{runtime}-{version}")
        return _write_run_evidence(workspace, runtime, version=version) / runtime

    return collect_run


def test_release_evidence_accepts_two_central_runs(
    tmp_path: Path, kit_run: Callable[[str, int], Path]
) -> None:
    for runtime in ("claude", "codex"):
        run_root = kit_run(runtime, 4)
        verification = json.loads((run_root / "verification.json").read_bytes())
        assert verification["schema_version"] == 4
        assert json.loads((run_root / "evidence.json").read_bytes())["schema_version"] == 1
        for phase in ("initial", "rehydrated"):
            assert set(verification["common_harness"][phase]) == set(MEMORY_COMMANDS)
        shutil.copytree(run_root, tmp_path / runtime)

    assert verify_evidence_root(tmp_path, ROOT)["runtimes"] == ["claude", "codex"]


def test_release_evidence_accepts_mixed_kit_forms(
    tmp_path: Path, kit_run: Callable[[str, int], Path]
) -> None:
    for runtime, version in (("claude", 3), ("codex", 4)):
        shutil.copytree(kit_run(runtime, version), tmp_path / runtime)

    assert verify_evidence_root(tmp_path, ROOT)["runtimes"] == ["claude", "codex"]


def _checkout_payload(target: Path) -> dict:
    payload = _evidence("claude", *content_hashes(ROOT))
    payload["result"]["initial_commit"] = _git(target, "rev-parse", "HEAD")
    payload["observation"]["target_tree_sha256"] = tracked_tree_sha256(target)
    return payload


def test_account_checkout_accepts_revision_free_record_and_provenance(tmp_path: Path) -> None:
    target = tmp_path / "target"
    target.mkdir()
    _build_valid_target(target, version=5)
    contract = _verify_target_checkout(target, _checkout_payload(target))
    assert contract["provider"]["console_delivery"] == "account"
    assert "revision" not in contract["provider"]


@pytest.mark.parametrize(
    ("platform", "present"),
    (("darwin", True), ("linux", True), ("win32", False)),
)
def test_the_earlier_account_wrapper_counts_where_the_release_says_so(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path, platform: str, present: bool
) -> None:
    fixtures = ROOT / "native/handoff-packet/tests/fixtures/kit-record"
    earlier = (fixtures / "account-wrapper-1.sh").read_bytes()
    monkeypatch.setattr(verify_project_agent_kit_evidence.sys, "platform", platform)
    is_present = verify_project_agent_kit_evidence._is_present_wrapper
    assert is_present(earlier, ROOT) is present
    assert not is_present(earlier + b"\n", ROOT)
    # A source without the index knows its own text only.
    asset = tmp_path / verify_project_agent_kit_evidence.ACCOUNT_WRAPPER_ASSET
    asset.parent.mkdir(parents=True)
    asset.write_bytes(b"own text\n")
    assert is_present(b"own text\n", tmp_path)
    assert not is_present(earlier, tmp_path)


@pytest.mark.parametrize(
    ("mutation", "reason"),
    (
        ("revision", "False schema does not allow"),
        ("revision-wrapper", "Mir wrapper must match the account console wrapper"),
        ("added-byte", "Mir wrapper must match the account console wrapper"),
    ),
)
def test_account_checkout_rejects_revision_or_nonmatching_wrapper(
    tmp_path: Path, mutation: str, reason: str
) -> None:
    target = tmp_path / "target"
    target.mkdir()
    overrides = {}
    wrapper = "scripts/mir.sh"
    if mutation == "revision-wrapper":
        overrides[wrapper] = (ROOT / "templates/common-harness" / wrapper).read_bytes()
    elif mutation == "added-byte":
        overrides[wrapper] = (
            (ROOT / "recipes/project-agent-kit/central" / wrapper).read_bytes() + b"\n"
        )
    _build_valid_target(target, version=5, file_overrides=overrides)
    if mutation == "revision":
        path = target / "harness/project-agent-kit.json"
        contract = json.loads(path.read_bytes())
        contract["provider"]["revision"] = "f" * 40
        path.write_text(json.dumps(contract), encoding="utf-8")
        with pytest.raises(ValueError, match=reason):
            _target_contract(target)
    else:
        with pytest.raises(ValueError, match=reason):
            _verify_target_checkout(target, _checkout_payload(target))


def test_form4_checkout_still_requires_provenance_revision(tmp_path: Path) -> None:
    target = tmp_path / "target"
    target.mkdir()
    _build_valid_target(
        target,
        version=4,
        file_overrides={
            "docs/harness-bootstrap.md": b"Source: https://github.com/youngjin39/mir-yoke\n"
        },
    )
    with pytest.raises(
        ValueError, match="bootstrap provenance lacks the exact source and revision"
    ):
        _verify_target_checkout(target, _checkout_payload(target))


@pytest.mark.parametrize("relative", FIRST_FORM_ONLY_FILES)
def test_central_checkout_rejects_committed_first_form_files(
    tmp_path: Path, kit_run: Callable[[str, int], Path], relative: str
) -> None:
    target = tmp_path / "target"
    target.mkdir()
    _build_valid_target(target, version=4, file_overrides={relative: b"first form only\n"})
    payload = _checkout_payload(target)
    with pytest.raises(ValueError, match=rf"central target must omit {re.escape(relative)}$"):
        _verify_target_checkout(target, payload)
    assert _product_file_count(target, _target_contract(target)) == 1

    if relative == ".codex/hooks.json":
        run_root = tmp_path / "run"
        shutil.copytree(kit_run("claude", 4), run_root)
        bundle = run_root / "target.bundle"
        bundle.unlink()
        _git(target, "bundle", "create", str(bundle), "main")
        payload = _refresh_artifact_hash(run_root, "target.bundle", "target_bundle_sha256")
        payload["result"]["initial_commit"] = _git(target, "rev-parse", "HEAD")
        payload["observation"]["target_tree_sha256"] = tracked_tree_sha256(target)
        with pytest.raises(ValueError, match=rf"central target must omit {re.escape(relative)}$"):
            _verify_run_artifacts(run_root, payload, ROOT)


def test_central_checkout_rejects_ignored_first_form_file(tmp_path: Path) -> None:
    target = tmp_path / "target"
    target.mkdir()
    relative = ".claude/settings.json"
    _build_valid_target(
        target,
        version=4,
        file_overrides={
            ".gitignore": f".mir/\n.harness-runtime/\n__pycache__/\n*.pyc\n/{relative}\n".encode(),
        },
    )
    path = target / relative
    path.touch()
    with pytest.raises(ValueError, match=rf"central target must omit {re.escape(relative)}$"):
        _verify_target_checkout(target, _checkout_payload(target))


@pytest.mark.parametrize("declaration", ("one-byte-change", "first-form"))
def test_central_checkout_requires_exact_declaration(tmp_path: Path, declaration: str) -> None:
    target = tmp_path / "target"
    target.mkdir()
    if declaration == "one-byte-change":
        body = (ROOT / CENTRAL_ASSET).read_bytes() + b" "
    else:
        body = (ROOT / "templates/common-harness" / DECLARATION_PATH).read_bytes()
    _build_valid_target(target, version=4, file_overrides={DECLARATION_PATH: body})

    with pytest.raises(
        ValueError,
        match=rf"central lifecycle declaration {re.escape(DECLARATION_PATH)} differs",
    ):
        _verify_target_checkout(target, _checkout_payload(target))


@pytest.mark.parametrize(
    ("relative", "body"),
    (("README.md", b"# Sample\nRun hook_render\n"), ("uv.lock", b"\xffrender-hook-configs.py")),
)
def test_central_checkout_rejects_tracked_render_references(
    tmp_path: Path, relative: str, body: bytes
) -> None:
    target = tmp_path / "target"
    target.mkdir()
    _build_valid_target(target, version=4, file_overrides={relative: body})

    with pytest.raises(
        ValueError, match=rf"central target file references hook rendering: {re.escape(relative)}$"
    ):
        _verify_target_checkout(target, _checkout_payload(target))


@pytest.mark.parametrize(
    ("version", "phase", "extra_command"),
    ((4, "initial", "hook_render"), (4, "rehydrated", "hook_parity"), (3, "rehydrated", None)),
)
def test_release_evidence_requires_the_commands_for_each_kit_form(
    tmp_path: Path,
    kit_run: Callable[[str, int], Path],
    version: int,
    phase: str,
    extra_command: str | None,
) -> None:
    run_root = tmp_path / "run"
    shutil.copytree(kit_run("claude", version), run_root)
    verification_path = run_root / "verification.json"
    verification = json.loads(verification_path.read_bytes())
    observations = verification["common_harness"][phase]
    if extra_command:
        first_form = kit_run("claude", 3)
        first_verification = json.loads((first_form / "verification.json").read_bytes())
        observations[extra_command] = first_verification["common_harness"][phase][extra_command]
    else:
        for name in RENDER_COMMANDS:
            del observations[name]
    verification_path.write_text(json.dumps(verification), encoding="utf-8")
    payload = _refresh_artifact_hash(run_root, "verification.json", "verification_log_sha256")

    with pytest.raises(ValueError, match=f"common harness {phase} observation is incomplete"):
        _verify_run_artifacts(run_root, payload, ROOT)


@pytest.mark.parametrize("invalid_field", ("delivery", "lifecycle_sources"))
def test_central_contract_rejects_invalid_lifecycle_record(
    tmp_path: Path, invalid_field: str
) -> None:
    target = tmp_path / "target"
    target.mkdir()
    _build_valid_target(target, version=4)
    record_path = target / "harness/project-agent-kit.json"
    record = json.loads(record_path.read_bytes())
    common = record["common_harness"]
    if invalid_field == "delivery":
        del common["delivery"]
        reason = "'delivery' is a required property"
    else:
        common["paths"]["lifecycle_sources"].append("scripts/render-hook-configs.py")
        reason = re.escape("['harness/project-hooks.json'] was expected")
    record_path.write_text(json.dumps(record), encoding="utf-8")

    with pytest.raises(
        ValueError, match=f"target contract does not match the recipe schema: {reason}"
    ):
        _target_contract(target)


def test_recipe_digest_binds_central_declaration(tmp_path: Path) -> None:
    inputs = {*RECIPE_PATHS, PROMPT_PATH, PURPOSE_FIXTURE_PATH, RENDERED_PROMPT_PATH, CENTRAL_ASSET}
    for relative in inputs:
        destination = tmp_path / relative
        destination.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(ROOT / relative, destination)
    original = content_hashes(tmp_path)
    asset = tmp_path / CENTRAL_ASSET
    asset.write_bytes(asset.read_bytes() + b" ")

    changed = content_hashes(tmp_path)
    assert changed[:3] == original[:3]
    assert changed[3] != original[3]


@pytest.mark.parametrize("root", [False, True])
def test_central_reviewer_checkout_accepts_exact_surfaces(tmp_path: Path, root: bool) -> None:
    kit = _central_reviewer_fixture(tmp_path, root)
    assert _verify_target_checkout(tmp_path, _checkout_payload(tmp_path)) == kit
    assert _product_file_count(tmp_path, kit) == 0


def _reviewer_drift(target: Path, kit: dict, mutation: str) -> None:
    """Change one thing of a valid central reviewer checkout, before the change is committed."""
    generation = copy.deepcopy(kit["generation"])
    agent = target / generation["canonical"][-1]
    output = target / generation["generated"][-1]
    skill = target / generation["generated"][-2]
    record_path = target / "config/mir-derivatives.json"
    if mutation in ("order", "length"):
        if mutation == "order":
            generation["canonical"].reverse()
        else:
            generation["generated"].pop()
        (target / "harness/project-agent-kit.json").write_text(
            json.dumps(kit | {"generation": generation}))
    elif mutation in ("form", "repository", "record-digest"):
        record = json.loads(record_path.read_bytes())
        digest = record.pop("digest")
        if mutation == "form":
            only = record["derivatives"]["only"]
            record["derivatives"]["only"] = (
                "reviewer" if only == "reviewer-and-entrypoint" else "reviewer-and-entrypoint")
        elif mutation == "repository":
            record["repository"] = "other"
        # A changed record carries its own digest, so only the changed member can refuse it.
        digest = "0" * 64 if mutation == "record-digest" else hashlib.sha256(
            json.dumps(record, sort_keys=True, separators=(",", ":")).encode()).hexdigest()
        record_path.write_text(json.dumps(record | {"digest": digest}))
    elif mutation == "missing-record":
        record_path.unlink()
    elif mutation == "missing-wrapper":
        (target / "scripts/mir.sh").unlink()
    elif mutation == "digest":
        output.write_text(re.sub(r"SHA-256: [a-f0-9]{64}", "SHA-256: " + "0" * 64,
                                 output.read_text()))
    elif mutation == "toml-key":
        output.write_text(output.read_text() + 'model = "central"\n')
    elif mutation == "skill-prefix":
        skill.write_text(skill.read_text().replace("risk", "stale"))
    elif mutation == "skill-footer":
        skill.write_bytes((target / generation["canonical"][-2]).read_bytes())
    elif mutation == "frontmatter":
        agent.write_text(agent.read_text().replace("tools:", "extra: refused\ntools:"))
    else:
        adapter = target / "scripts/generate_agent_derivatives.sh"
        adapter.write_text("#!/bin/sh\nexit 0\n")
        adapter.chmod(0o755)


def test_central_reviewer_checkout_rejects_drift(tmp_path: Path) -> None:
    schema = "target contract does not match the recipe schema"
    record = "central reviewer composition record disagrees with kit"
    missing = "bundled target is missing required artifacts"
    skill = "bundled generated reviewer skill differs from its Claude source"
    reviewer = {
        "order": schema,
        "length": schema,
        "form": record,
        "repository": record,
        "record-digest": record,
        "missing-record": f"{missing}: ['config/mir-derivatives.json']",
        "missing-wrapper": f"{missing}: ['scripts/mir.sh']",
        "digest": "bundled Codex reviewer is stale from its Claude source",
        "toml-key": "bundled Codex reviewer contains unsupported top-level fields",
        "skill-prefix": skill,
        "skill-footer": skill,
        "frontmatter": "bundled Claude reviewer agent frontmatter is not exact",
        "noop-adapter": "bundled derivative adapter is a placeholder or no-op",
    }
    # The entry points of the root form touch only its lists and the form that its record names.
    for root, rows in (
        (False, reviewer), (True, {name: reviewer[name] for name in ("order", "length", "form")}),
    ):
        target = tmp_path / ("root" if root else "reviewer")
        target.mkdir()
        kit = _central_reviewer_fixture(target, root)
        valid = _git(target, "rev-parse", "HEAD")
        said = {}
        for mutation in rows:
            _reviewer_drift(target, kit, mutation)
            _seal_central_fixture(target)
            try:
                _verify_target_checkout(target, _checkout_payload(target))
                said[mutation] = "accepted"
            except ValueError as error:
                text = str(error)
                said[mutation] = schema if text.startswith(schema) else text
            _git(target, "reset", "--hard", "-q", valid)
        assert said == rows, f"root={root}"
        _verify_target_checkout(target, _checkout_payload(target))


def test_central_reviewer_accepts_routing_metadata(tmp_path: Path) -> None:
    kit = _central_reviewer_fixture(tmp_path, False)
    agent = tmp_path / kit["generation"]["canonical"][-1]
    output = tmp_path / kit["generation"]["generated"][-1]
    agent.write_text(agent.read_text().replace("tools:", "model: central\neffort: high\ntools:"))
    digest = hashlib.sha256(agent.read_bytes()).hexdigest()
    output.write_text(re.sub(r"SHA-256: [a-f0-9]{64}", f"SHA-256: {digest}", output.read_text()))
    _seal_central_fixture(tmp_path)
    _verify_target_checkout(tmp_path, _checkout_payload(tmp_path))
    assert "model =" not in output.read_text() and "effort =" not in output.read_text()


@pytest.mark.parametrize("root", [False, True])
def test_central_reviewer_bundled_evidence(
    tmp_path: Path, kit_run: Callable[[str, int], Path], root: bool
) -> None:
    from scripts.observe_project_agent_kit import _reviewer_probes

    run_root = tmp_path / "run"
    shutil.copytree(kit_run("claude", 4), run_root)
    target = tmp_path / "central-target"
    target.mkdir()
    kit = _central_reviewer_fixture(target, root)
    bundle = run_root / "target.bundle"
    bundle.unlink()
    _git(target, "bundle", "create", str(bundle), "main")
    payload = json.loads((run_root / "evidence.json").read_bytes())
    payload["result"]["initial_commit"] = _git(target, "rev-parse", "HEAD")
    payload["observation"]["target_tree_sha256"] = tracked_tree_sha256(target)
    payload["observation"]["target_bundle_sha256"] = hashlib.sha256(bundle.read_bytes()).hexdigest()
    verification_path = run_root / "verification.json"
    verification = json.loads(verification_path.read_bytes())
    verification["commands"]["generated_parity"]["argv"] = CENTRAL_PARITY
    reviewer_probes = _reviewer_probes(kit)
    assert len(reviewer_probes) == (6 if root else 4)
    for name, (relative, argv) in reviewer_probes.items():
        probe = copy.deepcopy(verification["mutation_probes"]["parity_agent"])
        probe.update(argv=argv, mutation=f"missing:{relative}")
        verification["mutation_probes"][name] = probe
    assert len(verification["mutation_probes"]) == (11 if root else 9)

    def save() -> None:
        verification_path.write_text(json.dumps(verification))
        payload["observation"]["verification_log_sha256"] = hashlib.sha256(
            verification_path.read_bytes()
        ).hexdigest()

    save()
    _verify_run_artifacts(run_root, payload, ROOT)
    if root:
        for name in ("parity_entrypoint_source", "parity_entrypoint"):
            probe = verification["mutation_probes"].pop(name)
            save()
            with pytest.raises(ValueError, match="exact mutation probes"):
                _verify_run_artifacts(run_root, payload, ROOT)
            verification["mutation_probes"][name] = probe
    else:
        verification["mutation_probes"]["parity_entrypoint"] = copy.deepcopy(
            verification["mutation_probes"]["parity_agent"]
        )
        save()
        with pytest.raises(ValueError, match="exact mutation probes"):
            _verify_run_artifacts(run_root, payload, ROOT)


@pytest.mark.parametrize("suffix", ["py", "sh"])
def test_central_reviewer_accepts_thin_adapter(tmp_path: Path, suffix: str) -> None:
    kit = _central_reviewer_fixture(tmp_path, False)
    adapter = tmp_path / f"scripts/generate_agent_derivatives.{suffix}"
    adapter.write_text(
        '#!/bin/sh\nexec scripts/mir.sh generate-derivatives --project-root . --composition "$@"\n'
        if suffix == "sh" else
        'import subprocess\nimport sys\nsubprocess.run(["scripts/mir.sh", "generate-derivatives", '
        '"--project-root", ".", "--composition", *sys.argv[1:]], check=True)\n'
    )
    adapter.chmod(0o755)
    _seal_central_fixture(tmp_path)
    _verify_target_checkout(tmp_path, _checkout_payload(tmp_path))
    assert _product_file_count(tmp_path, kit) == 0
