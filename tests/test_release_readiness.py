from __future__ import annotations

import ast
import hashlib
import json
import os
import platform
import re
import shutil
import subprocess
import sys
from pathlib import Path

import pytest

from scripts import ci_preflight
from scripts import verify_release_readiness as readiness

ROOT = Path(__file__).resolve().parents[1]
TARGET = "aarch64-apple-darwin"


@pytest.fixture
def consumer_candidate(tmp_path, monkeypatch):
    if os.name == "nt":
        pytest.skip("consumer contract probes run POSIX hooks on the Mac maintainer host")
    candidate = tmp_path / "candidate"
    assets = candidate / "assets"
    temp = tmp_path / "temp installs"
    assets.mkdir(parents=True)
    temp.mkdir()
    monkeypatch.setattr(readiness.tempfile, "tempdir", str(temp))
    monkeypatch.setattr(platform, "system", lambda: "Darwin")
    monkeypatch.setattr(platform, "machine", lambda: "arm64")
    monkeypatch.delenv("MIR_RELEASE_CONSUMER_CHECK", raising=False)
    monkeypatch.setattr(readiness, "ROOT", candidate)
    monkeypatch.setattr(readiness, "_verify_clean_tree", lambda root: None)
    monkeypatch.setattr(readiness, "CHECKS", ())

    lock_path = Path(".mir/capability-lock.json")
    cli_path = Path("config/cli-native-artifacts.json")
    lock = json.loads((ROOT / lock_path).read_text())
    cli = json.loads((ROOT / cli_path).read_text())
    lock["source"]["commit"] = cli["source_commit"]
    # The hooks file registers the guard supervisor; a synthetic pin stands in until the
    # published lock carries one (the loop below rewrites its digest and size).
    project_pin = lock["native_artifacts"]["project-hooks"]["targets"][TARGET]
    lock["native_artifacts"].setdefault("guard-launcher", {
        "plugin": "mir-lifecycle-hooks",
        "install_path": "bin/guard-launcher",
        "targets": {TARGET: {
            "url": project_pin["url"].replace("project-hooks", "guard-launcher"),
            "sha256": "0" * 64,
            "size": 1,
        }},
    })
    for pin in lock["plugins"].values():
        shutil.copytree(ROOT / pin["path"], candidate / pin["path"])
    pins = [("mir", cli["targets"][TARGET])]
    pins.extend(
        (name, artifact["targets"][TARGET])
        for name, artifact in lock["native_artifacts"].items()
    )
    for name, pin in pins:
        artifact = assets / pin["url"].rsplit("/", 1)[-1]
        probe = "--mir-warmup" if name in {"handoff-packet", "runtime-continuity"} else "--help"
        blob = f'#!/bin/sh\n[ "$1" = "{probe}" ]\n'.encode()
        if probe == "--mir-warmup":
            blob = (
                b'#!/bin/sh\nif [ "$#" -eq 0 ]; then\n'
                b'  grep -q \'"hook_event_name"\'\n'
                b'else\n  [ "$1" = "--mir-warmup" ]\nfi\n'
            )
        if name == "project-hooks":
            blob = (
                b'#!/bin/sh\n'
                b'if [ "$#" -eq 1 ] && [ "$1" = "--mir-warmup" ]; then exit 0; fi\n'
                b'[ "$#" -eq 2 ] && [ "$1" = plugin ] || exit 42\n'
                b'case "$2" in\n'
                b'  compact-resume) event=SessionStart ;;\n'
                b'  pre-compact) event=PreCompact ;;\n'
                b'  post-compact) event=PostCompact ;;\n'
                b'  prompt-submit) event=UserPromptSubmit ;;\n'
                b'  stop-audit|closing-check) event=Stop ;;\n'
                b'  session-end) event=SessionEnd ;;\n'
                b'  stop-failure-audit) event=StopFailure ;;\n'
                b'  post-edit-check|post-edit-memory-sync) event=PostToolUse ;;\n'
                b'  session-start) event=SessionStart ;;\n'
                b'  pre-merge-gate) event=PreToolUse ;;\n'
                b'  *) exit 42 ;;\n'
                b'esac\n'
                b'grep -q \'"hook_event_name": "\'"$event"\'"\' || exit 42\n'
                b'printf "%s\\n" "$2" >> project-events\n'
            )
        if name == "guard-launcher":
            # Answers the warmup alone, then takes the registered event argument and payload.
            blob = (
                b'#!/bin/sh\n'
                b'if [ "$#" -eq 1 ] && [ "$1" = "--mir-warmup" ]; then exit 0; fi\n'
                b'[ "$#" -eq 1 ] && [ "$1" = PreToolUse ] || exit 42\n'
                b'grep -q \'"hook_event_name": "PreToolUse"\' || exit 42\n'
            )
        artifact.write_bytes(blob)
        artifact.chmod(0o700)
        pin.update(sha256=hashlib.sha256(blob).hexdigest(), size=len(blob))
    for path, data in ((lock_path, lock), (cli_path, cli)):
        (candidate / path).parent.mkdir()
        (candidate / path).write_text(json.dumps(data))
    selector = "config/cli-native-pin.jq"
    shutil.copy2(ROOT / selector, candidate / selector)
    return candidate, assets, temp


@pytest.mark.parametrize(
    ("case", "diagnostic"),
    [
        ("old-hook", "consumer-hook:"),
        ("unquoted-hook", "consumer-hook:"),
        ("mode", "consumer-mode:"),
        ("digest", "consumer-digest:"),
        ("missing", "consumer-digest:"),
        ("contract", "consumer-contract:"),
        ("contract-mode", "consumer-contract:"),
        ("probe-exit", "consumer-hook:"),
        ("disabled-hook", "consumer-hook:"),
        ("discarded-event", "consumer-hook:"),
        ("unsupported-project-job", "consumer-hook:"),
        ("mismatched-source", "consumer-digest:"),
    ],
)
def test_consumer_contract_blocks_bad_candidate(
    consumer_candidate, monkeypatch, capsys, case, diagnostic
) -> None:
    candidate, assets, temp = consumer_candidate
    hooks = candidate / "plugins/mir-lifecycle-hooks/hooks/hooks.json"
    binary = assets / f"mir-{TARGET}"
    if case == "old-hook":
        hooks.write_text(hooks.read_text().replace("/bin/runtime-continuity", "/hooks/old-hook"))
    elif case == "unquoted-hook":
        manifest = json.loads(hooks.read_text())
        hook = manifest["hooks"]["SessionStart"][0]["hooks"][0]
        word = '"${CLAUDE_PLUGIN_ROOT}/bin/runtime-continuity"'
        hook["command"] = hook["command"].replace(f"exec {word}", f"exec {word[1:-1]}")
        hooks.write_text(json.dumps(manifest))
    elif case == "disabled-hook":
        hooks.write_text(hooks.read_text().replace("if [", "if false && [", 1))
    elif case == "mismatched-source":
        pin_path = candidate / "config/cli-native-artifacts.json"
        pin = json.loads(pin_path.read_text())
        pin["source_commit"] = "f" * 40
        pin_path.write_text(json.dumps(pin))
    elif case == "mode":
        binary.chmod(0o644)
    elif case == "digest":
        binary.write_bytes(binary.read_bytes().replace(b"--help", b"--halt"))
    elif case == "missing":
        binary.unlink()
    elif case in {"probe-exit", "discarded-event"}:
        if case == "discarded-event":
            manifest = json.loads(hooks.read_text())
            hook = manifest["hooks"]["SessionStart"][0]["hooks"][0]
            hook["command"] = hook["command"].replace(
                'runtime-continuity" );', 'runtime-continuity" </dev/null );',
            )
            hooks.write_text(json.dumps(manifest))
        probe = assets / f"runtime-continuity-{TARGET}"
        exit_code = 42 if case == "probe-exit" else 0
        probe.write_bytes(f"#!/bin/sh\nexit {exit_code}\n".encode())
        lock_path = candidate / ".mir/capability-lock.json"
        lock = json.loads(lock_path.read_text())
        pin = lock["native_artifacts"]["runtime-continuity"]["targets"][TARGET]
        pin.update(sha256=hashlib.sha256(probe.read_bytes()).hexdigest(), size=probe.stat().st_size)
        lock_path.write_text(json.dumps(lock))
    elif case == "unsupported-project-job":
        lock_path = candidate / ".mir/capability-lock.json"
        lock = json.loads(lock_path.read_text())
        pin = lock["native_artifacts"]["project-hooks"]["targets"][TARGET]
        probe = assets / pin["url"].rsplit("/", 1)[-1]
        blob = probe.read_bytes().replace(
            b"session-end) event=SessionEnd ;;", b"session-end) exit 64 ;;",
        )
        probe.write_bytes(blob)
        pin.update(sha256=hashlib.sha256(blob).hexdigest(), size=len(blob))
        lock_path.write_text(json.dumps(lock))
    else:
        runner = assets / "consumer runner"
        runner.write_text("#!/bin/sh\nexit 42\n")
        runner.chmod(0o700 if case == "contract" else 0o600)
        monkeypatch.setenv("MIR_RELEASE_CONSUMER_CHECK", str(runner))

    assert readiness.main(["--current-clean-tree"]) == 1
    output = capsys.readouterr()
    # The mir asset is pinned for two destinations (the CLI and the plugin): its diagnostic repeats.
    lines = output.err.splitlines()
    assert len(lines) == (2 if case in {"mode", "digest", "missing"} else 1)
    assert len(set(lines)) == 1
    assert output.err.startswith(diagnostic)
    if case in {"probe-exit", "contract"}:
        assert "exited 42" in output.err
    if case in {"disabled-hook", "discarded-event"}:
        assert "SessionStart" in output.err
    if case == "unsupported-project-job":
        assert "SessionEnd group 1 hook 1: project-hooks exited 64" in output.err
    if case == "mismatched-source":
        assert "no valid native Mir CLI pin" in output.err
    assert json.loads(output.out)["checks"][0]["name"] == "consumer-contract"
    assert list(temp.iterdir()) == []


@pytest.mark.parametrize(
    ("side_job", "event", "group_index", "hook_index"),
    [
        ("pre-tool-use", "PreToolUse", 0, 1),
        ("session-start", "SessionStart", 0, 1),
        ("pre-merge-gate", "PreToolUse", 1, 0),
        ("closing-check", "Stop", 0, 2),
    ],
)
def test_consumer_contract_blocks_missing_served_side_job(
    consumer_candidate, capsys, side_job, event, group_index, hook_index,
) -> None:
    candidate, _, _ = consumer_candidate
    hooks = candidate / "plugins/mir-lifecycle-hooks/hooks/hooks.json"
    manifest = json.loads(hooks.read_text())
    del manifest["hooks"][event][group_index]["hooks"][hook_index]
    hooks.write_text(json.dumps(manifest))

    assert readiness.main(["--current-clean-tree"]) == 1
    errors = capsys.readouterr().err.splitlines()
    assert len(errors) == 1
    assert errors[0].startswith("consumer-hook:")
    assert side_job in errors[0]


def test_served_side_jobs_match_rust_declaration() -> None:
    source = ROOT / "native/handoff-packet/src/plugin_declaration.rs"
    declaration = re.search(
        r"\bconst SIDE_JOBS:[^=]*=\s*\[(.*?)\];", source.read_text(encoding="utf-8"), re.DOTALL,
    )
    assert declaration is not None
    assert tuple(readiness.SERVED_SIDE_JOBS) == tuple(re.findall(r'"([^"]+)"', declaration[1]))


def test_consumer_contract_passes_candidate_manifests(consumer_candidate, monkeypatch, capsys):
    candidate, assets, temp = consumer_candidate
    runner = assets / "consumer runner"
    runner.write_text(
        '#!/bin/sh\n'
        '[ "$#" -eq 1 ] && [ "$PWD" = "$1" ] && [ -d "$HOME" ] &&\n'
        '[ -z "${MIR_CAPABILITY_HOME+x}" ] &&\n'
        '[ -x "$1/bin/mir" ] &&\n'
        '[ -x "$1/plugins/mir-lifecycle-hooks/bin/handoff-packet" ] &&\n'
        '[ -x "$1/plugins/mir-lifecycle-hooks/bin/guard-launcher" ] &&\n'
        '[ -x "$1/plugins/mir-mcp/bin/mir-mcp" ] &&\n'
        'printf "session-start\\ncompact-resume\\nprompt-submit\\npre-merge-gate\\nstop-audit\\n'
        'closing-check\\npre-compact\\npost-compact\\nsession-end\\nstop-failure-audit\\n'
        'post-edit-check\\npost-edit-memory-sync\\n"'
        ' | cmp - project-events &&\n'
        'touch "$1/consumer-check-ran"\n'
    )
    runner.chmod(0o700)
    monkeypatch.setenv("MIR_CAPABILITY_HOME", str(candidate / "real home"))
    monkeypatch.setenv("MIR_RELEASE_CONSUMER_CHECK", str(runner))

    assert readiness.main(["--current-clean-tree", "--native-artifacts-dir", str(assets)]) == 0
    output = capsys.readouterr()
    assert output.err == ""
    result = json.loads(output.out)
    assert result["ready"]
    assert result["checks"][0]["name"] == "consumer-contract"
    assert list(temp.iterdir()) == []
    assert not (candidate / "bin").exists()
    assert not (candidate / "real home").exists()


def test_tmpdir_preflight_executes_test_despite_inherited_collect_only(tmp_path, monkeypatch):
    monkeypatch.setenv("PYTEST_ADDOPTS", "--collect-only")
    monkeypatch.setenv("TMPDIR", str(tmp_path))
    result = subprocess.run(
        [sys.executable, str(ROOT / "scripts/ci_preflight.py"), "--runtime-only"],
        check=False, capture_output=True, text=True,
    )
    assert result.returncode == 0, result.stdout + result.stderr
    assert "1 passed" in result.stdout
    assert "PASS TMPDIR" in result.stdout


def test_tmpdir_probe_requires_one_passing_test(monkeypatch):
    monkeypatch.setattr(
        ci_preflight.subprocess, "run",
        lambda *args, **kwargs: subprocess.CompletedProcess(args, 0, "1 test collected\n"),
    )
    with pytest.raises(ValueError, match="representative test"):
        ci_preflight.run_temp_probe({})


# @spec FR-007 IR-001
def test_should_include_every_required_gate_when_release_script_is_inspected() -> None:
    script = ROOT / "scripts/verify_release_readiness.py"
    tree = ast.parse(script.read_text(encoding="utf-8"))
    body = script.read_text(encoding="utf-8")

    assert tree is not None
    assert '"clone"' in body
    assert '"--no-hardlinks"' in body
    assert '"--extra"' in body
    assert '"dev"' in body
    assert '["git", "init"' not in body
    for token in (
        "test_project_agent_kit.py",
        "test_project_agent_kit_release_evidence.py",
        "test_minimal_starter.py",
        "test_public_template_identity.py",
        "test_template_asset_classification.py",
        "test_decision_authority.py",
        "test_plugin_skill_packages.py",
        "test_common_skill_contracts.py",
        "test_capability_security.py",
        "test_installed_cli.py",
        "test_policy_resolve_native_parity.py",
        "verify_codex_sync.py",
        "verify_project_agent_kit_evidence.py",
        "test_no_korean_in_user_facing.py",
        "pytest",
        "ruff",
    ):
        assert token in body


def compiled_in(source: Path) -> set[str]:
    """The files that this Rust source takes into the program, but for those of its tests."""
    if "test" in source.stem:
        return set()
    attribute = re.compile(r" *#\[test\]|#\[|//")
    word = re.compile(r"pub|fn|const|static|mod|impl|macro|include|use|struct|enum")
    of_tests = re.compile(r"#\[(test\]|cfg\((test\)|all\(([^()]*, )?test\b))")
    taken = re.compile(r'include(?:_str|_bytes)?!\(\s*(?:concat!\(\s*)?"([^"]+)"')
    items, marked = [""], False  # an item begins in the first column, behind its attributes
    for line in source.read_text(encoding="utf-8").splitlines(keepends=True):
        before = attribute.match(line)
        begins = before or word.match(line)
        if begins and not marked:
            items.append("")
        items[-1] += line
        marked = before or (marked and not begins)
    found = set()
    for item in items:
        if not of_tests.search(item.split("{")[0]):
            found |= set(taken.findall(item))
    return {(source.parent / path).resolve().relative_to(ROOT).as_posix() for path in found}


def test_a_release_compares_every_file_that_the_programs_are_built_from() -> None:
    workflow = (ROOT / ".github/workflows/release.yml").read_text(encoding="utf-8")
    listed = workflow.split('built_from="')[1].split('"')[0].split()
    assert "HEAD -- $built_from" in workflow

    def tracked(*paths: str) -> set[str]:
        command = ["git", "-C", str(ROOT), "ls-files", "--", *paths]
        return set(subprocess.check_output(command, text=True).splitlines())

    # A pattern such as `native/*/src` names no file, and Git compares nothing without a word.
    assert [path for path in listed if not tracked(path)] == []
    compared = tracked(*listed)
    sources = [path for path in tracked("native") if re.match(r"native/[^/]+/src/.*\.rs$", path)]
    needed = set().union(*(compiled_in(ROOT / name) for name in sources))
    assert {"native/handoff-packet/data/present-copies.json", "native/mir-mcp/tools.json"} <= needed
    missing = {path for path in needed if not (path in compared or path in listed)}
    assert missing == set()


def test_tag_workflow_publishes_release_after_repository_validation() -> None:
    workflow = (ROOT / ".github/workflows/release.yml").read_text(encoding="utf-8")

    assert "contents: write" in workflow
    assert "group: release-${{ github.ref }}" in workflow
    assert "cancel-in-progress: false" in workflow
    assert "verify_release_readiness.py --current-clean-tree --repository-only" in workflow
    assert "--require-project-agent-kit-evidence" not in workflow
    assert "git push" not in workflow
    assert workflow.index("verify_release_readiness.py") < workflow.index("gh release create")
    for token in (
        "gh release view",
        "gh release create",
        "--verify-tag",
        "--generate-notes",
        "startsWith(github.ref, 'refs/tags/v')",
    ):
        assert token in workflow
