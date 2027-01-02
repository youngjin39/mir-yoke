from __future__ import annotations

import json
from copy import deepcopy
from pathlib import Path

from jsonschema import Draft202012Validator

ROOT = Path(__file__).resolve().parents[1]
FIXTURES = ROOT / "native/handoff-packet/tests/fixtures/kit-record"
SCHEMA = ROOT / "recipes/project-agent-kit/project-agent-kit.schema.json"


def test_kit_record_fixtures_match_schema_and_python_rewrite() -> None:
    schema = json.loads(SCHEMA.read_bytes())
    Draft202012Validator.check_schema(schema)
    validator = Draft202012Validator(schema)
    original = (FIXTURES / "form3.json").read_bytes()
    central = (FIXTURES / "form4.json").read_bytes()
    form3, form4 = json.loads(original), json.loads(central)

    for expected_version, data, record in ((3, original, form3), (4, central, form4)):
        validator.validate(record)
        assert record["schema_version"] == expected_version
        assert (json.dumps(record, indent=2, ensure_ascii=False) + "\n").encode() == data

    assert form3.keys() == form4.keys()
    assert {key for key in form3 if form3[key] != form4[key]} == {
        "schema_version",
        "common_harness",
    }

    expected = json.loads(original)
    expected["schema_version"] = 4
    common = expected["common_harness"]
    expected["common_harness"] = {"delivery": "plugin", **common}
    common["paths"]["lifecycle_sources"] = ["harness/project-hooks.json"]
    del common["paths"]["generated_hooks"]
    del common["commands"]["hook_render"]
    del common["commands"]["hook_parity"]
    assert (json.dumps(expected, indent=2, ensure_ascii=False) + "\n").encode() == central


def test_schema_accepts_each_record_that_init_writes_and_no_mixture() -> None:
    """The Rust tests hold `mir init` to these records, byte for byte."""
    validator = Draft202012Validator(json.loads(SCHEMA.read_bytes()))
    records = {
        name: json.loads((FIXTURES / f"{name}.json").read_bytes())
        for name in ("form3", "form4", "form5", "partial", "partial-project")
    }
    refused = {name: error.message for name, record in records.items()
               if (error := next(validator.iter_errors(record), None))}
    assert refused == {}

    def changed(name: str, change) -> dict:
        record = deepcopy(records[name])
        change(record, record["common_harness"]["paths"], record["common_harness"]["commands"])
        return record

    stock, kept = records["form3"]["common_harness"], records["partial"]["common_harness"]
    revision = records["form3"]["provider"]["revision"]
    wrong = {
        "a partial record of form 4": changed(
            "partial-project",
            lambda record, _, __: (record.update(schema_version=4),
                                   record["provider"].pop("console_delivery"))),
        "without the local definition": changed(
            "partial", lambda _, paths, __: paths["lifecycle_sources"].pop()),
        "the render command of form 3": changed(
            "partial", lambda _, __, commands: commands.update(
                hook_render=stock["commands"]["hook_render"])),
        "without the parity command": changed(
            "partial", lambda _, __, commands: commands.pop("hook_parity")),
        "without the generated hooks": changed(
            "partial", lambda _, paths, __: paths.pop("generated_hooks")),
        "without the delivery": changed(
            "partial", lambda record, _, __: record["common_harness"].pop("delivery")),
        "an account wrapper with a revision": changed(
            "partial", lambda record, _, __: record["provider"].update(revision=revision)),
        "an own wrapper without a revision": changed(
            "partial-project", lambda record, _, __: record["provider"].pop("revision")),
        "an own wrapper without local hooks": changed(
            "form5", lambda record, _, __: record["provider"].update(
                console_delivery="project", revision=revision)),
        "form 5 with one local command": changed(
            "form5", lambda _, __, commands: commands.update(
                hook_render=kept["commands"]["hook_render"])),
        "form 3 with the local definition": changed(
            "form3", lambda _, __, commands: commands.update(
                hook_parity=kept["commands"]["hook_parity"])),
    }
    assert [name for name, record in wrong.items() if validator.is_valid(record)] == []
