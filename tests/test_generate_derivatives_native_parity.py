"""Compare the portable generator with the trees that also bind the native one."""
from __future__ import annotations

import json
import os
import shutil
import stat
import subprocess
import sys
from pathlib import Path

import pytest
from e02a_binary import build_binary, cargo

ROOT = Path(__file__).resolve().parents[1]
CRATE = ROOT / "native/handoff-packet"
FIXTURES = CRATE / "tests/fixtures/derivatives"
GENERATOR = Path("scripts/generate_codex_derivatives.py")
RENDERER = Path("templates/common-harness/scripts/render-hook-configs.py")
WINDOWS_FIXTURES = ("profile-git-bash", "profile-powershell", "profile-pwsh", "profile-cmd")
pytestmark = pytest.mark.skipif(sys.platform == "win32", reason="POSIX modes and symlinks")


@pytest.fixture(autouse=True)
def _umask_of_the_records():
    """The frozen trees hold the modes of umask 022; a terminal of Ubuntu has 002."""
    before = os.umask(0o022)
    yield
    os.umask(before)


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
    if shutil.which("cargo") is None:
        pytest.skip("cargo unavailable")
    for suite in ("generate_derivatives", "generate_derivatives_in_place"):
        cargo("test", "--test", suite, umask=0o022, timeout=2400)
    return build_binary("mir")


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


def copy_project(fixture, project):
    """Copy a fixture's project; return its frozen tree, links put back where it has some."""
    shutil.copytree(fixture / "project", project, symlinks=True)
    (project / "scripts").mkdir(exist_ok=True)
    shutil.copy2(ROOT / GENERATOR, project / GENERATOR)
    # Git records no group rights: a checkout has those of its umask.
    subprocess.run(["chmod", "-R", "go-w", project], check=True)
    if fixture.name != "nested":
        return fixture / "expected"
    expected = project.with_name("expected")
    shutil.copytree(fixture / "expected", expected, symlinks=True)
    links = json.loads((fixture / "links.json").read_text(encoding="ascii"))
    for side, root in (("project", project), ("expected", expected)):
        for path, target in links[side].items():
            (root / path).symlink_to(target)
    library = tree(expected / ".codex/hooks/lib")
    assert sum(stat.S_ISLNK(mode) for mode, _ in library.values()) == 2
    return expected


def note(fixture, label):
    """What the README of a fixture says after a label."""
    lines = (fixture / "README").read_text(encoding="ascii").splitlines()
    return next((line.removeprefix(label) for line in lines if line.startswith(label)), "")


def frozen(fixture, expected):
    """A frozen tree, with what the repository cannot hold put back as the README says."""
    entries = {path: (mode if stat.S_ISLNK(mode) else mode & ~0o022, body)
               for path, (mode, body) in tree(expected).items()}
    if note(fixture, "Frozen UTF-8 scalars: "):
        for path, (mode, body) in entries.items():
            if isinstance(body, bytes):
                body = body.replace(b"@U+00E9@", b"\xc3\xa9")
                entries[path] = (mode, body.replace(b"@U+1F600@", b"\xf0\x9f\x98\x80"))
    for path in note(fixture, "Empty output directories (mode 0755): ").split(", "):
        if path:
            entries.setdefault(path, (stat.S_IFDIR | 0o755, None))
    return entries


def generate(project, output=None, *arguments):
    env = {key: value for key, value in os.environ.items()
           if key != "CODEX_DERIVATION_OUTPUT_ROOT"}
    if output is not None:
        env["CODEX_DERIVATION_OUTPUT_ROOT"] = str(output)
    return subprocess.run(
        [sys.executable, project / GENERATOR, *arguments],
        cwd=project, capture_output=True, timeout=15, umask=0o022, env=env,
    )


def difference(actual, expected):
    return {path: (actual.get(path), expected.get(path))
            for path in actual.keys() | expected.keys()
            if actual.get(path) != expected.get(path)}


def test_live_python_parity(tmp_path):
    """Hold the portable generator to every frozen fixture, a tree or a refusal.

    The native generator is held to the same records by the Rust targets
    ``generate_derivatives`` and ``generate_derivatives_in_place``.
    """
    wrong = {}
    for name in CASES:
        fixture = FIXTURES / name
        case = tmp_path.resolve() / name
        case.mkdir()
        expected = copy_project(fixture, case / "project")
        result = generate(
            case / "project", case / "output", *note(fixture, "Python arguments: ").split()
        )
        status = int(note(fixture, "Python exit status: "))
        if status or result.returncode:
            stdout = fixture / "stdout.txt"
            observed = {"status": result.returncode, "stdout": result.stdout,
                        "stderr": result.stderr.splitlines()[-1:]}
            required = {"status": status,
                        "stdout": stdout.read_bytes() if stdout.is_file() else b"",
                        "stderr": (fixture / "stderr.txt").read_bytes().splitlines()[-1:]
                        if status else []}
        else:
            observed, required = tree(case / "output"), frozen(fixture, expected)
            if name == "float-tie":
                # Its record is older than the two role records, and no other test reads it.
                observed = {path: observed[path] for path in observed.keys() & required.keys()}
        if found := difference(observed, required):
            wrong[name] = found
    assert not wrong


def test_profile_native_parity(tmp_path):
    """Hold the shipped renderer to one frozen tree per Windows shell.

    Only the command of a native hook reads the platform, so one project with native hooks
    walks the shells and one project without them shows that the platform changes nothing.
    The records are older than `commandWindows`, which only the one script hook has.
    """
    tmp_path = tmp_path.resolve()
    project = tmp_path / "project"
    fixture = FIXTURES / "profile-git-bash"
    copy_project(fixture, project)
    (project / RENDERER).parent.mkdir(parents=True)
    shutil.copy2(ROOT / RENDERER, project / RENDERER)
    script_only = tmp_path / "script-only/project"
    script_only.parent.mkdir()
    script_tree = frozen(FIXTURES / "hook-v1", copy_project(FIXTURES / "hook-v1", script_only))
    default = generate(project, tmp_path / "default")
    assert default.returncode == 0, default.stderr
    rows = {
        "posix": (project, ["--platform", "posix"], tree(tmp_path / "default")),
        "script-only": (script_only, ["--platform", "windows", "--shell", "cmd"], script_tree),
    }
    for name in WINDOWS_FIXTURES:
        rows[name] = (
            project, ["--platform", "windows", "--shell", name.removeprefix("profile-")],
            frozen(FIXTURES / name, FIXTURES / name / "expected"),
        )
    wrong = {}
    for name, (source, arguments, required) in rows.items():
        output = tmp_path / f"output-{name}"
        result = generate(source, output, *arguments)
        if name in WINDOWS_FIXTURES and not result.returncode:
            hooks = output / ".codex/hooks.json"
            lines = hooks.read_bytes().splitlines(keepends=True)
            rest = [line for line in lines if b'"commandWindows": ' not in line]
            assert len(rest) == len(lines) - 1, name
            hooks.write_bytes(b"".join(rest))
        found = result.stderr if result.returncode else difference(tree(output), required)
        if found:
            wrong[name] = found
    assert not wrong


def test_shipped_renderer_native_parity(binary, tmp_path):
    """The frozen projects hold an earlier renderer; the shipped one adds `commandWindows`."""
    tmp_path = tmp_path.resolve()
    project = tmp_path / "project"
    copy_project(FIXTURES / "profile-git-bash", project)
    (project / RENDERER).parent.mkdir(parents=True)
    shutil.copy2(ROOT / RENDERER, project / RENDERER)
    for name, arguments in {
        "posix": [], "cmd": ["--platform", "windows", "--shell", "cmd"],
    }.items():
        python_out, native_out = tmp_path / f"python-{name}", tmp_path / f"native-{name}"
        reference = generate(project, python_out, *arguments)
        assert reference.returncode == 0, reference.stderr
        native = subprocess.run(
            [binary, "generate-derivatives", "--project-root", project,
             "--output-root", native_out, *arguments],
            cwd=tmp_path, capture_output=True, timeout=15, umask=0o022,
        )
        assert native.returncode == 0, native.stderr
        assert not difference(tree(native_out), tree(python_out)), name
        assert b'"commandWindows": ' in (native_out / ".codex/hooks.json").read_bytes()
        assert b"commandWindows" not in (native_out / ".claude/settings.json").read_bytes()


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


IN_PLACE_CASES = ("in-place-fresh", "in-place-stale", "nested")


def test_in_place_native_parity(binary, tmp_path):
    """Write into the project itself: frozen trees, then two states only a live run holds."""
    tmp_path = tmp_path.resolve()
    wrong = {}
    for name in IN_PLACE_CASES:
        project = tmp_path / name / "project"
        project.parent.mkdir()
        expected = copy_project(FIXTURES / name, project)
        if name != "nested":
            expected = FIXTURES / name / "expected-in-place"
        kept = tree(project) if name == "nested" else {
            path: entry for path, entry in tree(project).items() if path.startswith("scripts")
        }
        result = generate(project)
        found = result.stderr if result.returncode else difference(
            tree(project), kept | frozen(FIXTURES / name, expected)
        )
        if found:
            wrong[name] = found
    for name, absent in (
        ("stale-library-without-source", ".claude/hooks/lib"),
        ("registrations-without-hook-config", "config/project-hooks.json"),
    ):
        project = tmp_path / name / "python"
        project.parent.mkdir()
        copy_project(FIXTURES / "in-place-stale", project)
        if (project / absent).is_dir():
            shutil.rmtree(project / absent)
        else:
            (project / absent).unlink()
        native_project = project.with_name("native")
        shutil.copytree(project, native_project, symlinks=True)
        result = generate(project)
        native = subprocess.run(
            [binary, "generate-derivatives", "--project-root", native_project],
            cwd=tmp_path, capture_output=True, timeout=15, umask=0o022,
        )
        found = (result.stderr, native.stderr) if result.returncode or native.returncode \
            else difference(tree(project), tree(native_project))
        if found:
            wrong[name] = found
    assert not wrong
