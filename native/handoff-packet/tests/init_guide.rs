#[path = "../src/digest.rs"]
mod digest;

use handoff_packet::init_plan::{blocked_meaning, refusal_remedy};
use regex::Regex;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use tempfile::TempDir;

const CENTRAL: &[u8] =
    include_bytes!("../../../recipes/project-agent-kit/central/harness/project-hooks.json");
const ACCOUNT_WRAPPER: &[u8] =
    include_bytes!("../../../recipes/project-agent-kit/central/scripts/mir.sh");
const FORM3: &[u8] = include_bytes!("fixtures/kit-record/form3.json");

fn run(tree: &Path, args: &[impl AsRef<OsStr>]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_mir-init"))
        .current_dir(tree)
        .env("MIR_CAPABILITY_HOME", tree.join("capabilities"))
        .args(args)
        .output()
        .unwrap()
}

/// The guide's text, with every run of white space as one space so that wrapping does not count.
fn guide(tree: &Path, args: &[&str], code: i32) -> String {
    let output = run(tree, &[&["guide"], args].concat());
    assert_eq!(output.status.code(), Some(code), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    let text = String::from_utf8(output.stdout).unwrap();
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn has(text: &str, parts: &[&str]) {
    for part in parts {
        assert!(text.contains(part), "{part}\n--- not in ---\n{text}");
    }
}

/// The parts stand in the text in this order.
fn ordered(text: &str, parts: &[&str]) {
    let mut rest = text;
    for part in parts {
        let Some((_, after)) = rest.split_once(part) else {
            panic!("{part}\n--- not here, or too early, in ---\n{text}");
        };
        rest = after;
    }
}

fn write(root: &Path, path: &str, bytes: impl AsRef<[u8]>) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

fn project(git: bool) -> (TempDir, PathBuf) {
    let tree = tempfile::tempdir().unwrap();
    let target = tree.path().join("target");
    fs::create_dir(&target).unwrap();
    if git {
        fs::create_dir(target.join(".git")).unwrap();
    }
    (tree, target)
}

fn listing(root: &Path) -> BTreeMap<PathBuf, String> {
    let mut found = BTreeMap::new();
    let mut folders = vec![root.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in folder.read_dir().unwrap() {
            let path = entry.unwrap().path();
            let entry = path.symlink_metadata().unwrap();
            let content = if entry.is_dir() {
                folders.push(path.clone());
                "folder".to_owned()
            } else {
                digest::sha256(&fs::read(&path).unwrap())
            };
            let modified = entry.modified().unwrap();
            found.insert(path, format!("{content} {} {modified:?}", entry.len()));
        }
    }
    found
}

#[test]
fn an_empty_folder_gets_the_recipe_before_apply() {
    let (tree, _) = project(true);
    let text = guide(tree.path(), &["target"], 0);
    ordered(
        &text,
        &[
            "Case 1 of 3, `empty`",
            "Git: the folder is the root of a repository.",
            "What is here Nothing besides Git.",
            "What stops it Nothing.",
            "Next 1.",
            "take a new empty folder without .git",
            "recipes/project-agent-kit/prompt.txt",
            "2. Connect the folder.",
            "mir-init apply target",
            "mir-init plan target",
        ],
    );
    assert!(!text.contains("git init"), "{text}");
}

#[test]
fn an_empty_folder_without_git_gets_git_init_after_the_recipe() {
    let (tree, _) = project(false);
    let text = guide(tree.path(), &["target"], 0);
    ordered(
        &text,
        &[
            "Git: the folder is in no repository.",
            "What stops it Git: apply works only at the root of a repository",
            "open this folder with Claude Code or Codex",
            "recipes/project-agent-kit/prompt.txt",
            "git init target",
            "mir-init apply target",
        ],
    );
}

#[test]
fn an_existing_project_sees_its_own_things_and_no_value() {
    let (tree, target) = project(true);
    write(&target, "CLAUDE.md", "secret-prose\n");
    write(
        &target,
        ".claude/settings.json",
        r#"{"model":"secret-model","env":{"TOKEN":"secret-env"},
            "permissions":{"allow":["secret-allow","secret-two"],"deny":["secret-deny"]},
            "hooks":{"PreToolUse":[{"matcher":"secret-matcher","hooks":[
                {"type":"command","command":"run --key secret-command"},
                {"type":"command","command":"bash .claude/hooks/pre-merge-gate.sh"}]}],
                "Stop":[{"hooks":[{"type":"prompt","prompt":"secret-prompt"}]}]}}"#,
    );
    write(
        &target,
        ".codex/config.toml",
        "model = \"secret-codex\"\nmodel_reasoning_effort = \"secret-effort\"\n",
    );
    write(
        &target,
        ".mcp.json",
        r#"{"mcpServers":{"secret-server":{"command":"secret-mcp"},"secret-other":{}}}"#,
    );
    write(&target, ".claude/skills/secret-skill/SKILL.md", "");
    write(&target, ".claude/skills/secret-skill/notes.md", "");
    write(&target, ".claude/agents/secret-agent.md", "");
    write(&target, ".claude/commands/README.md", "");
    write(&target, ".claude/commands/secret-command.md", "");
    write(&target, ".githooks/pre-commit", "");
    write(&target, ".mir/memory.db", "secret-memory");
    let text = guide(tree.path(), &["target"], 0);
    has(
        &text,
        &[
            "Case 2 of 3, `existing`",
            "keep CLAUDE.md ",
            "decide AGENTS.md is missing, so Codex finds no instructions here",
            "keep .claude/settings.json (hook commands: PreToolUse 1 own + 1 Mir, Stop 1 own; permission rules: 2 allow, 1 deny)",
            "decide `model` in .claude/settings.json",
            "keep .codex/config.toml ",
            "decide `model` in .codex/config.toml",
            "decide `model_reasoning_effort` in .codex/config.toml",
            "keep .mcp.json (MCP servers: 2)",
            "keep .claude/skills (skills: 1)",
            "keep .claude/agents (agents: 1)",
            "keep .claude/commands (commands: 1)",
            "keep .githooks (Git hooks: 1)",
            "keep .mir/memory.db (the project's memory; not opened)",
            "decide .claude/settings.json has a hook for the merge gate",
            "What stops it Nothing.",
        ],
    );
    ordered(
        &text,
        &[
            "Next 1. Commit your present work first.",
            "mir-init plan target",
            "mir-init apply target",
            "docs/operations/preservation-first-reconciliation.md",
        ],
    );
    assert!(!text.contains("secret"), "{text}");
}

#[test]
fn the_missing_instruction_file_is_named_for_either_client() {
    let (tree, target) = project(true);
    write(&target, "AGENTS.md", "");
    let missing = "decide CLAUDE.md is missing, so Claude Code finds no instructions here";
    has(&guide(tree.path(), &["target"], 0), &[missing]);
    // Claude Code reads this place, too.
    write(&target, ".claude/CLAUDE.md", "");
    let text = guide(tree.path(), &["target"], 0);
    assert!(!text.contains("is missing"), "{text}");
    has(&text, &["keep .claude/CLAUDE.md "]);
}

#[test]
fn a_project_without_any_instructions_is_told_so() {
    let (tree, root) = project(true);
    write(&root, "src/main.rs", "fn main() {}\n");
    let missing =
        "decide CLAUDE.md and AGENTS.md are missing, so no client finds instructions here";
    assert!(guide(tree.path(), &["target"], 0).contains(missing));
    write(&root, ".claude/CLAUDE.md", "words\n");
    assert!(!guide(tree.path(), &["target"], 0).contains(missing));
}

#[test]
fn the_check_says_what_stays_out_of_the_commit_and_who_trusts_the_hooks() {
    let (tree, root) = project(true);
    let empty = guide(tree.path(), &["target"], 0);
    write(&root, "src/main.rs", "fn main() {}\n");
    let existing = guide(tree.path(), &["target"], 0);
    for text in [empty, existing] {
        ordered(
            &text,
            &[
                "the line `.mir/` in .gitignore",
                "commit",
                "read and trust the hooks",
            ],
        );
    }
}

fn old_project() -> (TempDir, PathBuf) {
    let (tree, target) = project(true);
    write(&target, "HARNESS.md", "");
    for script in ["pre-compact.sh", "mir-stop.sh", "pre-tool-use.sh"] {
        write(&target, &format!(".claude/hooks/{script}"), "# changed\n");
    }
    let hook = |script: &str| {
        format!(r#"[{{"hooks":[{{"type":"command","command":"sh .claude/hooks/{script}"}}]}}]"#)
    };
    write(
        &target,
        ".claude/settings.json",
        format!(
            r#"{{"hooks":{{"PreCompact":{},"PreToolUse":{}}}}}"#,
            hook("pre-compact.sh"),
            hook("pre-tool-use.sh")
        ),
    );
    (tree, target)
}

#[test]
fn an_old_project_gets_its_refusals_in_groups_with_remedies() {
    let (tree, _) = old_project();
    let text = guide(tree.path(), &["target"], 0);
    ordered(
        &text,
        &[
            "Case 3 of 3, `adopted`",
            "Its record: HARNESS.md.",
            "decide .claude/settings.json (hook commands: PreCompact 1 Mir, PreToolUse 1 Mir); see",
            "decide .claude/hooks/pre-compact.sh (a Mir file that the project changed",
            "decide .claude/hooks/pre-tool-use.sh (a guard of the project",
            "What stops it",
            "--renew solves these; the text under each one is the way by hand:",
            "copy-changed: - .claude/hooks/pre-compact.sh (pre-compact) - .claude/hooks/mir-stop.sh (stop-audit) The project changed",
            "registration-unproved: - .claude/settings.json (pre-compact) A hook command",
            "double-pre-tool-guard: - .claude/settings.json - harness/project-hooks.json The project",
            "Next",
            "mir-init plan target --renew",
            "When the person who decides about the project agrees",
            "mir-init apply target --renew --renew-plan <sha256>",
            "harness/project-policy.json",
            "The other way, without --renew: solve each group by hand",
            "mir-init plan target",
            "mir-init apply target",
        ],
    );
    assert_eq!(text.matches("copy-changed:").count(), 1, "{text}");
    assert!(!text.contains("--renew leaves"), "{text}");
}

#[test]
fn exceptions_change_the_plan_and_stand_in_every_command() {
    let (tree, _) = old_project();
    let options = "--except pre-compact --except stop-audit --except pre-tool-use";
    let args: Vec<_> = ["target"].into_iter().chain(options.split(' ')).collect();
    let text = guide(tree.path(), &args, 0);
    has(
        &text,
        &[
            "What stops it Nothing.",
            "keep .claude/hooks/pre-tool-use.sh (the project's own guard)",
            "these jobs stay with the project: pre-compact, stop-audit, pre-tool-use",
            &format!("mir-init plan target {options}"),
            &format!("mir-init apply target {options}"),
        ],
    );
}

fn copy_tree(source: &Path, target: &Path) {
    fs::create_dir_all(target).unwrap();
    for entry in source.read_dir().unwrap() {
        let entry = entry.unwrap();
        let path = target.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &path);
        } else {
            fs::copy(entry.path(), path).unwrap();
        }
    }
}

fn kit_project() -> (TempDir, PathBuf) {
    let (tree, target) = project(true);
    let crate_root = Path::new(env!("CARGO_MANIFEST_DIR"));
    copy_tree(&crate_root.join("../../templates/common-harness"), &target);
    copy_tree(&crate_root.join("tests/fixtures/kit-stock"), &target);
    write(&target, "harness/project-agent-kit.json", FORM3);
    (tree, target)
}

#[test]
fn a_kit_project_gets_the_remedy_of_its_route() {
    let (tree, target) = kit_project();
    fs::remove_file(target.join("scripts/mir.sh")).unwrap();
    write(&target, ".claude/hooks/pre-compact.sh", "# changed\n");
    let text = guide(tree.path(), &["target"], 0);
    ordered(
        &text,
        &[
            "goes .claude/settings.json (hook commands: ",
            "goes .claude/hooks/post-compact.sh (a Mir copy; apply removes or replaces it once nothing stops it)",
            "decide .claude/hooks/pre-compact.sh (a Mir file that the project changed",
            "copy-changed:",
            "- scripts/mir.sh",
            "- .claude/hooks/pre-compact.sh",
            "replace scripts/mir.sh with recipes/project-agent-kit/central/scripts/mir.sh",
        ],
    );
    // An exception of a plugin job does not help on this route.
    assert!(!text.contains("--except"), "{text}");

    // With the two files as the remedy asks, the rest goes at once.
    fs::remove_file(target.join(".claude/hooks/pre-compact.sh")).unwrap();
    write(&target, "scripts/mir.sh", ACCOUNT_WRAPPER);
    let text = guide(tree.path(), &["target"], 0);
    has(
        &text,
        &[
            "goes .claude/hooks/post-compact.sh (an unchanged Mir copy)",
            "goes harness/project-hooks.json (apply replaces it)",
            "What stops it Nothing.",
        ],
    );
}

#[test]
fn a_converted_project_has_nothing_to_do() {
    let (tree, target) = project(true);
    write(&target, "harness/project-hooks.json", CENTRAL);
    write(&target, ".gitignore", ".mir/\n");
    let text = guide(tree.path(), &["target"], 0);
    has(
        &text,
        &[
            "It is connected to the account.",
            "keep harness/project-hooks.json (the declaration of this project)",
            "What stops it Nothing.",
            "Next 1. Nothing. The project takes its jobs from the account, so a later release needs no step here.",
        ],
    );
    assert!(!text.contains("mir-init apply"), "{text}");

    // The record of an earlier release keeps the account from writing its receipt.
    write(&target, "config/bootstrap-adoption.json", "{}");
    let text = guide(tree.path(), &["target"], 0);
    has(
        &text,
        &["Next 1. config/bootstrap-adoption.json belongs to the earlier release"],
    );
}

#[test]
fn a_blocked_target_gets_the_reason_and_a_step() {
    let (tree, target) = project(true);
    write(tree.path(), "file", "");
    fs::create_dir(target.join("inner")).unwrap();
    write(tree.path(), "broken/harness/project-agent-kit.json", "{");
    for (name, parts) in [
        (
            "absent",
            ["missing: The folder does not exist.", "mkdir -p absent"],
        ),
        (
            "file",
            ["not-a-directory: The path is a file", "Name the folder"],
        ),
        (
            "target/inner",
            [
                "empty-inside-work-tree: ",
                "git -C target/inner rev-parse --show-toplevel",
            ],
        ),
        (
            "broken",
            [
                "cannot be read: harness/project-agent-kit.json",
                "Correct that file",
            ],
        ),
    ] {
        let text = guide(tree.path(), &[name], 3);
        has(
            &text,
            &["No case yet, `blocked`", &format!("mir-init guide {name}")],
        );
        ordered(&text, &parts);
    }
}

#[test]
fn files_that_cannot_be_read_are_named_and_do_not_stop_the_guide() {
    let (tree, target) = project(true);
    write(&target, ".claude/settings.json", "{ secret");
    write(&target, ".codex/config.toml", "secret = = 1");
    write(&target, ".mcp.json", vec![b' '; 1_048_577]);
    write(&target, ".claude/settings.local.json", "[]");
    fs::create_dir_all(target.join(".codex/hooks.json")).unwrap();
    let text = guide(tree.path(), &["target"], 0);
    has(
        &text,
        &[
            "decide .claude/settings.json is not valid, so its content was not counted",
            "decide .codex/config.toml is not valid, so its content was not counted",
            "decide .claude/settings.local.json is not valid, so its content was not counted",
            "decide .mcp.json is larger than 1 MiB, so it was not looked at",
            "decide .codex/hooks.json is a link or the wrong kind of entry, so it was not looked at",
            "Next 1.",
        ],
    );
    assert!(!text.contains("secret"), "{text}");
}

#[cfg(unix)]
#[test]
fn links_are_named_and_not_followed() {
    use std::os::unix::fs::symlink;

    let (tree, target) = project(true);
    write(tree.path(), "outside/one/SKILL.md", "");
    write(&target, "CLAUDE.md", "");
    write(&target, ".claude/skills/two/SKILL.md", "");
    symlink("CLAUDE.md", target.join("AGENTS.md")).unwrap();
    symlink("../../../outside/one", target.join(".claude/skills/one")).unwrap();
    symlink("../outside", target.join(".agents")).unwrap();
    let text = guide(tree.path(), &["target"], 0);
    has(
        &text,
        &[
            "keep AGENTS.md (a link)",
            "keep .claude/skills (skills: 1, and links that were not followed: 1)",
            "decide .agents is a link or the wrong kind of entry",
        ],
    );
    assert!(!text.contains("is missing"), "{text}");
}

#[cfg(unix)]
#[test]
fn printed_commands_survive_a_shell() {
    let tree = tempfile::tempdir().unwrap();
    let name = "a b's $(x) <options>";
    fs::create_dir(tree.path().join(name)).unwrap();
    let output = run(tree.path(), &["guide", name]);
    let text = String::from_utf8(output.stdout).unwrap();
    let command = text
        .lines()
        .find_map(|line| line.trim().strip_prefix("mir-init apply "))
        .unwrap();
    let shell = Command::new("sh")
        .args(["-c", &format!("printf '%s|' {command}")])
        .output()
        .unwrap();
    assert_eq!(String::from_utf8(shell.stdout).unwrap(), format!("{name}|"));

    // A name that would steer the terminal is not printed at all.
    let name = "a\u{1b}[2Jb";
    fs::create_dir(tree.path().join(name)).unwrap();
    let output = run(tree.path(), &["guide", name]);
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(!text.contains('\u{1b}'), "{text:?}");
    has(
        &text,
        &[
            "mir-init apply <target>\n",
            "The name of this folder has characters that cannot be shown safely.",
        ],
    );
}

/// A name from the project cannot add a line of its own to the guide.
#[cfg(unix)]
#[test]
fn names_from_the_project_stay_inside_their_line() {
    let (tree, target) = kit_project();
    write(&target, "scripts/a\n    run-me", "render-hook-configs\n");
    write(
        &target,
        ".claude/settings.local.json",
        r#"{"hooks":{"Stop\n    run-me":[{"hooks":[{"type":"command","command":"x"}]}]}}"#,
    );
    let output = run(tree.path(), &["guide", "target"]);
    let text = String::from_utf8(output.stdout).unwrap();
    has(
        &text,
        &["hook commands: an unknown event 1 own", "- scripts/a\\n"],
    );
    assert!(
        !text.lines().any(|line| line.trim().starts_with("run-me")),
        "{text}"
    );
}

#[test]
fn a_folder_inside_a_repository_is_sent_to_the_root() {
    let (tree, target) = project(true);
    write(&target, "inner/README.md", "");
    let text = guide(tree.path(), &["target/inner"], 0);
    ordered(
        &text,
        &[
            "Git: the folder lies inside a repository and is not its root.",
            "What stops it Git: apply works only at the root of a repository",
            "git -C target/inner rev-parse --show-toplevel",
        ],
    );
}

#[test]
fn nothing_in_the_target_changes() {
    let (tree, target) = old_project();
    write(&target, ".mir/memory.db", "memory");
    let before = listing(tree.path());
    assert!(before.len() > 8, "{before:?}");
    guide(tree.path(), &["target"], 0);
    assert_eq!(before, listing(tree.path()));
}

/// Whoever opens a pipe for reading waits for a writer, so a guide that ends did not open it.
#[cfg(unix)]
#[test]
fn the_memory_is_never_opened() {
    use std::time::{Duration, Instant};

    let (tree, target) = project(true);
    fs::create_dir(target.join(".mir")).unwrap();
    let memory = target.join(".mir/memory.db");
    assert!(
        Command::new("mkfifo")
            .arg(&memory)
            .status()
            .unwrap()
            .success()
    );
    let mut child = Command::new(env!("CARGO_BIN_EXE_mir-init"))
        .current_dir(tree.path())
        .env("MIR_CAPABILITY_HOME", tree.path().join("capabilities"))
        .args(["guide", "target"])
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let start = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if start.elapsed() > Duration::from_secs(20) {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("the guide waits for the memory");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let output = child.wait_with_output().unwrap();
    has(
        &String::from_utf8(output.stdout).unwrap(),
        &[".mir/memory.db"],
    );
}

#[test]
fn only_the_target_and_exceptions_are_options() {
    let (tree, _) = project(true);
    for args in [
        &["guide", "target", "--json"][..],
        &["guide", "--kind", "app"],
        &["guide", "--tests"],
        &["guide", "target", "other"],
        &["guide", "--except", "unknown"],
    ] {
        let output = run(tree.path(), args);
        assert_eq!(output.status.code(), Some(2), "{args:?}: {output:?}");
        assert!(output.stdout.is_empty(), "{args:?}: {output:?}");
    }
    // Without a target the guide takes the working directory.
    let text = guide(&tree.path().join("target"), &[], 0);
    has(&text, &["mir-init apply . "]);
}

fn matches<'a>(pattern: &str, text: &'a str) -> BTreeSet<&'a str> {
    Regex::new(pattern)
        .unwrap()
        .captures_iter(text)
        .map(|found| found.get(1).unwrap().as_str())
        .collect()
}

#[test]
fn every_code_and_reason_of_the_planner_has_a_text() {
    let crate_root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let planner = fs::read_to_string(crate_root.join("src/init_plan.rs")).unwrap();
    let mut sources = planner.clone();
    for entry in crate_root.join("src/init_plan").read_dir().unwrap() {
        let path = entry.unwrap().path();
        if path.file_name() != Some(OsStr::new("guide.rs")) {
            let source = fs::read_to_string(path).unwrap();
            sources += source.split("#[cfg(test)]\nmod tests").next().unwrap();
        }
    }
    // Every form in which the planner writes a code: a field, a constructor, a row of a digest
    // table, and the kind of a duplicate, which becomes the code of a refusal.
    let mut codes = matches(r#"\bcode: "([a-z-]+)""#, &sources);
    codes.extend(matches(
        r#"\bat(?:_settings|_config)?\(\s*"([a-z-]+)""#,
        &sources,
    ));
    codes.extend(matches(
        r#"\b(?:KIT_DIGESTS|RENDERINGS), "([a-z-]+)"\)"#,
        &sources,
    ));
    codes.extend(matches(r#"\bkind: "(duplicate-[a-z-]+)""#, &sources));
    assert!(codes.len() > 20, "{codes:?}");

    // The document lists the codes on its own, in the tables with this head.
    let document =
        fs::read_to_string(crate_root.join("../../docs/operations/mir-init.md")).unwrap();
    let mut documented = BTreeSet::new();
    for section in document.split("| Refusal code |").skip(1) {
        let table = section.split("\n#").next().unwrap();
        documented.extend(matches(r"(?m)^\| `([a-z-]+)` \|", table));
    }
    assert!(documented.len() > 20, "{documented:?}");
    let unknown = refusal_remedy("no-such-code");
    assert!(unknown.contains("docs/operations/mir-init.md"), "{unknown}");
    for code in codes.union(&documented) {
        assert_ne!(refusal_remedy(code), unknown, "no remedy for {code}");
    }
    let undocumented: Vec<_> = codes.difference(&documented).collect();
    assert_eq!(undocumented, [&"guard-index-invalid", &"policy-invalid"]);

    let reasons = matches(r#"Outcome::Blocked\("([a-z-]+)"\)"#, &planner);
    assert_eq!(reasons.len(), 5, "{reasons:?}");
    for reason in reasons {
        assert_ne!(blocked_meaning(reason), unknown, "no text for {reason}");
    }
}
