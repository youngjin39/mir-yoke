//! What a plugin package, the marketplaces and the source configuration may hold. The packages are
//! copies of the ones in `plugins/`; a case changes one thing and names what the check says.
#![cfg(unix)]
use handoff_packet::{
    mir_cli::bootstrap::{
        Error,
        capability_config::{Kind, acknowledgements, load},
    },
    mir_core::capabilities::{
        files::{self, Tree},
        mcp, native, package,
    },
    python_json,
};
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::Command,
};

fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}
fn copy(source: &Path, target: &Path) {
    fs::create_dir_all(target.parent().unwrap()).unwrap();
    let copied = Command::new("/bin/cp")
        .args(["-R".as_ref(), source, target])
        .status();
    assert!(copied.unwrap().success());
}
fn edit(path: &Path, change: impl FnOnce(&mut Value)) {
    let mut value: Value = serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
    change(&mut value);
    fs::write(path, value.to_string()).unwrap();
}
fn append(path: &Path, text: &str) {
    let held = fs::read_to_string(path).unwrap();
    fs::write(path, held + text).unwrap();
}

/// The answer of the check on a copy of one plugin after one change.
fn after(name: &str, kind: Kind, change: impl FnOnce(&Path)) -> Result<String, Error> {
    let temp = tempfile::tempdir().unwrap();
    let plugin = temp.path().canonicalize().unwrap().join(name);
    copy(&repository().join("plugins").join(name), &plugin);
    change(&plugin);
    package::validate_plugin(&Tree::read(&plugin)?, name, kind)
}
#[track_caller]
fn says(name: &str, kind: Kind, expected: &str, change: impl FnOnce(&Path)) {
    let error = after(name, kind, change).expect_err(expected);
    assert_eq!(error.class, "CapabilityError", "{}", error.message);
    assert!(
        error.message.contains(expected),
        "{expected}: {}",
        error.message
    );
}

#[test]
fn shipped_packages_are_admitted() {
    let config = load(&repository().join("config/capability-sources.json")).unwrap();
    for plugin in &config.plugins {
        let digest = after(&plugin.name, plugin.kind, |_| ()).unwrap();
        assert_eq!(digest.len(), 64);
        if plugin.kind == Kind::McpStdio {
            continue; // Its inventory is closed: a cache is refused there.
        }
        let cached = after(&plugin.name, plugin.kind, |root| {
            let folder = root.join("skills/__pycache__");
            fs::create_dir(&folder).unwrap();
            fs::write(folder.join("x"), "x").unwrap();
        });
        assert_eq!(cached.unwrap(), digest, "a Python cache is no part of it");
    }
    let digests = package::validate_marketplaces(&repository(), &config).unwrap();
    assert_eq!(digests.map(|row| row.0), package::MARKETPLACES);
}

#[test]
fn digest_covers_every_name_and_byte_in_part_order() {
    let temp = tempfile::tempdir().unwrap();
    for (path, text) in [("b", "2"), ("a/z", "1"), ("a-b", "3"), ("c.pyc", "no")] {
        let path = temp.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    // "a/z" comes before "a-b": parts are compared, not the text of the path.
    let shasum = Command::new("/bin/sh")
        .args([
            "-c",
            "printf 'a\\0\\0a/z\\0001\\0a-b\\0003\\0b\\0002\\0' | { sha256sum || shasum -a 256; } 2>/dev/null",
        ])
        .output()
        .unwrap();
    let expected = String::from_utf8(shasum.stdout).unwrap()[..64].to_owned();
    assert_eq!(Tree::read(temp.path()).unwrap().digest().unwrap(), expected);
}

#[test]
fn skill_package_is_closed() {
    let says = |expected: &str, change: &dyn Fn(&Path)| {
        says("mir-core", Kind::Skills, expected, change);
    };
    let manifest = ".claude-plugin/plugin.json";
    says("plugin root content rejected in mir-core: scripts", &|p| {
        fs::create_dir(p.join("scripts")).unwrap();
    });
    says("plugin root content rejected in mir-core: none", &|p| {
        fs::remove_dir_all(p.join(".codex-plugin")).unwrap();
    });
    says("capability tree contains a symlink: ", &|p| {
        symlink("design", p.join("skills/linked")).unwrap();
    });
    says("capability tree contains executable content: ", &|p| {
        let file = p.join("skills/design/SKILL.md");
        fs::set_permissions(file, fs::Permissions::from_mode(0o755)).unwrap();
    });
    says("capability tree is not a real directory: ", &|p| {
        fs::rename(p, p.with_extension("moved")).unwrap();
        symlink(p.with_extension("moved"), p).unwrap();
    });
    says("invalid claude manifest for mir-core", &|p| {
        edit(&p.join(manifest), |m| m["name"] = json!("other"));
    });
    says(
        "remote plugin manifest keys rejected: mir-core.claude: hooks, mcpServers",
        &|p| {
            edit(&p.join(manifest), |m| {
                m["mcpServers"] = json!("./x");
                m["hooks"] = json!("./x");
            });
        },
    );
    says("dual-runtime manifest version drift for mir-core", &|p| {
        edit(&p.join(manifest), |m| m["version"] = json!("999.0.0"))
    });
    says("unsafe plugin version for mir-core", &|p| {
        for runtime in ["claude", "codex"] {
            let manifest = p.join(format!(".{runtime}-plugin/plugin.json"));
            edit(&manifest, |m| m["version"] = json!("../../escape"));
        }
    });
    says("Codex skills path drift for mir-core", &|p| {
        edit(&p.join(".codex-plugin/plugin.json"), |m| {
            m["skills"] = json!("./other/");
        });
    });
    says("plugin has no skills: mir-core", &|p| {
        fs::remove_dir_all(p.join("skills")).unwrap();
        fs::create_dir(p.join("skills")).unwrap();
    });
    says("invalid JSON state file: ", &|p| {
        fs::write(p.join(manifest), "{").unwrap();
    });
    says("JSON state file must contain an object: ", &|p| {
        fs::write(p.join(manifest), "[]").unwrap();
    });
}

#[test]
fn skill_text_links_stay_in_the_package() {
    let line = |text: &'static str| {
        move |p: &Path| append(&p.join("skills/design/SKILL.md"), &format!("\n{text}\n"))
    };
    for (text, expected) in [
        ("[x](gone.md)", "plugin link target is missing: "),
        ("[x](../../../out.md)", "plugin link escapes its root: "),
        ("[x](/etc/hosts)", "unsafe plugin link in "),
        ("[x](a\\b)", "unsafe plugin link in "),
        ("archive/skills/x", "references an unavailable resource: "),
    ] {
        says("mir-core", Kind::Skills, expected, line(text));
    }
    let allowed = "[a](#x) [b](https://example.invalid/x) [c](mailto:x) [d](../design/SKILL.md#y) \
                   [e](../../../mir-core/skills)";
    after("mir-core", Kind::Skills, line(allowed)).unwrap();
}

#[test]
fn hook_package_is_the_one_of_this_release() {
    let hooks = |expected: &str, change: &dyn Fn(&Path)| {
        says("mir-lifecycle-hooks", Kind::SkillsHooks, expected, change);
    };
    let schema = "shared hook schema drift for mir-lifecycle-hooks";
    let table = "hooks/hooks.json";
    let shipped = fs::read_to_string(repository().join("plugins/mir-lifecycle-hooks").join(table));
    let shipped: Value = serde_json::from_str(&shipped.unwrap()).unwrap();
    let mut handlers = 0;
    for (event, groups) in shipped["hooks"].as_object().unwrap() {
        for (group, registration) in groups.as_array().unwrap().iter().enumerate() {
            for hook in 0..registration["hooks"].as_array().unwrap().len() {
                handlers += 1;
                hooks(schema, &|p| {
                    edit(&p.join(table), |t| {
                        let command = &mut t["hooks"][event][group]["hooks"][hook]["command"];
                        *command = json!(format!("{} --other", command.as_str().unwrap()));
                    });
                });
            }
        }
    }
    assert!(handlers > 9);
    hooks(schema, &|p| {
        edit(&p.join(table), |t| {
            t["hooks"]["Unknown"] = t["hooks"]["Stop"].clone();
        });
    });
    // 2 and 2.0 are equal for the Python program, and the order of keys has no meaning.
    after("mir-lifecycle-hooks", Kind::SkillsHooks, |p| {
        edit(&p.join(table), |t| {
            let timeout = &mut t["hooks"]["SessionStart"][0]["hooks"][0]["timeout"];
            *timeout = json!(timeout.as_f64().unwrap());
        });
    })
    .unwrap();
    hooks(
        "shared hook content rejected in mir-lifecycle-hooks",
        &|p| {
            fs::write(p.join("hooks/notes.txt"), "x").unwrap();
        },
    );
    hooks("shared hook manifest content rejected in", &|p| {
        fs::write(p.join(".codex-plugin/x.txt"), "x").unwrap();
    });
    hooks("Windows hook launcher is not the reviewed", &|p| {
        append(&p.join("hooks/windows_hook.py"), "# x\n");
    });
    hooks("Windows hook launcher is missing or linked", &|p| {
        let launcher = p.join("hooks/windows_hook.py");
        fs::rename(&launcher, p.with_extension("py")).unwrap();
        symlink(p.with_extension("py"), launcher).unwrap();
    });
    hooks("shared handoff scripts rejected", &|p| {
        let scripts = p.join("skills/runtime-continuity/scripts");
        fs::create_dir_all(&scripts).unwrap();
        fs::write(scripts.join("x.txt"), "x").unwrap();
    });
    // The parts keep these lines from being found as credentials of this repository.
    for credential in [
        concat!("https://token", "@example.invalid/x"),
        concat!("-----BEGIN PRIVATE", " KEY-----"),
        concat!("sk-", "proj-", "abcdefghijklmnopqrstuvwxyz0123456789"),
        concat!("gho", "_", "abcdefghijklmnopqrstuvwxyz0123456789"),
        concat!("AKIA", "ABCDEFGHIJKLMNOP"),
        concat!("bearer", " ", "abcdefghijklmnopqrstuvwxyz0123456789"),
    ] {
        hooks(
            "credential-bearing content rejected in active package: SKILL.md",
            &|p| {
                append(&p.join("skills/runtime-continuity/SKILL.md"), credential);
            },
        );
    }
}

#[test]
fn mcp_package_is_closed() {
    let mcp = |expected: &str, change: &dyn Fn(&Path)| {
        let error = after("mir-mcp", Kind::McpStdio, change).expect_err(expected);
        assert_eq!(error.message, format!("MCP package rejected: {expected}"));
    };
    let (claude, codex) = (".claude-plugin/plugin.json", ".codex-plugin/plugin.json");
    mcp("eight-file inventory drift", &|p| {
        fs::write(p.join("shared/x.py"), "").unwrap();
    });
    mcp("undeclared directory: bin", &|p| {
        fs::create_dir(p.join("bin")).unwrap();
    });
    mcp("symlink", &|p| {
        symlink("mir_mcp.py", p.join("x.py")).unwrap();
    });
    mcp("executable file", &|p| {
        let file = p.join("mir_mcp.py");
        fs::set_permissions(file, fs::Permissions::from_mode(0o755)).unwrap();
    });
    mcp("manifest keys", &|p| {
        edit(&p.join(claude), |m| m["hooks"] = json!("./x"));
    });
    mcp("duplicate key: name", &|p| {
        fs::write(p.join(claude), r#"{"name": "a", "name": "b"}"#).unwrap();
    });
    mcp("JSON must be an object", &|p| {
        fs::write(p.join(".mcp.claude.json"), "[]").unwrap();
    });
    says(
        "mir-core",
        Kind::McpStdio,
        "mcp-stdio admits only mir-mcp",
        |_| (),
    );
    mcp("author metadata", &|p| {
        edit(&p.join(codex), |m| m["author"] = json!("x"));
    });
    mcp("interface metadata", &|p| {
        edit(&p.join(codex), |m| m["interface"]["icon"] = json!("x"));
    });
    mcp("metadata strings", &|p| {
        edit(&p.join(codex), |m| m["author"]["name"] = json!(" "));
    });
    mcp("manifest name", &|p| {
        edit(&p.join(claude), |m| m["name"] = json!("x"));
    });
    mcp("version", &|p| {
        edit(&p.join(claude), |m| m["version"] = json!("1.0"));
    });
    mcp("version parity", &|p| {
        edit(&p.join(codex), |m| m["version"] = json!("999.0.0-a.1"));
    });
    mcp("description", &|p| {
        edit(&p.join(claude), |m| m["description"] = json!(""));
    });
    mcp("description parity", &|p| {
        edit(&p.join(codex), |m| m["description"] = json!("x"));
    });
    mcp("declaration reference", &|p| {
        edit(&p.join(codex), |m| m["mcpServers"] = json!("./x.json"));
    });
    mcp("closed stdio launcher and empty environment", &|p| {
        edit(&p.join(".mcp.codex.json"), |m| {
            m["mcpServers"]["mir-mcp"]["env_vars"] = json!(["PATH"]);
        });
    });
}

/// What the check says after a change of the folder.
type Refusal<'a> = (&'a str, &'a dyn Fn(&Path));
#[test]
fn placed_programs_are_no_part_of_a_package() {
    let sha = |text: &str| {
        let temp = tempfile::tempdir().unwrap();
        fs::write(temp.path().join("x"), text).unwrap();
        files::file_digest(&temp.path().join("x")).unwrap()
    };
    let pin = json!({"url": "https://example.invalid/x", "sha256": sha("program"), "size": 7});
    let record = |plugin: &str, path: &str| {
        json!({"plugin": plugin, "install_path": path,
        "targets": {"here": pin}})
    };
    let place = |path: &Path, mode: u32| {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "program").unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    };
    let view = |name: &str, records: &Value, change: &dyn Fn(&Path)| {
        let temp = tempfile::tempdir().unwrap();
        let plugin = temp.path().canonicalize().unwrap().join(name);
        copy(&repository().join("plugins").join(name), &plugin);
        change(&plugin);
        native::source_tree(&plugin, name, &python_json::Value::from(records), "here")
            .and_then(|tree| tree.digest())
            .map_err(|error| {
                assert_eq!(error.class, "CapabilityError");
                error.message
            })
    };

    let hooks = "mir-lifecycle-hooks";
    let source = view(hooks, &json!({}), &|_| ()).unwrap();
    let records = json!({"mir": record(hooks, "bin/deep/mir"), "tool": record(hooks, "tool")});
    let mir = |p: &Path| p.join("bin/deep/mir");
    let placed = view(hooks, &records, &|p| {
        place(&mir(p), 0o755);
        place(&p.join("tool"), 0o644);
    });
    assert_eq!(placed.unwrap(), source);
    let beside = view(hooks, &records, &|p| {
        place(&mir(p), 0o755);
        fs::write(p.join("bin/own"), "").unwrap();
    });
    assert_ne!(
        beside.unwrap(),
        source,
        "only the declared file and empty folders go"
    );
    let refusals: [Refusal; 5] = [
        ("native artifact integrity mismatch: mir", &|p| {
            place(&mir(p), 0o755);
            fs::write(mir(p), "Program").unwrap();
        }),
        ("native artifact integrity mismatch: mir", &|p| {
            fs::create_dir_all(mir(p)).unwrap();
        }),
        ("native artifact is not executable: mir", &|p| {
            place(&mir(p), 0o644)
        }),
        ("native artifact path is linked", &|p| {
            fs::rename(p.join("hooks"), p.join("bin")).unwrap();
            symlink("bin", p.join("bin/deep")).unwrap();
        }),
        ("native artifact root is linked", &|p| {
            fs::rename(p, p.with_extension("moved")).unwrap();
            symlink(p.with_extension("moved"), p).unwrap();
        }),
    ];
    for (expected, change) in refusals {
        assert_eq!(view(hooks, &records, change).unwrap_err(), expected);
    }

    // The native MCP server also leaves its record and, when it starts directly, its declarations.
    let server = mcp::NAME;
    let source = view(server, &json!({}), &|_| ()).unwrap();
    let records = json!({server: record(server, "bin/mir-mcp")});
    let note = |p: &Path| p.join("bin/native-artifacts.json");
    let note_text = json!({server: {"target": "here", "sha256": pin["sha256"], "size": 7}});
    let args = |script: &str| {
        json!([
            "--reference-python",
            "python3",
            "--reference-script",
            script
        ])
    };
    let root = "${CLAUDE_PLUGIN_ROOT}";
    let claude = json!({"mcpServers": {server: {"command": format!("{root}/bin/mir-mcp"),
        "args": args(&format!("{root}/mir_mcp.py")), "type": "stdio"}}});
    let codex = json!({"mcpServers": {server: {"command": "./bin/mir-mcp",
        "args": args("./mir_mcp.py"), "cwd": ".", "env_vars": []}}});
    let install = |p: &Path, mode: u32| {
        place(&p.join("bin/mir-mcp"), mode);
        fs::write(note(p), note_text.to_string()).unwrap();
    };
    let direct = |p: &Path, mode: u32| {
        install(p, mode);
        fs::write(p.join(".mcp.claude.json"), claude.to_string()).unwrap();
        fs::write(p.join(".mcp.codex.json"), codex.to_string()).unwrap();
    };
    assert_eq!(
        view(server, &records, &|p| install(p, 0o644)).unwrap(),
        source
    );
    assert_eq!(
        view(server, &records, &|p| direct(p, 0o755)).unwrap(),
        source
    );
    let refusals: [Refusal; 7] = [
        (
            "native MCP direct declaration has no executable placement",
            &|p| direct(p, 0o644),
        ),
        ("native artifact metadata has no installed artifact", &|p| {
            fs::create_dir(p.join("bin")).unwrap();
            fs::write(note(p), "{}").unwrap();
        }),
        ("native artifact metadata is missing or oversized", &|p| {
            place(&p.join("bin/mir-mcp"), 0o755);
        }),
        ("native artifact metadata is missing or invalid", &|p| {
            install(p, 0o755);
            fs::write(note(p), "[]").unwrap();
        }),
        ("native artifact metadata mismatch", &|p| {
            install(p, 0o755);
            edit(&note(p), |note| note[server]["size"] = json!(8));
        }),
        ("native artifact metadata is linked", &|p| {
            fs::create_dir(p.join("bin")).unwrap();
            fs::write(note(p), "{}").unwrap();
            fs::rename(note(p), p.join("note")).unwrap();
            symlink("../note", note(p)).unwrap();
        }),
        ("native MCP declaration is unreadable or invalid", &|p| {
            install(p, 0o755);
            fs::write(p.join(".mcp.codex.json"), "{").unwrap();
        }),
    ];
    for (expected, change) in refusals {
        assert_eq!(view(server, &records, change).unwrap_err(), expected);
    }
}

#[test]
fn marketplaces_name_exactly_the_configured_plugins() {
    let config = load(&repository().join("config/capability-sources.json")).unwrap();
    let says = |expected: &str, file: usize, change: &dyn Fn(&mut Value)| {
        let temp = tempfile::tempdir().unwrap();
        for part in [".claude-plugin", ".agents/plugins", "plugins"] {
            copy(&repository().join(part), &temp.path().join(part));
        }
        edit(&temp.path().join(package::MARKETPLACES[file]), change);
        let error = package::validate_marketplaces(temp.path(), &config).unwrap_err();
        assert!(error.message.contains(expected), "{}", error.message);
    };
    says("marketplace name drift", 0, &|m| m["name"] = json!("x"));
    says("Claude marketplace contains unsupported", 0, &|m| {
        m["x"] = json!(1);
    });
    says("Codex marketplace contains unsupported", 1, &|m| {
        m["x"] = json!(1);
    });
    says("marketplace plugins must be an array", 0, &|m| {
        m["plugins"] = json!({});
    });
    says("invalid marketplace plugin entry", 1, &|m| {
        m["plugins"][0] = json!({});
    });
    says("duplicate marketplace plugin entry", 0, &|m| {
        m["plugins"][1] = m["plugins"][0].clone();
    });
    says("marketplace inventory drift", 0, &|m| {
        m["plugins"].as_array_mut().unwrap().pop();
    });
    says("marketplace inventory drift", 1, &|m| {
        let mut row = m["plugins"][0].clone();
        row["name"] = json!("more");
        m["plugins"].as_array_mut().unwrap().push(row);
    });
    says("Claude marketplace plugin fields drift", 0, &|m| {
        m["plugins"][0]["permissions"] = json!({});
    });
    says("Codex marketplace plugin fields drift", 1, &|m| {
        m["plugins"][0]["permissions"] = json!({});
    });
    says("Claude marketplace source drift", 0, &|m| {
        m["plugins"][0]["source"] = json!("https://example.invalid/x.git");
    });
    says("Codex marketplace source drift", 1, &|m| {
        m["plugins"][0]["source"]["source"] = json!("git");
    });
    says("Codex marketplace policy drift", 1, &|m| {
        m["plugins"][0]["policy"]["authentication"] = json!("NONE");
    });
    says("Claude marketplace version drift", 0, &|m| {
        m["plugins"][0]["version"] = json!("999.0.0");
    });
    let empty = tempfile::tempdir().unwrap();
    let error = package::validate_marketplaces(empty.path(), &config).unwrap_err();
    assert_eq!(error.message, "capability marketplaces are missing");
}

/// The bootstrap replays (`mir_entry_e17.rs`) hold the messages of the load-time checks. These are
/// the parts that only the installer uses.
#[test]
fn configuration_for_the_installer() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("capability-sources.json");
    let write = |change: &dyn Fn(&mut Value)| {
        fs::copy(repository().join("config/capability-sources.json"), &path).unwrap();
        edit(&path, change);
        load(&path)
    };
    let config = write(&|_| ()).unwrap();
    let (profile, pack) = config.resolve_profile("default").unwrap();
    assert_eq!(profile, "hybrid_pipeline");
    assert!(pack.plugins.iter().any(|name| name == "mir-core"));
    let unknown = config.resolve_profile("other").unwrap_err();
    assert!(
        unknown
            .message
            .starts_with("unknown capability profile 'other'; choose one of: code_app, content_")
    );
    let cycle = write(&|c| c["profiles"]["aliases"] = json!({"a": "b", "b": "a"})).unwrap_err();
    assert_eq!(cycle.message, "profile alias cycle at 'a'");
    let kinds = write(&|c| c["repo_kinds"] = json!("elsewhere")).unwrap_err();
    assert_eq!(kinds.message, "repo_kinds must be 'config/repo-kinds'");
    assert_eq!(kinds.class, "CapabilityConfigError");

    let file = temp.path().join("ack.json");
    assert!(acknowledgements(&file).unwrap().is_empty());
    let field = "active_package_digest_acknowledgements";
    let digest = "a".repeat(64);
    fs::write(&file, json!({field: {"mir-mcp": digest}}).to_string()).unwrap();
    assert_eq!(acknowledgements(&file).unwrap()["mir-mcp"], digest);
    let shown = file.display();
    for (text, expected) in [
        (
            "{",
            format!("invalid consumer acknowledgement file: {shown}"),
        ),
        (
            "{}",
            format!(
                "consumer acknowledgement file must be {{\"{field}\": {{\"<package>\": \"<sha256>\"}}}}: {shown}"
            ),
        ),
        (
            r#"{"active_package_digest_acknowledgements": {"mir-mcp": "x"}}"#,
            format!("active package 'mir-mcp' has an invalid digest acknowledgement: {shown}"),
        ),
    ] {
        fs::write(&file, text).unwrap();
        assert_eq!(acknowledgements(&file).unwrap_err().message, expected);
    }
    let link = temp.path().join("link.json");
    symlink(&file, &link).unwrap();
    let message = acknowledgements(&link).unwrap_err().message;
    assert!(message.contains("must not be a symlink"), "{message}");
}
