from __future__ import annotations

import json
import os
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import tomllib
import venv
from hashlib import sha256
from pathlib import Path
from unittest.mock import patch

import pytest
from installed_mir import installed_mir as installed_mir

from mir.cli import SUBCOMMANDS
from mir.cli import bootstrap as bootstrap_cli

_SOURCE_CONFIG = {
    "schema_version": 1,
    "source": {
        "url": "https://github.com/example/mir-yoke.git",
        "ref": "refs/heads/main",
    },
    "plugins": {"mir-core": {"path": "plugins/mir-core"}},
    "profiles": {
        "packs": {
            "code_app": ["mir-core"],
            "content_workspace": ["mir-core"],
        }
    },
}


@pytest.fixture(autouse=True)
def _no_inherited_bootstrap_paths(monkeypatch: pytest.MonkeyPatch) -> None:
    # The retained Python bootstrap reads these; tests that need one set a tmp path.
    for name in ("MIR_BOOTSTRAP_CLI_PATH", "MIR_BOOTSTRAP_RUNTIME_MANIFEST",
                 "MIR_BOOTSTRAP_RUNTIME_ID", "MIR_CAPABILITY_HOME"):
        monkeypatch.delenv(name, raising=False)


def _write(path: Path, body: str = "placeholder\n") -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(body, encoding="utf-8")


def _make_harness_surfaces(root: Path) -> None:
    _write(root / "CLAUDE.md")
    _write(root / "AGENTS.md")
    _write(root / ".claude" / "settings.json", '{"hooks":{"SessionStart":[]}}\n')
    _write(
        root / ".codex" / "config.toml",
        'web_search = "cached"\n',
    )
    _write(root / ".codex" / "hooks.json", "{}\n")
    _write(root / ".ai-harness" / "deny-list.yaml", "deny: []\n")
    _write(root / ".claude" / "agents" / "main-orchestrator.md")
    _write(root / ".codex" / "agents" / "main-orchestrator.toml")
    _write(root / ".claude" / "hooks" / "session-start.sh", "#!/usr/bin/env bash\n")
    _write(root / "config" / "sub-agent-policy.json", "{}\n")
    _write(
        root / "config" / "capability-sources.json",
        json.dumps(_SOURCE_CONFIG) + "\n",
    )
    _write(
        root / "config" / "adopter-boundary.json",
        json.dumps(
            {
                "schema_version": 1,
                "provider_owners": [
                    {
                        "slug": "mir-yoke",
                        "repository_types": ["public_harness_template"],
                    }
                ],
                "provider_markers": ["src/mir"],
                "provider_text_markers": [],
                "source_asset_manifest": "config/template-assets.json",
                "payload_manifest": "config/adopter-payload.json",
                "remove_classifications": ["template-maintainer-tool"],
            }
        )
        + "\n",
    )
    _write(
        root / "config" / "adopter-payload.json",
        json.dumps(
            {
                "schema_version": 1,
                "generated_from": "config/template-assets.json",
                "files": [],
            }
        )
        + "\n",
    )
    subprocess.run(["git", "init", "-q"], cwd=root, check=True)
    subprocess.run(
        ["git", "config", "user.email", "test@example.invalid"], cwd=root, check=True
    )
    subprocess.run(["git", "config", "user.name", "Test"], cwd=root, check=True)
    subprocess.run(["git", "add", "."], cwd=root, check=True)
    subprocess.run(["git", "commit", "-qm", "fixture"], cwd=root, check=True)


def test_should_reject_mixed_codex_permission_configuration(tmp_path):
    _make_harness_surfaces(tmp_path)
    _write(
        tmp_path / ".codex" / "config.toml",
        'approval_policy = "on-request"\n'
        'sandbox_mode = "workspace-write"\n'
        'default_permissions = "project-edit"\n'
        '[permissions.project-edit]\n'
        'extends = ":workspace"\n',
    )

    errors, _ = bootstrap_cli._validate_surfaces(tmp_path)

    assert (
        ".codex/config.toml mixes legacy sandbox settings with permission profiles"
        in errors
    )


def test_should_accept_codex_config_without_project_approval_policy(tmp_path):
    _make_harness_surfaces(tmp_path)

    errors, _ = bootstrap_cli._validate_surfaces(tmp_path)

    assert ".codex/config.toml is missing approval_policy" not in errors


def _bootstrap_args(*extra: str) -> list[str]:
    return [
        "--slug", "sample-project",
        "--profile", "code_app",
        "--purpose", "Build and verify a portable sample project harness.",
        "--stack", "python,markdown",
        "--skip-capability-activation",
        "--allow-incomplete",
        "--json",
        *extra,
    ]


def _bootstrap(root: Path, *extra: str) -> int:
    return bootstrap_cli.main(["--project-root", str(root), *_bootstrap_args(*extra)])


@pytest.fixture(scope="session")
def bootstrap_mir(installed_mir, tmp_path_factory) -> Path:
    runtime = tmp_path_factory.mktemp("bootstrap tool environment")
    venv.EnvBuilder(with_pip=False, symlinks=True).create(runtime)
    os.link(installed_mir, runtime / "bin/mir")  # Both names live until the session ends.
    return runtime / "bin/mir"


def _run_native_bootstrap(
    binary: Path, root: Path, expected_exit: int, *args: str,
    env: dict[str, str] | None = None,
) -> subprocess.CompletedProcess[bytes]:
    environment = dict(os.environ, HOME=str(root))
    # The runtime ID is also used as a path component by --storage-root.
    for name in (
        "MIR_BOOTSTRAP_CLI_PATH",
        "MIR_BOOTSTRAP_RUNTIME_MANIFEST",
        "MIR_BOOTSTRAP_RUNTIME_ID",
        "MIR_CAPABILITY_HOME",
    ):
        environment.pop(name, None)
    environment.update(env or {})
    result = subprocess.run(
        [binary, "bootstrap", "--project-root", str(root), *args],
        cwd=root, env=environment, capture_output=True, timeout=15,
    )
    assert result.returncode == expected_exit, (result.stdout, result.stderr)
    return result


def _bootstrap_native(
    binary: Path, root: Path, expected_exit: int, *extra: str,
    env: dict[str, str] | None = None,
) -> subprocess.CompletedProcess[bytes]:
    return _run_native_bootstrap(binary, root, expected_exit, *_bootstrap_args(*extra), env=env)



# @spec FR-001 FR-004 QR-001
def test_should_return_unsupported_when_native_windows_bootstrap_would_mutate(
    tmp_path, capsys, monkeypatch
):
    marker = tmp_path / "existing.txt"
    marker.write_text("preserve me\n", encoding="utf-8")
    before = {path.relative_to(tmp_path) for path in tmp_path.rglob("*")}
    monkeypatch.setattr(bootstrap_cli.platform, "system", lambda: "Windows")

    assert bootstrap_cli.main(["--project-root", str(tmp_path)]) == 2

    captured = capsys.readouterr()
    assert captured.out == ""
    assert "Native Windows automated bootstrap is unsupported" in captured.err
    assert "setup.sh inside WSL" in captured.err
    assert "agent-guided existing-repository/reference adaptation" in captured.err
    assert {path.relative_to(tmp_path) for path in tmp_path.rglob("*")} == before
    assert marker.read_text(encoding="utf-8") == "preserve me\n"


def test_should_allow_read_only_bootstrap_help_on_native_windows(capsys, monkeypatch):
    monkeypatch.setattr(bootstrap_cli.platform, "system", lambda: "Windows")

    with pytest.raises(SystemExit) as exc:
        bootstrap_cli.main(["--help"])

    assert exc.value.code == 0
    assert "usage: mir bootstrap" in capsys.readouterr().out


# @spec FR-001 FR-004 QR-001
def test_should_return_unsupported_before_mutation_on_other_unsupported_platforms(
    tmp_path, capsys, monkeypatch
):
    marker = tmp_path / "existing.txt"
    marker.write_text("preserve me\n", encoding="utf-8")
    before = {path.relative_to(tmp_path) for path in tmp_path.rglob("*")}
    monkeypatch.setattr(bootstrap_cli.platform, "system", lambda: "FreeBSD")

    assert bootstrap_cli.main(["--project-root", str(tmp_path)]) == 2

    captured = capsys.readouterr()
    assert captured.out == ""
    assert "supports macOS, Linux, and WSL" in captured.err
    assert {path.relative_to(tmp_path) for path in tmp_path.rglob("*")} == before
    assert marker.read_text(encoding="utf-8") == "preserve me\n"


@pytest.mark.skipif(
    sys.platform == "win32", reason="Native Windows automated bootstrap is unsupported"
)
def test_should_return_success_when_bootstrap_runs_inside_wsl_linux(
    tmp_path, capsys, monkeypatch
):
    _make_harness_surfaces(tmp_path)
    monkeypatch.setattr(bootstrap_cli.platform, "system", lambda: "Linux")
    monkeypatch.setattr(
        bootstrap_cli.platform,
        "release",
        lambda: "6.6.87.2-microsoft-standard-WSL2",
    )

    assert _bootstrap(tmp_path) == 0

    report = json.loads(capsys.readouterr().out)
    assert report["platform"]["os"] == "linux"
    assert "microsoft-standard-WSL2" in report["platform"]["release"]


# @spec FR-001 FR-004 QR-002
@pytest.mark.skipif(
    sys.platform == "win32", reason="Native Windows automated bootstrap is unsupported"
)
def test_should_reject_provider_push_remote_before_bootstrap_mutation(tmp_path, bootstrap_mir):
    _make_harness_surfaces(tmp_path)
    subprocess.run(
        ["git", "remote", "add", "origin", "git@github.com:example/mir-yoke.git"],
        cwd=tmp_path,
        check=True,
    )
    before = {
        path.relative_to(tmp_path).as_posix(): path.read_bytes()
        for path in tmp_path.rglob("*")
        if path.is_file() and ".git" not in path.parts
    }

    result = _bootstrap_native(bootstrap_mir, tmp_path, 2)

    stderr = result.stderr.decode("utf-8")
    assert "Git push remote still targets the Mir Yoke provider" in stderr
    assert "git remote rename origin mir-yoke-upstream" in stderr
    assert "git remote set-url --push mir-yoke-upstream DISABLED" in stderr
    assert not (tmp_path / ".mir/bootstrap-receipt.json").exists()
    assert {
        path.relative_to(tmp_path).as_posix(): path.read_bytes()
        for path in tmp_path.rglob("*")
        if path.is_file() and ".git" not in path.parts
    } == before


@pytest.mark.skipif(
    sys.platform == "win32", reason="Native Windows automated bootstrap is unsupported"
)
def test_should_treat_default_git_ports_as_the_same_provider(tmp_path, bootstrap_mir):
    for push_url in (
        "ssh://git@github.com:22/example/mir-yoke.git",
        "https://github.com:443/example/mir-yoke.git",
    ):
        project = tmp_path / sha256(push_url.encode()).hexdigest()[:8]
        _make_harness_surfaces(project)
        subprocess.run(["git", "remote", "add", "origin", push_url], cwd=project, check=True)

        result = _bootstrap_native(bootstrap_mir, project, 2)
        assert "still targets the Mir Yoke provider" in result.stderr.decode("utf-8")


@pytest.mark.skipif(
    sys.platform == "win32", reason="Native Windows automated bootstrap is unsupported"
)
def test_source_control_receipt_never_persists_remote_credentials(tmp_path, bootstrap_mir):
    _make_harness_surfaces(tmp_path)
    subprocess.run(
        [
            "git",
            "remote",
            "add",
            "origin",
            "https://product-user:secret-token@example.com/product/repository.git",
        ],
        cwd=tmp_path,
        check=True,
    )

    result = _bootstrap_native(bootstrap_mir, tmp_path, 0)

    output = result.stdout.decode("utf-8")
    assert "secret-token" not in output
    receipt = json.loads(output)
    assert receipt["source_control"]["remotes"] == [
        {
            "name": "origin",
            "push_destinations": ["example.com/product/repository"],
        }
    ]


@pytest.mark.skipif(
    sys.platform == "win32", reason="Native Windows automated bootstrap is unsupported"
)
def test_should_fail_before_mutation_when_provider_source_is_unavailable(
    tmp_path, bootstrap_mir
):
    for body in (None, "{invalid"):
        project = tmp_path / ("missing" if body is None else "invalid")
        _make_harness_surfaces(project)
        source = project / "config/capability-sources.json"
        if body is None:
            source.unlink()
        else:
            source.write_text(body, encoding="utf-8")
        before = {
            path.relative_to(project).as_posix(): path.read_bytes()
            for path in project.rglob("*")
            if path.is_file() and ".git" not in path.parts
        }

        result = _bootstrap_native(bootstrap_mir, project, 2)
        assert "Git ownership cannot be verified" in result.stderr.decode("utf-8")
        assert not (project / ".mir/bootstrap-receipt.json").exists()
        assert {
            path.relative_to(project).as_posix(): path.read_bytes()
            for path in project.rglob("*")
            if path.is_file() and ".git" not in path.parts
        } == before


def _write_architecture_evidence(root: Path, commit: str) -> None:
    _write(root / "spec" / "STATE.md", "# Project specification state\n\nAll requirements ready.\n")
    _write(
        root / "spec" / "index.yaml",
        "version: 1\nrequirements:\n  - id: REQ-001\n    status: ready\n",
    )
    _write(
        root / "spec" / "graph.yaml",
        "nodes:\n  - id: REQ-001\nedges: []\n",
    )
    _write(root / "spec" / "gaps.yaml", "gaps: []\n")
    _write(
        root / "spec" / "bootstrap-evidence.json",
        json.dumps(
            {
                "schema_version": 2,
                "sequence": ["mir-core:design", "mir-core:spec-architect"],
                "capability_commit": commit,
                "outputs": [
                    "spec/STATE.md",
                    "spec/index.yaml",
                    "spec/graph.yaml",
                    "spec/gaps.yaml",
                ],
                "coverage": {
                    "l1": {"total": 1, "filled": 1, "derived": 0, "na": 0, "tbd": 0},
                    "l2": {"total": 1, "filled": 1, "derived": 0, "na": 0, "tbd": 0},
                    "l3": {"total": 9, "filled": 9, "derived": 0, "na": 0, "tbd": 0},
                    "l4": {"total": 10, "filled": 10, "derived": 0, "na": 0, "tbd": 0},
                    "ai_ready": {"ready": 1, "incomplete": 0, "blocked": 0},
                },
                "open_gaps": 0,
                "full_review": {
                    "project_structure": "pass",
                    "memory": "pass",
                    "discoverability": "pass",
                    "requirements": "pass",
                    "organization": "pass",
                },
            }
        )
        + "\n",
    )
    _write(
        root / ".mir" / "capability-lock.json",
        json.dumps({"source": {"commit": commit}}) + "\n",
    )


def test_authored_baseline_rejects_a_symlinked_contract_directory(tmp_path):
    outside = tmp_path.parent / f"{tmp_path.name}-outside"
    outside.mkdir()
    (tmp_path / ".ai-harness").symlink_to(outside, target_is_directory=True)

    with pytest.raises(ValueError, match="authored directory is unsafe"):
        bootstrap_cli._ensure_authored_files(
            tmp_path,
            "sample-product",
            "code_app",
            "Build a safe sample product.",
            ["typescript"],
            None,
            None,
        )

    assert list(outside.iterdir()) == []
    assert not (tmp_path / ".mir").exists()
    assert not (tmp_path / "docs").exists()
    assert not (tmp_path / "tasks").exists()


# @spec FR-001 FR-004
@pytest.mark.skipif(
    sys.platform == "win32", reason="Native Windows automated bootstrap is unsupported"
)
def test_bootstrap_builds_required_memory_and_is_idempotent(tmp_path, bootstrap_mir):
    _make_harness_surfaces(tmp_path)

    result = _bootstrap_native(bootstrap_mir, tmp_path, 0)
    first_stdout = json.loads(result.stdout)
    receipt_path = tmp_path / ".mir" / "bootstrap-receipt.json"
    first_receipt = json.loads(receipt_path.read_text(encoding="utf-8"))
    first_projection = (tmp_path / "docs" / "memory-map.md").read_text(encoding="utf-8")

    assert first_stdout["status"] == "incomplete"
    assert first_receipt["capabilities"]["status"] == "skipped"
    assert first_receipt["memory"]["topology"] == "per_repository_sqlite_fts5"
    assert first_receipt["memory"]["archive_fts_probe"] == "ok"
    assert first_receipt["memory"]["archives_registered"] == 3
    assert (tmp_path / "harness_a.toml").is_file()
    assert (tmp_path / ".mir" / "memory.db").is_file()

    _bootstrap_native(bootstrap_mir, tmp_path, 0)
    second_projection = (tmp_path / "docs" / "memory-map.md").read_text(encoding="utf-8")
    assert second_projection == first_projection
    with sqlite3.connect(tmp_path / ".mir" / "memory.db") as connection:
        assert connection.execute("SELECT COUNT(*) FROM external_archives").fetchone()[0] == 3


@pytest.mark.skipif(
    sys.platform == "win32", reason="Native Windows automated bootstrap is unsupported"
)
def test_bootstrap_receipt_binds_isolated_cli_source_evidence(tmp_path, bootstrap_mir):
    _make_harness_surfaces(tmp_path)
    evidence = {
        "MIR_BOOTSTRAP_RUNTIME_ID": "runtime-123",
        "MIR_BOOTSTRAP_SOURCE_URL": "https://github.com/example/mir-yoke.git",
        "MIR_BOOTSTRAP_SOURCE_COMMIT": "a" * 40,
        "MIR_BOOTSTRAP_SOURCE_LOCK_SHA256": "b" * 64,
        "MIR_BOOTSTRAP_CONSTRAINTS_SHA256": "c" * 64,
        "MIR_BOOTSTRAP_RUNTIME_MANIFEST": str(tmp_path / "runtime-manifest.json"),
        "MIR_BOOTSTRAP_RUNTIME_MANIFEST_SHA256": "d" * 64,
    }

    result = _bootstrap_native(bootstrap_mir, tmp_path, 0, env=evidence)

    receipt = json.loads(result.stdout)
    assert receipt["cli"] == {
        "executable": None,
        "sha256": None,
        "externalized": False,
        "runtime_id": "runtime-123",
        "source_url": "https://github.com/example/mir-yoke.git",
        "source_commit": "a" * 40,
        "source_lock_sha256": "b" * 64,
        "constraints_sha256": "c" * 64,
        "runtime_manifest": str(tmp_path / "runtime-manifest.json"),
        "runtime_manifest_sha256": "d" * 64,
    }
    assert receipt["source_control"]["status"] == "local_only"


@pytest.mark.skipif(
    sys.platform == "win32", reason="Native Windows automated bootstrap is unsupported"
)
def test_bootstrap_receipt_ignores_inherited_paths(tmp_path, bootstrap_mir, monkeypatch):
    _make_harness_surfaces(tmp_path)
    with tempfile.TemporaryDirectory(prefix="inherited-bootstrap-cli-") as directory:
        outside = Path(directory) / "mir"
        outside.write_bytes(b"must not be hashed\n")
        monkeypatch.setenv("MIR_BOOTSTRAP_CLI_PATH", str(outside))
        monkeypatch.setenv("MIR_BOOTSTRAP_RUNTIME_MANIFEST", str(outside))
        monkeypatch.setenv("MIR_BOOTSTRAP_RUNTIME_ID", str(outside))

        result = _bootstrap_native(bootstrap_mir, tmp_path, 0)

    cli = json.loads(result.stdout)["cli"]
    assert cli["executable"] is None
    assert cli["runtime_manifest"] is None
    assert cli["runtime_id"] is None


@pytest.mark.skipif(
    sys.platform == "win32", reason="Native Windows automated bootstrap is unsupported"
)
def test_bootstrap_receipt_preserves_the_namespaced_launcher_symlink(tmp_path, bootstrap_mir):
    _make_harness_surfaces(tmp_path)
    runtime_root = tmp_path.parent / f"{tmp_path.name}-runtime"
    inner_cli = runtime_root / "tools/mir-harness/bin/mir"
    outer_cli = runtime_root / "bin/mir"
    inner_cli.parent.mkdir(parents=True)
    outer_cli.parent.mkdir(parents=True)
    inner_cli.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
    inner_cli.chmod(0o755)
    outer_cli.symlink_to(inner_cli)
    evidence = {
        "MIR_BOOTSTRAP_CLI_PATH": str(outer_cli),
        "MIR_BOOTSTRAP_RUNTIME_ID": "runtime-123",
        "MIR_BOOTSTRAP_SOURCE_URL": "https://github.com/example/mir-yoke.git",
        "MIR_BOOTSTRAP_SOURCE_COMMIT": "a" * 40,
        "MIR_BOOTSTRAP_SOURCE_LOCK_SHA256": "b" * 64,
        "MIR_BOOTSTRAP_CONSTRAINTS_SHA256": "c" * 64,
        "MIR_BOOTSTRAP_RUNTIME_MANIFEST": str(runtime_root / "runtime-manifest.json"),
        "MIR_BOOTSTRAP_RUNTIME_MANIFEST_SHA256": "d" * 64,
    }

    result = _bootstrap_native(bootstrap_mir, tmp_path, 0, env=evidence)

    receipt = json.loads(result.stdout)
    assert receipt["cli"]["executable"] == str(outer_cli)
    assert receipt["cli"]["sha256"] == sha256(inner_cli.read_bytes()).hexdigest()


@pytest.mark.skipif(
    sys.platform == "win32", reason="Native Windows automated bootstrap is unsupported"
)
def test_should_convert_exact_provider_profile_when_phase1_is_explicit(
    tmp_path, bootstrap_mir
):
    _make_harness_surfaces(tmp_path)
    provider_plan = "# Mir Yoke maintainer plan\n"
    provider_contract = "# Mir Yoke — Harness Template Contract\n"
    _write(tmp_path / "tasks/plan.md", provider_plan)
    _write(tmp_path / "CLAUDE.md", provider_contract)
    payload_path = tmp_path / "config/adopter-payload.json"
    payload = json.loads(payload_path.read_text(encoding="utf-8"))
    payload["files"] = [
        {
            "path": "tasks/plan.md",
            "sha256": sha256(provider_plan.encode()).hexdigest(),
            "classification": "reference",
            "disposition": "remove",
        },
        {
            "path": "CLAUDE.md",
            "sha256": sha256(provider_contract.encode()).hexdigest(),
            "classification": "starter",
            "disposition": "preserve",
        },
    ]
    payload_path.write_text(json.dumps(payload) + "\n", encoding="utf-8")
    _write(
        tmp_path / ".mir/repo-profile.toml",
        '[repo]\nslug = "mir-yoke"\nrepository_type = "public_harness_template"\n',
    )

    result = _bootstrap_native(bootstrap_mir, tmp_path, 0)
    receipt = json.loads(result.stdout)
    profile = tomllib.loads(
        (tmp_path / ".mir/repo-profile.toml").read_text(encoding="utf-8")
    )

    assert receipt["status"] == "incomplete"
    assert profile["repo"]["slug"] == "sample-project"
    assert profile["repo"]["repository_type"] == "code_app"
    assert profile["repo"]["overlay_archetype"] == "product_adopter"
    assert (tmp_path / "tasks/plan.md").read_text(encoding="utf-8") == (
        "# Plan\n\nNo active work.\n"
    )
    assert "Build and verify a portable sample project harness" in (
        tmp_path / "CLAUDE.md"
    ).read_text(encoding="utf-8")
    assert "Harness Template Contract" not in (tmp_path / "CLAUDE.md").read_text(
        encoding="utf-8"
    )
    assert not (tmp_path / ".mir/cli-runtime-lock.json").exists()


@pytest.mark.skipif(
    sys.platform == "win32", reason="Native Windows automated bootstrap is unsupported"
)
def test_content_workspace_classifies_existing_records_and_proves_search(tmp_path, bootstrap_mir):
    _make_harness_surfaces(tmp_path)
    _write(
        tmp_path / "career-records" / "applications.md",
        "# Applications\n\nAcmePlatform interview preparation and outcome notes.\n",
    )

    result = _run_native_bootstrap(
        bootstrap_mir, tmp_path, 0,
        "--slug", "career-harness",
        "--profile", "content_workspace",
        "--purpose", "Organize career transitions and application evidence.",
        "--stack", "markdown,sqlite",
        "--archive", "applications=career-records",
        "--skip-capability-activation",
        "--allow-incomplete",
        "--json",
    )

    receipt = json.loads(result.stdout)
    manifest = json.loads(
        (tmp_path / "config" / "content-onboarding.json").read_text(encoding="utf-8")
    )
    assert receipt["content_onboarding"]["status"] == "pass"
    assert {item["classification"] for item in manifest["archives"]} == {
        "project-definition",
        "applications",
    }
    assert manifest["scan"]["unclassified"] == []
    assert manifest["archives"][1]["path"] == "career-records"
    assert manifest["archives"][1]["formats"] == ["md"]
    assert all(query["status"] == "pass" for query in receipt["content_onboarding"]["queries"])
    assert "Organize career transitions" in (
        tmp_path / "docs" / "project-purpose.md"
    ).read_text(encoding="utf-8")


@pytest.mark.skipif(
    sys.platform == "win32", reason="Native Windows automated bootstrap is unsupported"
)
def test_content_workspace_blocks_unclassified_existing_records(tmp_path, bootstrap_mir):
    _make_harness_surfaces(tmp_path)
    _write(tmp_path / "legacy-notes" / "history.md", "UniqueHistory evidence.\n")

    result = _run_native_bootstrap(
        bootstrap_mir, tmp_path, 2,
        "--profile", "content_workspace",
        "--purpose", "Organize historical records for reliable retrieval.",
        "--stack", "markdown",
        "--skip-capability-activation",
        "--allow-incomplete",
        "--json",
    )
    report = json.loads(result.stdout)
    assert any("unclassified existing content" in error for error in report["errors"])
    assert not (tmp_path / "config" / "content-onboarding.json").exists()


@pytest.mark.skipif(
    sys.platform == "win32", reason="Native Windows automated bootstrap is unsupported"
)
def test_content_workspace_reports_non_indexable_record_formats(tmp_path, bootstrap_mir):
    _make_harness_surfaces(tmp_path)
    _write(tmp_path / "legacy-documents" / "resume.pdf", "%PDF sample\n")
    base = [
        "--profile",
        "content_workspace",
        "--purpose",
        "Organize historical application records for retrieval.",
        "--stack",
        "markdown",
        "--skip-capability-activation",
        "--allow-incomplete",
        "--json",
    ]

    result = _run_native_bootstrap(bootstrap_mir, tmp_path, 2, *base)
    discovery = json.loads(result.stdout)
    assert any("legacy-documents [pdf]" in error for error in discovery["errors"])

    result = _run_native_bootstrap(
        bootstrap_mir, tmp_path, 2, *base, "--archive", "resumes=legacy-documents",
    )
    conversion = json.loads(result.stdout)
    assert any("non-indexable formats ['pdf']" in error for error in conversion["errors"])
    assert any("UTF-8 text projection" in error for error in conversion["errors"])


@pytest.mark.skipif(
    sys.platform == "win32", reason="Native Windows automated bootstrap is unsupported"
)
def test_content_finalize_blocks_stale_onboarding_manifest(tmp_path, bootstrap_mir):
    _make_harness_surfaces(tmp_path)
    _write(
        tmp_path / "career-records" / "timeline.md",
        "StableCareerTimeline for the initial memory acceptance.\n",
    )
    phase1 = [
        "--slug",
        "career-harness",
        "--profile",
        "content_workspace",
        "--purpose",
        "Organize career transitions and application evidence.",
        "--stack",
        "markdown,sqlite",
        "--archive",
        "career-history=career-records",
        "--skip-capability-activation",
        "--allow-incomplete",
        "--json",
    ]
    _run_native_bootstrap(bootstrap_mir, tmp_path, 0, *phase1)
    _write(
        tmp_path / "career-records" / "new-interview.md",
        "NewInterviewEvidence added after the onboarding receipt.\n",
    )

    result = _run_native_bootstrap(
        bootstrap_mir, tmp_path, 2,
        "--slug", "career-harness",
        "--profile", "content_workspace",
        "--finalize",
        "--skip-capability-activation",
        "--allow-incomplete",
        "--json",
    )
    report = json.loads(result.stdout)
    assert any("content onboarding manifest is stale" in error for error in report["errors"])


@pytest.mark.skipif(
    sys.platform == "win32", reason="Native Windows automated bootstrap is unsupported"
)
def test_external_storage_root_is_verified_and_recorded(tmp_path, bootstrap_mir):
    project = tmp_path / "project"
    storage = tmp_path / "machine-storage"
    project.mkdir()
    _make_harness_surfaces(project)
    runtime_id = "sample-runtime"
    expected = {
        "UV_CACHE_DIR": storage / "uv" / "cache",
        "UV_PYTHON_INSTALL_DIR": storage / "uv" / "python",
        "UV_TOOL_DIR": storage / "mir" / "cli" / runtime_id / "tools",
        "UV_TOOL_BIN_DIR": storage / "mir" / "cli" / runtime_id / "bin",
        "MIR_CAPABILITY_HOME": storage / "mir" / "capabilities",
    }
    for path in expected.values():
        path.mkdir(parents=True, exist_ok=True)

    storage_env = {name: str(path) for name, path in expected.items()}
    storage_env["MIR_BOOTSTRAP_RUNTIME_ID"] = runtime_id
    storage_env["UV_PROJECT_ENVIRONMENT"] = str(project / ".venv")
    result = _bootstrap_native(
        bootstrap_mir, project, 0, "--storage-root", str(storage), env=storage_env,
    )

    receipt = json.loads(result.stdout)
    assert receipt["storage"]["mode"] == "external-first"
    assert receipt["storage"]["root"] == str(storage.resolve())
    assert receipt["storage"]["same_filesystem_as_project"] is True
    assert receipt["storage"]["large_payloads"] == {
        name: str(path.resolve()) for name, path in expected.items()
    }


@pytest.mark.skipif(
    sys.platform == "win32", reason="Native Windows automated bootstrap is unsupported"
)
def test_external_storage_root_requires_wrapper_environment(tmp_path, bootstrap_mir):
    project = tmp_path / "project"
    storage = tmp_path / "machine-storage"
    project.mkdir()
    storage.mkdir()
    _make_harness_surfaces(project)

    with patch.dict(
        os.environ,
        {
            "UV_CACHE_DIR": "",
            "UV_PYTHON_INSTALL_DIR": "",
            "UV_TOOL_DIR": "",
            "UV_TOOL_BIN_DIR": "",
            "MIR_CAPABILITY_HOME": str(tmp_path / "inherited-capabilities"),
            "UV_PROJECT_ENVIRONMENT": "",
        },
    ):
        result = _bootstrap_native(bootstrap_mir, project, 2, "--storage-root", str(storage))

    report = json.loads(result.stdout)
    assert report["status"] == "incomplete"
    assert report["storage"]["mode"] == "external-first"
    assert any("UV_CACHE_DIR" in error for error in report["errors"])
    assert "MIR_CAPABILITY_HOME" not in report["storage"]["large_payloads"]
    assert not (project / ".mir" / "memory.db").exists()


@pytest.mark.skipif(
    sys.platform == "win32", reason="Native Windows automated bootstrap is unsupported"
)
def test_preflight_failure_does_not_create_authored_config_or_db(tmp_path, bootstrap_mir):
    _write(tmp_path / "CLAUDE.md")
    _write(
        tmp_path / "config/capability-sources.json",
        json.dumps(_SOURCE_CONFIG) + "\n",
    )

    result = _bootstrap_native(bootstrap_mir, tmp_path, 1)
    report = json.loads(result.stdout)

    assert report["status"] == "incomplete"
    assert not (tmp_path / "harness_a.toml").exists()
    assert not (tmp_path / ".mir" / "memory.db").exists()
    assert (tmp_path / ".mir" / "bootstrap-receipt.json").is_file()


@pytest.mark.skipif(
    sys.platform == "win32", reason="Native Windows automated bootstrap is unsupported"
)
def test_bootstrap_requires_jq_for_active_hook_payloads(tmp_path, bootstrap_mir, monkeypatch):
    _make_harness_surfaces(tmp_path)
    tool_dir = tmp_path.parent / f"{tmp_path.name}-tools"
    tool_dir.mkdir()
    for name in ("git", "bash"):
        executable = shutil.which(name)
        assert executable is not None
        (tool_dir / name).symlink_to(executable)
    monkeypatch.setenv("PATH", str(tool_dir))

    result = _bootstrap_native(bootstrap_mir, tmp_path, 1)
    report = json.loads(result.stdout)
    assert report["platform"]["hook_runtime"]["jq"] == "missing"
    assert any("requires jq" in error for error in report["errors"])
    assert not (tmp_path / ".mir" / "memory.db").exists()


@pytest.mark.skipif(
    sys.platform == "win32", reason="Native Windows automated bootstrap is unsupported"
)
def test_invalid_existing_config_is_preserved_and_blocks_bootstrap(tmp_path, bootstrap_mir):
    _make_harness_surfaces(tmp_path)
    invalid = "[memory\nenabled = true\n"
    _write(tmp_path / "harness_a.toml", invalid)

    _bootstrap_native(bootstrap_mir, tmp_path, 2)

    assert (tmp_path / "harness_a.toml").read_text(encoding="utf-8") == invalid
    assert not (tmp_path / ".mir" / "memory.db").exists()


@pytest.mark.skipif(
    sys.platform == "win32", reason="Native Windows automated bootstrap is unsupported"
)
def test_existing_projection_text_outside_markers_is_preserved(tmp_path, bootstrap_mir):
    _make_harness_surfaces(tmp_path)
    _write(tmp_path / "docs" / "memory-map.md", "Authored introduction.\n")

    _bootstrap_native(bootstrap_mir, tmp_path, 0)

    rendered = (tmp_path / "docs" / "memory-map.md").read_text(encoding="utf-8")
    assert rendered.startswith("Authored introduction.\n")
    assert "<!-- mir:generated:start -->" in rendered
    assert "<!-- mir:generated:end -->" in rendered


def test_bootstrap_source_has_no_symlink_dependency():
    root = Path(__file__).resolve().parents[1]
    for relative in ("setup.sh", "setup.ps1", "src/mir/cli/bootstrap.py"):
        assert not (root / relative).is_symlink()


def test_public_cli_dispatches_to_the_restored_command_registry() -> None:
    assert "yoke" not in SUBCOMMANDS
    assert {"bootstrap", "capability"} <= set(SUBCOMMANDS)
    root = Path(__file__).resolve().parents[1]
    env = os.environ.copy()
    env["PYTHONPATH"] = os.pathsep.join(
        (str(root / "src"), str(root), env.get("PYTHONPATH", ""))
    )
    for command in ("bootstrap", "capability"):
        completed = subprocess.run(
            [sys.executable, "-m", "mir", command, "--help"],
            check=False,
            capture_output=True,
            text=True,
            env=env,
        )
        assert completed.returncode == 0, completed.stderr
        assert "usage:" in completed.stdout.lower()


@pytest.mark.skipif(
    sys.platform == "win32", reason="Native Windows automated bootstrap is unsupported"
)
def test_capability_install_requires_restart_before_ready(tmp_path, capsys):
    _make_harness_surfaces(tmp_path)
    evidence = {
        "source_commit": "a" * 40,
        "selected_plugins": ["mir-core"],
        "selected_agents": ["main-orchestrator"],
    }

    with patch.object(bootstrap_cli, "_activate_capabilities", return_value=("ready", evidence)):
        assert (
            bootstrap_cli.main(
                [
                    "--project-root",
                    str(tmp_path),
                    "--profile",
                    "code_app",
                    "--purpose",
                    "Build a portable application harness.",
                    "--stack",
                    "python",
                    "--json",
                ]
            )
            == 0
        )
    install_receipt = json.loads(capsys.readouterr().out)
    assert install_receipt["status"] == "restart_required"
    assert install_receipt["capabilities"]["status"] == "restart_required"
    assert install_receipt["slim"]["status"] == "not_run"
    _write_architecture_evidence(tmp_path, "a" * 40)

    with (
        patch.object(bootstrap_cli, "_finalize_capabilities", return_value=("ready", evidence)),
        patch.object(
            bootstrap_cli,
            "apply_adopter_slim",
            return_value={"status": "already_slim", "removed": [], "preserved_modified": []},
        ),
    ):
        assert (
            bootstrap_cli.main(
                [
                    "--project-root",
                    str(tmp_path),
                    "--profile",
                    "code_app",
                    "--finalize",
                    "--architecture-initialized",
                    "--json",
                ]
            )
            == 0
        )
    final_receipt = json.loads(capsys.readouterr().out)
    assert final_receipt["status"] == "ready"
    assert final_receipt["slim"]["status"] == "already_slim"
    assert final_receipt["capabilities"]["selected_plugins"] == ["mir-core"]
    assert final_receipt["architecture_initialization"]["attested"] is True
    assert set(final_receipt["architecture_initialization"]["evidence"]["output_hashes"]) == {
        "spec/STATE.md",
        "spec/index.yaml",
        "spec/graph.yaml",
        "spec/gaps.yaml",
    }


@pytest.mark.skipif(
    sys.platform == "win32", reason="Native Windows automated bootstrap is unsupported"
)
def test_finalize_rolls_back_slim_when_ready_receipt_cannot_publish(tmp_path, capsys):
    _make_harness_surfaces(tmp_path)
    evidence = {
        "source_commit": "a" * 40,
        "selected_plugins": ["mir-core"],
    }
    with patch.object(bootstrap_cli, "_activate_capabilities", return_value=("ready", evidence)):
        assert (
            bootstrap_cli.main(
                [
                    "--project-root",
                    str(tmp_path),
                    "--profile",
                    "code_app",
                    "--purpose",
                    "Build a portable application harness.",
                    "--stack",
                    "python",
                    "--json",
                ]
            )
            == 0
        )
    capsys.readouterr()
    prior_receipt = (tmp_path / ".mir/bootstrap-receipt.json").read_bytes()
    _write_architecture_evidence(tmp_path, "a" * 40)
    slim_report = {
        "status": "applied",
        "transaction_id": "1" * 32,
        "removed": ["src/mir/provider.py"],
        "preserved_modified": [],
    }

    with (
        patch.object(bootstrap_cli, "_finalize_capabilities", return_value=("ready", evidence)),
        patch.object(bootstrap_cli, "apply_adopter_slim", return_value=slim_report),
        patch.object(bootstrap_cli, "rollback_adopter_slim") as rollback,
        patch.object(bootstrap_cli, "commit_adopter_slim") as commit,
        patch.object(
            bootstrap_cli,
            "_atomic_write_json",
            side_effect=OSError("simulated receipt failure"),
        ),
    ):
        assert (
            bootstrap_cli.main(
                [
                    "--project-root",
                    str(tmp_path),
                    "--profile",
                    "code_app",
                    "--finalize",
                    "--architecture-initialized",
                    "--json",
                ]
            )
            == 1
        )

    failed = json.loads(capsys.readouterr().out)
    assert failed["status"] == "incomplete"
    assert "bootstrap receipt publish failed" in failed["errors"][-1]
    assert (tmp_path / ".mir/bootstrap-receipt.json").read_bytes() == prior_receipt
    rollback.assert_called_once_with(tmp_path, slim_report)
    commit.assert_not_called()


@pytest.mark.skipif(
    sys.platform == "win32", reason="Native Windows automated bootstrap is unsupported"
)
def test_content_workspace_completes_phase2_after_restart(tmp_path, capsys):
    _make_harness_surfaces(tmp_path)
    _write(
        tmp_path / "career-records" / "timeline.md",
        "# Career timeline\n\nPortableCareerEvidence for prior roles and outcomes.\n",
    )
    capability = {
        "source_commit": "b" * 40,
        "selected_plugins": ["mir-core", "mir-content"],
    }
    phase1 = [
        "--project-root",
        str(tmp_path),
        "--slug",
        "career-harness",
        "--profile",
        "content_workspace",
        "--purpose",
        "Organize career transitions and application evidence.",
        "--stack",
        "markdown,sqlite",
        "--archive",
        "career-history=career-records",
        "--json",
    ]
    with patch.object(bootstrap_cli, "_activate_capabilities", return_value=("ready", capability)):
        assert bootstrap_cli.main(phase1) == 0
    phase1_receipt = json.loads(capsys.readouterr().out)
    assert phase1_receipt["status"] == "restart_required"

    _write_architecture_evidence(tmp_path, "b" * 40)
    with (
        patch.object(
            bootstrap_cli, "_finalize_capabilities", return_value=("ready", capability)
        ),
        patch.object(
            bootstrap_cli,
            "apply_adopter_slim",
            return_value={"status": "already_slim", "removed": [], "preserved_modified": []},
        ),
    ):
        assert (
            bootstrap_cli.main(
                [
                    "--project-root",
                    str(tmp_path),
                    "--slug",
                    "career-harness",
                    "--profile",
                    "content_workspace",
                    "--finalize",
                    "--architecture-initialized",
                    "--json",
                ]
            )
            == 0
        )
    final_receipt = json.loads(capsys.readouterr().out)
    assert final_receipt["status"] == "ready"
    assert final_receipt["content_onboarding"]["status"] == "pass"
    assert final_receipt["architecture_initialization"]["evidence"]["open_gaps"] == 0
    assert all(
        status == "pass"
        for status in final_receipt["architecture_initialization"]["evidence"][
            "full_review"
        ].values()
    )


@pytest.mark.skipif(
    sys.platform == "win32", reason="Native Windows automated bootstrap is unsupported"
)
def test_finalize_refuses_boolean_attestation_without_architecture_outputs(
    tmp_path, bootstrap_mir,
):
    _make_harness_surfaces(tmp_path)
    provider = tmp_path.parent / f"{tmp_path.name}-provider"
    bridge = Path(__file__).resolve().parents[1] / "src/mir/cli/capability_manager_bridge.py"
    _write(provider / "mir/cli" / bridge.name, bridge.read_text(encoding="utf-8"))
    lock = {"source": {"commit": "a" * 40}, "plugins": {"mir-core": {}}}
    _write(
        provider / "mir/core/capabilities/manager.py",
        "from pathlib import Path\n"
        "class CapabilityManager:\n"
        "    def __init__(self, root, **kwargs): pass\n"
        "    def sync(self, profile, **kwargs):\n"
        "        Path('.mir/stub-sync-called').touch()\n"
        f"        Path('.mir/capability-lock.json').write_text({json.dumps(lock)!r})\n"
        "        return {}\n"
        "    def finalize(self, **kwargs):\n"
        "        Path('.mir/finalize-entered').touch()\n"
        "        return {}\n",
    )
    # Settings that are no text: the installer in the console leaves them to this provider.
    settings = provider / "codex/config.toml"
    settings.parent.mkdir()
    settings.write_bytes(b"\xff")
    env = {"PYTHONPATH": str(provider), "CODEX_HOME": str(settings.parent)}

    phase1 = _run_native_bootstrap(
        bootstrap_mir, tmp_path, 0, "--profile", "code_app",
        "--purpose", "Build a portable application harness.", "--stack", "python", "--json",
        env=env,
    )
    assert (tmp_path / ".mir/stub-sync-called").is_file()
    assert json.loads(phase1.stdout)["status"] == "restart_required"
    result = _run_native_bootstrap(
        bootstrap_mir, tmp_path, 1, "--profile", "code_app", "--finalize",
        "--architecture-initialized", "--json", env=env,
    )
    assert not (tmp_path / ".mir/finalize-entered").exists()
    report = json.loads(result.stdout)
    assert report["status"] == "incomplete"
    assert report["architecture_initialization"]["attested"] is False
    assert "architecture evidence is missing" in report["capabilities"]["reason"]


def test_phase2_rejects_incomplete_spec_coverage_and_open_gaps(tmp_path):
    _write_architecture_evidence(tmp_path, "a" * 40)
    evidence_path = tmp_path / "spec" / "bootstrap-evidence.json"
    evidence = json.loads(evidence_path.read_text(encoding="utf-8"))
    evidence["coverage"]["l4"] = {
        "total": 10,
        "filled": 9,
        "derived": 0,
        "na": 0,
        "tbd": 1,
    }
    evidence["open_gaps"] = 1
    evidence_path.write_text(json.dumps(evidence) + "\n", encoding="utf-8")
    _write(
        tmp_path / "spec" / "gaps.yaml",
        "gaps:\n  - id: GAP-001\n    status: open\n",
    )

    errors, report = bootstrap_cli._validate_architecture_evidence(tmp_path)

    assert any("l4 still contains TBD" in error for error in errors)
    assert any("contains 1 open gap" in error for error in errors)
    assert report["open_gaps"] == 1


@pytest.mark.skipif(
    sys.platform == "win32", reason="Native Windows automated bootstrap is unsupported"
)
def test_failed_rerun_preserves_existing_db_and_projection(tmp_path, bootstrap_mir):
    _make_harness_surfaces(tmp_path)
    _bootstrap_native(bootstrap_mir, tmp_path, 0)
    db_path = tmp_path / ".mir" / "memory.db"
    projection_path = tmp_path / "docs" / "memory-map.md"
    db_hash = sha256(db_path.read_bytes()).hexdigest()
    projection = projection_path.read_text(encoding="utf-8")

    (tmp_path / ".claude" / "settings.json").write_text("not json", encoding="utf-8")
    _bootstrap_native(bootstrap_mir, tmp_path, 1)

    assert sha256(db_path.read_bytes()).hexdigest() == db_hash
    assert projection_path.read_text(encoding="utf-8") == projection


@pytest.mark.skipif(
    sys.platform == "win32", reason="Native Windows automated bootstrap is unsupported"
)
def test_sync_failure_after_preflight_preserves_live_db(tmp_path, capsys):
    _make_harness_surfaces(tmp_path)
    assert _bootstrap(tmp_path) == 0
    capsys.readouterr()
    db_path = tmp_path / ".mir" / "memory.db"
    projection_path = tmp_path / "docs" / "memory-map.md"
    db_hash = sha256(db_path.read_bytes()).hexdigest()
    projection = projection_path.read_text(encoding="utf-8")

    with patch.object(bootstrap_cli.context_cli, "main", return_value=1):
        assert _bootstrap(tmp_path) == 1
    capsys.readouterr()

    assert sha256(db_path.read_bytes()).hexdigest() == db_hash
    assert projection_path.read_text(encoding="utf-8") == projection


def test_generated_memory_config_excludes_the_docs_archive() -> None:
    """The generator is a third emitter of harness_a.toml, and it needs the exclusion too.

    The template at templates/common-harness/harness_a.toml is pinned by
    test_common_harness_template, but `mir bootstrap` writes this text whenever
    harness_a.toml is absent — which is every new project. Without the exclusion
    those projects index their own docs/_archive/ as current material.
    """
    text = bootstrap_cli._memory_config_text("demo", "default", None)
    parsed = tomllib.loads(text)
    archives = {a["slug"]: a for a in parsed["memory"]["external_archives"]}

    # root is "docs", so the pattern is root-relative.
    assert archives["demo-docs"].get("glob_exclude") == ["_archive/**"]


def test_generated_content_workspace_config_excludes_the_docs_archive() -> None:
    """Same requirement, different spelling: this profile roots at "." instead.

    The two spellings are not interchangeable — a root-relative pattern under a
    "." root would not match, and vice versa.
    """
    onboarding: dict[str, object] = {"archives": []}
    text = bootstrap_cli._memory_config_text("demo", "content_workspace", onboarding)
    parsed = tomllib.loads(text)
    archives = {a["slug"]: a for a in parsed["memory"]["external_archives"]}

    assert archives["demo-content"].get("glob_exclude") == ["docs/_archive/**"]


@pytest.mark.skipif(sys.platform == "win32", reason="Native Windows bootstrap unsupported")
@pytest.mark.parametrize("available", [False, True])
def test_bootstrap_receipt_delivers_optional_runtime_verifier(tmp_path, capsys, available):
    from mir.core.capabilities import native

    _make_harness_surfaces(tmp_path)
    external = tmp_path.parent / f"{tmp_path.name}-external-mir"
    external.write_bytes(b"#!/bin/sh\nexit 0\n")
    external.chmod(0o755)
    artifact = tmp_path / "artifact"
    artifact.write_bytes(b"verified runtime artifact")
    digest = sha256(artifact.read_bytes()).hexdigest()
    lock = {
        "plugins": {"mir-lifecycle-hooks": {}},
        "native_artifacts": {},
    }
    if available:
        lock["native_artifacts"]["runtime-verify"] = {
            "plugin": "mir-lifecycle-hooks", "install_path": "bin/runtime-verify",
            "targets": {"aarch64-apple-darwin": {
                "url": artifact.as_uri(), "size": artifact.stat().st_size, "sha256": digest,
            }},
        }
    (tmp_path / ".mir").mkdir(exist_ok=True)
    (tmp_path / ".mir/capability-lock.json").write_text(json.dumps(lock))
    with patch.dict(os.environ, {
        "MIR_BOOTSTRAP_CLI_PATH": str(external),
        "MIR_BOOTSTRAP_RUNTIME_MANIFEST": str(external.parent / "runtime-manifest.json"),
        "MIR_CAPABILITY_NATIVE_ARTIFACTS": "1",
    }), patch.object(native, "host_target", return_value="aarch64-apple-darwin"):
        assert _bootstrap(tmp_path) == 0
    receipt = json.loads(capsys.readouterr().out)
    if available:
        assert receipt["cli"]["runtime_verifier"] == {
            "path": ".mir/bin/runtime-verify", "sha256": digest,
        }
        assert (tmp_path / ".mir/bin/runtime-verify").read_bytes() == artifact.read_bytes()
    else:
        assert "runtime_verifier" not in receipt["cli"]
