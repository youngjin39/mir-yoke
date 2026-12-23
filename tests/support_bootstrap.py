"""Projects with a complete bootstrap record, and the evaluator cases."""

from __future__ import annotations

import hashlib
import json
import os
import sqlite3
import subprocess
from pathlib import Path

import pytest
from installed_mir import run_installed_mir

from mir.cli import bootstrap_adoption as adoption_cli

SOURCE_COMMIT = "a" * 40
SURFACE_KEYS = (
    "bootstrap_start_gate",
    "project_profile",
    "identity_finalize",
    "managed_python_launcher",
    "content_onboarding",
    "memory_acceptance",
    "phase2_spec",
)


def _write(path: Path, body: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(body, encoding="utf-8")


def _write_profile(
    root: Path,
    *,
    repository_type: str = "code_app",
    overlay_archetype: str = "app_product_flutter",
) -> None:
    _write(
        root / ".mir" / "repo-profile.toml",
        f"""[repo]
slug = "sample-project"
repository_type = "{repository_type}"
overlay_archetype = "{overlay_archetype}"
purpose = "Maintain a mature project with verified repository evidence."
technology_stack = ["python", "sqlite"]

[execution]
non_code_profile = "deliberately-unrelated-value"
""",
    )


def _write_gate_and_launcher(root: Path) -> None:
    source_root = Path(__file__).resolve().parents[1]
    for relative in (
        ".claude/hooks/_lib/bootstrap-gate.sh",
        ".claude/hooks/_lib/run-python.sh",
    ):
        _write(
            root / relative,
            (source_root / relative).read_text(encoding="utf-8"),
        )
    _write(
        root / ".claude/hooks/session-start.sh",
        "#!/usr/bin/env bash\n"
        "_MIR_PYTHON_LAUNCHER=.claude/hooks/_lib/run-python.sh\n"
        ". .claude/hooks/_lib/bootstrap-gate.sh\n"
        "mir_bootstrap_gate_state .\n",
    )
    _write(
        root / ".claude/hooks/pre-tool-use.sh",
        "#!/usr/bin/env bash\n"
        "_MIR_PYTHON_LAUNCHER=.claude/hooks/_lib/run-python.sh\n"
        ". .claude/hooks/_lib/bootstrap-gate.sh\n"
        'mir_bootstrap_gate_enforce "$INPUT" .\n',
    )
    hooks = {
        "hooks": {
            "SessionStart": [{"hooks": [{"command": "bash .claude/hooks/session-start.sh"}]}],
            "PreToolUse": [{"hooks": [{"command": "bash .claude/hooks/pre-tool-use.sh"}]}],
        }
    }
    _write(root / ".claude/settings.json", json.dumps(hooks))
    _write(root / ".codex/hooks.json", json.dumps(hooks))


def _write_memory(root: Path, *, seed_db: bool) -> None:
    _write(root / "docs/memory.md", "MatureProjectEvidence is searchable here.\n")
    _write(
        root / "harness_a.toml",
        '[memory]\nenabled = true\nrequired = true\nbackend = "sqlite_fts5"\n'
        'db_path = ".mir/memory.db"\n',
    )
    if not seed_db:
        return
    db_path = root / ".mir/memory.db"
    db_path.parent.mkdir(parents=True, exist_ok=True)
    connection = sqlite3.connect(db_path)
    connection.executescript(
        """
        CREATE TABLE external_archives (
          id INTEGER PRIMARY KEY, slug TEXT NOT NULL UNIQUE, root_path TEXT NOT NULL);
        CREATE TABLE external_documents (
          id INTEGER PRIMARY KEY, archive_id INTEGER NOT NULL, relative_path TEXT NOT NULL);
        CREATE TABLE external_chunks (id INTEGER PRIMARY KEY, document_id INTEGER NOT NULL);
        CREATE VIRTUAL TABLE external_chunks_fts USING fts5(content);
        INSERT INTO external_archives VALUES (1, 'sample-docs', 'docs');
        INSERT INTO external_documents VALUES (1, 1, 'memory.md');
        INSERT INTO external_chunks VALUES (1, 1);
        INSERT INTO external_chunks_fts(rowid, content)
          VALUES (1, 'MatureProjectEvidence is searchable here.');
        """
    )
    connection.commit()
    connection.close()


def _manifest() -> dict[str, object]:
    surfaces: dict[str, dict[str, object]] = {
        key: {"disposition": "repository_owned", "evidence_paths": ["CLAUDE.md"]}
        for key in SURFACE_KEYS
    }
    surfaces["bootstrap_start_gate"] = {
        "disposition": "applied",
        "evidence_paths": [
            ".claude/hooks/_lib/bootstrap-gate.sh",
            ".claude/hooks/session-start.sh",
            ".claude/hooks/pre-tool-use.sh",
            ".claude/settings.json",
            ".codex/hooks.json",
        ],
    }
    surfaces["project_profile"] = {
        "disposition": "repository_owned",
        "evidence_paths": [".mir/repo-profile.toml"],
    }
    surfaces["identity_finalize"] = {
        "disposition": "repository_owned",
        "evidence_paths": [".mir/repo-profile.toml"],
    }
    surfaces["managed_python_launcher"] = {
        "disposition": "applied",
        "evidence_paths": [
            ".claude/hooks/_lib/run-python.sh",
            ".claude/hooks/session-start.sh",
            ".claude/hooks/pre-tool-use.sh",
        ],
    }
    surfaces["content_onboarding"] = {
        "disposition": "not_applicable",
        "evidence_paths": [],
        "reason": "The selected code profile does not own a content archive workspace.",
    }
    surfaces["memory_acceptance"] = {
        "disposition": "repository_owned",
        "evidence_paths": ["harness_a.toml", "docs/memory.md"],
        "queries": [
            {
                "archive_slug": "sample-docs",
                "query": "MatureProjectEvidence",
                "expected_path": "memory.md",
            }
        ],
    }
    surfaces["phase2_spec"] = {
        "disposition": "repository_owned",
        "evidence_paths": [
            "CLAUDE.md",
            "harness_a.toml",
            "docs/memory.md",
            "spec/meta.yaml",
            "spec/gaps.yaml",
            "spec/bootstrap-adoption-review.yaml",
        ],
        "coverage": {
            "l1": {"total": 2, "filled": 2, "derived": 0, "na": 0, "tbd": 0},
            "l2": {"total": 3, "filled": 2, "derived": 1, "na": 0, "tbd": 0},
            "l3": {"total": 4, "filled": 3, "derived": 1, "na": 0, "tbd": 0},
            "l4": {"total": 5, "filled": 4, "derived": 0, "na": 1, "tbd": 0},
        },
        "ai_ready": {"ready": 1, "incomplete": 0, "blocked": 0},
        "open_gaps": 0,
        "full_review": {
            "project_structure": "pass",
            "memory": "pass",
            "discoverability": "pass",
            "requirements": "pass",
            "organization": "pass",
        },
        "native_evidence": {
            "format": "mir_spec_yaml_v1",
            "meta_path": "spec/meta.yaml",
            "coverage_key": "coverage",
            "gaps_path": "spec/gaps.yaml",
            "review_path": "spec/bootstrap-adoption-review.yaml",
        },
    }
    return {
        "schema_version": 1,
        "project_slug": "sample-project",
        "repository_archetype": "app_product_flutter",
        "profile": "code_app",
        "mir_yoke_source_commit": SOURCE_COMMIT,
        "surfaces": surfaces,
    }


def _ready_project(root: Path, *, seed_memory: bool = True) -> dict[str, object]:
    _write(root / "CLAUDE.md", "# Repository contract\n\nPreserve authored behavior.\n")
    _write(
        root / "spec/meta.yaml",
        """coverage:
  l1: {total: 2, filled: 2, derived: 0, na: 0, tbd: 0}
  l2: {total: 3, filled: 2, derived: 1, na: 0, tbd: 0}
  l3: {total: 4, filled: 3, derived: 1, na: 0, tbd: 0}
  l4: {total: 5, filled: 4, derived: 0, na: 1, tbd: 0}
ai_ready: {ready: 1, incomplete: 0, blocked: 0}
""",
    )
    _write(root / "spec/gaps.yaml", "gaps: []\n")
    _write(
        root / "spec/bootstrap-adoption-review.yaml",
        """reviews:
  project_structure:
    status: pass
    evidence_paths: [spec/meta.yaml]
    verification: Parsed four-layer structure matches the adoption manifest.
  memory:
    status: pass
    evidence_paths: [harness_a.toml, docs/memory.md]
    verification: Live project memory query returns the expected archive path.
  discoverability:
    status: pass
    evidence_paths: [CLAUDE.md]
    verification: Repository instructions expose the maintained project contract.
  requirements:
    status: pass
    evidence_paths: [spec/meta.yaml]
    verification: Native coverage has no unresolved requirement slots.
  organization:
    status: pass
    evidence_paths: [spec/gaps.yaml]
    verification: Native gaps evidence contains no open entries.
""",
    )
    _write_profile(root)
    _write_gate_and_launcher(root)
    _write_memory(root, seed_db=seed_memory)
    manifest = _manifest()
    _write(root / "config/bootstrap-adoption.json", json.dumps(manifest, indent=2))
    subprocess.run(["git", "init", "-q"], cwd=root, check=True)
    subprocess.run(["git", "add", "."], cwd=root, check=True)
    return manifest


def _run(root: Path, *args: str) -> int:
    return adoption_cli.main(["--project-root", str(root), "--json", *args])


def _run_native_adoption(binary: Path, root: Path, expected_exit: int, *args: str) -> dict:
    result = run_installed_mir(
        binary,
        root,
        "bootstrap-adoption",
        "--project-root",
        str(root),
        "--json",
        *args,
    )
    assert result.returncode == expected_exit, (result.stdout, result.stderr)
    assert result.stderr == b""
    return json.loads(result.stdout)


ROOT = Path(__file__).resolve().parents[1]
HELPER = ROOT / ".claude/hooks/_lib/bootstrap-gate.sh"
NATIVE = ROOT / "native/handoff-packet/target/release/bootstrap-gate"
CASES = (
    "ready",
    "missing_evidence",
    "duplicate_evidence",
    "omitted_evidence",
    "hash_drift",
    "source_drift",
    "manifest_drift",
    "traversal",
    "absolute",
    "leaf_symlink",
    "ancestor_symlink",
    "empty_evidence",
    "missing_manifest",
    "manifest_symlink",
    "receipt_symlink",
    "malformed_receipt",
    "malformed_manifest",
    "exotic_path",
    "control_path",
    "unsupported_mode",
    "missing_receipt",
    "duplicate_declaration",
    "directory_evidence",
    "unicode_path",
    "space_path",
    "duplicate_json_keys",
    "ready_other_mode",
    "ready_omitted_mode",
    "bad_hash",
    "missing_hash",
    "missing_path",
    "evidence_nonarray",
    "greenfield_ready",
)


def _hash(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def _fixture(project: Path, case: str, count: int = 1) -> None:
    if case == "omitted_evidence":
        count = 2
    (project / ".mir/bin").mkdir(parents=True)
    (project / "config").mkdir()
    (project / "spec").mkdir()
    paths = [f"spec/evidence-{i}.yaml" for i in range(count)]
    if case in {"unicode_path", "space_path", "control_path"}:
        paths = [
            {
                "unicode_path": "spec/\u00e9.yaml",
                "space_path": "spec/a b.yaml",
                "control_path": "spec/a\tb.yaml",
            }[case]
        ]
    for path in paths:
        (project / path).write_bytes(b"verified: true\n")
    if case == "traversal":
        paths = ["spec/../spec/evidence-0.yaml"]
    if case == "absolute":
        paths = [str(project / paths[0])]
    if case == "ancestor_symlink":
        (project / "alias").symlink_to(project / "spec", target_is_directory=True)
        paths = ["alias/evidence-0.yaml"]
    evidence = [{"path": p, "sha256": _hash(project / p)} for p in paths]
    manifest = {
        "mir_yoke_source_commit": "a" * 40,
        "surfaces": {"phase2_spec": {"evidence_paths": paths}},
    }
    if case == "duplicate_declaration":
        manifest["surfaces"]["phase2_spec"]["evidence_paths"] = paths * 2
    manifest_path = project / "config/bootstrap-adoption.json"
    manifest_path.write_text(json.dumps(manifest) + "\n")
    receipt = {
        "status": "ready",
        "mode": "existing_repository_adoption",
        "source": {"mir_yoke_commit": "a" * 40},
        "manifest": {"sha256": _hash(manifest_path)},
        "evidence": evidence,
    }
    if case == "duplicate_evidence":
        receipt["evidence"] = evidence * 2
    elif case == "omitted_evidence":
        receipt["evidence"] = evidence[:1]
    elif case == "empty_evidence":
        receipt["evidence"] = []
    elif case == "ready_other_mode":
        receipt["mode"] = "greenfield"
    elif case == "ready_omitted_mode":
        del receipt["mode"]
    elif case == "bad_hash":
        receipt["evidence"][0]["sha256"] = "wrong"
    elif case == "missing_hash":
        del receipt["evidence"][0]["sha256"]
    elif case == "missing_path":
        del receipt["evidence"][0]["path"]
    elif case == "evidence_nonarray":
        receipt["evidence"] = {}
    elif case == "greenfield_ready":
        receipt["mode"] = "greenfield"
    elif case == "source_drift":
        receipt["source"]["mir_yoke_commit"] = "b" * 40
    elif case == "exotic_path":
        receipt["evidence"][0]["path"] = 42
    elif case == "unsupported_mode":
        receipt["status"] = "invalid"
        receipt["mode"] = "greenfield"
    receipt_path = project / ".mir/bootstrap-receipt.json"
    receipt_path.write_text(json.dumps(receipt) + "\n")
    evidence_path = project / paths[0]
    if case in {"missing_evidence", "leaf_symlink", "directory_evidence"}:
        evidence_path.unlink()
        if case == "leaf_symlink":
            target = project / "actual.yaml"
            target.write_bytes(b"verified: true\n")
            evidence_path.symlink_to(target)
        elif case == "directory_evidence":
            evidence_path.mkdir()
    elif case == "hash_drift":
        evidence_path.write_bytes(b"verified: false\n")
    elif case == "manifest_drift":
        with manifest_path.open("a") as stream:
            stream.write(" ")
    elif case in {"missing_manifest", "greenfield_ready"}:
        manifest_path.unlink()
    elif case == "missing_receipt":
        receipt_path.unlink()
    elif case in {"manifest_symlink", "receipt_symlink"}:
        path = manifest_path if case == "manifest_symlink" else receipt_path
        target = path.with_suffix(".real")
        path.rename(target)
        path.symlink_to(target)
    elif case == "duplicate_json_keys":
        receipt_path.write_text(
            receipt_path.read_text().replace(
                '"status": "ready"', '"status": "invalid", "status": "ready"'
            )
        )
    elif case in {"malformed_receipt", "malformed_manifest"}:
        (receipt_path if case == "malformed_receipt" else manifest_path).write_text("{")


def _signature(result: subprocess.CompletedProcess[bytes]) -> tuple[int, bytes, bytes]:
    return result.returncode, result.stdout, result.stderr


@pytest.fixture
def native() -> Path:
    path = Path(os.environ.get("MIR_B1_NATIVE", NATIVE))
    if not path.is_file():
        if os.environ.get("MIR_B1_REQUIRE_NATIVE") == "1":
            pytest.fail(f"Native B1 evaluator required: {path}")
        pytest.skip("B1 release evaluator has not been built")
    return path
