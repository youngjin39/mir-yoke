"""Compare the native output tree with the unchanged portable generator."""
from __future__ import annotations

import json
import os
import shutil
import stat
import subprocess
import sys
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[1]
CRATE = ROOT / "native/handoff-packet"
FIXTURES = CRATE / "tests/fixtures/derivatives"
GENERATOR = Path("scripts/generate_codex_derivatives.py")
RENDERER = Path("templates/common-harness/scripts/render-hook-configs.py")
WINDOWS_FIXTURES = ("profile-git-bash", "profile-powershell", "profile-pwsh", "profile-cmd")
HOOK_CASES = (
    "adopter",
    "bad-hook-definition",
    "bad-hook-group",
    "bad-hook-json",
    "bad-hook-registration",
    "hook-v1",
    "in-place-stale",
    "renderer-failure",
    "scalar-values",
    "profile-git-bash",
)
USAGE = (
    b"usage: mir generate-derivatives --project-root <dir> [--check | --output-root <dir>] "
    b"[--composition] [--platform posix|windows] [--shell git-bash|powershell|pwsh|cmd] "
    b"(--check preserves content, modes, modification times and names; access times may advance)\n"
)
pytestmark = pytest.mark.skipif(sys.platform == "win32", reason="POSIX modes and symlinks")


CASES = (
    "adopter",
    "bad-catalog-item",
    "bad-hook-definition",
    "bad-hook-group",
    "bad-hook-json",
    "bad-hook-registration",
    "bad-mcp-json",
    "catalog-fallback",
    "contract-directory",
    "file-traversal",
    "float-tie",
    "hook-v1",
    "invalid-mcp-args",
    "invalid-name",
    "invalid-platform-shell",
    "invalid-tools",
    "missing-agent",
    "missing-mcp-command",
    "missing-mcp-servers",
    "missing-root",
    "nested",
    "obsolete-mirrors",
    "quoted-name-lf",
    "quoted-tools-lf",
    "renderer-failure",
    "root",
    "scalar-values",
    "surrogate-catalog",
)

def tree(root):
    entries = {}
    for path in [root, *root.rglob("*")]:
        mode = path.lstat().st_mode
        if stat.S_ISLNK(mode):
            body = os.readlink(path)
        elif stat.S_ISREG(mode):
            body = path.read_bytes()
        else:
            body = None
        entries[path.relative_to(root).as_posix()] = (mode, body)
    return entries


@pytest.fixture(scope="module")
def binary():
    cargo = shutil.which("cargo")
    if cargo is None:
        pytest.skip("cargo unavailable")
    target = CRATE / Path(os.environ.get("CARGO_TARGET_DIR", "target"))
    for suite in ("generate_derivatives", "generate_derivatives_in_place"):
        subprocess.run(
            ["perl", "-e", "alarm 2400; exec @ARGV", cargo,
             "test", "--offline", "--locked", "--test", suite],
            cwd=CRATE, check=True, umask=0o022,
            env={**os.environ, "CARGO_TARGET_DIR": str(target), "CARGO_NET_OFFLINE": "true",
                 "CARGO_BUILD_JOBS": "3", "MIR_HANDOFF_CARGO_OFFLINE": "1"},
        )
    return target / "debug/mir"


def test_fixture_inventory():
    expected = set(CASES) | set(IN_PLACE_CASES) | set(WINDOWS_FIXTURES)
    assert {path.name for path in FIXTURES.iterdir()} == expected


def test_supplier_sections_composition_matches_independent_python(binary, tmp_path):
    """The supplier record changes selection authority without changing output bytes."""
    project = tmp_path.resolve() / "supplier"
    project.mkdir()
    for relative in ("CLAUDE.md", "starter/CLAUDE.md", "config/project-hooks.json",
                     "config/mir-derivatives.json", ".claude/settings.json",
                     ".codex/config.toml", ".mir/repo-profile.toml", str(GENERATOR),
                     str(RENDERER)):
        target = project / relative
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(ROOT / relative, target)
    shutil.copytree(ROOT / ".claude/agents", project / ".claude/agents")
    legacy_output = project.parent / "legacy-output"
    native_output = project.parent / "native-output"
    legacy = subprocess.run(
        [sys.executable, project / GENERATOR], capture_output=True,
        env={**os.environ, "CODEX_DERIVATION_OUTPUT_ROOT": str(legacy_output)},
        umask=0o022,
    )
    native = subprocess.run(
        [binary, "generate-derivatives", "--project-root", project,
         "--composition", "--output-root", native_output],
        capture_output=True, umask=0o022,
    )
    assert legacy.returncode == 0, legacy.stderr
    assert native.returncode == 0, native.stderr
    legacy_tree = tree(legacy_output)
    # Composition deliberately omits the empty hook-library directory. No file differs.
    assert legacy_tree.pop(".codex/hooks") == (stat.S_IFDIR | 0o755, None)
    assert ".codex/hooks" not in tree(native_output)
    # The role-free supplier also leaves only an empty portable agent directory.
    assert legacy_tree.pop(".codex/agents") == (stat.S_IFDIR | 0o755, None)
    assert ".codex/agents" not in tree(native_output)
    assert tree(native_output) == legacy_tree


@pytest.mark.parametrize("fixture", CASES)
def test_live_python_parity(binary, tmp_path, fixture):
    assert_output_parity(binary, tmp_path, FIXTURES / fixture)


@pytest.mark.parametrize("fixture", HOOK_CASES)
@pytest.mark.parametrize("profile", ["posix", *WINDOWS_FIXTURES])
def test_profile_native_parity(binary, tmp_path, fixture, profile):
    extra = ["--platform", "posix"] if profile == "posix" else [
        "--platform", "windows", "--shell", profile.removeprefix("profile-"),
    ]
    assert_output_parity(binary, tmp_path, FIXTURES / fixture, extra)


def copy_project(fixture, project):
    shutil.copytree(fixture / "project", project, symlinks=True)
    if fixture.name != "nested":
        return None
    expected = project.with_name("expected")
    shutil.copytree(fixture / "expected", expected, symlinks=True)
    links = json.loads((fixture / "links.json").read_text(encoding="ascii"))
    for side, root in (("project", project), ("expected", expected)):
        for path, target in links[side].items():
            (root / path).symlink_to(target)
    library = tree(expected / ".codex/hooks/lib")
    assert sum(stat.S_ISLNK(mode) for mode, _ in library.values()) == 2
    return library


def assert_output_parity(binary, tmp_path, fixture, extra=None):
    tmp_path = tmp_path.resolve()
    project = tmp_path / "project"
    expected_library = copy_project(fixture, project)
    (project / "scripts").mkdir(exist_ok=True)
    shutil.copy2(ROOT / GENERATOR, project / GENERATOR)
    if fixture.name == "profile-git-bash":
        (project / RENDERER).parent.mkdir(parents=True)
        shutil.copy2(ROOT / RENDERER, project / RENDERER)
    readme = (fixture / "README").read_text()
    if extra is None:
        extra = next(
            (line.removeprefix("Python arguments: ").split() for line in readme.splitlines()
             if line.startswith("Python arguments: ")),
            [],
        )
    native_out = tmp_path / "native"
    python_out = tmp_path / "python"
    reference = subprocess.run(
        [sys.executable, project / GENERATOR, *extra],
        cwd=project, capture_output=True, timeout=15, umask=0o022,
        env={**os.environ, "CODEX_DERIVATION_OUTPUT_ROOT": str(python_out)},
    )
    native = subprocess.run(
        [binary, "generate-derivatives", "--project-root", project,
         "--output-root", native_out, *extra],
        cwd=tmp_path, capture_output=True, timeout=15, umask=0o022,
    )
    status = int(next(line.split()[-1] for line in readme.splitlines()
                      if line.startswith("Python exit status:")))
    assert reference.returncode == status, reference.stderr
    if status:
        stderr = (fixture / "stderr.txt").read_bytes()
        assert reference.stderr.splitlines()[-1:] == stderr.splitlines()[-1:]
        stdout = fixture / "stdout.txt"
        assert reference.stdout == (stdout.read_bytes() if stdout.is_file() else b"")

    native_status = next(
        (int(line.split()[-1]) for line in readme.splitlines()
         if line.startswith("Native exit status:")),
        status,
    )
    assert native.returncode == native_status, native.stderr
    assert not native.stdout
    if native_status:
        diagnostic = (fixture / "native-stderr.txt").read_bytes()
        expected = USAGE if diagnostic.startswith(b"usage: ") else diagnostic
        assert native.stderr == expected
        assert not native_out.exists()
        return
    assert not native.stderr
    assert tree(native_out) == tree(python_out)
    if expected_library is not None:
        assert tree(native_out / ".codex/hooks/lib") == expected_library


def test_portable_generator_removes_obsolete_mirrors(tmp_path):
    tmp_path = tmp_path.resolve()
    project = tmp_path / "project"
    shutil.copytree(FIXTURES / "obsolete-mirrors/project", project)
    (project / "scripts").mkdir()
    shutil.copy2(ROOT / GENERATOR, project / GENERATOR)
    # Q2: "External output is fresh-only." Cleanup remains an in-place operation.
    output = project
    mirrors = (".agents/skills", ".codex-sync/staging/.agents/skills")
    reference = subprocess.run(
        [sys.executable, project / GENERATOR],
        cwd=project, capture_output=True, timeout=15,
        env={**os.environ, "CODEX_DERIVATION_OUTPUT_ROOT": str(output)},
    )
    assert reference.returncode == 0, reference.stderr
    for mirror in mirrors:
        assert not (output / mirror).exists(), mirror


@pytest.mark.parametrize("number", ["1.25", "4e0", "-0.0"])
def test_hook_timeout_override_rejects_noninteger_numbers(binary, tmp_path, number):
    tmp_path = tmp_path.resolve()
    project = tmp_path / "project"
    shutil.copytree(FIXTURES / "scalar-values/project", project)
    (project / GENERATOR).parent.mkdir()
    shutil.copy2(ROOT / GENERATOR, project / GENERATOR)
    definition = project / "config/project-hooks.json"
    original = definition.read_text()
    assert original.count('"codex": 4') == 1
    definition.write_text(original.replace('"codex": 4', f'"codex": {number}'))
    python_out = tmp_path / "python"
    native_out = tmp_path / "native"
    reference = subprocess.run(
        [sys.executable, project / GENERATOR],
        cwd=project, capture_output=True, timeout=15,
        env={**os.environ, "CODEX_DERIVATION_OUTPUT_ROOT": str(python_out)},
    )
    native = subprocess.run(
        [binary, "generate-derivatives", "--project-root", project, "--output-root", native_out],
        cwd=tmp_path, capture_output=True, timeout=15,
    )
    diagnostic = b"hook config render failed: hook timeout override must be a positive integer\n"
    assert reference.returncode == native.returncode == 1
    assert reference.stdout == diagnostic
    assert not reference.stderr
    assert native.stderr == b"ERROR: config/project-hooks.json: " + diagnostic
    assert not native.stdout
    assert not native_out.exists()


IN_PLACE_CASES = (
    "adopter",
    "catalog-fallback",
    "contract-directory",
    "hook-v1",
    "nested",
    "obsolete-mirrors",
    "root",
    "scalar-values",
    "in-place-fresh",
    "in-place-stale",
)


@pytest.mark.parametrize(
    ("fixture", "scenario"),
    [(name, "ordinary") for name in IN_PLACE_CASES]
    + [
        pytest.param("in-place-stale", "no library", id="stale-library-without-source"),
        pytest.param("in-place-stale", "no hooks", id="registrations-without-hook-config"),
        pytest.param("in-place-stale", "alias", id="catalog-source-aliases-output"),
    ],
)
def test_in_place_native_parity(binary, tmp_path, fixture, scenario):
    tmp_path = tmp_path.resolve()
    python_project = tmp_path / "python"
    native_project = tmp_path / "native"
    expected_library = copy_project(FIXTURES / fixture, python_project)
    (python_project / GENERATOR).parent.mkdir(exist_ok=True)
    shutil.copy2(ROOT / GENERATOR, python_project / GENERATOR)
    if scenario == "no library":
        shutil.rmtree(python_project / ".claude/hooks/lib")
    if scenario == "no hooks":
        (python_project / "config/project-hooks.json").unlink()
    if scenario == "alias":
        (python_project / ".mir").mkdir()
        (python_project / ".mir/repo-profile.toml").write_text(
            'overlay_archetype = "product_adopter"\n'
        )
        (python_project / "config/repo-agent-management.json").write_text(
            '{"catalog":{"agents":{"a":{"source_path":"AGENTS.md"}}}}'
        )
        (python_project / "AGENTS.md").write_text("---\nname: example\n---\nStale body\n")
    shutil.copytree(python_project, native_project, symlinks=True)
    before = tree(native_project)
    env = {key: value for key, value in os.environ.items()
           if key != "CODEX_DERIVATION_OUTPUT_ROOT"}
    reference = subprocess.run(
        [sys.executable, python_project / GENERATOR],
        cwd=python_project, capture_output=True, timeout=15, umask=0o022, env=env,
    )
    native = subprocess.run(
        [binary, "generate-derivatives", "--project-root", native_project],
        cwd=tmp_path, capture_output=True, timeout=15, umask=0o022,
    )
    assert reference.returncode == 0, reference.stderr
    if scenario == "alias":
        assert native.returncode == 3, native.stderr
        # Q3 requires naming the retained unproved orphan even on a refusal.
        assert native.stderr == (
            b"kept .codex/agents/obsolete.toml\n"
            b"ERROR: AGENTS.md: input AGENTS.md aliases owned destination\n"
        )
        assert tree(native_project) == before
    else:
        assert native.returncode == 0, native.stderr
        assert tree(native_project) == tree(python_project)
        if expected_library is not None:
            assert tree(native_project / ".codex/hooks/lib") == expected_library
