"""Behavioral coverage for portable derivative boundaries."""

import json
import re
import shutil
import tomllib
from pathlib import Path

import pytest
from support_derivatives import mirror, put, role, success
from support_derivatives import rules_project as rules_project

ROOT = Path(__file__).resolve().parents[1]


def test_unsupported_frontmatter_is_dropped(rules_project):
    root, run, _ = rules_project
    role(root, metadata=(
        'unknown: hidden\nx-private: hidden\nbackend: bad\\q\n'
        'model: bad\\q\nmodel_reasoning_effort: bad\\q\n'
        'claude_model: bad\\q\ncodex_model: bad\\q\n'
        'codex_model_reasoning_effort: bad\\q\n'))
    success(run())
    data = mirror(root)
    assert set(data) == {"name", "description", "developer_instructions"}
    assert "hidden" not in json.dumps(data)


def test_non_role_markdown_has_no_mirror_or_manifest_entry(rules_project):
    root, run, _ = rules_project
    put(root, ".claude/agents/README.md", "# Role sources\nThis file describes roles.\n")
    success(run())
    assert not list((root / ".codex/agents").glob("*.toml"))
    manifest = json.loads((root / ".codex-sync/manifest.json").read_text())
    assert all("README.md" not in m["source"] for m in manifest["mappings"])


def test_read_only_sandbox_uses_exact_denied_tools(rules_project):
    root, run, _ = rules_project
    for name, tools in [("unusual", "Edit, Bash, Write"), ("reviewer", ""),
                        ("similar", "Writer, NotebookEdit")]:
        role(root, name, f"disallowedTools: {tools}\n" if tools else "")
    success(run())
    assert mirror(root, "unusual")["sandbox_mode"] == "read-only"
    for name in ("reviewer", "similar"):
        assert "sandbox_mode" not in mirror(root, name)


def test_a_backslash_of_a_role_text_is_kept(rules_project):
    root, run, _ = rules_project
    body = ('Keep C:\\new\\path and \\d+ and \\\\ and """.\n'
            'This line ends in one \\\n  and goes on.\n')
    role(root, body=body)
    success(run())
    assert mirror(root)["developer_instructions"].endswith("\n\n" + body)


def test_backend_metadata_corpus_remains_valid_toml(rules_project):
    root, run, _ = rules_project
    fields = ("backend", "model", "effort", "model_reasoning_effort", "claude_model",
              "codex_model", "codex_model_reasoning_effort")
    for index, field in enumerate(fields):
        role(root, f"sample-{index}", f"{field}: bad\\q\n")
    success(run())
    for index in range(len(fields)):
        assert mirror(root, f"sample-{index}")["name"] == f"sample-{index}"


def test_sources_without_memory_map_do_not_emit_manual_read(rules_project):
    root, run, _ = rules_project
    role(root)
    assert all("memory" not in p.read_text().lower()
               for p in [root / "CLAUDE.md", root / ".claude/agents/sample.md"])
    success(run())
    for path in [root / "AGENTS.md", *root.glob(".codex/**/*"),
                 *root.glob(".codex-sync/**/*")]:
        if path.is_file():
            assert re.search(r"memory[-_ ]map", path.read_text().lower()) is None


@pytest.mark.parametrize("args", [["", 'a"b', "c\\d", "line\nend", "\x7f"],
                                  {'a"b': 1, "c\\d": 2}, 'a"\\'])
def test_mcp_basic_strings_round_trip(rules_project, args):
    root, run, _ = rules_project
    name = 'server"\\\n\x7f'
    command = {"nested": ['a"b', "c\\d", "line\nend"]}
    put(root, ".mcp.json", json.dumps({"mcpServers": {name: {"command": command, "args": args}}}))
    success(run())
    data = tomllib.loads((root / ".codex/config.toml").read_text())["mcp_servers"][name]
    assert data == {"command": str(command), "args": list(args)}


@pytest.mark.parametrize(
    "value", ["", "plain", "with space", "alpha-beta_23", "caf\u00e9", "\U0001f600"]
)
def test_mcp_safe_values_keep_bytes(rules_project, value):
    root, run, _ = rules_project
    put(root, ".mcp.json", json.dumps({"mcpServers": {value: {"command": value, "args": [value]}}}))
    success(run())
    assert (f'\n[mcp_servers."{value}"]\ncommand = "{value}"\nargs = ["{value}"]\n'
            in (root / ".codex/config.toml").read_text())


def test_mcp_environment_is_written_as_it_stands(rules_project):
    root, run, _ = rules_project
    env = {"PLAIN": "one", "HOME": "${HOME}/.sample", "EMPTY": "",
           'a"b\\': 'quote " slash \\ line\nend \x7f caf\u00e9'}
    put(root, ".mcp.json", json.dumps({"mcpServers": {
        "first": {"command": "one", "env": env},
        "second": {"command": "two", "env": {}},
        "third": {"command": "three", "env": None},
    }}))
    success(run())
    servers = tomllib.loads((root / ".codex/config.toml").read_text())["mcp_servers"]
    assert servers["first"]["env"] == env
    assert "env" not in servers["second"]
    assert "env" not in servers["third"]


@pytest.mark.parametrize("env,expected", [
    ("hidden", "env must be an object"),
    (["hidden"], "env must be an object"),
    (False, "env must be an object"),
    ({"K": 8421}, 'env "K" must be a string'),
    ({"K": None}, 'env "K" must be a string'),
    ({"K": ["hidden"]}, 'env "K" must be a string'),
    ({"K": "hidden\ud800"}, 'env "K" must be valid Unicode'),
    ({"K\ud800": "hidden"}, "an env name must be valid Unicode"),
])
def test_mcp_environment_that_cannot_be_written_is_refused(rules_project, env, expected):
    root, run, _ = rules_project
    put(root, ".mcp.json", json.dumps({"mcpServers": {"demo": {"command": "demo", "env": env}}}))
    result = run()
    assert result.returncode == 1
    assert result.stderr == f'ERROR: .mcp.json: server "demo": {expected}\n'
    assert not (root / ".codex/config.toml").exists()


def snapshot(root):
    return {p.relative_to(root): (p.lstat().st_mode, p.lstat().st_mtime_ns,
                                 p.read_bytes() if p.is_file() else None)
            for p in [root, *root.rglob("*")]}


@pytest.mark.parametrize("exists", [False, True])
def test_check_refuses_external_without_writes(rules_project, exists):
    root, run, _ = rules_project
    output = root.parent / "output"
    if exists:
        put(output, "keep", "unchanged")
    before = snapshot(root.parent)
    result = run("--check", output=output)
    assert result.returncode == 2, result.stdout + result.stderr
    assert "usage:" in result.stderr
    assert snapshot(root.parent) == before


@pytest.mark.parametrize("case", ["equal", "drift", "refused"])
def test_check_in_place_preserves_tree(rules_project, case):
    root, run, _ = rules_project
    success(run())
    if case == "drift":
        put(root, "AGENTS.md", "drift\n")
    elif case == "refused":
        put(root, ".claude/agents/sample.md", "---\nname: sample\ndescription: [bad]\n---\nBody\n")
    before = snapshot(root)
    result = run("--check")
    expected = 0 if case == "equal" else 2 if case == "refused" else 1
    assert result.returncode == expected, result.stdout + result.stderr
    if case == "drift":
        assert "changed AGENTS.md" in result.stdout
    if case == "refused":
        assert "ERROR:" in result.stderr
    assert snapshot(root) == before


def test_check_without_role_records_reports_only_real_drift(rules_project):
    """The same rule as the native check: absent records alone are not drift."""
    root, run, _ = rules_project
    role(root)
    success(run())
    records = [root / ".codex-sync/agent-receipts.json", root / ".codex-sync/role-ownership.json"]
    lines = [f"missing {path.relative_to(root).as_posix()}\n" for path in records]

    def check(status, stdout, stderr=""):
        before = snapshot(root)
        result = run("--check")
        assert (result.returncode, result.stdout, result.stderr) == (status, stdout, stderr)
        assert snapshot(root) == before

    for path, line in zip(records, lines, strict=True):
        saved = path.read_bytes()
        path.unlink()
        check(1, line)
        # Two changes, but only one of them is a record.
        rendered = (root / "AGENTS.md").read_text(encoding="utf-8")
        put(root, "AGENTS.md", "drift\n")
        check(1, line + "changed AGENTS.md\n")
        put(root, "AGENTS.md", rendered)
        path.write_bytes(saved)
    # Both records exist, and both are stale.
    saved = [path.read_bytes() for path in records]
    for path in records:
        path.write_bytes(path.read_bytes() + b"\n")
    check(1, "".join(lines).replace("missing", "changed"))
    for path, data in zip(records, saved, strict=True):
        path.write_bytes(data)
    for path in records:
        path.unlink()
    check(0, "")

    missing = "".join(lines)
    leftover = put(root, ".agents/skills/gone/SKILL.md", "old\n")
    before = snapshot(root)
    result = run("--check")
    assert (result.returncode, result.stderr) == (1, "")
    assert "obsolete .agents/skills" in result.stdout and missing in result.stdout
    assert snapshot(root) == before
    shutil.rmtree(leftover.parents[1])
    orphan = put(root, ".codex/agents/orphan.toml", 'name = "orphan"\n')
    check(1, missing, "kept .codex/agents/orphan.toml\n")
    orphan.unlink()
    rendered = (root / ".codex/agents/sample.toml").read_text(encoding="utf-8")
    put(root, ".codex/agents/sample.toml", 'name = "edited"\n')
    check(1, missing, "kept .codex/agents/sample.toml\n")
    put(root, ".codex/agents/sample.toml", rendered)
    put(root, "AGENTS.md", "drift\n")
    check(1, missing + "changed AGENTS.md\n")


def test_check_with_hooks_is_silent_when_equal(rules_project):
    root, run, _ = rules_project
    fixture = ROOT / "native/handoff-packet/tests/fixtures/derivatives/scalar-values/project"
    shutil.copytree(fixture, root, dirs_exist_ok=True)
    success(run())
    before = snapshot(root)
    result = run("--check")
    success(result)
    assert result.stdout == ""
    assert snapshot(root) == before


def test_portable_fixture_configs_parse():
    fixtures = ROOT / "native/handoff-packet/tests/fixtures/derivatives"
    configs = list(fixtures.glob("*/expected/.codex/config.toml"))
    assert configs
    for config in configs:
        tomllib.loads(config.read_text())


def test_check_refuses_project_local_temp_without_writes(rules_project, monkeypatch):
    root, run, _ = rules_project
    success(run())
    monkeypatch.setenv("TMPDIR", str(root))
    before = snapshot(root)
    result = run("--check")
    assert result.returncode == 2, result.stderr
    assert "temporary directory outside the project" in result.stderr
    assert snapshot(root) == before


@pytest.mark.parametrize(
    "ending", ["lf", "crlf", "mixed", "body-crlf", "spaces", "spaces-crlf", "cr-header"]
)
def test_portable_frontmatter_body_boundaries(rules_project, ending):
    root, run, _ = rules_project
    source = "---\nname: sample\ndescription: Sample role\n---\nOne\nTwo\n"
    if ending == "crlf":
        source = source.replace("\n", "\r\n")
    elif ending == "mixed":
        source = source.replace("---\n", "---\r\n", 1)
    elif ending == "body-crlf":
        source = source.replace("One\n", "One\r\n")
    elif ending == "spaces":
        source = source.replace("---\n", "--- \t\n")
    elif ending == "spaces-crlf":
        source = source.replace("---\n", "--- \t\r\n")
    elif ending == "cr-header":
        source = source.replace("---\n", "---\r")
    role(root).write_bytes(source.encode())
    for name in ["CLAUDE.md", "src/CLAUDE.md"]:
        put(root, name, source)
    success(run())
    data = mirror(root)
    assert data["description"] == "Sample role"
    assert data["developer_instructions"] == (
        "Use `AGENTS.md` as the shared repository contract.\n"
        "Apply only the agent-specific behavior below; do not restate the root contract.\n\n"
        "One\nTwo\n")
    body = source[source.index("One"):]
    for name in ["AGENTS.md", "src/AGENTS.md"]:
        output = (root / name).read_bytes().decode()
        assert output.endswith(body)
        assert "name: sample" not in output


def test_selected_sections_cannot_reenter_frontmatter(rules_project):
    root, run, _ = rules_project
    role(root, "quality-agent", "## Protocol\nHeader secret.\n## Other\n", "Visible body.\n")
    success(run())
    text = mirror(root, "quality-agent")["developer_instructions"]
    assert "Visible body." in text
    assert "Header secret." not in text


@pytest.mark.parametrize("source,expected", [
    ("---\nUnclosed\n", ""),
    ("---x\nText\n---\nBody\n", "---x\nText\n---\nBody\n"),
    ("---\nkey: value\n---x\nBody\n", ""),
    ("---\nkey: value\n---\n\n\nBody\n", "\n\nBody\n"),
    ("---\nkey: value\n---", ""),
])
def test_unaccepted_frontmatter_and_body_blanks_keep_bytes(rules_project, source, expected):
    root, run, _ = rules_project
    put(root, "CLAUDE.md", source)
    success(run())
    assert (root / "AGENTS.md").read_bytes().decode() == (
        "<!-- GENERATED FILE: edit CLAUDE.md and rerun "
        "scripts/generate_codex_derivatives.sh -->\n\n" + expected)
