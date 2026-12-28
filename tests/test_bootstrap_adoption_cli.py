from __future__ import annotations

import hashlib
import json
import os
import subprocess
from pathlib import Path

import jsonschema
import pytest
from installed_mir import installed_mir as installed_mir
from support_bootstrap import (
    SOURCE_COMMIT,
    SURFACE_KEYS,
    _manifest,
    _ready_project,
    _run,
    _run_native_adoption,
    _write,
    _write_profile,
)

from mir.cli import SUBCOMMANDS
from mir.cli import bootstrap_adoption as adoption_cli


@pytest.fixture(autouse=True)
def _no_published_evaluator(monkeypatch):
    # The repository lock pins published evaluator artifacts; these tests stay
    # hermetic and exercise delivery in test_bootstrap_native_delivery.py.
    monkeypatch.setenv("MIR_CAPABILITY_NATIVE_ARTIFACTS", "0")


def _git_add(root: Path, *paths: str) -> None:
    subprocess.run(["git", "add", "--", *paths], cwd=root, check=True)


def test_bootstrap_adoption_read_only_should_not_write_receipt_or_database(tmp_path, installed_mir):
    _ready_project(tmp_path)
    db_path = tmp_path / ".mir/memory.db"
    before = hashlib.sha256(db_path.read_bytes()).hexdigest()
    mir_files_before = sorted(path.name for path in (tmp_path / ".mir").iterdir())

    report = _run_native_adoption(installed_mir, tmp_path, 0)

    assert report["status"] == "ready"
    assert report["apply"] is False
    assert report["receipt_written"] is False
    assert report["memory_acceptance"]["queries"][0]["status"] == "pass"
    assert not (tmp_path / ".mir/bootstrap-receipt.json").exists()
    assert hashlib.sha256(db_path.read_bytes()).hexdigest() == before
    assert sorted(path.name for path in (tmp_path / ".mir").iterdir()) == mir_files_before


def test_bootstrap_adoption_profile_should_map_repo_identity_not_execution_field(
    tmp_path, installed_mir
):
    _ready_project(tmp_path)

    report = _run_native_adoption(installed_mir, tmp_path, 0)

    assert report["profile"]["mapped_profile"] == "code_app"
    assert report["profile"]["repository_type"] == "code_app"
    assert report["profile"]["overlay_archetype"] == "app_product_flutter"


def test_bootstrap_adoption_should_support_meta_harness_mapping(tmp_path, installed_mir):
    manifest = _ready_project(tmp_path)
    _write_profile(
        tmp_path,
        repository_type="meta_harness",
        overlay_archetype="meta_harness",
    )
    manifest["repository_archetype"] = "meta_harness"
    manifest["profile"] = "meta_harness"
    _write(tmp_path / "config/bootstrap-adoption.json", json.dumps(manifest))

    report = _run_native_adoption(installed_mir, tmp_path, 0)
    assert report["profile"]["mapped_profile"] == "meta_harness"


def test_content_workspace_should_use_repository_type_over_hybrid_overlay(
    tmp_path, installed_mir
):
    manifest = _ready_project(tmp_path)
    _write_profile(
        tmp_path,
        repository_type="content_workspace",
        overlay_archetype="hybrid_pipeline",
    )
    _write(tmp_path / "records/history.md", "ArchivedProjectHistory is retained.\n")
    onboarding = {
        "schema_version": 1,
        "profile": "content_workspace",
        "purpose": "Maintain the repository's authored records.",
        "technology_stack": ["markdown"],
        "archives": [
            {
                "classification": "history",
                "path": "records",
                "kind": "directory",
                "formats": ["md"],
                "indexed_formats": ["md"],
                "document_count": 1,
                "indexed_document_count": 1,
            }
        ],
        "scan": {
            "candidates": [{"path": "records"}],
            "unclassified": [],
        },
    }
    _write(tmp_path / "config/content-onboarding.json", json.dumps(onboarding))
    manifest["repository_archetype"] = "hybrid_pipeline"
    manifest["profile"] = "content_workspace"
    manifest["surfaces"]["content_onboarding"] = {
        "disposition": "repository_owned",
        "evidence_paths": ["config/content-onboarding.json", "records/history.md"],
    }
    _write(tmp_path / "config/bootstrap-adoption.json", json.dumps(manifest))
    _git_add(tmp_path, "config/content-onboarding.json", "records/history.md")

    report = _run_native_adoption(installed_mir, tmp_path, 0)
    assert report["profile"]["mapped_profile"] == "content_workspace"
    assert report["content_onboarding"]["status"] == "pass"


def test_bootstrap_adoption_should_reject_profile_mapping_conflict(tmp_path, installed_mir):
    manifest = _ready_project(tmp_path)
    manifest["profile"] = "hybrid_pipeline"
    _write(tmp_path / "config/bootstrap-adoption.json", json.dumps(manifest))

    report = _run_native_adoption(installed_mir, tmp_path, 2)
    assert any("maps to profile 'code_app'" in error for error in report["errors"])
    assert not (tmp_path / ".mir/bootstrap-receipt.json").exists()


def test_bootstrap_adoption_native_phase2_should_not_equate_ai_ready_to_l1(
    tmp_path, installed_mir
):
    _ready_project(tmp_path)
    report = _run_native_adoption(installed_mir, tmp_path, 0)
    assert report["phase2"]["status"] == "pass"
    assert report["phase2"]["coverage"]["l1"]["total"] == 2
    assert report["phase2"]["ai_ready"]["ready"] == 1


def test_bootstrap_adoption_documented_exceptions_should_remain_visible_in_ready_receipt(
    tmp_path, installed_mir
):
    manifest = _ready_project(tmp_path, seed_memory=False)
    manifest["surfaces"]["memory_acceptance"] = {
        "disposition": "exception",
        "evidence_paths": ["docs/memory.md"],
        "reason": "The legacy index is being preserved during a bounded migration.",
        "blockers": ["The native archive adapter cannot expose its index through SQLite FTS5."],
    }
    manifest["surfaces"]["phase2_spec"] = {
        "disposition": "exception",
        "evidence_paths": ["spec/native-evidence.md"],
        "reason": "The mature repository retains its accepted native specification system.",
        "blockers": ["Automated four-layer export is not available from the native format."],
    }
    _write(
        tmp_path / "spec/native-evidence.md",
        "# Native specification evidence\n\nThe accepted native format remains in force.\n",
    )
    _write(tmp_path / "config/bootstrap-adoption.json", json.dumps(manifest))
    _git_add(tmp_path, "spec/native-evidence.md")

    stdout = _run_native_adoption(installed_mir, tmp_path, 0, "--apply")
    receipt = json.loads(
        (tmp_path / ".mir/bootstrap-receipt.json").read_text(encoding="utf-8")
    )
    assert stdout["receipt_written"] is True
    assert receipt["status"] == "ready"
    assert receipt["phase2"]["status"] == "exception"
    assert {row["surface"] for row in receipt["exceptions"]} == {
        "memory_acceptance",
        "phase2_spec",
    }


def test_bootstrap_adoption_should_reject_missing_or_placeholder_phase2_evidence(
    tmp_path, installed_mir
):
    manifest = _ready_project(tmp_path)
    manifest["surfaces"]["phase2_spec"]["evidence_paths"].append("spec/missing.md")
    _write(tmp_path / "config/bootstrap-adoption.json", json.dumps(manifest))

    missing = _run_native_adoption(installed_mir, tmp_path, 2)
    assert any("evidence path is missing" in error for error in missing["errors"])

    _write(tmp_path / "spec/missing.md", "TBD\n")
    placeholder = _run_native_adoption(installed_mir, tmp_path, 2)
    assert any("placeholder" in error for error in placeholder["errors"])


def test_bootstrap_adoption_should_accept_resolved_tbd_count_in_phase2_evidence(
    tmp_path, installed_mir
):
    manifest = _ready_project(tmp_path)
    _write(
        tmp_path / "spec/evidence.yaml",
        "counts: {total: 3, todo: 0, tbd: 0}\n",
    )
    manifest["surfaces"]["phase2_spec"]["evidence_paths"].append(
        "spec/evidence.yaml"
    )
    _write(tmp_path / "config/bootstrap-adoption.json", json.dumps(manifest))
    _git_add(tmp_path, "spec/evidence.yaml")

    report = _run_native_adoption(installed_mir, tmp_path, 0)
    assert report["status"] == "ready"


def test_bootstrap_adoption_should_reject_incomplete_exception_contract(tmp_path, installed_mir):
    manifest = _ready_project(tmp_path, seed_memory=False)
    manifest["surfaces"]["memory_acceptance"] = {
        "disposition": "exception",
        "evidence_paths": ["docs/memory.md"],
        "reason": "Preserve the current native index.",
        "blockers": [],
    }
    _write(tmp_path / "config/bootstrap-adoption.json", json.dumps(manifest))

    report = _run_native_adoption(installed_mir, tmp_path, 2)
    assert any("requires non-empty blockers" in error for error in report["errors"])


def test_bootstrap_adoption_should_reject_unknown_manifest_fields(tmp_path, installed_mir):
    manifest = _ready_project(tmp_path)
    manifest["pending"] = True
    manifest["surfaces"]["identity_finalize"]["attestation_only"] = True
    _write(tmp_path / "config/bootstrap-adoption.json", json.dumps(manifest))

    report = _run_native_adoption(installed_mir, tmp_path, 2)
    assert any("manifest has unknown fields" in error for error in report["errors"])
    assert any(
        "surface 'identity_finalize' has unknown fields" in error
        for error in report["errors"]
    )


def test_bootstrap_adoption_should_reject_unclassified_live_content(tmp_path, installed_mir):
    manifest = _ready_project(tmp_path)
    _write_profile(
        tmp_path,
        repository_type="content_workspace",
        overlay_archetype="ontology_content",
    )
    _write(tmp_path / "records/history.md", "ArchivedProjectHistory is retained.\n")
    _write(tmp_path / "uncatalogued/notes.md", "UncataloguedEvidence remains visible.\n")
    onboarding = {
        "schema_version": 1,
        "profile": "content_workspace",
        "archives": [{"classification": "history", "path": "records"}],
        "scan": {"candidates": [{"path": "records"}], "unclassified": []},
    }
    _write(tmp_path / "config/content-onboarding.json", json.dumps(onboarding))
    manifest["repository_archetype"] = "ontology_content"
    manifest["profile"] = "content_workspace"
    manifest["surfaces"]["content_onboarding"] = {
        "disposition": "applied",
        "evidence_paths": ["config/content-onboarding.json", "records/history.md"],
    }
    _write(tmp_path / "config/bootstrap-adoption.json", json.dumps(manifest))

    report = _run_native_adoption(installed_mir, tmp_path, 2)
    assert any("unclassified candidates" in error for error in report["errors"])


def test_bootstrap_adoption_should_reject_incomplete_native_coverage(tmp_path, installed_mir):
    manifest = _ready_project(tmp_path)
    phase2 = manifest["surfaces"]["phase2_spec"]
    phase2["coverage"]["l3"] = {
        "total": 2,
        "filled": 1,
        "derived": 0,
        "na": 0,
        "tbd": 1,
    }
    _write(tmp_path / "config/bootstrap-adoption.json", json.dumps(manifest))

    report = _run_native_adoption(installed_mir, tmp_path, 2)
    assert any("unresolved TBD" in error for error in report["errors"])


def test_bootstrap_adoption_should_reject_manifest_counts_that_drift_from_native_spec(
    tmp_path, installed_mir
):
    manifest = _ready_project(tmp_path)
    manifest["surfaces"]["phase2_spec"]["coverage"]["l3"] = {
        "total": 4,
        "filled": 3,
        "derived": 0,
        "na": 1,
        "tbd": 0,
    }
    _write(tmp_path / "config/bootstrap-adoption.json", json.dumps(manifest))

    report = _run_native_adoption(installed_mir, tmp_path, 2)
    assert any("does not match native evidence" in error for error in report["errors"])


def test_bootstrap_adoption_should_reject_unsubstantiated_native_review(
    tmp_path, installed_mir
):
    _ready_project(tmp_path)
    _write(
        tmp_path / "spec/bootstrap-adoption-review.yaml",
        """reviews:
  project_structure: pass
  memory: pass
  discoverability: pass
  requirements: pass
  organization: pass
""",
    )

    report = _run_native_adoption(installed_mir, tmp_path, 2)
    assert any("native review dimension" in error for error in report["errors"])


def test_bootstrap_adoption_should_reject_untracked_surface_evidence(tmp_path, installed_mir):
    manifest = _ready_project(tmp_path)
    _write(tmp_path / "spec/untracked.md", "Untracked evidence must not satisfy readiness.\n")
    manifest["surfaces"]["phase2_spec"]["evidence_paths"].append(
        "spec/untracked.md"
    )
    _write(tmp_path / "config/bootstrap-adoption.json", json.dumps(manifest))

    report = _run_native_adoption(installed_mir, tmp_path, 2)
    assert any("evidence path is not tracked" in error for error in report["errors"])


def test_bootstrap_adoption_should_verify_gate_and_managed_launcher_wiring(tmp_path, installed_mir):
    _ready_project(tmp_path)
    _write(
        tmp_path / ".claude/hooks/session-start.sh",
        "#!/usr/bin/env bash\npython3 scripts/example.py\n",
    )

    report = _run_native_adoption(installed_mir, tmp_path, 2)
    assert any("bootstrap gate" in error for error in report["errors"])
    assert any("managed Python launcher" in error for error in report["errors"])


def test_bootstrap_adoption_should_require_runtime_files_as_declared_evidence(
    tmp_path, installed_mir
):
    manifest = _ready_project(tmp_path)
    manifest["surfaces"]["bootstrap_start_gate"]["evidence_paths"].remove(
        ".codex/hooks.json"
    )
    manifest["surfaces"]["managed_python_launcher"]["evidence_paths"].remove(
        ".claude/hooks/pre-tool-use.sh"
    )
    _write(tmp_path / "config/bootstrap-adoption.json", json.dumps(manifest))

    report = _run_native_adoption(installed_mir, tmp_path, 2)
    errors = " ".join(report["errors"])
    assert (
        "bootstrap_start_gate must declare runtime evidence path: .codex/hooks.json"
        in errors
    )
    assert (
        "managed_python_launcher must declare runtime evidence path: "
        ".claude/hooks/pre-tool-use.sh"
    ) in errors


def test_bootstrap_adoption_should_reject_stale_applied_canonical_helpers(
    tmp_path, installed_mir
):
    _ready_project(tmp_path)
    for relative in (
        ".claude/hooks/_lib/bootstrap-gate.sh",
        ".claude/hooks/_lib/run-python.sh",
    ):
        path = tmp_path / relative
        path.write_text(
            path.read_text(encoding="utf-8") + "\n# stale applied helper\n",
            encoding="utf-8",
        )

    report = _run_native_adoption(installed_mir, tmp_path, 2)
    assert any(
        "bootstrap gate helper does not match Mir Yoke canonical source" in error
        for error in report["errors"]
    )
    assert any(
        "managed Python launcher does not match Mir Yoke canonical source" in error
        for error in report["errors"]
    )


def test_bootstrap_adoption_apply_should_write_hash_bound_atomic_ready_receipt(
    tmp_path, installed_mir
):
    _ready_project(tmp_path)
    manifest_path = tmp_path / "config/bootstrap-adoption.json"
    expected_hash = hashlib.sha256(manifest_path.read_bytes()).hexdigest()

    report = _run_native_adoption(installed_mir, tmp_path, 0, "--apply")
    receipt_path = tmp_path / ".mir/bootstrap-receipt.json"
    receipt = json.loads(receipt_path.read_text(encoding="utf-8"))
    assert report["receipt_written"] is True
    assert receipt["schema_version"] == 1
    assert receipt["status"] == "ready"
    assert receipt["mode"] == "existing_repository_adoption"
    assert receipt["manifest"]["sha256"] == expected_hash
    assert receipt["source"]["mir_yoke_commit"] == SOURCE_COMMIT
    settings_digest = adoption_cli.evidence_digest(
        ".claude/settings.json", tmp_path / ".claude/settings.json"
    )
    assert {row["path"]: row["sha256"] for row in receipt["evidence"]}[
        ".claude/settings.json"
    ] == settings_digest
    assert set(receipt["surfaces"]) == set(SURFACE_KEYS)
    assert receipt["memory_acceptance"]["queries"][0]["expected_path"] == "memory.md"
    assert not list(receipt_path.parent.glob(".bootstrap-receipt.json.*"))


def test_bootstrap_adoption_should_report_settings_digest_failure(
    tmp_path, capsys, monkeypatch
):
    _ready_project(tmp_path)

    def fail_digest(relative, path):
        raise adoption_cli.AdoptionError("settings digest unavailable")

    monkeypatch.setattr(adoption_cli, "evidence_digest", fail_digest)
    assert _run(tmp_path, "--apply") == 2
    report = json.loads(capsys.readouterr().out)
    assert "settings digest unavailable" in report["errors"]
    assert report["receipt_written"] is False


def test_bootstrap_adoption_failure_should_preserve_existing_receipt(tmp_path, installed_mir):
    manifest = _ready_project(tmp_path)
    receipt_path = tmp_path / ".mir/bootstrap-receipt.json"
    original = b'{"schema_version":1,"status":"ready","marker":"preserve"}\n'
    receipt_path.write_bytes(original)
    del manifest["surfaces"]["phase2_spec"]
    _write(tmp_path / "config/bootstrap-adoption.json", json.dumps(manifest))

    _run_native_adoption(installed_mir, tmp_path, 2, "--apply")
    assert receipt_path.read_bytes() == original


def test_public_cli_should_register_bootstrap_adoption() -> None:
    assert "bootstrap-adoption" in SUBCOMMANDS


def test_bootstrap_adoption_main_should_read_sys_argv_when_omitted(
    tmp_path, capsys, monkeypatch
) -> None:
    _ready_project(tmp_path)
    monkeypatch.setattr(
        adoption_cli.sys,
        "argv",
        [
            "mir bootstrap-adoption",
            "--project-root",
            str(tmp_path),
            "--json",
        ],
    )

    assert adoption_cli.main() == 0
    assert json.loads(capsys.readouterr().out)["status"] == "ready"


def test_bootstrap_adoption_schema_should_validate_the_portable_manifest() -> None:
    root = Path(__file__).resolve().parents[1]
    schema = json.loads(
        (root / "docs/templates/_schema/bootstrap-adoption.schema.json").read_text(
            encoding="utf-8"
        )
    )
    jsonschema.Draft202012Validator.check_schema(schema)
    jsonschema.validate(_manifest(), schema)


@pytest.mark.skipif(os.name == "nt", reason="native SessionStart uses a POSIX shell launcher")
@pytest.mark.parametrize("native", [False, True], ids=["python-validator", "native-validator"])
@pytest.mark.parametrize(
    "mode", ["ready", "python-bypass", "commented", "missing", "old", "linked", "nonexecutable"],
)
def test_adoption_validates_native_session_start(
    tmp_path, installed_mir, capsys, native, mode
):
    _ready_project(tmp_path)
    source = Path(__file__).resolve().parents[1] / ".claude/hooks/session-start.sh"
    body = source.read_text(encoding="utf-8")
    if mode == "python-bypass":
        body += "python3 scripts/example.py\n"
    if mode == "commented":
        body = '#!/bin/sh\n# .mir/bin/project-hooks\n# "$native" session-start\n# --mir-warmup\n'
    _write(tmp_path / ".claude/hooks/session-start.sh", body)
    if mode != "missing":
        binary = tmp_path / ".mir/bin/project-hooks"
        target = tmp_path / "linked-hook" if mode == "linked" else binary
        version = "v1" if mode == "old" else "v2"
        _write(
            target,
            '#!/bin/sh\n[ "$1" = capabilities ] || exit 64\n'
            f"printf '%s\\n' 'mir-project-hooks-session-start-{version}'\n",
        )
        if mode != "nonexecutable":
            target.chmod(0o755)
        if mode == "linked":
            binary.parent.mkdir(exist_ok=True)
            binary.symlink_to(target)
    expected_exit = 0 if mode == "ready" else 2
    if native:
        report = _run_native_adoption(installed_mir, tmp_path, expected_exit)
    else:
        exit_code = _run(tmp_path)
        output = capsys.readouterr().out
        assert exit_code == expected_exit, output
        report = json.loads(output)
    if mode == "ready":
        assert report["status"] == "ready"
        assert not (tmp_path / ".mir/bootstrap-receipt.json").exists()
    elif mode == "python-bypass":
        assert any("managed Python launcher bypass" in error for error in report["errors"])
    else:
        assert any("bootstrap gate" in error for error in report["errors"])
        assert any("managed Python launcher" in error for error in report["errors"])
