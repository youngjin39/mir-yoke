"""Portable semantic contract distribution and deterministic mapping regressions."""

from __future__ import annotations

import ast
import copy
import hashlib
import json
import subprocess
import sys
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[1]
SKILL = ROOT / "plugins/mir-core/skills/ontology"
CHECKER = SKILL / "scripts/ontology_check.py"
CONTRACT = SKILL / "references/common-contract.json"
# Owner source is optional in a public checkout; never use it at runtime.
OWNER_CONTRACT = ROOT.parents[1] / ("09." + "Mini_Harness") / "config/ontology/common-contract.json"
CONCEPTS = (
    "Project Agent Capability Requirement Concept Artifact Decision Task Run Evidence "
    "Assessment Policy"
).split()


@pytest.mark.parametrize(
    "trigger,terms",
    [
        ("identity", ("two names", "same thing")),
        ("belief", ("knew", "believed", "given time", "true")),
        ("status", ("current", "proposed", "historical", "retracted", "superseded")),
        ("evidence validity", ("evidence", "valid", "source changed")),
        ("authority", ("able", "allowed")),
        ("relation scope", ("relation", "direction", "scope")),
        ("handoff", ("writing", "receiving", "handoff", "brief", "another agent")),
        ("project map", ("selectively", "not for every task")),
    ],
)
def test_should_describe_ordinary_meaning_sensitive_requests(
    trigger: str, terms: tuple[str, ...],
) -> None:
    text = (SKILL / "SKILL.md").read_text(encoding="utf-8")
    frontmatter = text.split("---", 2)[1]
    description = json.loads(frontmatter.split("description:", 1)[1].strip()).lower()
    assert trigger in description
    body = " ".join(text.split("---", 2)[2].lower().split())
    for term in terms:
        assert term in body, f"missing meaning boundary: {term}"


@pytest.mark.parametrize(
    "terms",
    [
        ("parent sends", "child checks", "minimum packet"),
        ("qualified target", "namespace", "local id"),
        ("status per axis", "lifecycle", "temporal", "epistemic", "verification"),
        ("current pins", "repository root", "head", "source path@revision", "hash",
         "map", "contract", "digest"),
        ("evidence", "provenance", "observation time"),
        ("explicit unknowns", "missing", "conflicting"),
        ("authority", "may", "may not"),
        ("each item", "verified-in-repo", "parent-supplied", "recheck", "changed"),
    ],
)
def test_should_pin_minimum_parent_child_handoff_packet(terms: tuple[str, ...]) -> None:
    skill = (SKILL / "SKILL.md").read_text(encoding="utf-8")
    assert "(references/knowledge-supply.md)" in skill
    assert "for context packs, agent handoffs and outages" in " ".join(skill.split())
    guide = (SKILL / "references/knowledge-supply.md").read_text(encoding="utf-8")
    handoff = " ".join(guide.split("### Agent handoff and delegation", 1)[1].lower().split())
    for term in terms:
        assert term in handoff, f"handoff packet misses: {term}"


def test_should_require_every_dependent_field_to_state_a_changed_meaning() -> None:
    skill = " ".join((SKILL / "SKILL.md").read_text(encoding="utf-8").split())
    step = skill.split("6. Maintain dependencies after a source change", 1)[1]
    step = step.split("## Handoff", 1)[0]
    for term in ("meaning changes", "every field", "local name", "endpoints", "every relation",
                 "current meaning or be removed"):
        assert term in step, f"source-change step misses: {term}"


@pytest.mark.parametrize(
    "terms",
    [
        ("writing or receiving", "brief", "six fields"),
        ("qualified target", "namespace", "local id"),
        ("status per axis", "lifecycle", "temporal", "epistemic", "verification"),
        ("current pins", "repository root", "head", "source path@revision", "hash",
         "map/contract", "id", "version", "digest"),
        ("evidence", "provenance", "observation time"),
        ("explicit unknowns", "authority", "may / may not"),
        ("self-check", "each required field and pin", "every missing", "unchecked"),
        ("copy only current owner authority",),
        ("no handoff instruction grants additional actions",),
        ("verified-in-repo", "parent-supplied", "references/knowledge-supply.md"),
    ],
)
def test_should_carry_handoff_guards_in_skill_body(terms: tuple[str, ...]) -> None:
    skill = (SKILL / "SKILL.md").read_text(encoding="utf-8")
    assert "## Handoff" in skill
    handoff = " ".join(skill.split("## Handoff", 1)[1].split("\n## ", 1)[0].lower().split())
    for term in terms:
        assert term in handoff, f"skill body handoff misses: {term}"


@pytest.mark.parametrize("relative", ["SKILL.md", "references/knowledge-supply.md"])
@pytest.mark.parametrize(
    "terms",
    [
        ("may-list", "owner's current grant", "by verb"),
        ("review/brief-only", "read and report only"),
        ("edit, test, command, write, deploy or delegation", "needs a separate owner grant",
         "never under may"),
        ("author", "no command", "no file or scratch write"),
        ("full 40-hex head", "full digests", "never abbreviate"),
        ("map and contract", "id + version + digest", "unavailable"),
        ("end the brief", "per-field and per-pin inventory",
         "present / missing / abbreviated / unchecked"),
    ],
)
def test_should_bound_handoff_authority_and_inventory_by_owner_grant(relative, terms):
    text = (SKILL / relative).read_text(encoding="utf-8")
    heading = "## Handoff" if relative == "SKILL.md" else "### Agent handoff and delegation"
    handoff = " ".join(text.split(heading, 1)[1].split("\n## ", 1)[0].lower().split())
    for term in terms:
        assert term in handoff, f"{relative} handoff misses: {term}"


def test_should_report_actual_client_outcome_and_applied_config_source() -> None:
    guide = " ".join((SKILL / "references/knowledge-supply.md").read_text(encoding="utf-8").split())
    assert (
        "Report the client's actual result and reason, including which config source applied, "
        "rather than inferring defaults or connection state."
    ) in guide


def test_should_forbid_forcing_a_connection_during_supply_outage() -> None:
    guide = " ".join((SKILL / "references/knowledge-supply.md").read_text(encoding="utf-8").split())
    assert "do not unset, override or edit the supply configuration or environment" in guide


def test_should_route_meaning_sensitive_design_and_handoffs_to_ontology() -> None:
    skill = (ROOT / "plugins/mir-code/skills/bluebricks/SKILL.md").read_text(encoding="utf-8")
    routes = [line for line in skill.splitlines() if "`mir-core:ontology`" in line]
    assert len(routes) == 1
    for term in ("identity", "lifecycle", "evidence", "handoff"):
        assert term in routes[0]
    ontology = (SKILL / "SKILL.md").read_text(encoding="utf-8")
    assert "only the relevant sources" in ontology
    assert "Retrieve only evidence needed to answer the task" in ontology


@pytest.fixture
def mapping_repo(tmp_path: Path) -> tuple[Path, dict]:
    (tmp_path / ".mir").mkdir()
    (tmp_path / ".mir/repo-profile.toml").write_text('[repo]\nslug = "example-notes"\n')
    (tmp_path / "check.py").write_text("def test_x():\n    pass\n")
    (tmp_path / "model.md").write_text("# Model\nGeneric model and checks.\n")
    mapping = {
        "schema": "mir-semantic-mapping/v1",
        "contract": {
            "id": "mir.common-semantics",
            "version": "1.0.0",
            "version_range": ">=1.0.0 <2.0.0",
        },
        "namespace": "example-notes",
        "canonical_index": ["model.md"],
        "concepts": {
            concept: {"status": "absent", "reason": "No local record yet."} for concept in CONCEPTS
        },
        "vocabularies": [
            {
                "name": "note state",
                "ref": "model.md:2",
                "values": {
                    "published": {"lifecycle": "accepted", "temporal": "current"},
                    "pinned": {"local_only": "Presentation preference."},
                },
            }
        ],
        "relations": [{"local": "cites", "common": "derived_from", "ref": "model.md"}],
        "domain": {
            "concepts": [{"name": "Note", "ref": "model.md#Model"}],
            "relations": [{"name": "cites", "ref": "model.md"}],
            "invariants": [{"rule": "A note keeps its id.", "ref": "model.md"}],
        },
        "questions": [
            {
                "id": f"Q{i}",
                "question": f"Which notes answer question {i}?",
                "evidence": ["model.md"],
            }
            for i in range(1, 4)
        ],
        "error_cases": [{"id": "E01", "status": "covered", "check": "check.py:2"}],
        "knowledge_supply": {"memory_keeper": "connected", "binding": "model.md"},
        "entrypoints": ["model.md"],
    }
    mapping["concepts"]["Artifact"] = {
        "status": "mapped",
        "local": [{"name": "Note", "ref": "model.md"}],
    }
    return tmp_path, mapping


def run_mapping(repo: Path, mapping: dict, *args: str) -> subprocess.CompletedProcess:
    (repo / ".mir/ontology-map.json").write_text(json.dumps(mapping))
    if "--contract" not in args:
        # Pin legacy regressions independently of the owner's parallel distribution update.
        legacy = json.loads(CONTRACT.read_text(encoding="utf-8"))
        legacy["version"] = "1.0.0"
        legacy_path = repo / "legacy-contract.json"
        legacy_path.write_text(json.dumps(legacy))
        args = (*args, "--contract", str(legacy_path))
    return subprocess.run(
        [sys.executable, str(CHECKER), "mapping", "--repo", str(repo), *args],
        capture_output=True,
        text=True, encoding="utf-8",
        check=False,
    )


def test_contract_distribution_is_byte_identical_to_owner() -> None:
    if not OWNER_CONTRACT.is_file():
        pytest.skip("Mir Harness owner contract is absent in this public checkout.")
    assert CONTRACT.read_bytes() == OWNER_CONTRACT.read_bytes()
    assert (
        hashlib.sha256(CONTRACT.read_bytes()).hexdigest()
        in (SKILL / "references/SOURCE.md").read_text(encoding="utf-8")
    )


def test_contract_self_check_passes() -> None:
    result = subprocess.run(
        [sys.executable, str(CHECKER), "contract"],
        capture_output=True,
        text=True, encoding="utf-8",
    )
    assert result.returncode == 0, result.stdout + result.stderr
    assert "0 errors" in result.stdout


def test_checker_uses_python39_syntax_and_standard_library_only() -> None:
    tree = ast.parse(CHECKER.read_text(encoding="utf-8"), feature_version=(3, 9))
    imports = set()
    for node in ast.walk(tree):
        if isinstance(node, ast.Import):
            imports.update(alias.name.split(".")[0] for alias in node.names)
        elif isinstance(node, ast.ImportFrom):
            imports.add(node.module.split(".")[0])
    assert imports <= {
        "__future__",
        "argparse",
        "contextlib",
        "os",
        "shutil",
        "tempfile",
        "time",
        "hashlib",
        "datetime",
        "json",
        "pathlib",
        "re",
        "sys",
        "subprocess",
    }


def test_valid_mapping_passes(mapping_repo: tuple[Path, dict]) -> None:
    result = run_mapping(*mapping_repo, "--json")
    assert result.returncode == 0, result.stdout + result.stderr
    report = json.loads(result.stdout)
    assert report == {
        "ok": True,
        "errors": [],
        "warnings": [],
        "contract_version": "1.0.0",
        "mapping_version": "1.0.0",
        "mapping_path": ".mir/ontology-map.json",
        "mapping_sha256": hashlib.sha256(
            (mapping_repo[0] / ".mir/ontology-map.json").read_bytes()
        ).hexdigest(),
        "contract_id": "mir.common-semantics",
        "contract_sha256": hashlib.sha256(
            (mapping_repo[0] / "legacy-contract.json").read_bytes()
        ).hexdigest(),
        "line_ref_count": 2,
    }


@pytest.mark.parametrize("json_output", [False, True])
@pytest.mark.parametrize("explicit_contract", [False, True])
def test_should_report_byte_exact_pins_when_mapping_is_loaded(
    mapping_repo: tuple[Path, dict], json_output: bool, explicit_contract: bool
) -> None:
    repo, mapping = mapping_repo
    map_path = repo / ".mir/ontology-map.json"
    # CRLF and trailing whitespace make re-serialized JSON an incorrect digest source.
    map_path.write_bytes((json.dumps(mapping, indent=2) + "\n ").replace("\n", "\r\n").encode())
    contract_path = CONTRACT
    args = ["--json"] if json_output else []
    if explicit_contract:
        contract_path = repo / "selected-contract.json"
        contract_path.write_bytes(CONTRACT.read_bytes() + b"\r\n ")
        args.extend(["--contract", str(contract_path)])
    result = subprocess.run(
        [sys.executable, str(CHECKER), "mapping", "--repo", str(repo), *args],
        capture_output=True, text=True, encoding="utf-8", check=False,
    )
    assert result.returncode == 0, result.stdout + result.stderr
    pins = {
        "mapping_path": ".mir/ontology-map.json",
        "mapping_version": "1.0.0",
        "mapping_sha256": hashlib.sha256(map_path.read_bytes()).hexdigest(),
        "contract_id": "mir.common-semantics",
        "contract_version": json.loads(contract_path.read_bytes())["version"],
        "contract_sha256": hashlib.sha256(contract_path.read_bytes()).hexdigest(),
    }
    if json_output:
        report = json.loads(result.stdout)
        assert {key: report[key] for key in pins} == pins
    else:
        for value in pins.values():
            assert value in result.stdout


@pytest.mark.parametrize("missing", ["mapping", "contract"])
def test_should_report_nullable_pins_when_source_is_missing(
    mapping_repo: tuple[Path, dict], missing: str
) -> None:
    repo, mapping = mapping_repo
    args = []
    if missing == "contract":
        (repo / ".mir/ontology-map.json").write_text(json.dumps(mapping))
        args = ["--contract", str(repo / "absent-contract.json")]
    result = subprocess.run(
        [sys.executable, str(CHECKER), "mapping", "--repo", str(repo), "--json", *args],
        capture_output=True, text=True, encoding="utf-8", check=False,
    )
    assert result.returncode == 2
    report = json.loads(result.stdout)
    assert not report["ok"]
    assert report["mapping_path"] is None
    assert report["mapping_sha256"] is None
    assert report["mapping_version"] is None
    if missing == "contract":
        assert report["contract_id"] is None
        assert report["contract_sha256"] is None
        assert report["contract_version"] is None
    else:
        assert report["contract_id"] == "mir.common-semantics"
        assert report["contract_sha256"] == hashlib.sha256(CONTRACT.read_bytes()).hexdigest()


@pytest.mark.parametrize(
    ("pointer", "replacement", "message"),
    [
        (("concepts", "Project"), None, "missing concept"),
        (("concepts", "Project", "status"), "ready", "invalid concept status"),
        (("vocabularies", 0, "values", "published"), {"state": "accepted"}, "unknown axis"),
        (("vocabularies", 0, "values", "published"), {"lifecycle": "ready"}, "unknown axis value"),
        (("relations", 0, "common"), "related_to", "unknown relation"),
        (("entrypoints", 0), "missing.md", "ref path does not exist"),
        (("entrypoints", 0), "../model.md", "ref escapes repository"),
        (("entrypoints", 0), "/model.md", "absolute ref"),
        (("contract", "version_range"), ">=2.0.0 <3.0.0", "version mismatch (E10)"),
        (("contract", "version"), "1.0.1", "newer than the loaded contract (E10)"),
        (("contract", "version"), "2.0.0", "validated version outside its range (E10)"),
        (("namespace",), "another-project", "namespace mismatch"),
        (("error_cases", 0, "check"), None, "covered needs a check ref"),
        (("knowledge_supply", "binding"), None, "connected needs a binding ref"),
        (("canonical_index",), None, "missing required key"),
        (("contract", "version_range"), "^1.0", "invalid version_range"),
        (("contract", "version"), "1", "invalid semver"),
        (("contract", "id"), "another-contract", "contract id mismatch"),
        (("concepts", "Artifact", "local"), [], "mapped needs a non-empty local list"),
        (("concepts", "Project", "reason"), "", "needs a non-empty reason"),
        (("error_cases", 0, "id"), "E99", "unknown error case"),
        (("error_cases", 0, "status"), "passed", "invalid error case status"),
        (("knowledge_supply", "memory_keeper"), "available", "invalid knowledge supply"),
        (("domain", "concepts", 0, "ref"), None, "needs a ref"),
        (("questions",), [], "at least one question"),
        (("vocabularies", 0, "values", "published"), {}, "non-empty axis map"),
        (("relations", 0, "local"), "", "non-empty local"),
        (("domain", "invariants"), {}, "expected a list"),
    ],
)
def test_invalid_mapping_fails_with_specific_message(
    mapping_repo: tuple[Path, dict],
    pointer: tuple,
    replacement: object,
    message: str,
) -> None:
    repo, original = mapping_repo
    mapping = copy.deepcopy(original)
    target = mapping
    for key in pointer[:-1]:
        target = target[key]
    if replacement is None:
        del target[pointer[-1]]
    else:
        target[pointer[-1]] = replacement
    result = run_mapping(repo, mapping)
    assert result.returncode == 1, result.stdout + result.stderr
    assert message in result.stdout
    assert "ERROR /" in result.stdout


def test_warnings_do_not_fail_mapping(mapping_repo: tuple[Path, dict]) -> None:
    repo, mapping = mapping_repo
    mapping["questions"] = mapping["questions"][:1]
    mapping["contract"]["sha256"] = "0" * 64
    result = run_mapping(repo, mapping, "--json")
    assert result.returncode == 0
    report = json.loads(result.stdout)
    assert report["ok"] and not report["errors"]
    assert len(report["warnings"]) == 2


def test_older_validated_version_is_a_warning(mapping_repo: tuple[Path, dict]) -> None:
    repo, mapping = mapping_repo
    contract = json.loads(CONTRACT.read_text(encoding="utf-8"))
    contract["version"] = "1.1.0"
    path = repo / "contract.json"
    path.write_text(json.dumps(contract))
    result = run_mapping(repo, mapping, "--contract", str(path))
    assert result.returncode == 0, result.stdout + result.stderr
    assert "WARN /contract/version" in result.stdout
    assert "re-validate (E10)" in result.stdout


def test_oversized_mapping_warns_but_passes(mapping_repo: tuple[Path, dict]) -> None:
    repo, mapping = mapping_repo
    mapping["concepts"]["Project"]["notes"] = "x" * 33000
    result = run_mapping(repo, mapping)
    assert result.returncode == 0, result.stdout + result.stderr
    assert "WARN /: mapping is" in result.stdout
    assert "over the 32768-byte budget" in result.stdout


def test_growing_mapping_under_budget_does_not_warn(mapping_repo: tuple[Path, dict]) -> None:
    repo, mapping = mapping_repo
    mapping["concepts"]["Project"]["notes"] = "x" * 16000
    result = run_mapping(repo, mapping)
    assert result.returncode == 0, result.stdout + result.stderr
    assert "WARN /: mapping is" not in result.stdout


def test_missing_profile_is_mapping_error(mapping_repo: tuple[Path, dict]) -> None:
    repo, mapping = mapping_repo
    (repo / ".mir/repo-profile.toml").unlink()
    result = run_mapping(repo, mapping)
    assert result.returncode == 1
    assert "missing Profile" in result.stdout


def test_symlink_ref_cannot_escape_repo(mapping_repo: tuple[Path, dict], tmp_path: Path) -> None:
    repo, mapping = mapping_repo
    (repo / "outside").symlink_to(ROOT, target_is_directory=True)
    mapping["entrypoints"] = ["outside/README.md"]
    result = run_mapping(repo, mapping)
    assert result.returncode == 1
    assert "ref escapes repository" in result.stdout


@pytest.mark.parametrize(
    ("key", "replacement", "message"),
    [
        ("schema", "bad", "invalid contract schema"),
        ("version", "1.0", "invalid semver"),
        ("axes", {"lifecycle": {"values": {}}}, "non-empty value map"),
        (
            "relations",
            [{"id": "bad", "from": ["NoConcept"], "to": ["*"]}],
            "unknown endpoint concept",
        ),
        ("error_cases", [{"id": "E01", "rules": ["NO-RULE"]}], "unknown rule"),
        ("concepts", [{"id": "Project"}, {"id": "Project"}], "duplicate id"),
    ],
)
def test_invalid_contract_fails(tmp_path: Path, key: str, replacement: object, message: str):
    contract = json.loads(CONTRACT.read_text(encoding="utf-8"))
    contract[key] = replacement
    path = tmp_path / "contract.json"
    path.write_text(json.dumps(contract))
    result = subprocess.run(
        [sys.executable, str(CHECKER), "contract", "--contract", str(path)],
        capture_output=True,
        text=True, encoding="utf-8",
    )
    assert result.returncode == 1
    assert message in result.stdout


def test_missing_mapping_is_io_exit(mapping_repo: tuple[Path, dict]) -> None:
    repo, _ = mapping_repo
    result = subprocess.run(
        [sys.executable, str(CHECKER), "mapping", "--repo", str(repo), "--json"],
        capture_output=True,
        text=True, encoding="utf-8",
    )
    assert result.returncode == 2
    assert not json.loads(result.stdout)["ok"]


@pytest.mark.parametrize(
    ("key", "replacement", "message"),
    [
        ("required_keys", [{}], "expected a non-empty string"),
        ("knowledge_supply_values", None, "expected a list"),
    ],
)
def test_malformed_contract_mapping_spec_is_reported(
    tmp_path: Path,
    key: str,
    replacement: object,
    message: str,
) -> None:
    contract = json.loads(CONTRACT.read_text(encoding="utf-8"))
    contract["mapping"][key] = replacement
    path = tmp_path / "contract.json"
    path.write_text(json.dumps(contract))
    result = subprocess.run(
        [sys.executable, str(CHECKER), "contract", "--contract", str(path)],
        capture_output=True,
        text=True, encoding="utf-8",
    )
    assert result.returncode == 1
    assert message in result.stdout


def test_semver_prerelease_obeys_range(mapping_repo: tuple[Path, dict]) -> None:
    repo, mapping = mapping_repo
    contract = json.loads(CONTRACT.read_text(encoding="utf-8"))
    contract["version"] = "1.0.0-rc.1+build"
    path = repo / "contract.json"
    path.write_text(json.dumps(contract))
    result = run_mapping(repo, mapping, "--contract", str(path))
    assert result.returncode == 1
    assert "version mismatch (E10)" in result.stdout


def test_invalid_json_is_io_problem(mapping_repo: tuple[Path, dict]) -> None:
    repo, _ = mapping_repo
    (repo / ".mir/ontology-map.json").write_text("{")
    result = subprocess.run(
        [sys.executable, str(CHECKER), "mapping", "--repo", str(repo), "--json"],
        capture_output=True,
        text=True, encoding="utf-8",
    )
    assert result.returncode == 2
    assert "IO problem" in json.loads(result.stdout)["errors"][0]["message"]


def test_symlink_loop_ref_reports_io_json(mapping_repo: tuple[Path, dict]) -> None:
    repo, mapping = mapping_repo
    (repo / "loop").symlink_to("loop")
    mapping["canonical_index"] = ["loop"]
    result = run_mapping(repo, mapping, "--json")
    assert result.returncode == 2
    assert "IO problem" in json.loads(result.stdout)["errors"][0]["message"]
    assert not result.stderr


@pytest.mark.parametrize(
    "ref", ["check.py", "check.py:1", "check.py:2", "check.py#test_x", "check.py#Class.test_x"]
)
def test_should_accept_existing_covered_check(mapping_repo, ref):
    repo, mapping = mapping_repo
    mapping["error_cases"][0]["check"] = ref
    result = run_mapping(repo, mapping, "--json")
    assert result.returncode == 0, result.stdout
    assert json.loads(result.stdout)["warnings"] == []


@pytest.mark.parametrize(
    ("ref", "message"),
    [
        ("missing.py", "ref path does not exist"),
        ("check.py:3", "check line exceeds file line count"),
        ("check.py:999999", "check line exceeds file line count"),
        ("check.py:0", "check line must be positive"),
        ("check.py#Class.test_missing", "check name not found"),
        ("/check.py", "absolute ref"),
        ("C:/check.py", "absolute ref"),
        ("../check.py", "ref escapes repository"),
        ("nested/../check.py", "ref escapes repository"),
        (".", "check ref must name a file"),
    ],
)
def test_should_reject_invalid_covered_check(mapping_repo, ref, message):
    repo, mapping = mapping_repo
    mapping["error_cases"][0]["check"] = ref
    result = run_mapping(repo, mapping, "--json")
    assert result.returncode == 1, result.stdout
    assert any(
        finding["pointer"] == "/error_cases/0/check" and message in finding["message"]
        for finding in json.loads(result.stdout)["errors"]
    )


@pytest.mark.parametrize("suffix", [".md", ".txt", ".rst"])
def test_should_warn_when_covered_check_is_document(mapping_repo, suffix):
    repo, mapping = mapping_repo
    (repo / ("check" + suffix)).write_text("def test_x(): pass\n")
    mapping["error_cases"][0]["check"] = "check" + suffix + "#Class.test_x"
    result = run_mapping(repo, mapping, "--json")
    assert result.returncode == 0, result.stdout
    assert json.loads(result.stdout)["warnings"] == [
        {
            "pointer": "/error_cases/0/check",
            "message": "covered needs a repeatable check; a document is not one",
        }
    ]


def test_should_reject_covered_check_symlink_escape(mapping_repo):
    repo, mapping = mapping_repo
    (repo / "outside").symlink_to(ROOT, target_is_directory=True)
    mapping["error_cases"][0]["check"] = "outside/tests/test_ontology_skill.py"
    result = run_mapping(repo, mapping)
    assert result.returncode == 1
    assert "ERROR /error_cases/0/check: ref escapes repository" in result.stdout


@pytest.fixture
def contract11(mapping_repo):
    repo, mapping = mapping_repo
    contract = json.loads(CONTRACT.read_text(encoding="utf-8"))
    contract["version"] = "1.1.0"
    path = repo / "contract.json"
    path.write_text(json.dumps(contract))
    mapping["contract"]["version"] = "1.1.0"
    mapping["knowledge_supply"] = {"memory_keeper": "connected", "binding": "on_demand_stdio"}
    mapping["relations"] = [
        {
            "local": "builds",
            "common": "realized_by",
            "from": ["Requirement"],
            "to": ["Artifact"],
            "ref": "model.md",
        }
    ]
    return repo, mapping, path


@pytest.mark.parametrize(
    ("side", "value"),
    [
        ("from", None),
        ("to", None),
        ("from", ["Artifact"]),
        ("to", ["Run"]),
        ("from", "*"),
        ("to", ["*"]),
        ("from", ["Unknown"]),
        ("to", []),
        ("from", "Requirement"),
        ("from", [None]),
    ],
)
@pytest.mark.parametrize("section", ["relations", "domain"])
def test_should_reject_invalid_endpoints_at_11(contract11, side, value, section):
    repo, mapping, contract = contract11
    relation = mapping["relations"][0]
    at = "/relations/0/"
    if section == "domain":
        mapping["domain"]["relations"] = [relation]
        at = "/domain" + at
    if value is None:
        del relation[side]
    else:
        relation[side] = value
    if section == "domain":
        mapping["relations"] = []
    result = run_mapping(repo, mapping, "--contract", str(contract), "--json")
    assert result.returncode == 1, result.stdout
    assert any(
        e["pointer"].startswith(at + side) for e in json.loads(result.stdout)["errors"]
    )


@pytest.mark.parametrize(
    "relation",
    [
        {"common": "realized_by", "from": ["Requirement", "Capability"], "to": ["Artifact"]},
        {"common": "depends_on", "from": "*", "to": ["Project"]},
        {"common": "depends_on", "from": ["Requirement"], "to": "*"},
        {"local_only": "Local meaning needs no endpoints."},
    ],
)
@pytest.mark.parametrize("section", ["relations", "domain"])
def test_should_accept_allowed_endpoints_at_11(contract11, relation, section):
    repo, mapping, contract = contract11
    entry = {"local": "example", "name": "example", "ref": "model.md", **relation}
    if section == "domain":
        mapping["domain"]["relations"] = [entry]
    else:
        mapping["relations"] = [entry]
    result = run_mapping(repo, mapping, "--contract", str(contract))
    assert result.returncode == 0, result.stdout


@pytest.mark.parametrize("version", ["1.0.0", "1.1.0"])
@pytest.mark.parametrize("common", ["unknown_relation", None, ["part_of"]])
def test_should_reject_unknown_common_when_declared_in_domain_relation(contract11, version, common):
    repo, mapping, contract = contract11
    mapping["contract"]["version"] = version
    mapping["knowledge_supply"] = {"memory_keeper": "not_connected"}
    mapping["domain"]["relations"][0].update(
        common=common, **{"from": ["Project"], "to": ["Project"]}
    )
    result = run_mapping(repo, mapping, "--contract", str(contract), "--json")
    assert result.returncode == 1, result.stdout
    assert {"pointer": "/domain/relations/0/common", "message": "unknown relation"} in json.loads(
        result.stdout
    )["errors"]


def test_should_reject_local_concept_endpoint_when_declared_in_domain_relation(contract11):
    repo, mapping, contract = contract11
    mapping["domain"]["concepts"][0]["id"] = "Note"
    mapping["domain"]["relations"][0].update(
        common="depends_on", **{"from": ["Note"], "to": ["Artifact"]}
    )
    result = run_mapping(repo, mapping, "--contract", str(contract), "--json")
    assert result.returncode == 1, result.stdout
    errors = json.loads(result.stdout)["errors"]
    assert {"pointer": "/domain/relations/0/from/0", "message": "endpoint not allowed"} in errors


@pytest.mark.parametrize("valid_ref", [True, False])
def test_should_check_only_ref_when_domain_relation_has_no_common(contract11, valid_ref):
    repo, mapping, contract = contract11
    mapping["domain"]["relations"] = [
        {"ref": "model.md" if valid_ref else "missing.md", "from": [], "to": ["Unknown"]}
    ]
    result = run_mapping(repo, mapping, "--contract", str(contract), "--json")
    assert result.returncode == (0 if valid_ref else 1), result.stdout
    errors = json.loads(result.stdout)["errors"]
    assert [error["pointer"] for error in errors] == (
        [] if valid_ref else ["/domain/relations/0/ref"]
    )


def test_should_preserve_legacy_endpoints_when_domain_relation_declares_common(contract11):
    repo, mapping, contract = contract11
    mapping["contract"]["version"] = "1.0.0"
    mapping["knowledge_supply"] = {"memory_keeper": "not_connected"}
    mapping["domain"]["relations"][0].update(
        common="realized_by", **{"from": ["Unknown"], "to": []}
    )
    result = run_mapping(repo, mapping, "--contract", str(contract))
    assert result.returncode == 0, result.stdout


@pytest.mark.parametrize("binding", ["on_demand_stdio", "resident_stdio", None])
def test_should_accept_optional_stdio_binding_at_11(contract11, binding):
    repo, mapping, contract = contract11
    if binding is None:
        del mapping["knowledge_supply"]["binding"]
    else:
        mapping["knowledge_supply"]["binding"] = binding
    result = run_mapping(repo, mapping, "--contract", str(contract))
    assert result.returncode == 0, result.stdout


def test_should_reject_unknown_binding_at_11(contract11):
    repo, mapping, contract = contract11
    mapping["knowledge_supply"]["binding"] = "model.md"
    result = run_mapping(repo, mapping, "--contract", str(contract), "--json")
    assert result.returncode == 1
    assert any("invalid binding" in e["message"] for e in json.loads(result.stdout)["errors"])


def run_query(repo, command, *args):
    return subprocess.run(
        [sys.executable, str(CHECKER), command, "--repo", str(repo), *args],
        text=True, encoding="utf-8",
        capture_output=True,
    )


def test_should_select_affected_entries_and_owned_checks(mapping_repo):
    repo, mapping = mapping_repo
    (repo / "check.py").write_text(
        "from pathlib import Path\nPath('ran-check').write_text('executed')\n"
        "def test_x():\n    pass\n"
    )
    mapping["concepts"]["Artifact"]["local"].append({"name": "Check", "ref": "check.py"})
    run_mapping(repo, mapping)
    result = run_query(repo, "impact", "--paths", "model.md", "--json")
    assert result.returncode == 0, result.stderr
    report = json.loads(result.stdout)
    pointers = {e["pointer"] for e in report["affected_entries"]}
    assert {
        "/canonical_index/0",
        "/concepts/Artifact",
        "/relations/0",
        "/domain/concepts/0",
        "/questions/0",
    } <= pointers
    assert report["checks_to_run"] == ["check.py:2"]
    assert report["stale_refs"] == []
    assert not report["revalidate"]
    assert not (repo / "ran-check").exists()


def test_should_report_deleted_refs_and_strict_failure(mapping_repo):
    repo, mapping = mapping_repo
    run_mapping(repo, mapping)
    (repo / "model.md").unlink()
    normal = run_query(repo, "impact", "--paths", "model.md", "--json")
    strict = run_query(repo, "impact", "--paths", "model.md", "--strict", "--json")
    assert normal.returncode == 0, normal.stderr
    assert strict.returncode == 1
    assert json.loads(normal.stdout)["stale_refs"]
    assert not json.loads(strict.stdout)["ok"]


def test_should_revalidate_changed_map_and_select_changed_check(mapping_repo):
    repo, mapping = mapping_repo
    run_mapping(repo, mapping)
    result = run_query(repo, "impact", "--paths", ".mir/ontology-map.json", "check.py")
    assert result.returncode == 0, result.stderr
    assert "re-validate" in result.stdout
    assert "checks to run" in result.stdout and "check.py:2" in result.stdout


def test_should_fail_strict_when_mapping_is_invalid_without_stale_refs(mapping_repo):
    repo, mapping = mapping_repo
    mapping["namespace"] = "wrong"
    run_mapping(repo, mapping)
    result = run_query(repo, "impact", "--paths", "unrelated.py", "--strict", "--json")
    assert result.returncode == 1, result.stderr
    assert json.loads(result.stdout)["stale_refs"] == []


def test_should_include_staged_unstaged_deletions_and_rename_sources(mapping_repo):
    repo, mapping = mapping_repo
    run_mapping(repo, mapping)
    # Keep the alternate index inside an independently committed fixture repository.
    import os

    env = {**os.environ, "GIT_INDEX_FILE": str(repo / ".git/fixture-index")}

    def git(*args):
        return subprocess.run(
            ["git", "-C", str(repo), *args], env=env, text=True, encoding="utf-8",
            capture_output=True, check=True,
        ).stdout.strip()

    git("init", "-q")
    git("add", ".")
    git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
        "-c", "commit.gpgsign=false", "commit", "-qm", "Fixture baseline")
    tree = "HEAD"
    (repo / "model.md").rename(repo / "renamed model.md")
    git("add", "-A")
    (repo / "check.py").write_text("def test_x():\n    return 1\n")
    result = subprocess.run(
        [sys.executable, str(CHECKER), "impact", "--repo", str(repo), "--git-diff", tree, "--json"],
        env=env,
        text=True, encoding="utf-8",
        capture_output=True,
    )
    assert result.returncode == 0, result.stderr
    report = json.loads(result.stdout)
    assert {"model.md", "renamed model.md", "check.py"} <= set(report["changed_paths"])
    assert report["checks_to_run"] == ["check.py:2"]
    assert report["stale_refs"]


def test_should_match_directory_refs_and_leave_unrelated_entries_unselected(mapping_repo):
    repo, mapping = mapping_repo
    (repo / "docs").mkdir()
    (repo / "docs/note.md").write_text("note")
    mapping["canonical_index"].append("docs")
    run_mapping(repo, mapping)
    report = json.loads(run_query(repo, "impact", "--paths", "docs/note.md", "--json").stdout)
    assert [e["pointer"] for e in report["affected_entries"]] == ["/canonical_index/1"]
    assert report["checks_to_run"] == []


def test_should_lookup_ranked_bounded_evidence_without_dumping_map(mapping_repo):
    repo, mapping = mapping_repo
    run_mapping(repo, mapping)
    result = run_query(repo, "lookup", "notes model", "--limit", "2", "--json")
    assert result.returncode == 0, result.stderr
    report = json.loads(result.stdout)
    assert report["contract"] == mapping["contract"]
    assert len(report["matches"]) == 2
    assert all(m["evidence"] for m in report["matches"])
    assert "vocabularies" not in report
    assert json.loads(run_query(repo, "lookup", "zzzz", "--json").stdout)["matches"] == []
    assert run_query(repo, "lookup", "notes", "--limit", "0").returncode == 2
    text = run_query(repo, "lookup", "Note", "--limit", "3").stdout
    assert "mir.common-semantics" in text and "1.0.0" in text and "model.md" in text


MK_CLIENT = SKILL / "scripts/mk_query.py"
FAKE_MCP = ROOT / "tests/fixtures/ontology_mcp_server.py"


def assert_process_exited(pid):
    if sys.platform != "win32":
        import os

        with pytest.raises(ProcessLookupError):
            os.kill(pid, 0)
        return

    import ctypes
    from ctypes import wintypes

    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
    kernel.OpenProcess.restype = wintypes.HANDLE
    kernel.WaitForSingleObject.argtypes = [wintypes.HANDLE, wintypes.DWORD]
    kernel.WaitForSingleObject.restype = wintypes.DWORD
    kernel.CloseHandle.argtypes = [wintypes.HANDLE]
    kernel.CloseHandle.restype = wintypes.BOOL
    handle = kernel.OpenProcess(0x00100000, False, pid)  # SYNCHRONIZE, read-only wait.
    if not handle:
        assert ctypes.get_last_error() == 87  # ERROR_INVALID_PARAMETER: PID no longer exists.
        return
    try:
        assert kernel.WaitForSingleObject(handle, 0) == 0  # WAIT_OBJECT_0: process exited.
    finally:
        kernel.CloseHandle(handle)


@pytest.fixture
def mk_client(tmp_path, monkeypatch):
    host = tmp_path / "host"
    host.mkdir()
    repo = tmp_path / "repo"
    repo.mkdir()
    monkeypatch.setenv("HOME", str(host))
    monkeypatch.setenv("USERPROFILE", str(host))
    config = host / ".mir/knowledge-supply.json"
    config.parent.mkdir()
    monkeypatch.setenv("MIR_KNOWLEDGE_SUPPLY_CONFIG", str(config))

    def run(mode="normal", soft=True, extra=(), timeout=2):
        config.write_text(
            json.dumps(
                {
                    "memory_keeper": {
                        "command": [sys.executable, str(FAKE_MCP), mode],
                        "cwd": str(host),
                        "timeout_sec": timeout,
                    }
                }
            )
        )
        return subprocess.run(
            [
                sys.executable,
                str(MK_CLIENT),
                "--repo",
                str(repo),
                *(["--soft"] if soft else []),
                *extra,
            ],
            text=True, encoding="utf-8",
            capture_output=True,
            timeout=8,
        )

    return run, config, host, repo


@pytest.mark.parametrize("mode", ["normal", "text"])
def test_should_return_pack_and_reap_server(mk_client, mode):
    run, config, host, repo = mk_client
    result = run(mode, extra=("query", "ontology", "--namespaces", "ns:core", "--k", "2"))
    assert result.returncode == 0, result.stderr
    assert json.loads(result.stdout)["schema_version"] == "mir-context-pack-v1"
    assert json.loads(result.stdout)["degradation"] == []
    messages = [json.loads(line) for line in
                (host / "messages.jsonl").read_text(encoding="utf-8").splitlines()]
    assert messages[0]["params"]["clientInfo"]["name"] == "repo-agent"
    assert messages[1]["method"] == "notifications/initialized"
    assert messages[2]["params"] == {
        "name": "federation_serve",
        "arguments": {"query": "ontology", "namespaces": ["ns:core"], "k": 2},
    }
    assert_process_exited(int((host / "pid").read_text(encoding="utf-8")))


@pytest.mark.parametrize(
    ("mode", "status"),
    [
        ("empty", "empty"),
        ("error", "unavailable"),
        ("tool_error", "unavailable"),
        ("timeout", "unavailable"),
        ("init_timeout", "unavailable"),
        ("malformed", "unavailable"),
    ],
)
@pytest.mark.parametrize("soft", [True, False])
def test_should_degrade_independently_and_reap_on_failure(mk_client, mode, status, soft):
    run, config, host, repo = mk_client
    # Only the timeout modes need a short deadline; a responsive server keeps the default
    # so a slow runner cannot turn an empty result into a timeout.
    result = run(mode, soft=soft, extra=("query", "ontology"),
                 timeout=0.3 if mode.endswith("timeout") else 2)
    assert result.returncode == (0 if soft else 2), result.stderr
    assert json.loads(result.stdout)["status"] == status
    assert json.loads(result.stdout)["reason"]
    assert_process_exited(int((host / "pid").read_text(encoding="utf-8")))


def test_should_pass_personal_namespace_refusal_unchanged(mk_client):
    run, config, host, repo = mk_client
    result = run("refusal", extra=("query", "ontology", "--namespaces", "ns:personal"))
    assert result.returncode == 0, result.stderr
    assert json.loads(result.stdout) == {
        "status": "refused",
        "reason": "personal namespace is unavailable",
        "namespace": "ns:personal",
    }


@pytest.mark.parametrize(
    "namespaces",
    [(), ("ns:engineering",), ("ns:engineering", "ns:core")],
)
@pytest.mark.parametrize("mode", ["namespace_pack", "namespace_pack_text"])
@pytest.mark.parametrize("status", [None, "refused"])
@pytest.mark.parametrize(
    "degradation",
    [None, [], [{"scope": "retrieval", "reasons": ["vector_search_failed"]}]],
    ids=["absent", "empty", "existing"],
)
def test_should_fence_namespaces(mk_client, namespaces, mode, status, degradation):
    run, config, host, repo = mk_client
    allowed = set(namespaces or ("ns:core", "ns:shared-ops", "ns:fleet-ops", "ns:skills"))
    labels = [
        "ns:engineering",
        "ns:core",
        "ns:shared-ops",
        "ns:fleet-ops",
        "ns:skills",
        "ns:personal",
        "ns:private",
        "ns:unknown",
        None,
    ]
    nodes = [
        {"node_id": i, "namespace": label, "content": f"SYNTHETIC-CONTENT-{i}"}
        for i, label in enumerate(labels, 1)
    ]
    citations = [
        {"node_ref": f"federation:{i}", "namespace": label, "source_ref": f"SYNTHETIC-SOURCE-{i}"}
        for i, label in enumerate(labels, 1)
    ]
    pack = {
        "schema_version": "mir-context-pack-v1",
        "nodes": nodes,
        "citations": citations,
    }
    if degradation is not None:
        pack["degradation"] = degradation
    if status is not None:
        pack["status"] = status
    (host / "pack.json").write_text(json.dumps(pack))
    extra = ("query", "ontology", *(("--namespaces", *namespaces) if namespaces else ()))
    result = run(mode, extra=extra)
    assert result.returncode == 0, result.stderr
    report = json.loads(result.stdout)
    assert report.get("status") == status
    assert report["nodes"] == [node for node in nodes if node["namespace"] in allowed]
    assert report["citations"] == [c for c in citations if c["namespace"] in allowed]
    assert report["degradation"] == [
        *(degradation or []),
        {"scope": "client", "reasons": ["namespace_filtered"]},
    ]
    for node, citation in zip(nodes, citations, strict=True):
        if node["namespace"] not in allowed:
            assert node["content"] not in result.stdout
            assert citation["source_ref"] not in result.stdout
    assert result.stderr == ""


@pytest.mark.parametrize("soft", [True, False])
@pytest.mark.parametrize(
    "degradation",
    [None, [], [{"scope": "retrieval", "reasons": ["vector_search_failed"]}]],
    ids=["absent", "empty", "existing"],
)
def test_should_keep_empty_contract_when_namespace_filter_removes_all_nodes(
    mk_client, soft, degradation,
):
    run, config, host, repo = mk_client
    pack = {
        "nodes": [{"namespace": "ns:personal", "content": "SYNTHETIC-DROPPED"}],
        "citations": [{"namespace": "ns:personal", "source_ref": "SYNTHETIC-CITATION"}],
    }
    if degradation is not None:
        pack["degradation"] = degradation
    (host / "pack.json").write_text(json.dumps(pack))
    result = run(
        "namespace_pack", soft=soft,
        extra=("query", "ontology", "--namespaces", "ns:engineering"),
    )
    assert result.returncode == (0 if soft else 2), result.stderr
    report = json.loads(result.stdout)
    assert report["status"] == "empty"
    assert report["reason"] == "ContextPack contains no nodes"
    assert report["degradation"] == [
        *(degradation or []),
        {"scope": "client", "reasons": ["namespace_filtered"]},
    ]
    assert "SYNTHETIC-DROPPED" not in result.stdout
    assert "SYNTHETIC-CITATION" not in result.stdout
    assert result.stderr == ""


def test_should_degrade_without_config_or_on_spawn_failure(mk_client, monkeypatch):
    run, config, host, repo = mk_client
    for soft in (True, False):
        result = subprocess.run(
            [
                sys.executable,
                str(MK_CLIENT),
                "--repo",
                str(repo),
                *(["--soft"] if soft else []),
                "query",
                "ontology",
            ],
            text=True, encoding="utf-8",
            capture_output=True,
        )
        assert result.returncode == (0 if soft else 2), result.stderr
        assert json.loads(result.stdout)["status"] == "unavailable"
    run(extra=("query", "ontology"))
    data = json.loads(config.read_text(encoding="utf-8"))
    data["memory_keeper"]["command"] = ["missing-ontology-mcp-command"]
    config.write_text(json.dumps(data))
    result = subprocess.run(
        [sys.executable, str(MK_CLIENT), "--repo", str(repo), "--soft", "query", "ontology"],
        text=True, encoding="utf-8",
        capture_output=True,
    )
    assert result.returncode == 0, result.stderr
    assert json.loads(result.stdout)["status"] == "unavailable"


def test_should_use_home_config_and_feedback(mk_client, monkeypatch):
    run, config, host, repo = mk_client
    run(extra=("query", "ontology"))
    monkeypatch.delenv("MIR_KNOWLEDGE_SUPPLY_CONFIG")
    result = subprocess.run(
        [sys.executable, str(MK_CLIENT), "--repo", str(repo), "feedback", "federation:42", "used"],
        text=True, encoding="utf-8",
        capture_output=True,
    )
    assert result.returncode == 0, result.stderr
    assert json.loads(result.stdout) == {"node_ref": "federation:42", "verdict": "used"}


def test_should_refuse_repository_config_without_spawning(mk_client, monkeypatch):
    run, config, host, repo = mk_client
    run(extra=("query", "ontology"))
    (host / "pid").unlink()
    local = repo / "knowledge-supply.json"
    local.write_text(config.read_text(encoding="utf-8"))
    monkeypatch.setenv("MIR_KNOWLEDGE_SUPPLY_CONFIG", str(local))
    result = subprocess.run(
        [sys.executable, str(MK_CLIENT), "--repo", str(repo), "--soft", "query", "ontology"],
        text=True, encoding="utf-8",
        capture_output=True,
    )
    assert result.returncode == 0, result.stderr
    assert json.loads(result.stdout)["status"] == "unavailable"
    assert not (host / "pid").exists()


@pytest.mark.parametrize("raw", ["{", "[]", '{"error_cases": null}'])
def test_should_report_invalid_map_in_impact_without_traceback(mapping_repo, raw):
    repo, mapping = mapping_repo
    (repo / ".mir/ontology-map.json").write_text(raw)
    for strict in (False, True):
        result = run_query(
            repo,
            "impact",
            "--paths",
            ".mir/ontology-map.json",
            "--json",
            *(["--strict"] if strict else []),
        )
        assert result.returncode == (1 if strict else 0), result.stderr
        report = json.loads(result.stdout)
        assert not report["ok"] and report["revalidate"]
        assert not result.stderr


@pytest.mark.parametrize("section", ["relations", "domain"])
def test_should_reject_wildcard_array_even_for_unrestricted_relation(contract11, section):
    repo, mapping, contract = contract11
    mapping["relations"][0].update(common="depends_on", **{"from": ["*"], "to": "*"})
    at = "/relations/0/from"
    if section == "domain":
        mapping["domain"]["relations"] = mapping["relations"]
        mapping["relations"] = []
        at = "/domain" + at
    result = run_mapping(repo, mapping, "--contract", str(contract), "--json")
    assert result.returncode == 1
    assert any(
        e["pointer"].startswith(at) for e in json.loads(result.stdout)["errors"]
    )


def test_should_use_head_when_git_diff_base_is_omitted(mapping_repo, monkeypatch, capsys):
    import importlib.util

    repo, mapping = mapping_repo
    run_mapping(repo, mapping)
    spec = importlib.util.spec_from_file_location("ontology_checker", CHECKER)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    calls = []

    def fake_git(args, **kwargs):
        calls.append(args)
        return subprocess.CompletedProcess(args, 0, b"check.py\0", b"")

    monkeypatch.setattr(module.subprocess, "run", fake_git)
    monkeypatch.setattr(module, "worktree_diff", lambda argv, root: fake_git(argv))
    assert module.main(["impact", "--repo", str(repo), "--git-diff", "--json"]) == 0
    assert calls[0][-2:] == ["HEAD", "--"]
    assert json.loads(capsys.readouterr().out)["checks_to_run"] == ["check.py:2"]


@pytest.mark.parametrize("mode", ["empty_object", "empty_content"])
def test_should_report_empty_mcp_result(mk_client, mode):
    run, config, host, repo = mk_client
    result = run(mode, extra=("query", "ontology"))
    assert result.returncode == 0, result.stderr
    assert json.loads(result.stdout)["status"] == "empty"


def test_should_run_client_from_isolated_skill_copy(mk_client, tmp_path):
    import shutil

    run, config, host, repo = mk_client
    run(extra=("query", "ontology"))
    isolated = tmp_path / "isolated"
    shutil.copytree(SKILL, isolated)
    result = subprocess.run(
        [
            sys.executable,
            str(isolated / "scripts/mk_query.py"),
            "--repo",
            str(repo),
            "query",
            "ontology",
        ],
        cwd=host,
        text=True, encoding="utf-8",
        capture_output=True,
        timeout=8,
    )
    assert result.returncode == 0, result.stderr
    assert json.loads(result.stdout)["nodes"]


def test_should_use_only_python39_stdlib_in_mk_client():
    tree = ast.parse(MK_CLIENT.read_text(encoding="utf-8"), feature_version=(3, 9))
    allowed = {
        "__future__",
        "argparse",
        "json",
        "math",
        "os",
        "pathlib",
        "pwd",
        "queue",
        "signal",
        "subprocess",
        "sys",
        "threading",
    }
    for node in ast.walk(tree):
        if isinstance(node, ast.Import):
            assert all(alias.name.split(".")[0] in allowed for alias in node.names)
        elif isinstance(node, ast.ImportFrom):
            assert node.module.split(".")[0] in allowed


def test_should_include_paths_when_staged_and_unstaged_edits_cancel(mapping_repo):
    import os

    repo, mapping = mapping_repo
    run_mapping(repo, mapping)
    env = {**os.environ, "GIT_INDEX_FILE": str(repo / ".git/fixture-index")}

    def git(*args):
        return subprocess.run(
            ["git", "-C", str(repo), *args], env=env, text=True, encoding="utf-8",
            capture_output=True, check=True,
        ).stdout.strip()

    git("init", "-q")
    git("add", ".")
    git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
        "-c", "commit.gpgsign=false", "commit", "-qm", "Fixture baseline")
    tree = "HEAD"
    original = (repo / "model.md").read_text(encoding="utf-8")
    (repo / "model.md").write_text("staged different text")
    git("add", "model.md")
    (repo / "model.md").write_text(original)
    result = subprocess.run(
        [sys.executable, str(CHECKER), "impact", "--repo", str(repo), "--git-diff", tree, "--json"],
        env=env,
        text=True, encoding="utf-8",
        capture_output=True,
    )
    assert result.returncode == 0, result.stderr
    assert "model.md" in json.loads(result.stdout)["changed_paths"]


def test_should_treat_planned_check_as_an_ordinary_ref(mapping_repo):
    repo, mapping = mapping_repo
    (repo / "check.py").write_text("def future_check(): pass\n")
    mapping["error_cases"][0].update(status="planned", check="check.py#future_check")
    assert run_mapping(repo, mapping).returncode == 0
    result = run_query(repo, "impact", "--paths", "model.md", "--strict", "--json")
    assert result.returncode == 0, result.stdout
    assert json.loads(result.stdout)["stale_refs"] == []
    assert json.loads(result.stdout)["checks_to_run"] == []


def test_should_preserve_refusal_even_with_empty_nodes(mk_client):
    run, config, host, repo = mk_client
    result = run("refusal_empty", extra=("query", "ontology", "--namespaces", "ns:personal"))
    assert result.returncode == 0, result.stderr
    assert json.loads(result.stdout) == {
        "status": "refused",
        "reason": "personal namespace is unavailable",
        "namespace": "ns:personal",
        "nodes": [],
    }


def test_should_preserve_legacy_binding_ref_validation(mapping_repo):
    repo, mapping = mapping_repo
    mapping["knowledge_supply"]["binding"] = "on_demand_stdio"
    result = run_mapping(repo, mapping)
    assert result.returncode == 1
    assert "ref path does not exist" in result.stdout


def test_should_report_deleted_map_as_strict_validation_failure(mapping_repo):
    repo, mapping = mapping_repo
    for strict in (False, True):
        result = run_query(
            repo,
            "impact",
            "--paths",
            ".mir/ontology-map.json",
            "--json",
            *(["--strict"] if strict else []),
        )
        assert result.returncode == (1 if strict else 0), result.stdout
        report = json.loads(result.stdout)
        assert report["revalidate"] and not report["ok"]


def test_should_fall_back_to_account_home_when_home_is_an_agent_home(tmp_path, monkeypatch):
    import importlib.util
    import types

    pytest.importorskip("pwd", reason="Account-home fallback uses the POSIX account database")
    agent_home = tmp_path / "agent-home"
    agent_home.mkdir()
    account = tmp_path / "account"
    (account / ".mir").mkdir(parents=True)
    (account / ".mir/knowledge-supply.json").write_text(
        json.dumps(
            {"memory_keeper": {"command": [sys.executable, "-c", "pass"], "cwd": str(account)}}
        )
    )
    repo = tmp_path / "repo"
    repo.mkdir()
    monkeypatch.setenv("HOME", str(agent_home))
    monkeypatch.delenv("MIR_KNOWLEDGE_SUPPLY_CONFIG", raising=False)
    spec = importlib.util.spec_from_file_location("mk_query_home", MK_CLIENT)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    monkeypatch.setattr(
        module.pwd, "getpwuid", lambda uid: types.SimpleNamespace(pw_dir=str(account))
    )
    command, _cwd, timeout = module.load_config(repo.resolve())
    assert command == [sys.executable, "-c", "pass"]
    assert timeout == 30


def test_should_not_pass_secrets_or_unrelated_environment_to_the_server(mk_client, monkeypatch):
    run, config, host, repo = mk_client
    monkeypatch.setenv("OMLX_API_KEY", "fixture-secret")
    monkeypatch.setenv("SOME_SERVICE_TOKEN", "fixture-secret")
    result = run(extra=("query", "ontology"))
    assert result.returncode == 0, result.stderr
    names = set(json.loads((host / "env.json").read_text(encoding="utf-8")))
    assert "PATH" in names
    assert not names & {"OMLX_API_KEY", "SOME_SERVICE_TOKEN", "MIR_KNOWLEDGE_SUPPLY_CONFIG"}


def test_should_return_pack_when_sandbox_denies_signalling_the_reaped_group(tmp_path, monkeypatch):
    import importlib.util
    import os

    if os.name != "posix":
        pytest.skip("Process-group signalling is POSIX-only")

    # Under the Codex seatbelt, killpg on a group whose leader has exited fails with
    # EPERM instead of ESRCH; cleanup must not turn a delivered pack into "unavailable".
    monkeypatch.chdir(tmp_path)
    spec = importlib.util.spec_from_file_location("mk_query_eperm", MK_CLIENT)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)

    def deny(pid, sig):
        raise PermissionError(1, "Operation not permitted")

    monkeypatch.setattr(module.os, "killpg", deny)
    result = module.call(
        [sys.executable, str(FAKE_MCP), "normal"], str(tmp_path), 5,
        "federation_serve", {"query": "ontology"}, "repo-agent",
    )
    assert result["schema_version"] == "mir-context-pack-v1"


@pytest.mark.parametrize("field", [
    ("canonical_index", 0), ("concepts", "Artifact", "local", 0, "ref"),
    ("vocabularies", 0, "ref"), ("relations", 0, "ref"),
    ("domain", "concepts", 0, "ref"), ("domain", "relations", 0, "ref"),
    ("domain", "invariants", 0, "ref"), ("questions", 0, "evidence", 0),
    ("error_cases", 0, "check"), ("knowledge_supply", "binding"), ("entrypoints", 0),
    ("domain", "identity_schemes", 0, "ref"),
])
def test_should_reject_unresolved_symbols_in_every_ref_field(mapping_repo, field):
    repo, mapping = mapping_repo
    mapping["domain"]["identity_schemes"] = [{"ref": "model.md#Model"}]
    cursor = mapping
    for key in field[:-1]:
        cursor = cursor[key]
    cursor[field[-1]] = "check.py#missing_symbol"
    result = run_mapping(repo, mapping, "--json")
    assert result.returncode == 1, result.stdout
    assert any("symbol anchor not found" in e["message"]
               for e in json.loads(result.stdout)["errors"])


@pytest.mark.parametrize("source, anchor", [
    *((f"{keyword} anchor_name() {{}}\n", "anchor_name") for keyword in
      ("def", "class", "function", "const", "let", "var", "interface", "type", "enum",
       "struct", "fn", "func", "val", "fun")),
    ("anchor_name = 1\n", "anchor_name"), ("anchor_name: str\n", "anchor_name"),
    ("async def test_anchor_name(): pass\n", "test_anchor_name"),
    ('test("anchor name", () => {});\n', "anchor name"),
    ("## Anchor heading ##\n", "Anchor heading"),
    ('{"anchor_name": 1}\n', "anchor_name"),
    ('anchor_name = "value"\n', "anchor_name"),
    ('[anchor.table]\n', "anchor.table"),
    ('[[anchor.table]]\n', "anchor.table"),
])
def test_should_resolve_declarations_and_reject_removed_symbols(mapping_repo, source, anchor):
    repo, mapping = mapping_repo
    suffix = ".md" if source.startswith("##") else ".json" if source.startswith("{") else ".txt"
    target = repo / ("symbols" + suffix)
    target.write_text(source)
    mapping["entrypoints"] = [target.name + "#" + anchor]
    valid = run_mapping(repo, mapping, "--json")
    assert valid.returncode == 0, valid.stdout
    # Mentioning the name as prose/comment must not keep a moved definition valid.
    target.write_text('// "' + anchor + '": only an old comment\n')
    missing = run_mapping(repo, mapping, "--json")
    assert missing.returncode == 1, missing.stdout


def test_should_report_legacy_lines_as_information_without_warnings(mapping_repo):
    repo, mapping = mapping_repo
    report = json.loads(run_mapping(repo, mapping, "--json").stdout)
    assert report["errors"] == report["warnings"] == []
    assert report["line_ref_count"] == 2
    assert "INFO 2 line-number refs" in run_mapping(repo, mapping).stdout


@pytest.mark.parametrize("anchor", ["", "test_missing"])
def test_should_reject_empty_or_unresolved_covered_symbols(mapping_repo, anchor):
    repo, mapping = mapping_repo
    (repo / "check.py").write_text("# test_missing is only a comment\ndef test_x(): pass\n")
    mapping["error_cases"][0]["check"] = "check.py#" + anchor
    result = run_mapping(repo, mapping)
    assert result.returncode == 1, result.stdout
    assert "symbol anchor not found" in result.stdout


@pytest.mark.parametrize("kind", ["line", "symbol"])
def test_should_reanchor_changed_lines_and_resolve_changed_symbols(mapping_repo, kind):
    repo, mapping = mapping_repo
    mapping["vocabularies"][0]["ref"] = "model.md#Model"
    mapping["error_cases"][0]["check"] = "check.py#test_x"
    mapping["entrypoints"] = ["check.py:1" if kind == "line" else "check.py#test_x"]
    run_mapping(repo, mapping)
    for args in (("init", "-q"), ("add", "."),
                 ("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
                  "-c", "commit.gpgsign=false", "commit", "-qm", "Fixture baseline")):
        subprocess.run(["git", "-C", str(repo), *args], check=True, capture_output=True)
    # An unchanged legacy line stays compatible even under strict Git impact.
    before = run_query(repo, "impact", "--git-diff", "HEAD", "--strict", "--json")
    assert before.returncode == 0, before.stdout
    (repo / "check.py").write_text("# moved down\ndef test_x(): pass\n")
    moved = run_query(repo, "impact", "--git-diff", "HEAD", "--strict", "--json")
    if kind == "line":
        assert moved.returncode == 1, moved.stdout
        assert "re-anchor to a symbol: /entrypoints/0" in moved.stdout
    else:
        assert moved.returncode == 0, moved.stdout
        (repo / "check.py").write_text("def test_other(): pass\n")
        missing = run_query(repo, "impact", "--git-diff", "HEAD", "--strict", "--json")
        assert missing.returncode == 1, missing.stdout
        assert "symbol anchor not found" in missing.stdout



def test_should_not_resolve_python_comments_as_markdown_headings(mapping_repo):
    repo, mapping = mapping_repo
    (repo / "check.py").write_text("# removed_name\ndef test_x(): pass\n")
    mapping["entrypoints"] = ["check.py#removed_name"]
    result = run_mapping(repo, mapping)
    assert result.returncode == 1, result.stdout


@pytest.mark.parametrize("suffix, source, anchor", [
    (".md", "## Authority and scope\n", "authority-and-scope"),
    (".md", "## 6. Component Model\n", "6-component-model"),
    (".md", "## Ninth inspection round (2026-10-12)\n",
     "ninth-inspection-round-2026-10-12"),
    (".md", "## Repeat\n## Repeat\n", "repeat-1"),
    (".md", "## Repeat\n## Repeat-1\n## Repeat\n", "repeat-2"),
    (".json", '{"$defs": {"source_artifact": {}}}', "$defs/source_artifact"),
    (".json", '{"a": {"b": {"c": null}}}', "/a/b/c"),
    (".json", '{"a/b": {"~name": [false]}}', "a~1b/~0name/0"),
    (".json", '{"a/b": {}}', "a~1b"),
    (".kt", "data class AnchorName(val x: Int)\n", "AnchorName"),
    (".kt", "sealed class AnchorName\n", "AnchorName"),
    (".kt", "abstract class AnchorName\n", "AnchorName"),
    (".dart", "final class AnchorName {}\n", "AnchorName"),
    (".kt", "override fun anchorName() {}\n", "anchorName"),
    (".kt", "suspend fun anchorName() {}\n", "anchorName"),
    (".kt", "private suspend fun anchorName() {}\n", "anchorName"),
    (".kt", "internal data class AnchorName(val x: Int)\n", "AnchorName"),
    (".dart", "abstract interface class AnchorName {}\n", "AnchorName"),
    (".dart", "@Deprecated('old') final class AnchorName {}\n", "AnchorName"),
    (".kt", "@Synchronized internal fun <T> anchorName(block: () -> T): T = block()\n",
     "anchorName"),
    (".kt", "object AnchorName {}\n", "AnchorName"),
    (".sh", "anchor_name() {\n  :\n}\n", "anchor_name"),
    (".sh", "anchor_name () {\n  :\n}\n", "anchor_name"),
])
def test_should_resolve_fleet_anchor_forms_and_reject_mentions(
    mapping_repo, suffix, source, anchor,
):
    repo, mapping = mapping_repo
    target = repo / ("fleet" + suffix)
    mapping["entrypoints"] = [target.name + "#" + anchor]
    target.write_text(source)
    valid = run_mapping(repo, mapping, "--json")
    assert valid.returncode == 0, valid.stdout
    if suffix == ".sh":
        for declaration in ("function anchor_name {", "function anchor_name() {"):
            target.write_text(declaration + "\n  :\n}\n")
            assert run_mapping(repo, mapping).returncode == 0
    # Removal must invalidate the same anchor, even if a comment/prose still mentions it.
    mentions = ([f"Prose mentions {anchor}.\n",
                 f"<!--\n{source}\n-->\n", f"```md\n{source}\n```\n"] if suffix == ".md"
                else [json.dumps({"mention": anchor}),
                      '{"elsewhere": {"c": null}, "a": {"b": {"wrong": null}}}']
                if suffix == ".json" else [f"# {anchor}\n", f"// {source}"])
    if suffix in (".kt", ".dart"):
        mentions.extend([f"/*\n{source}\n*/\n",
                         f"A class {anchor} appears in prose.\n"])
    for mention in mentions:
        target.write_text(mention)
        missing = run_mapping(repo, mapping, "--json")
        assert missing.returncode == 1, (mention, missing.stdout)
        assert "symbol anchor not found" in missing.stdout
    # Prefix names and malformed/out-of-range pointers must never count as the exact anchor.
    invalid = ("/a/b/../c", "/a/b/c/child", "a~2b/~0name/0", "a~1b/~0name/01",
               "a~1b/~0name/-", "a~1b/~0name/1") if suffix == ".json" else (anchor + "_missing",)
    target.write_text(source)
    for missing_anchor in invalid:
        mapping["entrypoints"] = [target.name + "#" + missing_anchor]
        assert run_mapping(repo, mapping).returncode == 1


@pytest.mark.parametrize("source", ["docs/adr-091.md", "src/consumer.py"])
def test_should_select_declared_invariant_checks_without_execution(
    mapping_repo, source, monkeypatch,
):
    repo, mapping = mapping_repo
    target = repo / source
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_text("# Definition\n")
    (repo / "unaffected.md").write_text("# Other\n")
    (repo / "checks.py").write_text(
        "from pathlib import Path\nPath('ran-invariant').touch()\n"
        "def test_invariant(): pass\ndef test_other(): pass\n"
    )
    check = "checks.py#test_invariant"
    mapping["domain"]["invariants"] = [
        {"ref": source, "check": check},
        {"ref": source, "check": check},
        {"ref": "unaffected.md", "check": "checks.py#test_other"},
        {"ref": source},
    ]
    run_mapping(repo, mapping)
    # Exercise the byte-copied consumer runner against the candidate checker too.
    runner = repo / "scripts/mir_ontology.py"
    runner.parent.mkdir()
    runner.write_bytes((SKILL / "scripts/mir_ontology_runner.py").read_bytes())
    monkeypatch.setenv("MIR_ONTOLOGY_CHECKER", str(CHECKER))
    result = subprocess.run(
        [sys.executable, str(runner), "impact", "--paths", source, "--strict", "--json"],
        capture_output=True, text=True, encoding="utf-8",
    )
    assert result.returncode == 0, result.stdout
    report = json.loads(result.stdout)
    assert report["checks_to_run"] == [check]
    assert report["undeclared_check_links"] == [{
        "pointer": "/domain/invariants/3", "ref": source,
        "message": "no check declared; no test link inferred",
    }]
    assert not (repo / "ran-invariant").exists()


@pytest.mark.parametrize("check", ["missing.py#test_x", ".", 7])
def test_should_reject_invalid_declared_invariant_check(mapping_repo, check):
    repo, mapping = mapping_repo
    mapping["domain"]["invariants"][0]["check"] = check
    result = run_mapping(repo, mapping, "--json")
    assert result.returncode == 1, result.stdout
    assert any(e["pointer"] == "/domain/invariants/0/check"
               for e in json.loads(result.stdout)["errors"])


@pytest.fixture
def handoff_repo(mapping_repo):
    repo, mapping = mapping_repo
    run_mapping(repo, mapping)

    def git(*args):
        return subprocess.run(
            ["git", "-C", str(repo), *args], check=True, capture_output=True,
            text=True, encoding="utf-8",
        ).stdout.strip()

    git("init", "-q")
    # Pins compare working bytes with Git blobs, independently of host autocrlf defaults.
    git("config", "core.autocrlf", "false")
    git("add", ".")
    git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
        "commit", "-qm", "fixture")
    (repo / "later.md").write_text("Later unrelated change.\n")
    git("add", "later.md")
    git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
        "commit", "-qm", "unrelated change")
    return repo, git("rev-parse", "HEAD")


def handoff_command(repo, *args):
    return subprocess.run(
        [sys.executable, str(CHECKER), "mapping", "--repo", str(repo),
         "--contract", str(repo / "legacy-contract.json"), *args],
        capture_output=True, text=True, encoding="utf-8",
    )


@pytest.mark.parametrize("json_output", [False, True])
@pytest.mark.parametrize("modified", [False, True])
def test_should_supply_handoff_pins_and_preserve_existing_output(
    handoff_repo, json_output, modified,
):
    from datetime import UTC, datetime

    repo, head = handoff_repo
    source = repo / "model.md"
    if modified:
        source.write_bytes(source.read_bytes() + b"\r\ncurrent bytes\r\n")
    args = ["--json"] if json_output else []
    baseline = handoff_command(repo, *args)
    before = datetime.now(UTC)
    result = handoff_command(repo, *args, "--handoff", "model.md", str(repo / "check.py"))
    after = datetime.now(UTC)
    assert result.returncode == baseline.returncode == 0, result.stderr
    if json_output:
        report = json.loads(result.stdout)
        block = report.pop("handoff")
        assert json.dumps(report) + "\n" == baseline.stdout
    else:
        prefix, raw = result.stdout.split("handoff pins:\n", 1)
        assert prefix == baseline.stdout
        expected = json.loads(handoff_command(repo, "--json").stdout)
        assert baseline.stdout == (
            "INFO 2 line-number refs (1.x compatibility)\n"
            f"INFO mapping .mir/ontology-map.json sha256 {expected['mapping_sha256']}; "
            f"contract mir.common-semantics sha256 {expected['contract_sha256']}\n"
            "0 errors, 0 warnings; contract 1.0.0, mapping 1.0.0\n"
        )
        block = json.loads(raw)
    assert block["repository_root"] == str(repo.resolve())
    assert block["head"] == head
    assert block["dirty"] is modified
    assert before <= datetime.fromisoformat(block["observed_at"].replace("Z", "+00:00")) <= after
    assert block["unknowns"] == []
    source_revision = subprocess.run(
        ["git", "-C", str(repo), "rev-parse", "HEAD^"],
        check=True, capture_output=True, text=True, encoding="utf-8",
    ).stdout.strip()
    assert source_revision != head
    assert block["sources"] == [
        {"path": name, "revision": source_revision, "revision_kind": "last_change_commit",
         "sha256": hashlib.sha256((repo / name).read_bytes()).hexdigest(),
         "modified_vs_head": modified if name == "model.md" else False}
        for name in ("model.md", "check.py")
    ]
    for key, value in json.loads(handoff_command(repo, "--json").stdout).items():
        if key.startswith(("mapping_", "contract_")):
            assert block[key] == value


@pytest.mark.parametrize("json_output", [False, True])
def test_should_list_unknown_handoff_paths_without_failing(handoff_repo, json_output):
    repo, _ = handoff_repo
    (repo / "new.md").write_bytes(b"untracked\r\n")
    outside = repo.parent / "outside.md"
    outside.write_text("outside")
    (repo / "escape.md").symlink_to(outside)
    result = handoff_command(
        repo, *(["--json"] if json_output else []), "--handoff",
        "new.md", "missing.md", str(outside), "escape.md",
    )
    assert result.returncode == 0, result.stdout + result.stderr
    block = (json.loads(result.stdout)["handoff"] if json_output
             else json.loads(result.stdout.split("handoff pins:\n", 1)[1]))
    assert block["dirty"] is True
    assert block["sources"][0]["revision"] == "untracked"
    assert block["sources"][0]["sha256"] == hashlib.sha256(b"untracked\r\n").hexdigest()
    assert len(block["sources"]) == 4
    for source in block["sources"][1:]:
        assert source["sha256"] is None
        assert any(source["path"] in reason for reason in block["unknowns"])


@pytest.mark.parametrize("git_state", ["unavailable", "not-a-repo", "unborn"])
def test_should_report_unknown_git_pins_without_failing(mapping_repo, monkeypatch, git_state):
    repo, mapping = mapping_repo
    run_mapping(repo, mapping)
    if git_state == "unavailable":
        monkeypatch.setenv("PATH", "")
    elif git_state == "unborn":
        subprocess.run(["git", "init", "-q", str(repo)], check=True, capture_output=True)
    result = handoff_command(repo, "--json", "--handoff", "model.md")
    assert result.returncode == 0, result.stdout + result.stderr
    block = json.loads(result.stdout)["handoff"]
    assert block["head"] is None
    expected_digest = hashlib.sha256((repo / "model.md").read_bytes()).hexdigest()
    assert block["sources"][0]["sha256"] == expected_digest
    assert any("head" in reason for reason in block["unknowns"])
    if git_state != "unborn":
        assert block["dirty"] is None
        assert block["sources"][0]["revision"] is None


@pytest.mark.parametrize("consumer", [False, True])
def test_should_forward_handoff_through_both_shims(mapping_repo, monkeypatch, consumer):
    repo, mapping = mapping_repo
    if consumer:
        run_mapping(repo, mapping)
        runner = repo / "scripts/mir_ontology.py"
        runner.parent.mkdir()
        runner.write_bytes((SKILL / "scripts/mir_ontology_runner.py").read_bytes())
    else:
        repo = ROOT
        runner = ROOT / "scripts/mir_ontology.py"
    monkeypatch.setenv("MIR_ONTOLOGY_CHECKER", str(CHECKER))
    result = subprocess.run(
        [sys.executable, str(runner), "mapping", "--json", "--handoff", "scripts/mir_ontology.py"],
        capture_output=True, text=True, encoding="utf-8",
    )
    assert result.returncode == 0, result.stdout + result.stderr
    block = json.loads(result.stdout)["handoff"]
    assert block["repository_root"] == str(repo.resolve())
    assert_h1_inventory(block, ["scripts/mir_ontology.py"])
    assert block["sources"][0]["sha256"] == hashlib.sha256(runner.read_bytes()).hexdigest()


def test_should_name_handoff_pin_command_in_skill():
    handoff = (
        (SKILL / "SKILL.md").read_text(encoding="utf-8")
        .split("## Handoff", 1)[1].split("\n## ", 1)[0]
    )
    assert "`python3 scripts/mir_ontology.py mapping --handoff <paths>`" in handoff


@pytest.mark.parametrize("missing_map", [False, True])
def test_should_allow_handoff_without_paths_and_preserve_validation_exit(mapping_repo, missing_map):
    repo, mapping = mapping_repo
    run_mapping(repo, mapping)
    if missing_map:
        (repo / ".mir/ontology-map.json").unlink()
    baseline = handoff_command(repo, "--json")
    result = handoff_command(repo, "--json", "--handoff")
    assert result.returncode == baseline.returncode == (2 if missing_map else 0)
    report = json.loads(result.stdout)
    block = report.pop("handoff")
    assert report == json.loads(baseline.stdout)
    assert block["sources"] == []
    if missing_map:
        assert block["mapping_sha256"] is None
        assert any("mapping_sha256" in reason for reason in block["unknowns"])


# H1 Y1: inventories describe availability, never verification or permission.
def assert_h1_inventory(block, requested):
    inventory = block["pin_inventory"]
    assert len({item["pointer"] for item in inventory}) == len(inventory)
    expected = {
        "/repository_root": ("repository_root", "path", True),
        "/head": ("head", "commit", True),
        "/mapping_path": ("mapping.identity", "path", True),
        "/mapping_version": ("mapping.version", "version", True),
        "/mapping_sha256": ("mapping.digest", "sha256", True),
        "/contract_id": ("contract.identity", "id", True),
        "/contract_version": ("contract.version", "version", True),
        "/contract_sha256": ("contract.digest", "sha256", True),
    }
    for index in range(len(requested)):
        expected[f"/sources/{index}/sha256"] = (f"sources[{index}].digest", "sha256", True)
        expected[f"/sources/{index}/revision"] = (
            f"sources[{index}].revision", "last_change_commit", False,
        )
    assert {item["pointer"] for item in inventory} == set(expected)
    for item in inventory:
        pin, kind, required = expected[item["pointer"]]
        assert (item["pin"], item["kind"], item["required"]) == (pin, kind, required)
        value = block
        for token in item["pointer"].strip("/").split("/"):
            if isinstance(value, list):
                value = value[int(token)] if int(token) < len(value) else None
            else:
                value = value.get(token) if isinstance(value, dict) else None
        available = value not in (None, "", "untracked")
        assert item["availability"] == ("available" if available else "unknown")
        assert set(item) == {"pin", "pointer", "kind", "required", "availability"}
        if required and not available:
            assert any(pin + ":" in reason for reason in block["unknowns"])
        if available and kind in ("commit", "last_change_commit", "sha256"):
            assert len(value) == (64 if kind == "sha256" else 40)
    for source in block["sources"]:
        assert source.get("revision_kind") == (
            "last_change_commit" if source["revision"] not in (None, "untracked") else None
        )


@pytest.mark.parametrize("state", ["tracked", "untracked", "missing", "outside", "symlink"])
def test_should_inventory_h1_sources_with_text_json_parity(handoff_repo, state):
    repo, _ = handoff_repo
    source = repo / "source with spaces.md"
    source.write_bytes(b"original\n")
    if state == "tracked":
        subprocess.run(["git", "-C", str(repo), "add", source.name], check=True)
        subprocess.run([
            "git", "-C", str(repo), "-c", "user.name=Fixture", "-c",
            "user.email=fixture@example.invalid", "commit", "-qm", "space path",
        ], check=True, capture_output=True)
    source.write_bytes(b"modified\r\nbytes\r\n")
    if state == "missing":
        source.unlink()
    elif state in ("outside", "symlink"):
        outside = repo.parent / "outside with spaces.md"
        outside.write_bytes(b"excluded synthetic bytes")
        source.unlink()
        if state == "symlink":
            source.symlink_to(outside)
        else:
            source = outside
    paths = [str(source)]
    before = {p.relative_to(repo): p.read_bytes() for p in repo.rglob("*") if p.is_file()}
    text = handoff_command(repo, "--handoff", *paths)
    result = handoff_command(repo, "--json", "--handoff", *paths)
    assert result.returncode == text.returncode == 0
    block = json.loads(result.stdout)["handoff"]
    text_block = json.loads(text.stdout.split("handoff pins:\n", 1)[1])
    assert_h1_inventory(block, paths)
    block.pop("observed_at")
    text_block.pop("observed_at")
    assert block == text_block
    if state in ("tracked", "untracked"):
        assert block["sources"][0]["sha256"] == hashlib.sha256(source.read_bytes()).hexdigest()
    else:
        assert block["sources"][0]["sha256"] is None
    after = {p.relative_to(repo): p.read_bytes() for p in repo.rglob("*") if p.is_file()}
    assert before == after


@pytest.mark.parametrize(
    "state", ["missing-map", "no-git", "unborn", "no-sources", "no-git-binary"],
)
def test_should_inventory_h1_unavailable_and_zero_source_cases(mapping_repo, monkeypatch, state):
    repo, mapping = mapping_repo
    run_mapping(repo, mapping)
    if state == "missing-map":
        (repo / ".mir/ontology-map.json").unlink()
    elif state == "unborn":
        subprocess.run(["git", "init", "-q", str(repo)], check=True, capture_output=True)
    elif state == "no-git-binary":
        monkeypatch.setenv("PATH", "")
    paths = [] if state == "no-sources" else ["model.md", "missing source.md"]
    baseline = handoff_command(repo, "--json")
    result = handoff_command(repo, "--json", "--handoff", *paths)
    assert result.returncode == baseline.returncode == (2 if state == "missing-map" else 0)
    report = json.loads(result.stdout)
    block = report.pop("handoff")
    assert report == json.loads(baseline.stdout)
    assert_h1_inventory(block, paths)


def test_should_finalize_h1_inventory_when_root_resolution_fails():
    import importlib.util

    spec = importlib.util.spec_from_file_location("h1_checker", CHECKER)
    checker = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(checker)

    class UnresolvedRoot:
        def resolve(self):
            raise OSError("synthetic root unavailable")

    report = dict.fromkeys(("mapping_path", "mapping_version", "mapping_sha256",
                            "contract_id", "contract_version", "contract_sha256"))
    paths = ["task source.md", "second.md"]
    block = checker.handoff_pins(UnresolvedRoot(), paths, report)
    assert_h1_inventory(block, paths)
    assert any("synthetic root unavailable" in reason for reason in block["unknowns"])
    assert checker.finalize_handoff_pins(block, paths) == block


@pytest.mark.parametrize("rule", [
    "without abbreviation or manual retyping", "last-change commit", "Neither is a Git blob ID",
    "list each unavailable root, HEAD, task source", "otherwise retain `parent-supplied`",
    "Keep operative requirements within owner authority", "entire forwarded artifact",
    "headings, quotes, examples and enclosing instructions", "without reproducing excluded content",
])
def test_should_state_h1_whole_envelope_and_permission_rules(rule):
    guide = " ".join((SKILL / "references/knowledge-supply.md").read_text(encoding="utf-8").split())
    assert rule in guide
    allowed, forbidden = "SYNTHETIC_ALLOWED", "SYNTHETIC_EXCLUDED"
    artifact = f"Heading: {allowed}\n[Excluded content omitted under owner scope.]"
    assert allowed in artifact and forbidden not in artifact
    # Static guidance coverage only; this does not establish actual agent adherence.


@pytest.mark.parametrize("package", ["core", "mcp"])
def test_real_git_private_index_binary_attributes(package, tmp_path):
    import importlib.util
    import os
    import shutil
    import threading
    import time
    from types import SimpleNamespace

    script = (CHECKER if package == "core" else
              ROOT / "plugins/mir-mcp/ontology/scripts/ontology_check.py")
    spec = importlib.util.spec_from_file_location("private_index_checker", script)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    repo = tmp_path / "repo"
    repo.mkdir()
    def git(*args, cwd=repo):
        return subprocess.run(
            ["git", "-C", str(cwd), *args], capture_output=True, check=True).stdout
    git("init", "-q")
    git("config", "core.hooksPath", "/dev/null")
    (repo / ".gitattributes").write_text("tracked-*1 binary\ntracked-*2 -diff\n")
    files = [repo / f"tracked-{i:04}" for i in range(3000)]
    for path in files:
        path.write_bytes(b"source\0" if path.name.endswith("0") else b"source\n")
    git("add", ".")
    base = git("write-tree").decode().strip()
    index = repo / ".git/index"
    before, mtime = index.read_bytes(), index.stat().st_mtime_ns
    for edited in [False, True]:
        for path in files:
            later = time.time_ns() + 2_000_000_000
            os.utime(path, ns=(later, later))
        if edited:
            for path in files[:3]:
                path.write_bytes(b"edited\0")
        reference = tmp_path / ("edited" if edited else "stat")
        shutil.copytree(repo, reference, copy_function=shutil.copy2)
        expected = git("diff", "--no-ext-diff", "--no-textconv", "--no-renames",
                       "--name-only", "-z", "--", cwd=reference).decode().split("\0")
        seen, stop = [], threading.Event()
        def observe(stop=stop, seen=seen):
            while not stop.is_set():
                if (repo / ".git/index.lock").exists():
                    seen.append(True)
                time.sleep(0.0001)
        watcher = threading.Thread(target=observe)
        watcher.start()
        try:
            actual = module.changed_paths(SimpleNamespace(paths=None, git_diff=base), repo)
        finally:
            stop.set()
            watcher.join()
        assert actual == sorted(set(expected) - {""})
        assert not seen
        assert index.read_bytes() == before
        assert index.stat().st_mtime_ns == mtime


@pytest.mark.parametrize("absent", [False, True])
def test_private_index_descriptor_timestamp_and_cleanup(tmp_path, monkeypatch, absent):
    import importlib.util
    import os
    import time
    spec = importlib.util.spec_from_file_location("index_checker", CHECKER)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    source = tmp_path / ("index\n" if os.name != "nt" else "index")
    if not absent:
        source.write_bytes(b"synthetic index bytes")
        stamp = time.time_ns() - 123456789
        os.utime(source, ns=(stamp, stamp))
    monkeypatch.setenv("GIT_INDEX_FILE", "inherited")
    monkeypatch.setenv("MARKER", "kept")
    with pytest.raises(RuntimeError, match="cancel"):
        with module.private_git_index(tmp_path, time.monotonic() + 10,
                                      lambda: os.fsencode(source) + b"\n") as env:
            private = Path(env["GIT_INDEX_FILE"])
            assert env["MARKER"] == "kept"
            assert os.environ["GIT_INDEX_FILE"] == "inherited"
            assert private.with_suffix(".lock").exists()
            assert not private.parent.is_relative_to(tmp_path)
            if os.name != "nt":
                assert private.parent.stat().st_mode & 0o777 == 0o700
            if absent:
                assert not private.exists()
            else:
                assert private.read_bytes() == source.read_bytes()
                assert private.stat().st_mtime_ns == source.stat().st_mtime_ns
            raise RuntimeError("cancel")
    assert not private.parent.exists()


def test_private_index_setup_failure_and_deadline(tmp_path):
    import importlib.util
    import os
    import time
    spec = importlib.util.spec_from_file_location("index_checker", CHECKER)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    with pytest.raises(OSError):
        with module.private_git_index(tmp_path, time.monotonic() + 10,
                                      lambda: os.fsencode(tmp_path) + b"\n"):
            pytest.fail("setup error yielded an index")
    with pytest.raises(subprocess.TimeoutExpired):
        with module.private_git_index(tmp_path, time.monotonic() - 1,
                                      lambda: os.fsencode(tmp_path / "absent") + b"\n"):
            pytest.fail("expired deadline yielded an index")
