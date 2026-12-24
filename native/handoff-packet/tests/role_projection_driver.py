"""Exercise the production renderer routes from versioned behavior cases."""

import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

case = json.loads(Path(sys.argv[1]).read_text())
root = Path(__file__).resolve().parents[3]


observed_records = {}


def exercise(route):
    with tempfile.TemporaryDirectory() as tmp:
        # The generator refuses a project root reached through a link (the macOS TMPDIR is).
        tmp = os.path.realpath(tmp)
        p = Path(tmp) / "project"
        shutil.copytree(
            root / "native/handoff-packet/tests/fixtures/derivatives/in-place-fresh/project", p
        )
        (p / "scripts").mkdir(exist_ok=True)
        shutil.copy2(
            root / "scripts/generate_codex_derivatives.py",
            p / "scripts/generate_codex_derivatives.py",
        )
        (p / "config").mkdir(exist_ok=True)
        if route == "C":
            (p / ".codex").mkdir(exist_ok=True)
            (p / ".codex/config.toml").write_text("")
            (p / ".mir").mkdir(exist_ok=True)
            (p / ".mir/repo-profile.toml").write_text(
                '[repo]\nslug = "demo"\noverlay_archetype = "product_adopter"\n'
            )
            document = json.loads((root / "config/mir-derivatives.json").read_bytes())
            document.pop("digest")
            document["repository"] = "demo"
            document["digest"] = hashlib.sha256(
                json.dumps(document, sort_keys=True, separators=(",", ":")).encode()
            ).hexdigest()
            (p / "config/mir-derivatives.json").write_text(json.dumps(document))

        def run(*flags, external=None, admission=False, temp=None):
            env = dict(os.environ)
            if temp is not None:
                env["TMPDIR"] = str(temp)
            if external:
                env["CODEX_DERIVATION_OUTPUT_ROOT"] = str(external)
            cmd = (
                [sys.executable, str(p / "scripts/generate_codex_derivatives.py")]
                if route == "P"
                else [
                    os.environ.get("ROLE_PROJECTION_ADMISSION_MIR", sys.argv[2])
                    if admission
                    else sys.argv[2],
                    "generate-derivatives",
                    "--project-root",
                    str(p),
                ]
            )
            if route == "C":
                cmd.append("--composition")
            if external and route != "P":
                cmd += ["--output-root", str(external)]
            generator = p / "scripts/generate_codex_derivatives.py"
            replacement = os.environ.get("ROLE_PROJECTION_ADMISSION_PYTHON") if admission else None
            saved = generator.read_bytes() if replacement and route == "P" else None
            if saved is not None:
                generator.write_bytes(Path(replacement).read_bytes())
            try:
                return subprocess.run(
                    cmd + list(flags),
                    cwd=p,
                    env=env,
                    capture_output=True,
                    umask=case.get("creation_umask", 0o022),
                )
            finally:
                if saved is not None:
                    generator.write_bytes(saved)

        target = p / ".codex/agents/sample.toml"
        source = p / ".claude/agents/sample.md"
        name = case["action"]
        initial = run(admission=True)
        assert initial.returncode == 0, (route, initial.stdout, initial.stderr)
        if name != "duplicate":
            expected = case["expected_initial"]
            grants = json.loads((p / ".codex-sync/role-ownership.json").read_bytes())
            assert grants["schema"] == expected["schema"]
            assert grants["entries"][expected["target"]] == {
                key: expected[key] for key in ["source", "sha256", "mode", "cleanup"]
            }
            assert hashlib.sha256(target.read_bytes()).hexdigest() == expected["sha256"]
            receipts = json.loads((p / ".codex-sync/agent-receipts.json").read_bytes())
            assert receipts[expected["target"]] == expected["sha256"]
        if name == "new-grant-zero-directory":
            original_grants = (p / ".codex-sync/role-ownership.json").read_bytes()
            extra = source.parent / "earlier.md"
            extra.write_bytes(source.read_bytes().replace(b"name: sample", b"name: alpha"))
            assert run(admission=True).returncode == 0
            grants = json.loads((p / ".codex-sync/role-ownership.json").read_bytes())
            assert list(grants["entries"]) == sorted(grants["entries"])
            assert grants["entries"][".codex/agents/alpha.toml"]["source"] == (
                ".claude/agents/earlier.md"
            )
            extra.unlink()
            assert run().returncode == 0
            assert not (p / ".codex/agents/alpha.toml").exists()
            assert (p / ".codex-sync/role-ownership.json").read_bytes() == original_grants
        if name == "foreign":
            target = p / ".codex/agents/foreign.toml"
            target.write_bytes(b"owner")
            unusual = [
                p / ".codex/agents" / os.fsdecode(value)
                for value in [b"percent%.toml", b"line\n.toml"]
            ]
            for file in unusual:
                file.write_bytes(b"unusual owner")
        elif name in (
            "edited",
            "missing-manifest",
            "legacy-orphan",
            "new-grant-zero-directory",
            "new-grant-zero-no-directory",
            "new-grant-check-zero",
        ):
            if name == "edited":
                target.write_bytes(b"owner")
            if name == "missing-manifest":
                (p / ".codex-sync/manifest.json").unlink()
            if name == "legacy-orphan":
                (p / ".codex-sync/role-ownership.json").unlink(missing_ok=True)
            source.unlink()
            if name in ("new-grant-zero-no-directory", "new-grant-check-zero"):
                source.parent.rmdir()

        def snap():
            return {
                str(f.relative_to(p)): (
                    f.lstat().st_mode,
                    f.lstat().st_mtime_ns,
                    f.read_bytes() if f.is_file() else None,
                )
                for f in [p, *p.rglob("*")]
            }

        def config_change(change):
            config = p / "config/mir-derivatives.json"
            document = json.loads(config.read_bytes())
            document.pop("digest")
            change(document)
            document["digest"] = hashlib.sha256(
                json.dumps(document, sort_keys=True, separators=(",", ":")).encode()
            ).hexdigest()
            config.write_text(json.dumps(document))

        before = target.read_bytes()
        if name == "duplicate-record-payload":
            payloads = {
                "closed-object-bad-tail": b'{"probe":{"x":0,"x":1},"tail":',
                "closed-root-trailing": b'{"x":0,"x":1} trailing',
                "bom-valid-duplicate": b'\xef\xbb\xbf{"x":0,"x":1}',
                "utf16-valid-duplicate": '{"x":0,"x":1}'.encode("utf-16"),
                "unclosed-duplicate-object": b'{"probe":{"x":0,"x":1,"tail":',
            }
            record = p / ".codex-sync" / case["record"]
            record.write_bytes(payloads[case["payload"]])
            state = snap()
            for index, flags in enumerate([("--check",), ()]):
                result = run(*flags)
                if case["payload"] == "unclosed-duplicate-object":
                    expected = case["expected_results"][route][index]
                    assert (result.returncode, result.stdout, result.stderr) == (
                        expected["rc"], expected["stdout"].encode(), expected["stderr"].encode()
                    ), (route, case["scenario"], result)
                    assert b"duplicate record key" not in result.stderr
                    assert (state == snap()) == expected["unchanged"]
                else:
                    assert (result.returncode, result.stdout, result.stderr) == (
                        1, b"", b"ERROR: duplicate record key\n"
                    ), (route, case["scenario"], result)
                    assert state == snap(), (route, case["scenario"], "refusal wrote files")
            return
        if name == "marked-records":
            records = {p / ".codex-sync" / n: b"" for n in case["records"]}
            records = {record: record.read_bytes() for record in records}
            lines = "".join(f"changed .codex-sync/{n}\n" for n in case["records"]).encode()
            for encoding in case["encodings"]:

                def encode(encoding=encoding):
                    for record, plain in records.items():
                        record.write_bytes(plain.decode().encode(encoding))

                # Check compares raw bytes, and a write brings the plain form back.
                encode()
                state = snap()
                result = run("--check")
                assert (result.returncode, result.stdout, result.stderr) == (1, lines, b""), (
                    route, encoding, result
                )
                assert state == snap(), (route, encoding, "check wrote files")
                result = run()
                assert (result.returncode, result.stderr) == (0, b""), (route, encoding, result)
                assert records == {r: r.read_bytes() for r in records}, (route, encoding)
                # The marked records prove a removal together: mapping, receipt and grant.
                encode()
                role = source.read_bytes()
                source.unlink()
                result = run()
                assert (result.returncode, result.stderr) == (0, b""), (route, encoding, result)
                assert not target.exists(), (route, encoding, "the mirror stays")
                source.write_bytes(role)
                assert run().returncode == 0 and target.read_bytes() == before
                assert records == {r: r.read_bytes() for r in records}, (route, encoding)
            return
        if name == "leftover-hook-registration":
            renderer = "templates/common-harness/scripts/render-hook-configs.py"
            (p / renderer).parent.mkdir(parents=True)
            shutil.copy2(root / renderer, p / renderer)
            definition = p / "config/project-hooks.json"
            definition.write_text(json.dumps(case["definition"]))
            result = run()
            assert (result.returncode, result.stderr) == (0, b""), (route, result)
            files = {p / n: (p / n).read_bytes() for n in case["registrations"]}
            # A definition that lost only its renderer is not gone.
            (p / renderer).unlink()
            assert run("--check").stderr == b"", (route, "a live definition was reported")
            shutil.copy2(root / renderer, p / renderer)
            definition.unlink()
            lines = [case["expected_line"].format(n) for n in case["registrations"]]
            if route == "C":
                # Settings that the Codex hooks now come from are a source, not a leftover.
                config_change(lambda d: d["derivatives"].update(hooks="codex-from-settings"))
                assert run("--check").stderr == b""
                config_change(lambda d: d["derivatives"].pop("hooks"))
                config_change(lambda d: d["derivatives"].update(preserve=[".codex/hooks.json"]))
                assert run("--check").stderr == lines[0].encode()
                config_change(lambda d: d["derivatives"].update(preserve=[]))
            names = "".join(lines)
            for _ in range(2):
                state = snap()
                result = run("--check")
                assert result.returncode == 1, (route, result)
                assert result.stderr == names.encode(), (route, result)
                # It is no drift of its own: stdout names only what a write changes.
                assert not any(n.encode() in result.stdout for n in case["registrations"])
                assert state == snap(), (route, "check wrote files")
            result = run()
            assert (result.returncode, result.stderr) == (0, names.encode()), (route, result)
            assert files == {f: f.read_bytes() for f in files}, (route, "a registration changed")
            # The write drops the mapping, and with it the evidence: the files are the owner's.
            result = run("--check")
            assert (result.returncode, result.stdout, result.stderr) == (0, b"", b""), (
                route, result
            )
            return
        if name == "duplicate-record-key":
            source.unlink()
            record = p / ".codex-sync" / case["record"]
            text = record.read_text()
            key = json.dumps(case["duplicate_key"])
            value = "[]" if case["duplicate_key"] == "mappings" else json.dumps("other")
            needle = key + ":"
            if case["duplicate_key"] == "source":
                needle += ' ".claude/agents/sample.md"'
            assert text.count(needle) == 1
            record.write_text(text.replace(needle, key + ":" + value + "," + needle, 1))
            state = snap()
            for flags in [("--check",), ()]:
                result = run(*flags)
                assert (result.returncode, result.stdout, result.stderr) == (
                    1, b"", case["expected_stderr"].encode()
                ), (route, case["scenario"], result)
                assert state == snap(), (route, case["scenario"], "refusal wrote files")
            return
        if name in ("foreign", "edited", "missing-manifest", "legacy-orphan"):
            result = run()
            assert result.returncode == 0, result.stderr
            assert target.exists() and target.read_bytes() == before, (route, name, "owner lost")
            assert result.stderr.count(str(target.relative_to(p)).encode()) == 1
            if name == "foreign":
                assert all(file.read_bytes() == b"unusual owner" for file in unusual)
                assert result.stderr.count(b"percent%25.toml") == 1
                assert result.stderr.count(b"line%0A.toml") == 1
                selected = p / ".codex/agents/sample.toml"
                selected.write_bytes(b"selected owner")
                for relative in [
                    ".codex-sync/manifest.json",
                    ".codex-sync/agent-receipts.json",
                    ".codex-sync/role-ownership.json",
                ]:
                    (p / relative).unlink()
                result = run()
                assert result.returncode == 0 and selected.read_bytes() == b"selected owner"
                grants = json.loads((p / ".codex-sync/role-ownership.json").read_bytes())
                assert ".codex/agents/sample.toml" not in grants["entries"]
        elif name.startswith("new-grant-"):
            if name == "new-grant-check-zero":

                def snap():
                    return {
                        str(f.relative_to(p)): (
                            f.lstat().st_mode,
                            f.lstat().st_mtime_ns,
                            f.read_bytes() if f.is_file() else None,
                        )
                        for f in [p, *p.rglob("*")]
                    }

                state = snap()
                result = run("--check")
                assert result.returncode == 1 and b".codex/agents/sample.toml" in result.stdout
                assert state == snap(), (route, "check wrote files")
                assert run("--check", temp=p).returncode != 0
                assert state == snap(), (route, "check used an inspected-project stage")
            result = run()
            assert result.returncode == 0 and not target.exists(), (route, name, result.stderr)
            grants = json.loads((p / ".codex-sync/role-ownership.json").read_bytes())
            assert ".codex/agents/sample.toml" not in grants["entries"]
            manifest = json.loads((p / ".codex-sync/manifest.json").read_bytes())
            assert not any(
                ".codex/agents/sample.toml" in row["targets"] for row in manifest["mappings"]
            )
        elif name in ("malformed-grant", "malformed-receipt"):
            relative = ".codex-sync/" + (
                "role-ownership.json" if name == "malformed-grant" else "agent-receipts.json"
            )
            payloads = [b'{"duplicate":1,"duplicate":2}']
            if name == "malformed-grant":
                good = {
                    key: case["expected_initial"][key]
                    for key in ["source", "sha256", "mode", "cleanup"]
                }
                target_key = json.dumps(".codex/agents/sample.toml")
                value = json.dumps(good)
                payloads.append(
                    (
                        '{"schema":1,"entries":{'
                        + target_key
                        + ":"
                        + value
                        + ","
                        + target_key
                        + ":"
                        + value
                        + "}}"
                    ).encode()
                )
                for key, value in [
                    ("sha256", "bad"),
                    ("mode", -1),
                    ("mode", True),
                    ("source", "../outside.md"),
                    ("cleanup", "all"),
                    ("extra", "field"),
                ]:
                    payloads.append(
                        json.dumps(
                            {
                                "schema": 1,
                                "entries": {".codex/agents/sample.toml": {**good, key: value}},
                            }
                        ).encode()
                    )
                payloads.append(
                    json.dumps(
                        {"schema": 1, "entries": {".codex/agents/../sample.toml": good}}
                    ).encode()
                )
            else:
                key = json.dumps(".codex/agents/sample.toml")
                value = json.dumps(case["expected_initial"]["sha256"])
                payloads.append(("{" + key + ":" + value + "," + key + ":" + value + "}").encode())
                payloads.extend(
                    json.dumps(value).encode()
                    for value in [
                        [],
                        {".codex/agents/sample.toml": False},
                        {".codex/agents/sample.toml": "bad"},
                        {"../outside.toml": ""},
                    ]
                )
            for payload in payloads:
                (p / relative).write_bytes(payload)
                state = snap()
                result = run()
                assert result.returncode != 0 and state == snap(), (route, name, result.stderr)
        elif name == "local-directory":
            local = p / ".codex/agents/local"
            local.mkdir()
            (local / "owner.toml").write_bytes(b"owner")
            state = snap()
            assert run().returncode == 0 and state == snap(), (route, name)
            outside = Path(tmp) / "outside.toml"
            outside.write_bytes(b"outside owner")
            target.unlink()
            target.symlink_to(outside)
            state = snap()
            assert run().returncode != 0 and state == snap()
            assert outside.read_bytes() == b"outside owner"
            target.unlink()
            target.hardlink_to(outside)
            state = snap()
            assert run().returncode != 0 and state == snap()
            assert outside.read_bytes() == b"outside owner"
            target.unlink()
            target.write_bytes(before)
            pending = p / ".codex/agents/.mir-derivatives-pending"
            pending.mkdir()
            state = snap()
            assert run("--check").returncode != 0 and state == snap()
            pending.rmdir()
            library = p / ".claude/hooks/lib/tool.sh"
            library.parent.mkdir(parents=True, exist_ok=True)
            library.write_bytes(b"portable helper\n")
            library.chmod(0o755)
            assert run().returncode == 0
            copied = p / ".codex/hooks/lib/tool.sh"
            copied.chmod(0o600)
            state = snap()
            assert run("--check").returncode == 1 and state == snap()
            assert run().returncode == 0 and copied.stat().st_mode & 0o777 == 0o755
        elif name == "duplicate":
            (source.parent / "duplicate.md").write_bytes(source.read_bytes())
            state = snap()
            result = run()
            assert result.returncode != 0 and state == snap(), (route, name)
        elif name == "preserve-switch":
            target.write_bytes(b"owner")
            config_change(lambda d: d["derivatives"].update(preserve=[".codex/agents"]))
            old = {
                r: (p / r).read_bytes()
                for r in [".codex-sync/role-ownership.json", ".codex-sync/agent-receipts.json"]
            }
            assert run().returncode == 0 and target.read_bytes() == b"owner"
            assert all((p / r).read_bytes() == b for r, b in old.items())
            mappings = json.loads((p / ".codex-sync/manifest.json").read_bytes())["mappings"]
            assert any(
                row["source"] == ".claude/agents/sample.md"
                and row["targets"] == [".codex/agents/sample.toml"]
                for row in mappings
            )
            config_change(lambda d: d["derivatives"].update(preserve=[".codex-sync"]))
            state = snap()
            result = run()
            assert result.returncode != 0 and snap() == state
            target.write_bytes(before)
            state = snap()
            result = run()
            assert result.returncode == 0 and snap() == state, result.stderr
        elif name == "full-body":
            config_change(lambda d: d["derivatives"]["agents"].update(instructions="full-body"))
            source.write_bytes(source.read_bytes() + b"\nUnique full body tail.\n")
            result = run()
            assert result.returncode == 0 and b"Unique full body tail." in target.read_bytes(), (
                result.stderr
            )
            grants = json.loads((p / ".codex-sync/role-ownership.json").read_bytes())
            assert (
                grants["entries"][".codex/agents/sample.toml"]["sha256"]
                == hashlib.sha256(target.read_bytes()).hexdigest()
            )
            receipts = json.loads((p / ".codex-sync/agent-receipts.json").read_bytes())
            assert (
                receipts[".codex/agents/sample.toml"]
                == hashlib.sha256(target.read_bytes()).hexdigest()
            )
        elif name in ("fresh-external", "nonempty-external"):
            out = Path(tmp) / "output"
            result = run(external=out, admission=name == "nonempty-external")
            assert result.returncode == 0, (route, result.stderr)
            # Q2: "External output is fresh-only."
            old = {
                str(f.relative_to(out)): (
                    f.lstat().st_mode,
                    f.lstat().st_mtime_ns,
                    f.read_bytes() if f.is_file() else None,
                )
                for f in out.rglob("*")
            }
            repeated = run(external=out)
            assert repeated.returncode != 0, (route, "external output was reused")
            assert old == {
                str(f.relative_to(out)): (
                    f.lstat().st_mode,
                    f.lstat().st_mtime_ns,
                    f.read_bytes() if f.is_file() else None,
                )
                for f in out.rglob("*")
            }
            output_grants = json.loads((out / ".codex-sync/role-ownership.json").read_bytes())
            assert output_grants["entries"][".codex/agents/sample.toml"]["mode"] == (
                (out / ".codex/agents/sample.toml").stat().st_mode & 0o7777
            )
        elif name == "reviewer-only":
            # The reviewer-only output has no sync ownership or cleanup grants.
            shutil.rmtree(p / ".codex-sync")
            config_change(lambda d: d.update(derivatives={"only": "reviewer"}))
            (p / "harness").mkdir()
            sources = [
                ".claude/skills/demo-code-review/SKILL.md",
                ".claude/agents/demo-code-reviewer.md",
            ]
            generated = [
                ".agents/skills/demo-code-review/SKILL.md",
                ".codex/agents/demo-code-reviewer.toml",
            ]
            (p / "harness/project-agent-kit.json").write_text(
                json.dumps(
                    {
                        "schema_version": 5,
                        "project_slug": "demo",
                        "generation": {"canonical": sources, "generated": generated},
                    }
                )
            )
            for relative in sources:
                f = p / relative
                f.parent.mkdir(parents=True, exist_ok=True)
                if relative.endswith("SKILL.md"):
                    f.write_text(
                        "---\nname: demo-code-review\ndescription: Synthetic skill\n"
                        "---\nReview evidence.\n"
                    )
                else:
                    f.write_text(
                        "---\nname: demo-code-reviewer\ndescription: Synthetic reviewer\n"
                        "tools: Read, Glob, Grep\ndisallowedTools: Write, Edit\n"
                        "---\nReview evidence.\n"
                    )
            result = run()
            assert result.returncode == 0, result.stderr
            assert target.read_bytes() == before and not (p / ".codex-sync").exists()
            reviewer = p / ".codex/agents/demo-code-reviewer.toml"
            header_only = reviewer.read_bytes()
            reviewer.write_bytes(b"reviewer owner")
            state = snap()
            assert run("--check").returncode == 0 and state == snap()
            assert run().returncode == 0 and reviewer.read_bytes() == b"reviewer owner"
            reviewer.write_bytes(header_only)
            source_role = p / ".claude/agents/demo-code-reviewer.md"
            source_role.write_bytes(source_role.read_bytes() + b"Updated reviewer guidance.\n")
            assert run("--check").returncode == 1
            assert run().returncode == 0
            assert b"Updated reviewer guidance." in reviewer.read_bytes()
            assert not (p / ".codex-sync").exists()
        else:
            raise AssertionError("unknown action: " + name)
        if name == "legacy-orphan":
            for relative in [
                ".codex-sync/role-ownership.json",
                ".codex-sync/agent-receipts.json",
                *([".codex-sync/manifest.json"] if route in ("P", "N") else []),
            ]:
                data = (p / relative).read_bytes()
                assert data == observed_records.setdefault(relative, data), (route, relative)


for route in case["routes"]:
    exercise(route)
