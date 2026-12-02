"""Compare the native output tree with the unchanged portable generator."""
from __future__ import annotations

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
    subprocess.run(
        ["perl", "-e", "alarm 2400; exec @ARGV", cargo,
         "test", "--offline", "--locked", "--test", "generate_derivatives"],
        cwd=CRATE, check=True, umask=0o022,
        env={**os.environ, "CARGO_TARGET_DIR": str(target), "CARGO_NET_OFFLINE": "true",
             "CARGO_BUILD_JOBS": "3", "MIR_HANDOFF_CARGO_OFFLINE": "1"},
    )
    return target / "debug/mir"


def test_fixture_inventory():
    assert {path.name for path in FIXTURES.iterdir()} == set(CASES)


@pytest.mark.parametrize("fixture", CASES)
def test_live_python_parity(binary, tmp_path, fixture):
    fixture = FIXTURES / fixture
    tmp_path = tmp_path.resolve()
    project = tmp_path / "project"
    shutil.copytree(fixture / "project", project, symlinks=True)
    (project / "scripts").mkdir(exist_ok=True)
    shutil.copy2(ROOT / GENERATOR, project / GENERATOR)
    readme = (fixture / "README").read_text()
    extra = next((line.removeprefix("Python arguments: ").split() for line in readme.splitlines()
                  if line.startswith("Python arguments: ")), [])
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
        assert native.stderr == (fixture / "native-stderr.txt").read_bytes()
        assert not native_out.exists()
        return
    assert not native.stderr
    assert tree(native_out) == tree(python_out)


def test_portable_generator_removes_obsolete_mirrors(tmp_path):
    tmp_path = tmp_path.resolve()
    project = tmp_path / "project"
    shutil.copytree(FIXTURES / "obsolete-mirrors/project", project)
    (project / "scripts").mkdir()
    shutil.copy2(ROOT / GENERATOR, project / GENERATOR)
    output = tmp_path / "seeded"
    mirrors = (".agents/skills", ".codex-sync/staging/.agents/skills")
    for mirror in mirrors:
        shutil.copytree(project / mirror, output / mirror)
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
