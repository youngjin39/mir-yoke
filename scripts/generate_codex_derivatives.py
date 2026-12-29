#!/usr/bin/env python3
"""Generate the Claude-to-Codex mirrors using only the Python standard library.

Derived from the Mir harness reference implementation (Apache-2.0).
The historical shell generator's output format is intentionally preserved.
"""

import argparse
import hashlib
import json
import os
import re
import runpy
import shutil
import stat
import sys
import tempfile
from pathlib import Path

GENERATOR = "scripts/generate_codex_derivatives.sh"


def read_raw(path):
    # awk/sed preserve CR bytes; frontmatter's Python reader normalizes them.
    with path.open(encoding="utf-8", newline="") as stream:
        return stream.read()


def write_text(path, body):
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("w", encoding="utf-8", newline="\n") as stream:
        stream.write(body)


def fold_scalar(text):
    lines = [line.strip(" \t") for line in text.split("\n")]
    result = lines[0]
    for previous, line in zip(lines, lines[1:], strict=False):
        result += ("\n" if not line else (" " if previous else "")) + line
    return result


def non_string_plain(value):
    """Resolve non-string plain forms only after the complete scalar is folded."""
    return (
        re.fullmatch(
            r"""(?x:(?:(?:yes|Yes|YES|no|No|NO
                    |true|True|TRUE|false|False|FALSE
                    |on|On|ON|off|Off|OFF))|(?:(?: ~
                    |null|Null|NULL
                    | ))|(?:(?:[-+]?(?:[0-9][0-9_]*)\.[0-9_]*(?:[eE][-+][0-9]+)?
                    |\.[0-9][0-9_]*(?:[eE][-+][0-9]+)?
                    |[-+]?[0-9][0-9_]*(?::[0-5]?[0-9])+\.[0-9_]*
                    |[-+]?\.(?:inf|Inf|INF)
                    |\.(?:nan|NaN|NAN)))|(?:(?:[-+]?0b[0-1_]+
                    |[-+]?0[0-7_]+
                    |[-+]?(?:0|[1-9][0-9_]*)
                    |[-+]?0x[0-9a-fA-F_]+
                    |[-+]?[1-9][0-9_]*(?::[0-5]?[0-9])+))|(?:(?:[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]
                    |[0-9][0-9][0-9][0-9] -[0-9][0-9]? -[0-9][0-9]?
                     (?:[Tt]|[ \t]+)[0-9][0-9]?
                     :[0-9][0-9] :[0-9][0-9] (?:\.[0-9]*)?
                     (?:[ \t]*(?:Z|[-+][0-9][0-9]?(?::[0-9][0-9])?))?))
                    |(?:(?:<<))|(?:(?:=))|(?:(?:!|&|\*)))""",
            value,
        )
        is not None
    )


def role_scalar(lines, index, value):
    """Decode the bounded YAML scalar forms supported by role metadata."""
    def validate(text):
        if any(not (c in "\t\n\r" or " " <= c <= "~" or c == "\x85"
                    or "\xa0" <= c <= "\ud7ff" or "\ue000" <= c <= "\ufffd"
                    or "\U00010000" <= c <= "\U0010ffff")
               or c in "\ufeff\x85\u2028\u2029" for c in text):
            raise ValueError("unsupported source character")

    validate(value)
    for line in lines[index:]:
        if line and line[0] not in " \t":
            break
        validate(line)
    raw_value = value
    value = value.strip(" \t")
    if not value:
        for line in lines[index:]:
            if line.startswith("#"):
                continue
            if line and line[0] not in " \t":
                break
            if line.strip(" \t"):
                raise ValueError("next-line value")
        return "", index
    if value.startswith((">", "|")):
        if value not in (">", ">-", "|", "|-"):
            raise ValueError("unsupported block indicator")
        block = []
        indent = None
        while index < len(lines):
            line = lines[index]
            if line and line[0] not in " \t":
                if line.startswith("#"):
                    raise ValueError("comment after block")
                break
            if "\t" in line[:len(line) - len(line.lstrip(" \t"))]:
                raise ValueError("tab indentation")
            if line.strip(" \t"):
                width = len(line) - len(line.lstrip(" "))
                if indent is None:
                    indent = width
                if width < indent:
                    raise ValueError("inconsistent block indentation")
            block.append(line)
            index += 1
        if indent is None and any(block):
            raise ValueError("undetected block indentation")
        indent = indent or 0
        for line in block:
            if line.strip(" \t"):
                break
            if len(line) > indent:
                raise ValueError("leading block indentation")
        block = [line[indent:] for line in block]
        if value.startswith(">") and (
            (block and not block[0])
            or any(line and (line.startswith((" ", "\t"))
                             or line.endswith((" ", "\t"))) for line in block)
        ):
            raise ValueError("complex folded scalar")
        text = "\n".join(block).rstrip("\n")
        if value.startswith(">"):
            text = fold_scalar(text)
        if not value.endswith("-") and block and text:
            text += "\n"
        return text, index
    if value.startswith(("'", '"')):
        quote = value[0]
        text = value[1:]
        decoded = ""
        position = 0
        while True:
            if position == len(text):
                if index == len(lines):
                    raise ValueError("unterminated quoted scalar")
                line = lines[index]
                validate(line)
                if "\t" in line[:len(line) - len(line.lstrip(" \t"))]:
                    raise ValueError("tab indentation")
                text += "\n" + line.strip(" \t")
                index += 1
            char = text[position]
            position += 1
            if char == quote:
                if quote == "'" and text[position:position + 1] == "'":
                    decoded += "'"
                    position += 1
                    continue
                if text[position:].strip(" \t"):
                    raise ValueError("trailing quoted content")
                return decoded, index
            if char == "\\" and quote == '"':
                if position == len(text):
                    if index == len(lines):
                        raise ValueError("unterminated escape")
                    line = lines[index]
                    validate(line)
                    if "\t" in line[:len(line) - len(line.lstrip(" \t"))]:
                        raise ValueError("tab indentation")
                    text += "\n" + line.strip(" \t")
                    index += 1
                escape = text[position]
                position += 1
                if escape == "\n":
                    if position == len(text):
                        raise ValueError("escaped break before empty line")
                    continue
                escapes = {"n": "\n", "t": "\t", '"': '"', "\\": "\\", "/": "/"}
                if escape not in escapes:
                    raise ValueError("unknown escape")
                decoded += escapes[escape]
            elif char == "\n":
                # Consume blank physical lines before deciding space versus LF.
                blanks = int(position == len(text))
                while position == len(text) and index < len(lines):
                    line = lines[index]
                    validate(line)
                    if "\t" in line[:len(line) - len(line.lstrip(" \t"))]:
                        raise ValueError("tab indentation")
                    index += 1
                    if line.strip(" \t"):
                        text += line.strip(" \t")
                        break
                    blanks += 1
                decoded = decoded.rstrip(" \t")
                decoded += "\n" * blanks if blanks else " "
            else:
                decoded += char
    if value.startswith(("&", "!", "*", "[", "{")):
        raise ValueError("unsupported scalar")
    def plain(line):
        match = re.search(r"(?:^|[ \t])#", line)
        content = line[: line.index("#", match.start())] if match else line
        if "\t" in content:
            raise ValueError("plain tab")
        content = content.rstrip(" ")
        if ": " in content or content.endswith(":"):
            raise ValueError("plain colon")
        if match and not content:
            raise ValueError("comment-only scalar")
        return content, bool(match)

    first, commented = plain(raw_value)
    if first and (
        first[0] in ",[]{}#&*!|>\"'%@`"
        or (first[0] in "-?:" and (len(first) == 1 or first[1] == " "))
    ):
        raise ValueError("unsupported plain syntax")
    parts = [first]
    while index < len(lines):
        line = lines[index]
        if line and line[0] not in " \t":
            break
        if "\t" in line[: len(line) - len(line.lstrip(" \t"))]:
            raise ValueError("tab indentation")
        if commented and line.strip(" \t"):
            raise ValueError("continuation after comment")
        part, comment = plain(line.lstrip(" "))
        parts.append(part)
        commented |= comment
        index += 1
    result = fold_scalar("\n".join(parts).rstrip("\n"))
    if non_string_plain(result):
        raise ValueError("non-string plain scalar")
    return result, index


def toml_basic_string(value):
    return json.dumps(value, ensure_ascii=False).replace("\x7f", "\\u007f")


FRONTMATTER = re.compile(r"^---\s*\n(.*?)\n---\s*(?:\n|$)", re.DOTALL)


def frontmatter(path):
    text = path.read_text(encoding="utf-8")
    match = FRONTMATTER.match(text)
    if not match:
        return {}
    result = {}
    current_key = None
    buffer = []
    lines = match.group(1).split("\n")
    index = 0
    while index < len(lines):
        line = lines[index]
        index += 1
        if current_key is not None:
            buffer.append(line)
            stripped = line.rstrip()
            if stripped.endswith('"') and not stripped.endswith('\\"'):
                result[current_key] = "\n".join(buffer).strip()[1:-1]
                current_key = None
            continue
        parsed = re.match(r"^([a-zA-Z_][a-zA-Z0-9_]*):\s*(.*)$", line)
        if not parsed:
            continue
        key, value = parsed.groups()
        if key == "description":
            value = line.split(":", 1)[1].lstrip(" ")
            try:
                if value.startswith("\t"):
                    raise ValueError("tab indentation")
                result[key], index = role_scalar(lines, index, value)
            except ValueError as error:
                print(f"ERROR: {path.as_posix()}: invalid {key}: {error}", file=sys.stderr)
                raise SystemExit(2) from error
            continue
        stripped = value.strip()
        if stripped.startswith('"') and not (stripped.endswith('"') and len(stripped) > 1):
            current_key, buffer = key, [value]
        else:
            result[key] = (
                stripped[1:-1]
                if (len(stripped) >= 2 and stripped.startswith('"') and stripped.endswith('"'))
                else stripped
            )
    for key, pattern in (
        ("name", r"[a-z][a-z0-9-]*"),
        ("disallowedTools", r"[A-Z][A-Za-z]+(?:,\s*[A-Z][A-Za-z]+)*"),
    ):
        value = result.get(key, "")
        if value and re.fullmatch(pattern, value) is None:
            print(f"ERROR: {path.as_posix()}: invalid {key} frontmatter value", file=sys.stderr)
            raise SystemExit(2)
    # Shell command substitution removes trailing LF bytes.
    return {
        key: value if key == "description" else value.rstrip("\n")
        for key, value in result.items()
    }


def agent_sources():
    profile = Path(".mir/repo-profile.toml")
    if profile.is_file() and 'overlay_archetype = "product_adopter"' in profile.read_text(
        encoding="utf-8"
    ).splitlines():
        try:
            agents = json.loads(
                Path("config/repo-agent-management.json").read_text(encoding="utf-8")
            )["catalog"]["agents"]
            if isinstance(agents, dict):
                return sorted(
                    (
                        Path(item["source_path"])
                        for item in agents.values()
                        if item.get("source_path")
                    ),
                    key=lambda path: path.as_posix().encode(),
                )
        except (OSError, ValueError, KeyError, TypeError):
            pass
    return sorted(Path(".claude/agents").glob("*.md"), key=lambda path: path.as_posix().encode())


def nested_sources():
    sources = []
    for root in ("scripts", "src", "starter", "tests", "tools"):
        # os.walk, like find without -L, does not descend directory symlinks.
        for directory, _, files in os.walk(root):
            if "CLAUDE.md" in files:
                path = Path(directory) / "CLAUDE.md"
                if path.is_file() and not path.is_symlink():
                    sources.append(path)
    return sorted(sources, key=lambda path: path.as_posix().encode())


def lines(text):
    # awk emits a final LF even when the source's last record has none.
    records = text.split("\n")
    return records[:-1] if text.endswith("\n") else records if text else []


def body(path):
    raw = read_raw(path)
    normalized = raw.replace("\r\n", "\n").replace("\r", "\n")
    match = FRONTMATTER.match(normalized)
    if match:
        # Remove the accepted delimiter line, retaining blank lines in the body.
        end = normalized.find("\n", match.end(1) + 4)
        end = len(normalized) if end < 0 else end + 1
        # Translate the boundary without normalizing the body itself.
        for index, record in enumerate(re.finditer(r"\r\n|[\s\S]", raw), 1):
            if index == end:
                return "".join(line + "\n" for line in lines(raw[record.end():]))
    records = lines(raw)
    if records and records[0] == "---":
        try:
            records = records[records.index("---", 1) + 1 :]
        except ValueError:
            records = []
    return "".join(line + "\n" for line in records)


def section(text, heading):
    selected = []
    in_fence = False
    in_section = False
    for line in lines(text):
        if line.startswith("```"):
            in_fence = not in_fence
        if line == heading:
            in_section = True
        if in_section:
            if not in_fence and (
                (line.startswith("## ") and line != heading) or line == "<Failure_Modes_To_Avoid>"
            ):
                break
            selected.append(line + "\n")
    return "".join(selected)


HEADINGS = {
    "main-orchestrator": [
        "## Startup Protocol",
        "## Ambiguity Gate",
        "## Task Classification",
        "## Task-Weight Model Routing (ADR-49, advisory)",
        "## Orchestration Presets",
        "## Role Policy and Routing",
        "## Simple Tasks (direct execution)",
        "## Complex Tasks (pipeline)",
        "## Codex Backend Dispatch Self-Check (ADR-18 §S2 Layer 1)",
        "## Active Agent Resolution (pre-dispatch)",
        "## Specialist Scope-Pattern Routing (catalog routing ADR)",
        "## Sub-agent dispatch policy",
        "## Post-Dispatch Evidence",
        "## Post-completion",
        "## Feedback → Learning",
        "## Reporting",
        "## Language",
    ],
    "executor-agent": [
        "## Protocol",
        '## Codex CLI invocation (ADR-09 round 4 — lessons from Phase 9A phantom "stdin issue")',
        "## State Checkpoint (externalize, don't trust memory — ADR-60 R5)",
        "## Report Format",
        "## Language",
    ],
    "quality-agent": [
        "## Adversarial Lens",
        "## Protocol",
        "## Report Format",
        "## Language",
    ],
}


def instructions(path, name):
    text = body(path)
    if name not in HEADINGS:
        return text
    preface = []
    for line in lines(text):
        if line.startswith("## "):
            break
        preface.append(line + "\n")
    result = "".join(preface)
    for heading in HEADINGS[name]:
        result += "\n" + section(text, heading)
    failure = []
    in_block = False
    for line in lines(text):
        if "<Failure_Modes_To_Avoid>" in line:
            in_block = True
        if in_block:
            failure.append(line + "\n")
        if "</Failure_Modes_To_Avoid>" in line:
            break
    block = "".join(failure).rstrip("\n")
    if block:
        result += "\n" + block + "\n"
    return result


def remove_tree(path):
    if path.is_symlink() or path.is_file():
        path.unlink()
    elif path.exists():
        shutil.rmtree(path)


def write_agent(output, source, metadata):
    name = metadata.get("name", "")
    if not name:
        return
    tools = metadata.get("disallowedTools", "")
    tokens = re.sub(r"\s", "", tools).split(",")
    text = f"# GENERATED FILE: edit {source.as_posix()} and rerun {GENERATOR}\n"
    text += f'name = {toml_basic_string(name)}\n'
    text += f'description = {toml_basic_string(metadata.get("description", ""))}\n'
    if "Write" in tokens and "Edit" in tokens:
        text += 'sandbox_mode = "read-only"\n'
    text += (
        'developer_instructions = """\n'
        "Use `AGENTS.md` as the shared repository contract.\n"
        "Apply only the agent-specific behavior below; do not restate the root contract.\n"
    )
    if tools:
        text += f"Do not use these tools in this generated Codex mirror: {tools}.\n"
    behavior = instructions(source, name).replace("\\", "\\\\").replace('"""', '\\"""')
    text += "\n" + behavior.rstrip("\n") + '\n"""\n'
    write_text(output / ".codex/agents" / (name + ".toml"), text)


def server_env(name, env):
    """The environment of a server as the source states it; no value enters a message."""
    def quoted(text, problem):
        try:
            text.encode("utf-8")
        except UnicodeEncodeError:
            raise OwnershipError(f"{server}: {problem} must be valid Unicode") from None
        return toml_basic_string(text)

    if env is None:
        return ""
    server = f".mcp.json: server {toml_basic_string(name)}"
    if not isinstance(env, dict):
        raise OwnershipError(f"{server}: env must be an object")
    entries = []
    for key, value in env.items():
        key = quoted(key, "an env name")
        if not isinstance(value, str):
            raise OwnershipError(f"{server}: env {key} must be a string")
        entries.append(f"{key} = {quoted(value, f'env {key}')}")
    return f"env = {{ {', '.join(entries)} }}\n" if entries else ""


def write_config(output):
    text = (
        f"# GENERATED FILE: edit {GENERATOR} or .mcp.json and rerun the generator\n\n"
        'web_search = "cached"\nproject_doc_max_bytes = 32768\n\n'
        "[features]\nhooks = true\nshell_snapshot = true\n\n"
    )
    if Path(".mcp.json").is_file():
        servers = json.loads(Path(".mcp.json").read_text(encoding="utf-8"))["mcpServers"]
        for name, server in servers.items():
            # Preserve the legacy type rejection and diagnostic for non-string args.
            args = ", ".join(toml_basic_string("" + arg) for arg in (server.get("args") or []))
            text += (f"\n[mcp_servers.{toml_basic_string(name)}]\n"
                     f'command = {toml_basic_string(str(server["command"]))}\nargs = [{args}]\n')
            text += server_env(name, server.get("env"))
    write_text(output / ".codex/config.toml", text.rstrip("\n") + "\n")


def write_hooks(output, *, platform="posix", shell=None, check=False):
    renderer = Path("templates/common-harness/scripts/render-hook-configs.py")
    definition = Path("config/project-hooks.json")
    if not renderer.is_file() or not definition.is_file():
        return False
    # Reuse the stdlib renderer without uv, subprocesses or OS-dependent newlines.
    module = runpy.run_path(str(renderer))
    try:
        payload = json.loads(definition.read_text(encoding="utf-8"))
        # Without an event the project takes every hook from the account plugin.
        if payload.get("events") != {}:
            payload = module["_load_definition"](definition)
        outputs = {
            output / path: module["_serialized"](
                module["render_hooks"](payload, runtime, platform=platform, shell=shell)
            )
            for runtime, path in module["OUTPUT_PATHS"].items()
        }
        for path, text in outputs.items():
            write_text(path, text)
    except (module["HookDefinitionError"], json.JSONDecodeError, OSError) as exc:
        print(f"hook config render failed: {exc}")
        raise SystemExit(1) from None
    if not check:
        print("hook configs rendered")
    return True


def write_manifest(output, nested, agents, hooks):
    mappings = []

    def append(source, targets, scope, notes):
        targets_json = "[" + ", ".join('"' + target + '"' for target in targets) + "]"
        mappings.append(
            "    {\n"
            f'      "source": "{source}",\n'
            f'      "targets": {targets_json},\n'
            f'      "change_scope": "{scope}",\n'
            '      "sync_policy": "regenerate",\n'
            '      "owner": "project-maintainer",\n'
            f'      "notes": "{notes}"\n'
            "    }"
        )

    append("CLAUDE.md", ["AGENTS.md"], "content", "Main Codex instructions")
    for source in nested:
        append(
            source.as_posix(),
            [source.with_name("AGENTS.md").as_posix()],
            "content",
            "Path-scoped Codex instructions",
        )
    for source, metadata in agents:
        if metadata.get("name"):
            append(
                source.as_posix(),
                [f".codex/agents/{metadata['name']}.toml"],
                "content",
                "Generated custom agent",
            )
    config_source = GENERATOR + (" + .mcp.json" if Path(".mcp.json").is_file() else "")
    append(
        config_source,
        [".codex/config.toml"],
        "config",
        "Generated project-owned Codex options and optional MCP settings",
    )
    if hooks:
        append(
            "config/project-hooks.json",
            [".claude/settings.json", ".codex/hooks.json"],
            "config",
            "Generated dual-runtime hook registrations",
        )
    append(
        GENERATOR, [".codex/README.md"], "content", "Generated Codex runtime and hook-trust guide"
    )
    if Path(".claude/hooks/lib").is_dir():
        append(
            ".claude/hooks/lib",
            [".codex/hooks/lib"],
            "directory",
            "Portable Codex hook library copy",
        )
    text = (
        '{\n  "version": 1,\n  "strategy": "one-way-claude-to-codex",\n'
        f'  "generated_by": "{GENERATOR}",\n'
        '  "notes": "Common skills are provided once through namespaced plugins; '
        'no repo-local skill derivatives.",\n  "mappings": [\n'
    )
    write_text(output / ".codex-sync/manifest.json", text + ",\n".join(mappings) + "\n  ]\n}\n")


def render_output(output, agents, nested, args, profile):
    for path in (".codex/agents", ".codex/hooks", ".codex-sync"):
        (output / path).mkdir(parents=True, exist_ok=True)
    library = output / ".codex/hooks/lib"
    remove_tree(library)
    if Path(".claude/hooks/lib").is_dir():
        shutil.copytree(".claude/hooks/lib", library, symlinks=True)
    write_text(
        output / "AGENTS.md",
        f"<!-- GENERATED FILE: edit CLAUDE.md and rerun {GENERATOR} -->\n\n"
        + body(Path("CLAUDE.md")),
    )
    for source in nested:
        header = (
            "<!-- Mir Yoke publication derivative. After adoption, this repository owns this "
            "file and HARNESS.md remains canonical. -->"
            if source.as_posix() == "starter/CLAUDE.md"
            else f"<!-- GENERATED FILE: edit {source.as_posix()} and rerun {GENERATOR} -->"
        )
        write_text(
            output / source.with_name("AGENTS.md"),
            header + "\n\n" + body(source).replace("CLAUDE.md", "AGENTS.md"),
        )
    write_config(output)
    hooks = write_hooks(output, platform=args.platform, shell=args.shell, check=args.check)
    write_text(output / ".codex/README.md", codex_readme(hooks))
    remove_tree(output / ".agents/skills")
    remove_tree(output / ".codex-sync/staging/.agents/skills")
    for source, metadata in agents:
        write_agent(output, source, metadata)
    write_manifest(output, nested, agents, hooks)
    return 0


class OwnershipError(ValueError):
    """A refused role ownership, output-root admission or server environment."""


MANIFEST = ".codex-sync/manifest.json"
RECEIPTS = ".codex-sync/agent-receipts.json"
GRANTS = ".codex-sync/role-ownership.json"
DEFINITION = "config/project-hooks.json"


def unique_pairs(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise OwnershipError("duplicate record key")
        result[key] = value
    return result


def record(output, relative, default):
    path = output / relative
    if path.is_symlink():
        raise OwnershipError(f"{relative}: expected regular record")
    if path.exists():
        return json.loads(path.read_bytes(), object_pairs_hook=unique_pairs)
    return default


def direct(path, parent, suffix):
    return (isinstance(path, str) and path.startswith(parent)
            and not any(0xD800 <= ord(c) <= 0xDFFF for c in path)
            and path[len(parent):].endswith(suffix)
            and "/" not in path[len(parent):] and "\\" not in path
            and ".." not in path)


def digest(value):
    return isinstance(value, str) and re.fullmatch("[0-9a-f]{64}", value) is not None


def display_path(path):
    result = ""
    for c in str(path):
        value = ord(c)
        if 0xDC80 <= value <= 0xDCFF:
            result += f"%{value - 0xDC00:02X}"
        elif value < 32 or value == 127 or c == "%":
            result += f"%{value:02X}"
        else:
            result += c
    return result


def role_mappings(document):
    result = {}
    for row in document["mappings"]:
        for target in row["targets"]:
            if target.startswith(".codex/agents/"):
                if target in result:
                    raise OwnershipError("duplicate role destination")
                result[target] = row["source"]
    return result


def role_plan(output, stage):
    try:
        old_doc = record(output, MANIFEST, {"mappings": []})
    except json.JSONDecodeError:
        old_doc = {"mappings": []}
    old = role_mappings(old_doc)
    new_doc = record(stage, MANIFEST, None)
    new = role_mappings(new_doc)
    receipts = record(output, RECEIPTS, {})
    grants = record(output, GRANTS, {"schema": 1, "entries": {}})
    if (not isinstance(receipts, dict) or any(
            not direct(t, ".codex/agents/", ".toml") or (d != "" and not digest(d))
            for t, d in receipts.items())):
        raise OwnershipError("invalid role receipts")
    if (not isinstance(grants, dict) or set(grants) != {"schema", "entries"}
            or type(grants["schema"]) is not int or grants["schema"] != 1
            or not isinstance(grants["entries"], dict)):
        raise OwnershipError("invalid cleanup grants")
    for target, grant in grants["entries"].items():
        if (not direct(target, ".codex/agents/", ".toml") or not isinstance(grant, dict)
                or set(grant) != {"source", "sha256", "mode", "cleanup"}
                or not direct(grant["source"], ".claude/agents/", ".md")
                or not digest(grant["sha256"]) or type(grant["mode"]) is not int
                or not 0 <= grant["mode"] <= 0o7777 or grant["cleanup"] != "source-absent"):
            raise OwnershipError("invalid cleanup grant")
    if any(not direct(t, ".codex/agents/", ".toml")
           for t in new):
        raise OwnershipError("invalid role mapping")
    targets = set(new)
    directory = output / ".codex/agents"
    if directory.is_symlink():
        raise OwnershipError("linked role directory")
    if directory.exists():
        targets.update(f".codex/agents/{p.name}" for p in directory.iterdir()
                       if p.name.endswith(".toml") and (not p.is_dir() or p.is_symlink()))
    removals = []
    retained = set()
    kept_unproved = False
    for target in sorted(targets):
        path = output / target
        exists = path.exists() or path.is_symlink()
        live = path.read_bytes() if path.is_file() and not path.is_symlink() else None
        sha = hashlib.sha256(live).hexdigest() if live is not None else None
        if target in new:
            if exists and (path.is_symlink() or not path.is_file()):
                raise OwnershipError(f"{target}: expected regular role destination")
            if exists and path.stat().st_nlink > 1:
                raise OwnershipError(f"{target}: role destination has more than one hard link")
            rendered = (stage / target).read_bytes()
            source = new[target]
            header = f"# GENERATED FILE: edit {source} and rerun {GENERATOR}\n".encode()
            admitted = (not exists or live == rendered or (old.get(target) == source
                        and (sha == receipts[target] if target in receipts
                             else live.startswith(header))))
            if admitted and old.get(target, source) == source:
                value = hashlib.sha256(rendered).hexdigest()
                prior = grants["entries"].get(target)
                reuse = (live == rendered and prior is not None
                         and prior["source"] == source and prior["sha256"] == value)
                if not reuse and direct(source, ".claude/agents/", ".md"):
                    grants["entries"][target] = {"source": source, "sha256": value,
                        "mode": stat.S_IMODE((path if exists else stage / target).stat().st_mode),
                        "cleanup": "source-absent"}
                receipts[target] = value
                continue
            (stage / target).unlink()
            receipts[target] = ""
        elif target in grants["entries"]:
            grant = grants["entries"][target]
            source = Path(grant["source"])
            if (old.get(target) == grant["source"]
                    and not (source.exists() or source.is_symlink())
                    and sha == grant["sha256"] and path.stat().st_mode & 0o7777 == grant["mode"]):
                removals.append((target, grant["sha256"], grant["mode"]))
                del grants["entries"][target]
                receipts.pop(target, None)
                continue
        # Q3: "separate tracked cleanup grants plus the old mapping; every legacy,
        # edited or unproved orphan is kept and named."
        if exists:
            print(f"kept {display_path(target)}", file=sys.stderr)
            retained.add(target)
            kept_unproved = True
    # Hook registrations that stay when their definition is gone are named, never removed.
    if not os.path.lexists(DEFINITION):
        for row in old_doc["mappings"]:
            for target in row["targets"] if row.get("source") == DEFINITION else []:
                if os.path.lexists(output / target):
                    print(f"kept {display_path(target)} ({DEFINITION} is gone)", file=sys.stderr)
    extra = [row for row in old_doc["mappings"]
             if any(t in retained and t not in new for t in row["targets"])]
    if extra:
        new_doc["mappings"].extend(extra)
        write_text(stage / MANIFEST,
                   json.dumps(new_doc, indent=2, sort_keys=True, ensure_ascii=False) + "\n")
    grants = {"schema": 1, "entries": {
        target: {key: grant[key] for key in ("source", "sha256", "mode", "cleanup")}
        for target, grant in sorted(grants["entries"].items())}}
    write_text(stage / GRANTS, json.dumps(grants, indent=2, ensure_ascii=False) + "\n")
    write_text(stage / RECEIPTS,
               json.dumps(receipts, indent=2, sort_keys=True, ensure_ascii=False) + "\n")
    return removals, kept_unproved


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--platform", default="posix", choices=["posix", "windows"])
    parser.add_argument("--shell", choices=["git-bash", "powershell", "pwsh", "cmd"])
    parser.add_argument("--check", action="store_true")
    args, _ = parser.parse_known_args()
    if (args.platform == "windows") != (args.shell is not None):
        parser.error("select an explicit supported platform/shell profile")
    root = Path(__file__).resolve().parent.parent
    os.chdir(root)
    output = Path(os.environ.get("CODEX_DERIVATION_OUTPUT_ROOT") or ".")
    if not output.is_absolute():
        output = root / output
    output = Path(os.path.abspath(output))
    if args.check and output != root:
        print("usage: --check requires in-place output", file=sys.stderr)
        return 2
    if not Path("CLAUDE.md").is_file():
        print("ERROR: CLAUDE.md not found in repository root.", file=sys.stderr)
        return 1
    try:
        for path in [output, *output.parents]:
            if path.is_symlink():
                raise OwnershipError("linked output path")
        for relative in (".claude", ".agents", ".codex", ".codex/agents",
                         ".codex/hooks", ".codex-sync"):
            if (output / relative).is_symlink():
                raise OwnershipError(f"{relative}: linked output path")
        for relative in (".", ".codex", ".codex/agents", ".codex-sync"):
            parent = output / relative
            if parent.is_dir() and any(p.name.startswith(".mir-derivatives-")
                                       for p in parent.iterdir()):
                raise OwnershipError(f"{relative}: leftover temporary entry; recovery required")
        if output != root and root in output.parents:
            raise OwnershipError("external output must be outside the project")
        if args.check:
            for variable in ("TMPDIR", "TEMP", "TMP"):
                configured = os.environ.get(variable)
                if configured and Path(configured).resolve().is_relative_to(root):
                    print("ERROR: check requires a temporary directory outside the project",
                          file=sys.stderr)
                    return 2
        # Q2: "External output is fresh-only."
        if output != root and output.exists() and any(output.iterdir()):
            raise OwnershipError("external output must be fresh and empty")
        agents = [(path, frontmatter(path)) for path in agent_sources()]
        names = [m.get("name") for _, m in agents if m.get("name")]
        if len(names) != len(set(names)):
            raise OwnershipError("duplicate role destination")
        nested = nested_sources()
        # Q4: "The copied Python generator route and the Windows installer reader
        # keep their current write path in this cycle".
        with tempfile.TemporaryDirectory(prefix="role-render-") as temp:
            stage = Path(temp)
            render_output(stage, agents, nested, args,
                          os.environ.get("CODEX_DERIVATION_PROFILE") or "core")
            try:
                removals, kept_unproved = role_plan(output, stage)
            except (OSError, ValueError, KeyError, TypeError) as error:
                raise OwnershipError(str(error)) from error
            def payload(path):
                if path.is_symlink():
                    return ("link", os.readlink(path))
                relative = path.relative_to(stage if path.is_relative_to(stage) else output)
                library_member = relative.is_relative_to(".codex/hooks/lib")
                mode = stat.S_IMODE(path.stat().st_mode) if library_member else None
                if path.is_dir():
                    return ("directory", mode)
                return ("file", path.read_bytes(), mode)
            staged = {p.relative_to(stage): payload(p) for p in stage.rglob("*")}
            changed = [relative for relative, value in staged.items()
                       if not (output / relative).exists()
                       or payload(output / relative) != value]
            obsolete = []
            for relative in (".codex/hooks/lib", ".agents/skills",
                             ".codex-sync/staging/.agents/skills"):
                current = output / relative
                if current.is_dir() and not current.is_symlink():
                    obsolete.extend(p.relative_to(output) for p in current.rglob("*")
                                    if p.relative_to(output) not in staged)
                if (current.exists() or current.is_symlink()) and Path(relative) not in staged:
                    obsolete.append(Path(relative))
            if args.check:
                # The first write adds both records. A project that has neither is
                # unrecorded, not drifted, while no mirror was kept unproved.
                records = [Path(GRANTS), Path(RECEIPTS)]
                if (not (removals or obsolete or kept_unproved)
                        and sorted(changed) == sorted(records)
                        and not any((output / relative).exists() for relative in records)):
                    return 0
                for relative in sorted(changed):
                    status = "changed" if (output / relative).exists() else "missing"
                    print(f"{status} {relative.as_posix()}")
                for relative in [*(r[0] for r in removals), *obsolete]:
                    print(f"obsolete {relative}")
                return int(bool(changed or removals or obsolete))
            for relative in sorted(obsolete, key=lambda p: len(p.parts), reverse=True):
                remove_tree(output / relative)
            evidence = [r for r in changed if r.as_posix() in (MANIFEST, GRANTS, RECEIPTS)]
            for relative in (r for r in changed if r not in evidence):
                p, target = stage / relative, output / relative
                if p.is_dir() and not p.is_symlink():
                    if target.is_symlink() or (target.exists() and not target.is_dir()):
                        remove_tree(target)
                    target.mkdir(parents=True, exist_ok=True)
                    continue
                target.parent.mkdir(parents=True, exist_ok=True)
                if p.is_symlink():
                    remove_tree(target)
                    target.symlink_to(os.readlink(p))
                elif str(relative).startswith(".codex/hooks/lib/"):
                    if target.is_symlink() or target.is_dir():
                        remove_tree(target)
                    shutil.copy2(p, target)
                else:
                    # Q1: "the arbitrary-writer final interval stays an inherited
                    # limit and its characterization stays red."
                    write_text(target, p.read_bytes().decode("utf-8"))
            library = stage / ".codex/hooks/lib"
            if library.is_dir():
                for directory in sorted([library, *library.rglob("*")],
                                        key=lambda p: len(p.parts), reverse=True):
                    if directory.is_dir() and not directory.is_symlink():
                        (output / directory.relative_to(stage)).chmod(directory.stat().st_mode)
            for relative, sha, mode in removals:
                target = output / relative
                if (target.is_symlink() or target.stat().st_mode & 0o7777 != mode
                        or hashlib.sha256(target.read_bytes()).hexdigest() != sha):
                    raise OwnershipError(f"{relative}: role preimage changed before removal")
                target.unlink()
            for relative in evidence:
                write_text(output / relative, (stage / relative).read_bytes().decode("utf-8"))
        return 0
    except OwnershipError as error:
        print(f"ERROR: {error}", file=sys.stderr)
        return 1


CODEX_README = (
    '<!-- GENERATED FILE: edit config/project-hooks.json or '
    'scripts/generate_codex_derivatives.sh and regenerate. -->\n'
    '\n'
    '# Codex runtime\n'
    '\n'
    '`.codex/hooks.json` is generated from `config/project-hooks.json`. The same '
    'definition renders\n'
    'Claude and Codex registrations, while runtime-specific events and timeout '
    'limits remain explicit.\n'
    '\n'
    '## Trust boundary\n'
    '\n'
    'Project-local Codex configuration loads only after the project is trusted. '
    'Non-managed hooks also\n'
    'require review of their current hash before they run. Use `/hooks` to inspect '
    'sources and trust or\n'
    'disable each hook. Until both trust steps are complete, hook-based safety and '
    'continuity behavior is\n'
    'inactive; repository instructions and explicit verification remain authoritative.\n'
    '\n'
    '## Permission boundary\n'
    '\n'
    'The generated root configuration does not select `approval_policy`.\n'
    'It does not select `sandbox_mode`, `sandbox_workspace_write`, '
    '`default_permissions`, or agent routing defaults.\n'
    'Operator-owned user or managed configuration remains authoritative for '
    'approval, permissions,\n'
    'default sub-agent models and effort, concurrency, and native collaboration enablement.\n'
    'Write-capable generated agents inherit that selection; mechanically read-only '
    'reviewers retain\n'
    '`sandbox_mode = "read-only"`.\n'
    '\n'
    '## Maintained events\n'
    '\n'
    '`PreToolUse`, `PermissionRequest`, `PostToolUse`, `SessionStart`, `PreCompact`,\n'
    '`PostCompact`, `Stop`, `SessionEnd`, and `UserPromptSubmit` are generated for Codex.\n'
    "Maintainer `SessionEnd` uses Codex's three-second limit. `UserPromptSubmit` emits the same\n"
    'advisory search-candidate hint as Claude; it never runs retrieval or blocks a prompt.\n'
    '`StopFailure` remains Claude-only because Codex has no such event. '
    'ADR-84 section 2.5 holds the\n'
    'rule that `UserPromptSubmit` runs in both CLIs. The compact-only Project Agent Kit\n'
    'template intentionally ships only its compact lifecycle.\n'
    '\n'
    '## Wire format\n'
    '\n'
    'Shared adapters parse `tool_name` and `tool_input`. Current Codex `apply_patch` sends the\n'
    'unified patch in `tool_input.command`; maintained adapters accept that field '
    'first and retain older\n'
    '`input`, `patch`, and `content` fallbacks for compatible runtimes.\n'
    '\n'
    'Regenerate with `scripts/generate_codex_derivatives.sh`. Do not edit generated '
    'Codex files directly.\n'
)


def codex_readme(project_hooks):
    if project_hooks:
        return CODEX_README
    text = CODEX_README.replace(
        "edit config/project-hooks.json or scripts/generate_codex_derivatives.sh",
        "edit scripts/generate_codex_derivatives.sh", 1,
    )
    start = text.index("`.codex/hooks.json`")
    end = text.index("## Trust boundary")
    text = text[:start] + "No `.codex/hooks.json` is generated by this selection.\n\n" + text[end:]
    start = text.index("## Maintained events")
    end = text.index("## Wire format")
    return text[:start] + (
        "## Maintained events\n\n"
        "Inspect `.codex/hooks.json`, when present, for the selected events and handlers.\n\n"
    ) + text[end:]


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8", newline="\n")
    sys.stderr.reconfigure(encoding="utf-8", newline="\n")
    root = Path(__file__).resolve().parents[1]
    if (root / "native/handoff-packet/Cargo.toml").is_file():
        import tomllib

        path = root / ".mir/repo-profile.toml"
        profile = tomllib.loads(path.read_text()) if path.is_file() else {}
        if profile.get("repo", profile).get("overlay_archetype") != "product_adopter":
            os.execv("/bin/bash", ["bash", str(root / GENERATOR), *sys.argv[1:]])
    raise SystemExit(main())
