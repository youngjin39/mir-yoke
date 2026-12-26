"""The synthetic provider of the recorded capability cases: revision A and what others change.

Nothing here is read from the living plugins, except the hook table and the Windows launcher of
revision `hooks`: the program accepts only the exact ones of its own release.
"""

from __future__ import annotations

import hashlib
import json
import platform
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
URL = "https://example.invalid/fixture.git"
SOURCES = "config/capability-sources.json"
PROFILES = ("code_app", "hybrid_pipeline", "infra_runtime", "content_workspace")
AGENTS = [f".claude/agents/fixture-{name}.md" for name in ("main", "extra", "local")]
RUN, REVIEW = ".claude/commands/run.md", ".claude/commands/review.md"
MCP_TOOLS = [
    "ontology_validate",
    "ontology_lookup",
    "ontology_impact",
    "handoff_pins",
    "relations_query",
]
MCP_FILES = [
    ".claude-plugin/plugin.json",
    ".codex-plugin/plugin.json",
    ".mcp.claude.json",
    ".mcp.codex.json",
    "mir_mcp.py",
    "ontology/references/common-contract.json",
    "ontology/scripts/ontology_check.py",
    "shared/relations_query.py",
]
HOOK_EVENTS = ["SessionStart", "UserPromptSubmit", "PreToolUse", "Stop"]
TARGET = {
    ("Darwin", "arm64"): "aarch64-apple-darwin",
    ("Darwin", "x86_64"): "x86_64-apple-darwin",
    ("Linux", "aarch64"): "aarch64-unknown-linux-gnu",
    ("Linux", "x86_64"): "x86_64-unknown-linux-gnu",
}[platform.system(), platform.machine()]
PLATFORM = {"Darwin": "macos", "Linux": "linux"}[platform.system()]
LIFECYCLE = "plugins/mir-lifecycle-hooks"
# These two follow the living plugin: the program accepts only the hook table of its own release.
LIVING = [f"{LIFECYCLE}/hooks/{name}" for name in ("hooks.json", "windows_hook.py")]
NATIVE = "#!/bin/sh\nexit 0\n"
NATIVE_SERVER = '#!/bin/sh\nexit "${MIR_CASE_ANSWER:-0}"\n'
RELEASED = f"download/native-{'a' * 12}/mir-mcp"
INTEGRATIONS = {
    "hooks": {
        "source": "config/project-hooks.json",
        "claude_target": ".claude/settings.json",
        "codex_target": ".codex/hooks.json",
        "delivery": "target-local-generated",
        "plugin_package_kind": "reserved",
    },
    "mcp_servers": {
        "activation_source": ".mcp.json",
        "reference": ".mcp.json.example",
        "codex_target": ".codex/config.toml",
        "delivery": "target-local-opt-in-generated",
        "plugin_package_kind": "reserved",
    },
}


def text(value: object) -> str:
    return json.dumps(value, indent=2, sort_keys=True) + "\n"


def sources(*, hooks: bool = False) -> dict:
    core = {"path": "plugins/mir-core", "package_kind": "skills", "skills": ["run", "keep"]}
    extra = {"path": "plugins/mir-extra", "package_kind": "skills", "skills": ["review"]}
    mcp = {
        "path": "plugins/mir-mcp",
        "package_kind": "mcp-stdio",
        "files": MCP_FILES,
        "server": "mir-mcp",
        "tools": MCP_TOOLS,
    }
    plugins = {"mir-core": core, "mir-extra": extra, "mir-mcp": mcp}
    selected = ["mir-core", "mir-extra"]
    if hooks:
        plugins["mir-lifecycle-hooks"] = {
            "path": "plugins/mir-lifecycle-hooks",
            "package_kind": "skills-hooks",
            "skills": ["continue"],
            "hooks": HOOK_EVENTS,
        }
        selected = [*selected, "mir-lifecycle-hooks"]
    main, other, local = AGENTS
    pack = {"plugins": ["mir-core"], "commands": [RUN]}
    return {
        "schema_version": 5,
        "source": {"url": URL, "ref": "main"},
        "plugins": plugins,
        "plugin_component_policy": {
            "admitted_package_kinds": ["skills", "skills-hooks", "mcp-stdio"],
            "reserved_active_package_kinds": ["mcp"],
            "active_package_shape": "separate-named-package",
            "active_package_admission": "dedicated-validator-and-fresh-digest-acknowledgement",
            "project_integration": "target-local-only",
            "forbidden_provider_components": [
                "agents",
                "commands",
                "apps",
                "scripts",
                "permissions",
                "runtime-policy",
            ],
        },
        "profiles": {
            "aliases": {"default": "code_app", "code": "code_app"},
            "packs": {
                "code_app": {"plugins": selected, "agents": [main], "commands": [RUN, REVIEW]},
                "hybrid_pipeline": {**pack, "agents": [main, other]},
                "infra_runtime": {**pack, "agents": [other]},
                "content_workspace": {**pack, "agents": []},
            },
        },
        "agents": {"allowlist": AGENTS, "provider_local": [local]},
        "commands": {
            "delivery": "claude-project-file-codex-plugin-skill",
            "allowlist": {RUN: "mir-core:run", REVIEW: "mir-extra:review"},
        },
        "project_integrations": INTEGRATIONS,
        "required_project_paths": [
            "config/project-hooks.json",
            ".claude/settings.json",
            ".codex/hooks.json",
            ".codex/config.toml",
        ],
        "runtime_support": {
            "supported": ["claude-code", "codex-cli", "codex-desktop"],
            "unsupported": {"codex-ide-extension": "fixture"},
        },
        "policy": {"activation_required_runtimes": ["claude-code", "codex-cli-desktop"]},
    }


PACKED = ("mir-core", "mir-extra")


def older_sources(form: int) -> dict:
    """The configuration of an older release: no server, commands or integrations. The first form,
    which 0.8.0 had, knows only packages with skills and asks only Codex to be ready."""
    held = sources()
    del held["plugins"]["mir-mcp"], held["agents"]["provider_local"]
    del held["commands"], held["project_integrations"]
    for pack in held["profiles"]["packs"].values():
        del pack["commands"]
    if form == 1:
        del held["plugin_component_policy"]
        for package in held["plugins"].values():
            del package["package_kind"]
        held["profiles"]["packs"]["code_app"]["agents"].append(AGENTS[2])
        held["policy"] = {"activation_required_runtimes": ["codex-cli-desktop"]}
    return {**held, "schema_version": form}


def plugin(name: str, version: str, skills: dict[str, str]) -> dict[str, str]:
    root = f"plugins/{name}"
    manifest = {"name": name, "version": version, "description": f"Fixture {name}"}
    return {
        f"{root}/.claude-plugin/plugin.json": text(manifest),
        f"{root}/.codex-plugin/plugin.json": text({**manifest, "skills": "./skills/"}),
        **{f"{root}/skills/{path}": body for path, body in skills.items()},
    }


def published(document: object) -> str:
    return json.dumps(document, indent=2) + "\n"


def mcp_plugin(form=text) -> dict[str, str]:
    shared = {"name": "mir-mcp", "version": "1.0.0", "description": "Fixture server"}
    root = {"type": "string", "minLength": 1, "maxLength": 4096}
    paths = {"type": "array", "items": {"type": "string"}, "minItems": 1, "maxItems": 3}
    fields = {
        "ontology_validate": {},
        "ontology_lookup": {"query": {"type": "string", "maxLength": 8}},
        "ontology_impact": {"paths": paths},
        "handoff_pins": {"paths": paths},
        "relations_query": {
            "anchor": {"type": "string"},
            "limit": {"type": "integer", "minimum": 1},
        },
    }
    schemas = {
        name: {
            "type": "object",
            "properties": {"target_root": root, **extra},
            "required": ["target_root", *(key for key in extra if key != "limit")],
            "additionalProperties": False,
        }
        for name, extra in fields.items()
    }
    launcher = {"command": "python3", "args": ["-I", "-B", "-u"]}
    claude = {
        **launcher,
        "args": [*launcher["args"], "${CLAUDE_PLUGIN_ROOT}/mir_mcp.py"],
        "type": "stdio",
    }
    codex = {**launcher, "args": [*launcher["args"], "./mir_mcp.py"], "cwd": ".", "env_vars": []}
    files = {
        ".claude-plugin/plugin.json": text({**shared, "mcpServers": "./.mcp.claude.json"}),
        ".codex-plugin/plugin.json": text(
            {
                **shared,
                "mcpServers": "./.mcp.codex.json",
                "author": {"name": "Fixture"},
                "interface": {"displayName": "Fixture", "shortDescription": "Fixture server"},
            }
        ),
        ".mcp.claude.json": form({"mcpServers": {"mir-mcp": claude}}),
        ".mcp.codex.json": form({"mcpServers": {"mir-mcp": codex}}),
        "mir_mcp.py": f'"""Fixture server."""\nINPUT_SCHEMAS = {schemas!r}\n',
        "ontology/references/common-contract.json": "{}\n",
        "ontology/scripts/ontology_check.py": "# Fixture\n",
        "shared/relations_query.py": "# Fixture\n",
    }
    return {f"plugins/mir-mcp/{path}": body for path, body in files.items()}


def marketplaces(versions: dict[str, str]) -> dict[str, str]:
    claude = [{"name": n, "source": f"./plugins/{n}", "version": v} for n, v in versions.items()]
    codex = [
        {
            "name": name,
            "source": {"source": "local", "path": f"./plugins/{name}"},
            "policy": {"installation": "AVAILABLE", "authentication": "ON_INSTALL"},
        }
        for name in versions
    ]
    return {
        ".claude-plugin/marketplace.json": text({"name": "mir-yoke", "plugins": claude}),
        ".agents/plugins/marketplace.json": text({"name": "mir-yoke", "plugins": codex}),
    }


def skill(name: str, body: str = "Fixture.") -> str:
    return f"---\nname: {name}\ndescription: Fixture {name}\n---\n# {name}\n\n{body}\n"


def core(version: str, body: str) -> dict[str, str]:
    return plugin(
        "mir-core",
        version,
        {
            "run/SKILL.md": skill("run", body),
            "keep/SKILL.md": skill("keep"),
            "run/references/notes.md": "# Notes\n",
        },
    )


def revisions() -> dict[str, dict[str, object]]:
    """Name -> path -> text, None for a removal, or a tuple (mode, text) for another Git mode."""
    versions = {"mir-core": "1.0.0", "mir-extra": "1.0.0", "mir-mcp": "1.0.0"}
    base = {
        SOURCES: text(sources()),
        **marketplaces(versions),
        **core("1.0.0", "See [notes](references/notes.md#top)."),
        **plugin("mir-extra", "1.0.0", {"review/SKILL.md": skill("review")}),
        **mcp_plugin(),
        **{path: f"---\nname: {Path(path).stem}\n---\n# Role\n" for path in AGENTS},
        RUN: "# Run\n",
        REVIEW: "# Review\n",
    }
    newer = {
        **core("1.1.0", "Newer; see [notes](references/notes.md)."),
        **marketplaces({**versions, "mir-core": "1.1.0"}),
        AGENTS[0]: "---\nname: fixture-main\n---\n# Newer role\n",
        RUN: "# Newer run\n",
    }
    retired = sources()
    del retired["commands"]["allowlist"][REVIEW]
    retired["profiles"]["packs"]["code_app"]["commands"] = [RUN]
    kinds = {**sources(), "repo_kinds": "config/repo-kinds"}
    smaller = json.loads(text(retired))
    smaller["agents"]["allowlist"] = AGENTS[1:]
    for pack in smaller["profiles"]["packs"].values():
        pack["agents"] = [agent for agent in pack["agents"] if agent != AGENTS[0]]
    smaller["profiles"]["packs"]["infra_runtime"]["agents"] = []
    letters = sources()
    letters["agents"]["allowlist"] = [*AGENTS, ".claude/agents/\u00e9t\u00e9.md"]
    stale = json.loads(base[".claude-plugin/marketplace.json"])
    stale["plugins"][0]["version"] = "9.9.9"
    active_hooks = {path: (ROOT / path).read_text(encoding="utf-8") for path in LIVING}
    key = "sk-" + "proj-" + "A" * 24
    changes = {
        "B": newer,
        "retired": {**newer, SOURCES: text(retired), REVIEW: None},
        "kinds": {SOURCES: text(kinds), "config/repo-kinds/app.json": '{"kind": "app"}\n'},
        "kinds-unexpected": {
            SOURCES: text(kinds),
            "config/repo-kinds/app.json": "{}\n",
            "config/repo-kinds/note.txt": "x\n",
        },
        "hooks": {
            SOURCES: text(sources(hooks=True)),
            **active_hooks,
            **plugin("mir-lifecycle-hooks", "1.0.0", {"continue/SKILL.md": skill("continue")}),
            **marketplaces({**versions, "mir-lifecycle-hooks": "1.0.0"}),
        },
        "native": {
            ".mir/capability-lock.json": text(
                {
                    "native_artifacts": {
                        "tool": {
                            "plugin": "mir-core",
                            "install_path": "bin/tool",
                            "targets": {
                                TARGET: {
                                    "url": "https://example.invalid/native/tool",
                                    "size": len(NATIVE),
                                    "sha256": hashlib.sha256(NATIVE.encode()).hexdigest(),
                                }
                            },
                        }
                    }
                }
            )
        },
        "native-local": {
            ".mir/capability-lock.json": text(
                {
                    "native_artifacts": {
                        "tool": {
                            "plugin": "mir-core",
                            "install_path": "bin/tool",
                            "targets": {
                                TARGET: {"url": "file:///tool", "size": 1, "sha256": "0" * 64}
                            },
                        }
                    }
                }
            )
        },
        "released": {
            # An apply knows its own change of these two only in the bytes that are published.
            **{path: body for path, body in mcp_plugin(published).items() if "/.mcp." in path},
            ".mir/capability-lock.json": text(
                {
                    "source": {"commit": "a" * 40},
                    "native_artifacts": {
                        "mir-mcp": {
                            "plugin": "mir-mcp",
                            "install_path": "bin/mir-mcp",
                            "targets": {
                                TARGET: {
                                    "url": f"https://example.invalid/native/{RELEASED}",
                                    "size": len(NATIVE_SERVER),
                                    "sha256": hashlib.sha256(NATIVE_SERVER.encode()).hexdigest(),
                                }
                            },
                        }
                    },
                }
            ),
        },
        # A release with two packages and no managed commands. The bytes are its own.
        **{
            name: {
                SOURCES: text(older_sources(form)) + "\n",
                **{
                    path: f"{body}\n"
                    for path, body in marketplaces(dict.fromkeys(PACKED, "1.0.0")).items()
                },
                **dict.fromkeys([*mcp_plugin(), RUN, REVIEW]),
            }
            for form, name in enumerate(("first", "second"), 1)
        },
        "native-broken": {".mir/capability-lock.json": "0\n"},
        "smaller": {SOURCES: text(smaller), REVIEW: None, AGENTS[0]: None},
        "letters": {SOURCES: text(letters), ".claude/agents/\u00e9t\u00e9.md": "# Role\n"},
        "link": {"plugins/mir-core/skills/keep/link.md": ("120000", "SKILL.md")},
        "executable": {"plugins/mir-core/skills/keep/run.sh": ("100755", "#!/bin/sh\n")},
        "submodule": {
            ".gitmodules": '[submodule "x"]\n\tpath = x\n\turl = https://example.invalid/x\n'
        },
        "version-drift": {".claude-plugin/marketplace.json": text(stale)},
        "skill-drift": {"plugins/mir-core/skills/more/SKILL.md": skill("more")},
        "credential": {"plugins/mir-mcp/shared/relations_query.py": f"KEY = '{key}'\n"},
    }
    return {"A": base, **changes}


def tree_digest(files: dict[str, object], plugin: str) -> str:
    """The digest the program gives a plugin folder: every name below it, files with their bytes."""
    prefix = f"{plugin}/"
    held = {p.removeprefix(prefix): t for p, t in files.items() if p.startswith(prefix) and t}
    names = {tuple(path.split("/")[:n]) for path in held for n in range(1, path.count("/") + 2)}
    digest = hashlib.sha256()
    for name in sorted(names):
        path = "/".join(name)
        digest.update(path.encode() + b"\0" + held.get(path, "").encode() + b"\0")
    return digest.hexdigest()
