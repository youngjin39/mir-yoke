"""Native declarations are dormant until explicitly selected by project owners."""

from __future__ import annotations

import importlib.util
import os
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
spec = importlib.util.spec_from_file_location(
    "hook_renderer",
    ROOT / "templates/common-harness/scripts/render-hook-configs.py",
)
renderer = importlib.util.module_from_spec(spec)
exec(compile(spec.loader.get_source(spec.name), str(spec.origin), "exec"), renderer.__dict__)


def definition():
    return {
        "schema_version": 2,
        "events": {
            "PreCompact": [
                {
                    "runtimes": ["claude", "codex"],
                    "hooks": [
                        {
                            "native": {
                                "executable": ".mir/bin/project-hooks",
                                "args": ["pre-compact"],
                            },
                            "timeout": 60,
                            "statusMessage": "Checkpoint",
                        }
                    ],
                }
            ]
        },
    }


def command(runtime="claude"):
    return renderer.render_hooks(definition(), runtime)["hooks"]["PreCompact"][0]["hooks"][0][
        "command"
    ]


def refusal(doc, runtime="claude", **profile):
    try:
        return renderer.render_hooks(doc, runtime, **profile)
    except renderer.HookDefinitionError as error:
        return str(error)


def test_native_rejects_invalid_declarations():
    one_of = "hook must declare exactly one of script or native"
    exact = "native hook must declare the exact project-hooks event argv in v2"
    timeout = "hook timeout must be a positive integer"
    native = definition()["events"]["PreCompact"][0]["hooks"][0]["native"]
    rows = {
        "both": ({"script": ".claude/hooks/pre-compact.sh"}, one_of),
        "raw": ({"command": "arbitrary"}, one_of),
        "unknown": ({"native": native | {"args": ["invocation-log"]}}, exact),
        "extra_arg": ({"native": native | {"args": ["pre-compact", "extra"]}}, exact),
        "path": ({"native": native | {"executable": "../project-hooks"}}, exact),
        "bool": ({"timeout": True}, timeout),
    }
    said = {}
    for name, (change, _) in rows.items():
        doc = definition()
        doc["events"]["PreCompact"][0]["hooks"][0].update(change)
        said[name] = refusal(doc)
    assert said == {name: message for name, (_, message) in rows.items()}
    neither = definition()
    del neither["events"]["PreCompact"][0]["hooks"][0]["native"]
    assert refusal(neither) == one_of
    assert refusal(definition() | {"schema_version": 1}) == exact


def run_command(runtime, folder, root):
    return subprocess.run(
        ["sh", "-c", command(runtime)],
        cwd=folder,
        env={**os.environ, "CLAUDE_PROJECT_DIR": str(root)},
        input="event-data",
        text=True,
        capture_output=True,
    )


def test_native_exact_argv_root_stdin_and_exit(tmp_path):
    project = tmp_path / "space ' quote \u00e9 $root"
    binary = project / ".mir/bin/project-hooks"
    binary.parent.mkdir(parents=True)
    subprocess.run(["git", "init", "-q", str(project)], check=True)
    nested = project / "nested"
    nested.mkdir()
    # The runtime changes only how the root is found, so the exit codes are walked once.
    for runtime, exit_code, expected in (
        ("claude", 0, 0), ("claude", 2, 2), ("claude", 64, 0), ("claude", 126, 0),
        ("claude", 127, 0), ("codex", 2, 2),
    ):
        binary.write_text(
            "#!/bin/sh\n"
            'if [ "$1" = --mir-warmup ]; then cat > warmup-input; exit 0; fi\n'
            'printf "%s\\n" "$CLAUDE_PROJECT_DIR" "$#" "$1"\n'
            f"cat; exit {exit_code}\n"
        )
        binary.chmod(0o755)
        # Codex finds the root through Git, so the variable points elsewhere.
        result = run_command(runtime, nested, project if runtime == "claude" else tmp_path)
        row = f"{runtime} {exit_code}"
        assert (result.returncode, result.stdout) == (
            expected, f"{project}\n1\npre-compact\nevent-data"), row
        assert (nested / "warmup-input").read_bytes() == b"", row
        assert ("unavailable" in result.stderr) == (exit_code != expected), row
        (nested / "warmup-input").unlink()


def test_native_unavailable_fails_open(tmp_path):
    for kind in ("missing", "nonexecutable", "symlink", "parent_symlink", "warmup"):
        project = tmp_path / kind
        binary = project / ".mir/bin/project-hooks"
        binary.parent.mkdir(parents=True)
        if kind != "missing":
            binary.write_text("#!/bin/sh\nexit 9\n")
            binary.chmod(0o644 if kind == "nonexecutable" else 0o755)
        if kind == "symlink":
            binary.rename(binary.with_name("other"))
            binary.symlink_to("other")
        if kind == "parent_symlink":
            binary.parent.rename(binary.parent.with_name("other"))
            binary.parent.symlink_to("other", target_is_directory=True)
        result = run_command("claude", project, project)
        assert (result.returncode, result.stdout) == (0, ""), kind
        assert "unavailable" in result.stderr, kind


def test_native_no_root_fails_open(tmp_path):
    for runtime in ("claude", "codex"):
        result = run_command(runtime, tmp_path, "")
        assert (result.returncode, result.stdout) == (0, ""), runtime
        assert "unavailable" in result.stderr, runtime


def test_native_rejects_malformed_platform_profile():
    message = "select an explicit supported platform/shell profile"
    rows = [("windows", None), ("windows", "bash"), ("posix", "cmd"), ("darwin", None)]
    assert [refusal(definition(), "codex", platform=platform, shell=shell)
            for platform, shell in rows] == [message] * len(rows)


def test_generator_forwards_render_target(tmp_path, monkeypatch):
    import runpy

    generator = runpy.run_path(str(ROOT / "scripts/generate_codex_derivatives.py"))
    monkeypatch.chdir(tmp_path)
    target = tmp_path / "templates/common-harness/scripts/render-hook-configs.py"
    target.parent.mkdir(parents=True)
    target.write_bytes(
        (ROOT / "templates/common-harness/scripts/render-hook-configs.py").read_bytes()
    )
    source = tmp_path / "config/project-hooks.json"
    source.parent.mkdir()
    import json

    source.write_text(json.dumps(definition()))
    assert generator["write_hooks"](tmp_path / "out", platform="windows", shell="cmd")
    hooks = json.loads((tmp_path / "out/.codex/hooks.json").read_text())
    assert hooks["hooks"]["PreCompact"][0]["hooks"][0]["command"].startswith("cmd /d")


def test_native_event_argv_and_runtime_fields():
    for event, arg, matcher in (
        ("PreCompact", "pre-compact", None),
        ("PostCompact", "post-compact", None),
        ("SessionStart", "compact-resume", "^compact$"),
        ("SessionEnd", "session-end", None),
    ):
        doc = definition()
        group = doc["events"].pop("PreCompact")[0]
        doc["events"][event] = [group]
        group["hooks"][0]["native"]["args"] = [arg]
        group["hooks"][0]["timeout_overrides"] = {"codex": 3}
        if matcher:
            group["matcher"] = matcher
        for runtime, timeout in [("claude", 60), ("codex", 3)]:
            rendered = renderer.render_hooks(doc, runtime)["hooks"][event][0]
            assert rendered.get("matcher") == matcher, event
            hook = rendered["hooks"][0]
            assert (hook["timeout"], hook["statusMessage"]) == (timeout, "Checkpoint"), event
            assert f'"$native" {arg};' in hook["command"], event
        if matcher:
            group["matcher"] = ".*"
            assert "exact project-hooks event argv" in refusal(doc)
